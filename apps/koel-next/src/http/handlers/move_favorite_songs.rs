use futago_laravel::cast::php_number_string;
use futago_laravel::form_request::wrapped_input;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, unauthenticated};
use crate::http::guards;
use crate::models::favorite::{self, Placement};

/// `MoveFavoriteSongsController` behind `auth`.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let songs = wrapped_input(&request, "songs");
    let target = wrapped_input(&request, "target");
    // PHP fails to convert a nested array to a string: of `songs` while it builds the `not_in` rule,
    // of `target` while its `exists` rule runs.
    if songs.values().chain(target.values()).any(is_nested) {
        return Ok(server_error());
    }

    let song_ids: Vec<String> = songs.values().map(php_string).collect();
    let target_ids: Vec<String> = target.values().map(php_string).collect();
    let ids: Vec<&str> = song_ids
        .iter()
        .chain(&target_ids)
        .map(String::as_str)
        .collect();
    let favorites = favorite::favorite_playables(user_id, &ids).await?;

    // Laravel expands `songs.*` after the other fields, so its errors come last.
    let mut errors: Vec<(String, String)> = Vec::new();
    let songs_is_array = input_is_array(&request, "songs");
    if songs.is_empty() {
        errors.push(required("songs"));
    } else if !songs_is_array {
        errors.push(("songs".to_owned(), "The songs must be an array.".to_owned()));
    }

    // `exists` and `not_in` share their message, which the message bag keeps once.
    if target.is_empty() {
        errors.push(required("target"));
    } else if target_ids
        .iter()
        .any(|id| !favorites.contains(id) || song_ids.contains(id))
    {
        errors.push(invalid("target"));
    }

    let placement_input = wrapped_input(&request, "placement");
    let placement = if input_is_array(&request, "placement") {
        None
    } else {
        match placement_input.get("0").and_then(Value::as_str) {
            Some("before") => Some(Placement::Before),
            Some("after") => Some(Placement::After),
            _ => None,
        }
    };
    if placement_input.is_empty() {
        errors.push(required("placement"));
    } else if placement.is_none() {
        errors.push(invalid("placement"));
    }

    if songs_is_array {
        errors.extend(
            songs
                .keys()
                .zip(&song_ids)
                .filter(|(_, id)| !favorites.contains(*id))
                .map(|(key, _)| invalid(&format!("songs.{key}"))),
        );
    }

    let (Some(placement), true) = (placement, errors.is_empty()) else {
        return Ok(validation_failed(errors));
    };
    // The rules let an array of favorites through, which `moveFavorites()` refuses as its target.
    let [target_id] = target_ids.as_slice() else {
        return Ok(server_error());
    };
    if input_is_array(&request, "target") {
        return Ok(server_error());
    }

    favorite::move_favorites(user_id, &song_ids, target_id, placement).await?;

    Ok(NoContent.into_response())
}

fn is_nested(value: &Value) -> bool {
    value.is_array() || value.is_object()
}

/// A scalar as the `exists` rule compares it with a text column; `null` equals no id.
fn php_string(value: &Value) -> String {
    match value {
        Value::String(string) => string.clone(),
        Value::Number(number) => php_number_string(number),
        Value::Bool(flag) => i32::from(*flag).to_string(),
        _ => String::new(),
    }
}

/// Whether the field is an array, which `wrapped_input()` makes look like a lone scalar. The body's
/// field wins over the query string's.
fn input_is_array(request: &Request, field: &str) -> bool {
    let content_type = request
        .header("content-type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| input.get(field).map(is_nested))
    } else if content_type.starts_with("application/x-www-form-urlencoded") {
        last_field_is_array(&String::from_utf8_lossy(body), field)
    } else {
        None
    };

    from_body
        .or_else(|| last_field_is_array(request.uri().query().unwrap_or_default(), field))
        .unwrap_or(false)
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

fn required(field: &str) -> (String, String) {
    (field.to_owned(), format!("The {field} field is required."))
}

fn invalid(field: &str) -> (String, String) {
    (
        field.to_owned(),
        format!("The selected {field} is invalid."),
    )
}

/// Laravel's `ValidationException` rendered as JSON, for one message per field.
fn validation_failed(errors: Vec<(String, String)>) -> Response {
    let first = errors
        .first()
        .map(|(_, message)| message.as_str())
        .unwrap_or_default();
    let message = match errors.len() {
        0 | 1 => first.to_owned(),
        2 => format!("{first} (and 1 more error)"),
        count => format!("{first} (and {} more errors)", count - 1),
    };
    let errors: Map<String, Value> = errors
        .into_iter()
        .map(|(field, message)| (field, Value::from(vec![message])))
        .collect();
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Laravel's non-debug JSON rendering of an unexpected exception, pretty-printed.
fn server_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "{\n    \"message\": \"Server Error\"\n}",
    )
        .with_header("content-type", "application/json")
}
