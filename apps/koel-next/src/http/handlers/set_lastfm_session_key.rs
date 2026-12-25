use futago_laravel::cast::php_number_string;
use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, current_user_resource, php_json_response, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{self, AuditContext, SignedInUser};

/// `SetLastfmSessionKeyController` behind `auth`: `SetLastfmSessionKeyRequest` only requires `key`,
/// then `LastfmService::setUserSessionKey()` stores it, whether Last.fm is configured or not. An
/// array is no validation error in PHP: it fails the request, as invalid stored preferences do.
pub async fn store(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let mut input = wrapped_input(&request, "key");
    if input.is_empty() {
        return Ok(key_required());
    }
    let session_key = match input.remove("0") {
        Some(scalar) if !key_is_array(&request) => php_string(scalar),
        _ => None,
    };
    let Some(session_key) = session_key else {
        return Ok(server_error(laravel::Error::msg(
            "LastfmService::setUserSessionKey(): Argument #2 ($sessionKey) must be of type ?string",
        )));
    };

    let Some(signed_in) = user::signed_in(user_id).await? else {
        return Ok(unauthenticated());
    };
    let stored = signed_in.preferences.clone();
    let mut preferences = match normalized_preferences(signed_in, &koel, &profile) {
        Ok(preferences) => preferences,
        Err(error) => return Ok(server_error(error)),
    };
    preferences.insert("lastfm_session_key".to_owned(), Value::from(session_key));

    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    user::save_preferences(user_id, stored.as_deref(), preferences, &audit).await?;

    Ok(NoContent.into_response())
}

/// A scalar passed to a `string` parameter without `strict_types`, `None` for anything else.
fn php_string(value: Value) -> Option<String> {
    match value {
        Value::String(string) => Some(string),
        Value::Number(number) => Some(php_number_string(&number)),
        Value::Bool(true) => Some("1".to_owned()),
        Value::Bool(false) => Some(String::new()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Whether `key` is an array, which `wrapped_input()` makes look like a lone scalar. The body's
/// `key` wins over the query string's.
fn key_is_array(request: &Request) -> bool {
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
                    .get("key")
                    .map(|key| key.is_array() || key.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_key_is_array(&String::from_utf8_lossy(body))
    } else {
        None
    };

    from_body
        .or_else(|| last_key_is_array(request.uri().query().unwrap_or_default()))
        .unwrap_or(false)
}

/// Whether the last `key` of URL-encoded input is a `key[…]`, `None` when it has none.
fn last_key_is_array(input: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix("key")? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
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

/// Laravel's `ValidationException` for a missing `key`, rendered as JSON.
fn key_required() -> Response {
    let message = "The key field is required.";
    let errors = Map::from_iter([("key".to_owned(), Value::from(vec![message]))]);
    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(errors)),
    ]);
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
