use std::collections::HashSet;

use futago_laravel::form_request::wrapped_input;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, unauthenticated};
use crate::http::guards;
use crate::models::playlist;
use crate::models::playlist_folder::{self, PlaylistFolder};

const REQUIRED: &str = "The playlists field is required.";
const NOT_AN_ARRAY: &str = "The playlists must be an array.";
const NOT_OWNED: &str = "Not all playlists belong to the user";

/// `PlaylistFolderPlaylistController::store` behind `auth`.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let (folder, ids) = match authorized_input(&request).await? {
        Ok(input) => input,
        Err(refusal) => return Ok(refusal),
    };

    // `attach()` inserts a repeated playlist twice: the pivot's unique key fails the transaction.
    if ids.iter().collect::<HashSet<_>>().len() < ids.len() {
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        ));
    }
    playlist_folder::add_playlists(&folder, &ids).await?;

    Ok(NoContent.into_response())
}

/// `PlaylistFolderPlaylistController::destroy` behind `auth`.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    let (folder, ids) = match authorized_input(&request).await? {
        Ok(input) => input,
        Err(refusal) => return Ok(refusal),
    };

    playlist_folder::detach_playlists(&folder.id, &ids).await?;

    Ok(NoContent.into_response())
}

/// The signed-in user's folder and the playlist ids given, or the response refusing them:
/// `SubstituteBindings` answers a missing folder, then `PlaylistFolderPlaylistRequest` validates,
/// and only then does `authorize('own')` refuse another user's folder.
async fn authorized_input(
    request: &Request,
) -> laravel::Result<Result<(PlaylistFolder, Vec<String>), Response>> {
    let Some(user_id) = guards::user_id(request).await? else {
        return Ok(Err(unauthenticated()));
    };

    let folder_id = request.route("playlist_folder").unwrap_or_default();
    let Some(folder) = playlist_folder::find(folder_id).await? else {
        return Ok(Err(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\PlaylistFolder] {folder_id}"),
        )));
    };

    let playlists = wrapped_input(request, "playlists");
    // A failed `required` stops the field's other rules.
    if playlists.is_empty() {
        return Ok(Err(validation_failed(&[REQUIRED])));
    }

    let accessible: HashSet<String> = playlist::ids_of_user(user_id).await?.into_iter().collect();
    // `array_diff()` fails to convert a nested array to a string, but it converts nothing when it
    // has several values to compare with an empty array.
    let compares_strings = playlists.len() == 1 || !accessible.is_empty();
    if compares_strings && playlists.values().any(|id| id.is_array() || id.is_object()) {
        return Ok(Err(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        )));
    }

    // Playlist ids are UUIDs, which no other scalar equals once cast to a string.
    let ids: Vec<String> = playlists
        .values()
        .filter_map(Value::as_str)
        .filter(|id| accessible.contains(*id))
        .map(str::to_owned)
        .collect();

    // The `exists` rule adds nothing: it is skipped after an error, and the user's playlists exist.
    let mut errors = Vec::new();
    if !playlists_is_array(request) {
        errors.push(NOT_AN_ARRAY);
    }
    if ids.len() < playlists.len() {
        errors.push(NOT_OWNED);
    }
    if !errors.is_empty() {
        return Ok(Err(validation_failed(&errors)));
    }

    if folder.user_id != user_id {
        return Ok(Err(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        )));
    }

    Ok(Ok((folder, ids)))
}

/// Whether `playlists` is an array, which `wrapped_input()` makes look like a lone scalar. The
/// body's `playlists` wins over the query string's.
fn playlists_is_array(request: &Request) -> bool {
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
            .and_then(|input| {
                input
                    .get("playlists")
                    .map(|v| v.is_array() || v.is_object())
            })
    } else if content_type.starts_with("application/x-www-form-urlencoded") {
        last_playlists_is_array(&String::from_utf8_lossy(body))
    } else {
        None
    };

    from_body
        .or_else(|| last_playlists_is_array(request.uri().query().unwrap_or_default()))
        .unwrap_or(false)
}

/// Whether the last `playlists` of URL-encoded input is a `playlists[…]`, `None` when it has no
/// `playlists`.
fn last_playlists_is_array(input: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix("playlists")? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// Laravel's `ValidationException` rendered as JSON for the `playlists` field.
fn validation_failed(messages: &[&str]) -> Response {
    let message = match messages {
        [first, _] => format!("{first} (and 1 more error)"),
        _ => messages.concat(),
    };
    let mut errors = Map::new();
    errors.insert("playlists".to_owned(), Value::from(messages));
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Laravel's non-debug JSON rendering of an exception, pretty-printed, unlike
/// `futago_laravel::json_api::model_not_found`'s compact body.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
