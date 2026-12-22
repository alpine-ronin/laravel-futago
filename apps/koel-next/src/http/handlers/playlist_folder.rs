use std::fmt::Write as _;

use futago_laravel::json_api::json_date;
use laravel::db;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use crate::http::guards;
use crate::models::playlist_folder::{self as folders, PlaylistFolder};
use crate::models::user::AuditContext;

/// `PlaylistFolderController::index`: `PlaylistFolderResource::collection($this->user->playlistFolders)`
/// behind `auth`. The `hasMany` relation has no order, so rows come as the database returns them.
pub async fn index(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated().into_response());
    };
    let signed_in = db::query!("SELECT id::bigint FROM users WHERE id = {user_id}")
        .select_one_as::<i64>()
        .await?
        .is_some();
    if !signed_in {
        return Ok(unauthenticated().into_response());
    }

    let folders = db::query!(
        "SELECT id, name, parent_id, user_id::bigint AS user_id, created_at \
         FROM playlist_folders WHERE user_id = {user_id}"
    )
    .select_as::<PlaylistFolder>()
    .await?;

    let resources = folders.into_iter().map(into_json).collect();
    Ok(PhpJson(StatusCode::OK, Value::Array(resources)).into_response())
}

/// `Route::apiResource('playlist-folders', PlaylistFolderController::class)` behind `auth`: a
/// signed-in user reaches `show`, a method `PlaylistFolderController` lacks, so Laravel renders
/// the error as its non-debug JSON, pretty-printed, whether the folder exists or not.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated().into_response());
    };
    let signed_in = db::query!("SELECT id::bigint FROM users WHERE id = {user_id}")
        .select_one_as::<i64>()
        .await?
        .is_some();
    if !signed_in {
        return Ok(unauthenticated().into_response());
    }

    Ok((
        StatusCode::INTERNAL_SERVER_ERROR,
        "{\n    \"message\": \"Server Error\"\n}",
    )
        .with_header("content-type", "application/json"))
}

/// `PlaylistFolderController::destroy` behind `auth`: `SubstituteBindings` answers a missing
/// folder before `authorize('own')` refuses another user's.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated().into_response());
    };

    let folder_id = request.route("playlist_folder").unwrap_or_default();
    let Some(folder) = folders::find(folder_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\PlaylistFolder] {folder_id}"),
        ));
    };
    if folder.user_id != user_id {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }

    let audit = AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    folders::delete(&folder.id, &audited_values(&folder), &audit).await?;

    Ok(NoContent.into_response())
}

/// The folder's attributes as its audits store them: in column order, without the timestamps.
fn audited_values(folder: &PlaylistFolder) -> String {
    let mut fields = Map::new();
    for (key, value) in [
        ("id", Value::from(folder.id.as_str())),
        ("name", Value::from(folder.name.as_str())),
        ("user_id", Value::from(folder.user_id)),
        ("parent_id", Value::from(folder.parent_id.as_deref())),
    ] {
        fields.insert(key.to_owned(), value);
    }
    let mut json = String::new();
    write_json(&mut json, &Value::Object(fields));
    json
}

/// Laravel's non-debug exception JSON: `JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES |
/// JSON_UNESCAPED_UNICODE`, which `futago_laravel::json_api::model_not_found`'s compact body
/// does not match byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

/// Koel's `Handler` answer to a guest on an `auth` route.
fn unauthenticated() -> PhpJson {
    let mut body = Map::new();
    body.insert("error".to_owned(), Value::from("Unauthenticated."));
    PhpJson(StatusCode::UNAUTHORIZED, Value::Object(body))
}

/// `PlaylistFolderResource::toArray()`.
fn into_json(folder: PlaylistFolder) -> Value {
    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("playlist-folders")),
        ("id", Value::from(folder.id)),
        ("name", Value::from(folder.name)),
        ("parent_id", Value::from(folder.parent_id)),
        ("user_id", Value::from(folder.user_id)),
        ("created_at", json_date(folder.created_at)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    Value::Object(fields)
}

/// A Laravel `JsonResponse`: `Json` would leave `/` and other than ASCII unescaped, which
/// `json_encode` with Laravel's default options escapes.
struct PhpJson(StatusCode, Value);

impl IntoResponse for PhpJson {
    fn into_response(self) -> Response {
        let mut body = String::new();
        write_json(&mut body, &self.1);
        (self.0, body).with_header("content-type", "application/json")
    }
}

fn write_json(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            let _ = write!(out, "{number}");
        }
        Value::String(string) => write_json_string(out, string),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(out, item);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(out, key);
                out.push(':');
                write_json(out, item);
            }
            out.push('}');
        }
    }
}

fn write_json_string(out: &mut String, string: &str) {
    out.push('"');
    for character in string.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='\u{7f}' => out.push(character),
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}
