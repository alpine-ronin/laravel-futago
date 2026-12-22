use futago_laravel::form_request::wrapped_input;
use laravel::http::{NoContent, StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, unauthenticated};
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::user;

/// `LemonSqueezyConnector::resolveBaseUrl()`.
const LICENSE_API: &str = "https://licenses.koel.dev/v1";

/// `Permission::MANAGE_SETTINGS`.
const MANAGE_SETTINGS: &str = "manage settings";

/// `ActivateLicenseController` behind `auth`: `ActivateLicenseRequest` validates the key before
/// `LicensePolicy::activate` refuses a user who can't manage settings, or anyone once Koel Plus is
/// active. Any `FailedToActivateLicenseException` is a server error.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let key = match key(&request) {
        Ok(key) => key,
        Err(message) => return Ok(validation_failed(message)),
    };

    if !user::has_permission_to(user_id, MANAGE_SETTINGS).await? || is_plus().await? {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }

    if let Err(error) = activate(&key).await {
        laravel::report(error);
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        ));
    }

    Ok(NoContent.into_response())
}

/// `LicenseService::activate()`: activates the key with the license API, then stores the license
/// and its valid status.
async fn activate(key: &str) -> laravel::Result<()> {
    let form = [("license_key", key), ("instance_name", "Koel Plus")];
    let body: Value = send("activate", form).await?.json()?;

    if !license::is_from_official_store(&body)? {
        return Err(laravel::Error::msg(
            "This license key is not from Koel’s official store.",
        ));
    }

    let license_id = license::update_or_create(&body).await?;
    license::cache_status(license_id, true, STATUS_CACHE_TTL).await?;
    license::forget_legacy_status();

    Ok(())
}

/// `LicenseService::isPlus()`: whether the latest license is valid, asking the license API when
/// its status is not cached.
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

    let form = [
        ("license_key", key.as_str()),
        ("instance_id", instance_id.as_str()),
    ];
    let response = match send("validate", form).await {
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

/// A `LemonSqueezyConnector` request: it accepts JSON and fails on an error status.
async fn send(action: &str, form: [(&str, &str); 2]) -> Result<client::Response, client::Error> {
    client::post(format!("{LICENSE_API}/licenses/{action}"))
        .header("accept", "application/json")
        .form(form)
        .ensure_successful()
        .await
}

/// `ActivateLicenseRequest`: `key` is `required` then `string`; a failed `required` stops the
/// field's other rules.
fn key(request: &Request) -> Result<String, &'static str> {
    let input = wrapped_input(request, "key");
    if input.is_empty() {
        return Err("The key field is required.");
    }

    match input.get("0") {
        Some(Value::String(key)) if !key_is_array(request) => Ok(key.clone()),
        _ => Err("The key must be a string."),
    }
}

/// Whether `key` is an array, which `Arr::wrap()` makes look like a lone string: a JSON body's
/// array or object, or a `key[…]` name in a form body or the query string. The body's `key` wins.
fn key_is_array(request: &Request) -> bool {
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();
    if let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body)
        && let Some(key) = fields.get("key")
    {
        return key.is_array() || key.is_object();
    }

    let query = request.uri().query().unwrap_or_default();
    [String::from_utf8_lossy(body).as_ref(), query]
        .into_iter()
        .find_map(last_key_is_array)
        .unwrap_or(false)
}

/// Whether the last `key` of URL-encoded input is a `key[…]`, `None` when it has no `key`.
fn last_key_is_array(input: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name.replace("%5B", "[").replace("%5b", "[");
        match name.strip_prefix("key")? {
            "" => Some(false),
            rest => rest.starts_with('[').then_some(true),
        }
    })
}

/// Laravel's `ValidationException` rendered as JSON for the `key` field.
fn validation_failed(message: &str) -> Response {
    let mut errors = Map::new();
    errors.insert("key".to_owned(), Value::from(vec![message]));
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Laravel's non-debug JSON rendering of an exception, pretty-printed.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
