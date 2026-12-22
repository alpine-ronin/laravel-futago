use std::collections::HashSet;

use futago_laravel::cast::php_number_string;
use futago_laravel::form_request::wrapped_input;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, unauthenticated};
use crate::http::guards;
use crate::models::queue_state;

const NOT_PRESENT: &str = "The songs field must be present.";
const NOT_AN_ARRAY: &str = "The songs must be an array.";
const NOT_ACCESSIBLE: &str =
    "Not all songs or episodes exist in the database or are accessible by the user.";

/// `QueueStateController::update` behind `auth`. `UpdateQueueStateRequest` checks that `songs` is
/// `present`, which stops the other rules when it fails, then both `array` and
/// `AllPlayablesAreAccessibleBy`, whose errors add up.
pub async fn update(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let Some(is_array) = songs_is_array(&request) else {
        return Ok(validation_failed(&[NOT_PRESENT]));
    };
    let songs = wrapped_input(&request, "songs");
    // PHP fails to convert a nested array to a string while it looks for duplicates.
    if songs
        .values()
        .any(|song| song.is_array() || song.is_object())
    {
        return Ok(server_error());
    }

    let mut errors = Vec::new();
    if !is_array {
        errors.push(NOT_AN_ARRAY);
    }
    if !all_accessible(&songs).await? {
        errors.push(NOT_ACCESSIBLE);
    }
    if !errors.is_empty() {
        return Ok(validation_failed(&errors));
    }

    queue_state::update_song_ids(user_id, &php_array(songs)).await?;

    Ok(NoContent.into_response())
}

/// `AllPlayablesAreAccessibleBy`: every distinct id, compared as a string, is a song's.
async fn all_accessible(songs: &Map<String, Value>) -> laravel::Result<bool> {
    let ids: HashSet<String> = songs.values().map(php_string).collect();
    if ids.is_empty() {
        return Ok(true);
    }

    let distinct = ids.len();
    // PostgreSQL text can't hold a NUL, so no song has such an id.
    let storable: Vec<String> = ids.into_iter().filter(|id| !id.contains('\0')).collect();
    if storable.len() < distinct {
        return Ok(false);
    }

    let found = queue_state::count_accessible_songs(&storable).await?;
    Ok(usize::try_from(found).is_ok_and(|found| found == distinct))
}

/// `(string)` on a scalar.
fn php_string(value: &Value) -> String {
    match value {
        Value::String(string) => string.clone(),
        Value::Number(number) => php_number_string(number),
        Value::Bool(true) => "1".to_owned(),
        _ => String::new(),
    }
}

/// A PHP array as `json_encode()` sees it: a list when its keys are `0..n` in order.
fn php_array(entries: Map<String, Value>) -> Value {
    let is_list = entries
        .keys()
        .enumerate()
        .all(|(index, key)| *key == index.to_string());
    if is_list {
        Value::Array(entries.into_iter().map(|(_, value)| value).collect())
    } else {
        Value::Object(entries)
    }
}

/// Whether `songs` is an array, `None` when it is absent: `wrapped_input()` answers alike for a
/// scalar and a list of one, and for an empty list, `null` and no input. The body's `songs` wins
/// over the query string's.
fn songs_is_array(request: &Request) -> Option<bool> {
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
            .and_then(|input| input.get("songs").map(|v| v.is_array() || v.is_object()))
    } else if content_type.starts_with("application/x-www-form-urlencoded") {
        last_songs_is_array(&String::from_utf8_lossy(body))
    } else {
        None
    };

    from_body.or_else(|| last_songs_is_array(request.uri().query().unwrap_or_default()))
}

/// Whether the last `songs` of URL-encoded input is a `songs[…]`, `None` when it has no `songs`.
fn last_songs_is_array(input: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix("songs")? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// Laravel's `ValidationException` rendered as JSON for the `songs` field.
fn validation_failed(messages: &[&str]) -> Response {
    let message = match messages {
        [first, _] => format!("{first} (and 1 more error)"),
        _ => messages.concat(),
    };
    let mut errors = Map::new();
    errors.insert("songs".to_owned(), Value::from(messages));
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
