use futago_laravel::cast::{php_number_string, php_size, php_string_to_int};
use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, current_user_resource, php_json_response, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self, AuditContext, SignedInUser};

/// How many gains `StoreEqualizerPresetRequest` wants.
const GAINS: usize = 10;

/// The errors of each invalid field, in the order Laravel validates them.
type FieldErrors = Vec<(String, Vec<String>)>;

/// `EqualizerPresetController::store` behind `auth`: `StoreEqualizerPresetRequest`, then
/// `EqualizerPresetService::addPresetForUser()`.
pub async fn store(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let draft = match validated_preset(
        input(&request, "name"),
        input(&request, "preamp"),
        input(&request, "gains"),
    ) {
        Ok(draft) => draft,
        Err(errors) => return Ok(validation_failed(errors)),
    };
    // `(string) Str::ulid()` is uppercase; laravel-rust's `Ulid` displays in lowercase.
    let saved = draft.into_json(laravel::str::ulid().to_string().to_uppercase());

    let audit = audit_context(user_id, &request);
    let updated = user::update_preferences(user_id, &audit, |user| {
        with_preset(user, &saved, &koel, &profile)
    })
    .await;
    if let Err(error) = updated {
        return Ok(server_error(error));
    }

    Ok(php_json_response(StatusCode::OK, &saved))
}

/// `EqualizerPresetController::destroy` behind `auth`: an unknown id is no error, and the
/// normalized preferences are saved either way.
pub async fn destroy(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let preset_id = request.route("id").unwrap_or_default();
    let audit = audit_context(user_id, &request);
    let updated = user::update_preferences(user_id, &audit, |user| {
        without_preset(user, preset_id, &koel, &profile)
    })
    .await;
    if let Err(error) = updated {
        return Ok(server_error(error));
    }

    Ok(NoContent.into_response())
}

fn audit_context(user_id: i64, request: &Request) -> AuditContext {
    AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    }
}

/// The normalized preferences with the preset added, their presets sorted by `strcasecmp()` of
/// their names.
fn with_preset(
    user: SignedInUser,
    preset: &Value,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Map<String, Value>> {
    let mut preferences = normalized_preferences(user, koel, profile)?;
    if let Some(Value::Array(presets)) = preferences.get_mut("equalizer_presets") {
        presets.push(preset.clone());
        presets.sort_by_cached_key(|preset| {
            preset["name"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
        });
    }
    Ok(preferences)
}

/// The normalized preferences without the preset of that id.
fn without_preset(
    user: SignedInUser,
    preset_id: &str,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Map<String, Value>> {
    let mut preferences = normalized_preferences(user, koel, profile)?;
    if let Some(Value::Array(presets)) = preferences.get_mut("equalizer_presets") {
        presets.retain(|preset| preset["id"] != preset_id);
    }
    Ok(preferences)
}

/// `$user->preferences->toArray()`, with its secrets decrypted.
fn normalized_preferences(
    mut user: SignedInUser,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Map<String, Value>> {
    // PHP never decrypts the Subsonic API key here, so an unreadable one must not fail the request.
    user.subsonic_api_key = None;

    match current_user_resource(user, koel, profile)?["preferences"].take() {
        Value::Object(preferences) => Ok(preferences),
        _ => Err(laravel::Error::msg("UserResource has no preferences")),
    }
}

/// A validated `EqualizerPreset` without its id.
#[derive(Debug)]
struct PresetDraft {
    name: String,
    preamp: f64,
    gains: Vec<f64>,
}

impl PresetDraft {
    /// `$preset->withId($id)->toArray()`.
    fn into_json(self, id: String) -> Value {
        Value::Object(Map::from_iter(
            [
                ("id", Value::from(id)),
                ("name", Value::from(self.name)),
                ("preamp", Value::from(self.preamp)),
                ("gains", Value::from(self.gains)),
            ]
            .map(|(key, value)| (key.to_owned(), value)),
        ))
    }
}

/// `StoreEqualizerPresetRequest::rules()`.
fn validated_preset(name: Value, preamp: Value, gains: Value) -> Result<PresetDraft, FieldErrors> {
    let mut errors = FieldErrors::new();
    let mut check = |field: &str, messages: Vec<String>| {
        if !messages.is_empty() {
            errors.push((field.to_owned(), messages));
        }
    };

    check("name", name_errors(&name));
    let preamp = decibels("preamp", &preamp).unwrap_or_else(|messages| {
        check("preamp", messages);
        0.0
    });
    check("gains", gains_errors(&gains));

    let gains = match gains {
        Value::Object(gains) => gains,
        _ => Map::new(),
    };
    // Laravel expands `gains.*` to the scalars and empty arrays first, then to the nested arrays.
    let (nested, flat): (Vec<_>, Vec<_>) =
        gains.iter().partition(|(_, gain)| is_filled_array(gain));
    for (key, gain) in flat.into_iter().chain(nested) {
        let field = format!("gains.{key}");
        if let Err(messages) = decibels(&field, gain) {
            check(&field, messages);
        }
    }

    match name {
        Value::String(name) if errors.is_empty() => Ok(PresetDraft {
            name,
            preamp,
            gains: gains.values().filter_map(php_float).collect(),
        }),
        _ => Err(errors),
    }
}

/// `required`, `string`.
fn name_errors(name: &Value) -> Vec<String> {
    if is_blank(name) {
        vec!["The name field is required.".to_owned()]
    } else if !name.is_string() {
        vec!["The name must be a string.".to_owned()]
    } else {
        Vec::new()
    }
}

/// `required`, `array`, `size:10`, which counts the characters of a scalar.
fn gains_errors(gains: &Value) -> Vec<String> {
    if is_blank(gains) {
        return vec!["The gains field is required.".to_owned()];
    }

    let mut messages = Vec::new();
    if !gains.is_object() {
        messages.push("The gains must be an array.".to_owned());
    }
    if php_size(gains) != GAINS {
        messages.push(format!("The gains must contain {GAINS} items."));
    }
    messages
}

/// `required`, `numeric`, `between:-20,20`, then `(float) $value`. `between` compares the size of a
/// value that is not numeric.
fn decibels(field: &str, value: &Value) -> Result<f64, Vec<String>> {
    if is_blank(value) {
        return Err(vec![format!("The {field} field is required.")]);
    }

    let number = php_float(value);
    let size = match (number, value) {
        (Some(_), Value::Number(number)) => numeric_size(&php_number_string(number)),
        (Some(_), Value::String(string)) => numeric_size(string),
        _ => Some(php_size(value) as f64),
    };

    let mut messages = Vec::new();
    if number.is_none() {
        messages.push(format!("The {field} must be a number."));
    }
    if !size.is_some_and(|size| (-20.0..=20.0).contains(&size)) {
        messages.push(format!("The {field} must be between -20 and 20."));
    }

    match number {
        Some(number) if messages.is_empty() => Ok(number),
        _ => Err(messages),
    }
}

/// `(float) $value` for a trimmed value that `is_numeric()`.
fn php_float(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(string) => numeric(string),
        _ => None,
    }
}

fn numeric(string: &str) -> Option<f64> {
    // Rust also parses `inf` and `nan`.
    let has_number_characters = string
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E'));
    string.parse().ok().filter(|_| has_number_characters)
}

/// `getSize()` of a numeric string, `None` when its exponent is out of the range Laravel compares.
fn numeric_size(string: &str) -> Option<f64> {
    let within_range = string
        .split_once(['e', 'E'])
        .is_none_or(|(_, exponent)| (-1000..=1000).contains(&php_string_to_int(exponent)));
    numeric(string).filter(|_| within_range)
}

/// Whether `required` refuses the value.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(string) => string
            .trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
            .is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(items) => items.is_empty(),
        _ => false,
    }
}

fn is_filled_array(value: &Value) -> bool {
    (value.is_array() || value.is_object()) && !is_blank(value)
}

/// `$request->input($field)`, null when it is absent. An array comes as an object.
/// `wrapped_input()` alone answers alike for a scalar and a list of one.
fn input(request: &Request, field: &str) -> Value {
    let mut input = wrapped_input(request, field);
    if input_is_array(request, field) {
        Value::Object(input)
    } else {
        input.remove("0").unwrap_or_default()
    }
}

/// Whether the input is an array. The body's value wins over the query string's.
fn input_is_array(request: &Request, field: &str) -> bool {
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
                    .get(field)
                    .map(|value| value.is_array() || value.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_value_is_array(&String::from_utf8_lossy(body), field)
    } else {
        None
    };

    from_body
        .or_else(|| last_value_is_array(request.uri().query().unwrap_or_default(), field))
        .unwrap_or(false)
}

/// Whether the last `field` of URL-encoded input is a `field[…]`, `None` when it has none.
fn last_value_is_array(input: &str, field: &str) -> Option<bool> {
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
        .map(|(field, messages)| (field, Value::from(messages)))
        .collect();
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Reports the error and answers Laravel's non-debug exception JSON, pretty-printed.
fn server_error(error: laravel::Error) -> Response {
    laravel::report(error);
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "{\n    \"message\": \"Server Error\"\n}",
    )
        .with_header("content-type", "application/json")
}
