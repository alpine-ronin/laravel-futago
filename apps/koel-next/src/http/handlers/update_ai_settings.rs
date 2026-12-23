use futago_laravel::cast::php_size;
use futago_laravel::form_request::wrapped_input;
use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, php_truthy_str, unauthenticated};
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::setting::{self, AiSettings};
use crate::models::user::{self, AuditContext};

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

/// `Permission::MANAGE_SETTINGS`.
const MANAGE_SETTINGS: &str = "manage settings";

/// `AiSettings::PROVIDERS`.
const PROVIDERS: [&str; 8] = [
    "openai",
    "anthropic",
    "gemini",
    "deepseek",
    "groq",
    "mistral",
    "openrouter",
    "xai",
];

const API_KEY_MAX: usize = 500;

struct Input {
    enabled: bool,
    provider: String,
    api_key: Option<String>,
}

/// `UpdateAiSettingsController` behind `auth`: `RestrictPlusFeatures` calls `abort(404)` on the
/// community license, then `UpdateAiSettingsRequest` validates the input before `abort_unless`
/// refuses, without a message, a user who can't manage settings.
pub async fn update(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if !is_plus().await? {
        return Ok(aborted(StatusCode::NOT_FOUND));
    }
    let Some(organization_id) = user::organization_id(user_id).await? else {
        return Ok(unauthenticated());
    };

    let current = setting::ai_settings(&organization_id).await?;
    let input = match validated(&request, &current) {
        Ok(input) => input,
        Err(errors) => return Ok(validation_failed(&errors)),
    };

    if !user::has_permission_to(user_id, MANAGE_SETTINGS).await? {
        return Ok(aborted(StatusCode::FORBIDDEN));
    }

    let stored_api_key = current
        .api_key
        .filter(|_| current.provider.as_deref() == Some(input.provider.as_str()));
    let api_key = input
        .api_key
        .or(stored_api_key)
        .filter(|api_key| php_truthy_str(api_key));
    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    setting::update_ai_settings(
        &organization_id,
        input.enabled,
        &input.provider,
        api_key.as_deref(),
        &audit,
    )
    .await?;

    let mut body = Map::new();
    body.insert("enabled".to_owned(), Value::Bool(input.enabled));
    body.insert("provider".to_owned(), Value::from(input.provider));
    body.insert("has_api_key".to_owned(), Value::Bool(api_key.is_some()));

    Ok(php_json_response(StatusCode::OK, &Value::Object(body)))
}

/// `UpdateAiSettingsRequest`, or its messages by field. `validator()` appends `required` to
/// `api_key`'s rules when the assistant is turned on without a stored key for the provider.
fn validated(
    request: &Request,
    current: &AiSettings,
) -> Result<Input, Vec<(&'static str, Vec<&'static str>)>> {
    let enabled_input = input(request, "enabled");
    let provider_input = input(request, "provider");
    let api_key_input = input(request, "api_key");

    let has_stored_key = current.api_key.as_deref().is_some_and(php_truthy_str)
        && provider_input == Value::from(current.provider.as_deref());
    let api_key_required = php_truthy(&enabled_input) && !has_stored_key;

    let enabled = boolean(&enabled_input);
    let provider = provider_input
        .as_str()
        .filter(|provider| PROVIDERS.contains(provider));
    let api_key_errors = api_key_errors(&api_key_input, api_key_required);

    if let (Some(enabled), Some(provider), true) = (enabled, provider, api_key_errors.is_empty()) {
        return Ok(Input {
            enabled,
            provider: provider.to_owned(),
            api_key: api_key_input
                .as_str()
                .filter(|api_key| php_truthy_str(api_key))
                .map(str::to_owned),
        });
    }

    let mut errors = Vec::new();
    if is_blank(&enabled_input) {
        errors.push(("enabled", vec!["The enabled field is required."]));
    } else if enabled.is_none() {
        errors.push(("enabled", vec!["The enabled field must be true or false."]));
    }
    if is_blank(&provider_input) {
        errors.push(("provider", vec!["The provider field is required."]));
    } else if provider.is_none() {
        errors.push(("provider", vec!["The selected provider is invalid."]));
    }
    if !api_key_errors.is_empty() {
        errors.push(("api_key", api_key_errors));
    }
    Err(errors)
}

/// `api_key`: `nullable`, `string`, `max:500`, then `required`, whose errors add up.
fn api_key_errors(api_key: &Value, required: bool) -> Vec<&'static str> {
    let mut errors = Vec::new();
    let is_array = api_key.is_object();
    if !api_key.is_null() && !api_key.is_string() {
        errors.push("The api key must be a string.");
    }
    if php_size(api_key) > API_KEY_MAX {
        errors.push(if is_array {
            "The api key may not have more than 500 items."
        } else {
            "The api key may not be greater than 500 characters."
        });
    }
    if required && is_blank(api_key) {
        errors.push("The api key field is required.");
    }
    errors
}

/// `$request->input($key)`, with any array as an object: `wrapped_input()` alone answers alike for
/// a scalar and a list of one, and for null and an empty array.
fn input(request: &Request, key: &str) -> Value {
    let mut input = wrapped_input(request, key);
    if input_is_array(request, key) {
        return Value::Object(input);
    }
    input.remove("0").unwrap_or_default()
}

/// Whether the input is an array. The body's value wins over the query string's.
fn input_is_array(request: &Request, key: &str) -> bool {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| {
                input
                    .get(key)
                    .map(|value| value.is_array() || value.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_value_is_array(&String::from_utf8_lossy(body), key)
    } else {
        None
    };

    from_body
        .or_else(|| last_value_is_array(request.uri().query().unwrap_or_default(), key))
        .unwrap_or(false)
}

/// Whether the last `key` of URL-encoded input is a `key[…]`, `None` when it has none.
fn last_value_is_array(input: &str, key: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix(key)? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// What fails `required`, once `ConvertEmptyStringsToNull` ran.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(items) => items.is_empty(),
        _ => false,
    }
}

/// `(bool) $value` when the `boolean` rule accepts it.
fn boolean(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => match number.as_i64()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
        Value::String(string) => match string.as_str() {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        },
        _ => None,
    }
}

/// `(bool) $value`.
fn php_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(string) => php_truthy_str(string),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

/// Laravel's `ValidationException` rendered as JSON.
fn validation_failed(errors: &[(&str, Vec<&str>)]) -> Response {
    let first = errors
        .first()
        .and_then(|(_, messages)| messages.first())
        .copied()
        .unwrap_or_default();
    let count: usize = errors.iter().map(|(_, messages)| messages.len()).sum();
    let message = match count {
        0 | 1 => first.to_owned(),
        2 => format!("{first} (and 1 more error)"),
        _ => format!("{first} (and {} more errors)", count - 1),
    };

    let errors: Map<String, Value> = errors
        .iter()
        .map(|(field, messages)| ((*field).to_owned(), Value::from(messages.clone())))
        .collect();
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// `abort($status)` as Laravel's non-debug exception JSON, pretty-printed.
fn aborted(status: StatusCode) -> Response {
    (status, "{\n    \"message\": \"\"\n}").with_header("content-type", "application/json")
}

/// `LicenseService::isPlus()`, as `activate_license` checks it: whether the latest license is
/// valid, asking the license API when its status is not cached.
async fn is_plus() -> laravel::Result<bool> {
    let Some(license) = license::latest().await? else {
        return Ok(false);
    };
    if let Some(is_valid) = license::cached_status(license.id).await? {
        return Ok(is_valid);
    }

    let Ok(serialized_key) = license.decrypt_key() else {
        license::cache_status(license.id, false, STATUS_CACHE_TTL).await?;
        return Ok(false);
    };
    let (key, instance_id) = match license.credentials(&serialized_key) {
        Ok(credentials) => credentials,
        Err(error) => {
            laravel::report(error);
            return Ok(false);
        }
    };

    let validation = client::post(VALIDATE_LICENSE_URL)
        .header("accept", "application/json")
        .form([
            ("license_key", key.as_str()),
            ("instance_id", instance_id.as_str()),
        ])
        .ensure_successful()
        .await;
    let response = match validation {
        Ok(response) => response,
        Err(client::Error::Status(response)) if matches!(response.status().as_u16(), 400 | 404) => {
            license::cache_status(license.id, false, STATUS_CACHE_TTL).await?;
            return Ok(false);
        }
        Err(error) => {
            laravel::report(error);
            license::cache_status(license.id, false, UNKNOWN_STATUS_CACHE_TTL).await?;
            return Ok(false);
        }
    };

    match store_validated(&response).await {
        Ok(license_id) => {
            license::cache_status(license_id, true, STATUS_CACHE_TTL).await?;
            Ok(true)
        }
        Err(error) => {
            laravel::report(error);
            Ok(false)
        }
    }
}

async fn store_validated(response: &client::Response) -> laravel::Result<i64> {
    license::update_or_create(&response.json()?).await
}
