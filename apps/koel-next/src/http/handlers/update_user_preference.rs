use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, current_user_resource, php_json_response, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self, AuditContext, SignedInUser};

/// The preferences whose `isCustomizable()` is false.
const NOT_CUSTOMIZABLE: [&str; 3] = [
    "equalizer_presets",
    "lastfm_session_key",
    "listenbrainz_token",
];

const KEY_REQUIRED: &str = "The key field is required.";
const KEY_NOT_A_STRING: &str = "The key must be a string.";
const KEY_NOT_CUSTOMIZABLE: &str = "Invalid or uncustomizable user preference key.";

/// `UpdateUserPreferenceController` behind `auth`: `UpdateUserPreferencesRequest`, then
/// `UserService::savePreference()`. A value the preference refuses is no validation error in PHP: it
/// fails the request, as invalid stored preferences do.
pub async fn update(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let key = match input(&request, "key") {
        Value::Null => return Ok(invalid_key(&[KEY_REQUIRED])),
        Value::Array(items) if items.is_empty() => return Ok(invalid_key(&[KEY_REQUIRED])),
        Value::Array(_) | Value::Object(_) => {
            return Ok(server_error(laravel::Error::msg(
                "UserPreferences::customizable(): Argument #1 ($key) must be of type string",
            )));
        }
        Value::String(key) => key,
        // PHP casts any other scalar to a string, which is no preference's key.
        _ => return Ok(invalid_key(&[KEY_NOT_A_STRING, KEY_NOT_CUSTOMIZABLE])),
    };
    if NOT_CUSTOMIZABLE.contains(&key.as_str()) {
        return Ok(invalid_key(&[KEY_NOT_CUSTOMIZABLE]));
    }

    let Some(mut signed_in) = user::signed_in(user_id).await? else {
        return Ok(unauthenticated());
    };
    // `$class::make($value)`: normalizing preferences that hold only this one casts and asserts it.
    // The result has every known key, so a key it lacks is unknown.
    let only_this_one = Map::from_iter([(key.clone(), input(&request, "value"))]);
    signed_in.preferences = Some(Value::Object(only_this_one).to_string());
    let value = match normalized_preferences(signed_in, &koel, &profile) {
        Ok(mut preferences) => match preferences.remove(&key) {
            Some(value) => value,
            None => return Ok(invalid_key(&[KEY_NOT_CUSTOMIZABLE])),
        },
        Err(error) => return Ok(server_error(error)),
    };

    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let updated = user::update_preferences(user_id, &audit, |user| {
        let mut preferences = normalized_preferences(user, &koel, &profile)?;
        preferences.insert(key.clone(), value.clone());
        Ok(preferences)
    })
    .await;
    if let Err(error) = updated {
        return Ok(server_error(error));
    }

    Ok(NoContent.into_response())
}

/// `$user->preferences->toArray()`, with its secrets decrypted, as `UserResource` shows it.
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

/// `$request->input($field)`, null when it is absent. `wrapped_input()` alone answers alike for a
/// scalar and a list of one, and for null and an empty array.
fn input(request: &Request, field: &str) -> Value {
    let mut input = wrapped_input(request, field);
    if input_is_array(request, field) {
        return php_array(Value::Object(input));
    }
    php_array(input.remove("0").unwrap_or_default())
}

/// The value as PHP encodes it once decoded: an array whose keys are `0..n` in order, even an empty
/// object, is a list.
fn php_array(value: Value) -> Value {
    match value {
        Value::Array(items) => items.into_iter().map(php_array).collect(),
        Value::Object(fields) => {
            let is_list = fields
                .keys()
                .enumerate()
                .all(|(index, key)| *key == index.to_string());
            let fields = fields
                .into_iter()
                .map(|(key, value)| (key, php_array(value)));
            if is_list {
                Value::Array(fields.map(|(_, value)| value).collect())
            } else {
                Value::Object(fields.collect())
            }
        }
        scalar => scalar,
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

/// Laravel's `ValidationException` for `key`, rendered as JSON.
fn invalid_key(messages: &[&str]) -> Response {
    let message = match messages {
        [first, _] => format!("{first} (and 1 more error)"),
        _ => messages.concat(),
    };
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert(
        "errors".to_owned(),
        Value::Object(Map::from_iter([("key".to_owned(), Value::from(messages))])),
    );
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
