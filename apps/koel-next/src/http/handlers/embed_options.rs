use futago_laravel::cast::php_size;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::php;
use futago_laravel::php_response::PhpJson;
use laravel::config::Section;
use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

const THEME_MAX: usize = 32;
const LAYOUTS: [&str; 2] = ["full", "compact"];

const DEFAULT_THEME: &str = "classic";
const DEFAULT_LAYOUT: &str = "full";

/// Each invalid field with its messages.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

#[derive(Clone, Section)]
pub struct EmbedOptionsConfig {
    /// `config('koel.embed.enabled')`.
    #[env("EMBED_ENABLED", default = true)]
    enabled: bool,
}

struct EmbedOptions {
    theme: String,
    layout: String,
    preview: bool,
}

/// `EmbedOptionsController::encrypt` behind `embeds.enabled`, open to guests.
pub async fn store(
    config: Section<EmbedOptionsConfig>,
    request: Request,
) -> laravel::Result<Response> {
    if !config.enabled {
        return Ok(not_found());
    }
    let mut options = match validated(
        present_input(&request, "theme"),
        present_input(&request, "layout"),
        present_input(&request, "preview"),
    ) {
        Ok(options) => options,
        Err(errors) => return Ok(validation_failed(errors)),
    };

    // Preview mode and theme are only customizable in Koel Plus.
    if !is_plus().await? {
        options.theme = DEFAULT_THEME.to_owned();
        options.preview = false;
    }

    let serialized = String::from_utf8(options.serialize())?;
    let encrypted = laravel::crypt::encrypt_string(&serialized)?;
    let body = Map::from_iter([("encrypted".to_owned(), Value::from(encrypted))]);

    Ok(PhpJson(StatusCode::OK, Value::Object(body)).into_response())
}

impl EmbedOptions {
    /// The array `EmbedOptions::encrypt()` encrypts, as `Crypt::encrypt()` serializes it: sorted by
    /// key, without the default values.
    fn serialize(self) -> Vec<u8> {
        let mut entries = Vec::new();
        if self.layout != DEFAULT_LAYOUT {
            entries.push((php::Key::from("layout"), php::Value::from(self.layout)));
        }
        if self.preview {
            entries.push((php::Key::from("preview"), php::Value::Bool(true)));
        }
        if self.theme != DEFAULT_THEME {
            entries.push((php::Key::from("theme"), php::Value::from(self.theme)));
        }

        php::serialize(&php::Value::Array(entries))
    }
}

/// `EmbedOptionsEncryptRequest`. A failed `required` stops the field's other rules, and only them.
/// `preview` may be absent but not null.
fn validated(
    theme: Option<Value>,
    layout: Option<Value>,
    preview: Option<Value>,
) -> Result<EmbedOptions, FieldErrors> {
    let theme = theme.unwrap_or_default();
    let layout = layout.unwrap_or_default();
    let mut errors = Vec::new();

    let mut messages = Vec::new();
    if is_blank(&theme) {
        messages.push("The theme field is required.".to_owned());
    } else {
        if !theme.is_string() {
            messages.push("The theme must be a string.".to_owned());
        }
        if php_size(&theme) > THEME_MAX {
            messages.push(format!(
                "The theme may not be greater than {THEME_MAX} characters."
            ));
        }
    }
    if !messages.is_empty() {
        errors.push(("theme", messages));
    }

    let mut messages = Vec::new();
    if is_blank(&layout) {
        messages.push("The layout field is required.".to_owned());
    } else {
        if !layout.is_string() {
            messages.push("The layout must be a string.".to_owned());
        }
        if !layout.as_str().is_some_and(|name| LAYOUTS.contains(&name)) {
            messages.push("The selected layout is invalid.".to_owned());
        }
    }
    if !messages.is_empty() {
        errors.push(("layout", messages));
    }

    let preview = preview.map_or(Some(false), |value| boolean(&value));
    if preview.is_none() {
        errors.push((
            "preview",
            vec!["The preview field must be true or false.".to_owned()],
        ));
    }

    match (theme, layout, preview) {
        (Value::String(theme), Value::String(layout), Some(preview)) if errors.is_empty() => {
            Ok(EmbedOptions {
                theme,
                layout,
                preview,
            })
        }
        _ => Err(errors),
    }
}

/// What the `boolean` rule accepts, as `$request->boolean()` reads it.
fn boolean(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => match number.as_i64() {
            Some(0) => Some(false),
            Some(1) => Some(true),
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

/// What fails `required`, once `ConvertEmptyStringsToNull` ran.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(items) => items.is_empty(),
        _ => false,
    }
}

/// `$request->input($field)`, `None` when the field is absent. An array comes as an object.
/// `wrapped_input()` alone answers alike for a scalar and a list of one.
fn present_input(request: &Request, field: &str) -> Option<Value> {
    let mut input = wrapped_input(request, field);
    match input_is_array(request, field) {
        Some(true) => Some(Value::Object(input)),
        None if input.is_empty() => None,
        _ => Some(input.remove("0").unwrap_or_default()),
    }
}

/// Whether the field is an array, `None` when it is absent. The body's field wins over the query
/// string's.
fn input_is_array(request: &Request, field: &str) -> Option<bool> {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| input.get(field).map(|v| v.is_array() || v.is_object()))
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_field_is_array(&String::from_utf8_lossy(body), field)
    } else {
        None
    };

    from_body.or_else(|| last_field_is_array(request.uri().query().unwrap_or_default(), field))
}

/// Whether the last `field` of URL-encoded input is a `field[…]`, `None` when it has no `field`.
fn last_field_is_array(input: &str, field: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix(field)? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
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

/// Laravel's `ValidationException` rendered as JSON.
fn validation_failed(errors: FieldErrors) -> Response {
    let mut messages = errors.iter().flat_map(|(_, messages)| messages);
    let first = messages.next().cloned().unwrap_or_default();
    let message = match messages.count() {
        0 => first,
        1 => format!("{first} (and 1 more error)"),
        others => format!("{first} (and {others} more errors)"),
    };

    let errors = errors
        .into_iter()
        .map(|(field, messages)| (field.to_owned(), Value::from(messages)))
        .collect();
    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(errors)),
    ]);

    PhpJson(StatusCode::UNPROCESSABLE_ENTITY, Value::Object(body)).into_response()
}

/// `EnsureEmbedsEnabled`'s exception as Laravel's non-debug JSON, pretty-printed, which
/// `futago_laravel::json_api::model_not_found`'s compact body does not match byte for byte.
fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "{\n    \"message\": \"\"\n}")
        .with_header("content-type", "application/json")
}
