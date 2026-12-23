use futago_laravel::cast::php_size;
use futago_laravel::form_request::wrapped_input;
use laravel::config::Section;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, php_truthy_str, unauthenticated};
use crate::http::guards;
use crate::models::setting;
use crate::models::user::{self, AuditContext};

/// `Permission::MANAGE_SETTINGS`.
const MANAGE_SETTINGS: &str = "manage settings";

const API_KEY_MAX: usize = 500;
const API_KEY_NOT_A_STRING: &str = "The api key must be a string.";
const API_KEY_TOO_LONG: &str = "The api key may not be greater than 500 characters.";
const API_KEY_TOO_MANY_ITEMS: &str = "The api key may not have more than 500 items.";

#[derive(Clone, Section)]
pub struct YouTubeConfig {
    /// `config('koel.services.youtube.key')`, the install-wide key.
    #[env("YOUTUBE_API_KEY")]
    pub api_key: Option<String>,
}

/// `UpdateYouTubeSettingsController` behind `auth`: `UpdateYouTubeSettingsRequest` validates the
/// key before `abort_unless` refuses, without a message, a user who can't manage settings.
pub async fn update(
    youtube: Section<YouTubeConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let api_key = match validated_api_key(&request) {
        Ok(api_key) => api_key.filter(|api_key| php_truthy_str(api_key)),
        Err(messages) => return Ok(validation_failed(&messages)),
    };

    if !user::has_permission_to(user_id, MANAGE_SETTINGS).await? {
        return Ok((StatusCode::FORBIDDEN, "{\n    \"message\": \"\"\n}")
            .with_header("content-type", "application/json"));
    }

    let Some(organization_id) = user::organization_id(user_id).await? else {
        return Ok(unauthenticated());
    };
    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    setting::update_youtube_api_key(&organization_id, api_key.as_deref(), &audit).await?;

    let has_api_key = api_key.is_some();
    let enabled = has_api_key || youtube.api_key.as_deref().is_some_and(php_truthy_str);
    let mut body = Map::new();
    body.insert("has_api_key".to_owned(), Value::Bool(has_api_key));
    body.insert("enabled".to_owned(), Value::Bool(enabled));

    Ok(php_json_response(StatusCode::OK, &Value::Object(body)))
}

/// `api_key`: `nullable`, `string`, `max:500`, whose errors add up.
fn validated_api_key(request: &Request) -> Result<Option<String>, Vec<&'static str>> {
    let mut input = wrapped_input(request, "api_key");
    if api_key_is_array(request) {
        let mut messages = vec![API_KEY_NOT_A_STRING];
        if input.len() > API_KEY_MAX {
            messages.push(API_KEY_TOO_MANY_ITEMS);
        }
        return Err(messages);
    }

    let api_key = input.remove("0").unwrap_or_default();
    let is_too_long = php_size(&api_key) > API_KEY_MAX;
    match api_key {
        Value::Null => Ok(None),
        Value::String(_) if is_too_long => Err(vec![API_KEY_TOO_LONG]),
        Value::String(api_key) => Ok(Some(api_key)),
        _ => Err(vec![API_KEY_NOT_A_STRING]),
    }
}

/// Whether `api_key` is an array, which `wrapped_input()` makes look like a lone value or no input.
/// The body's `api_key` wins over the query string's.
fn api_key_is_array(request: &Request) -> bool {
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
                    .get("api_key")
                    .map(|api_key| api_key.is_array() || api_key.is_object())
            })
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_api_key_is_array(&String::from_utf8_lossy(body))
    } else {
        None
    };

    from_body
        .or_else(|| last_api_key_is_array(request.uri().query().unwrap_or_default()))
        .unwrap_or(false)
}

/// Whether the last `api_key` of URL-encoded input is an `api_key[…]`, `None` when it has none.
fn last_api_key_is_array(input: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix("api_key")? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// Laravel's `ValidationException` rendered as JSON for the `api_key` field.
fn validation_failed(messages: &[&str]) -> Response {
    let first = messages.first().copied().unwrap_or_default();
    let message = match messages.len() {
        0 | 1 => first.to_owned(),
        _ => format!("{first} (and 1 more error)"),
    };
    let mut errors = Map::new();
    errors.insert("api_key".to_owned(), Value::from(messages.to_vec()));
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}
