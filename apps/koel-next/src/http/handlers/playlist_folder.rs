use std::collections::HashMap;
use std::fmt::Write as _;

use futago_laravel::cast::php_size;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::json_api::json_date;
use laravel::db;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use laravel::str;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use crate::http::guards;
use crate::models::playlist_folder::{self as folders, PlaylistFolder};
use crate::models::user::AuditContext;

const NAME_MAX: usize = 191;
const NAME_REQUIRED: &str = "The name field is required.";
const NAME_NOT_A_STRING: &str = "The name must be a string.";
const NAME_TOO_LONG: &str = "The name may not be greater than 191 characters.";
/// Koel's language file has no `uuid` message, so Laravel's own applies.
const PARENT_NOT_A_UUID: &str = "The parent id field must be a valid UUID.";
const PARENT_INVALID: &str = "The selected parent id is invalid.";
const CYCLE: &str = "A playlist folder cannot be moved into itself or one of its descendants.";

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

/// `PlaylistFolderController::store` behind `auth`. The resource of a model just created answers
/// 201. `createFolder()` checks the parent's owner again, which `exists` has already done.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated().into_response());
    };

    let mut errors = Vec::new();
    let name = match validated_name(&request) {
        Ok(Some(name)) => name,
        Ok(None) => {
            errors.push(("name", vec![NAME_REQUIRED]));
            String::new()
        }
        Err(messages) => {
            errors.push(("name", messages));
            String::new()
        }
    };
    let parents = folders::parents_owned_by(user_id).await?;
    let parent_id = match validated_parent_id(&request, &parents) {
        Ok(parent_id) => parent_id.flatten(),
        Err(message) => {
            errors.push(("parent_id", vec![message]));
            None
        }
    };
    if !errors.is_empty() {
        return Ok(validation_failed(errors));
    }

    // Eloquent keeps the timestamp in the column's format, without its microseconds.
    let created_at = Timestamp::from_second(laravel::now().timestamp().as_second())?;
    let folder = PlaylistFolder {
        id: str::uuid7().to_string(),
        name,
        parent_id,
        user_id,
        created_at: Some(created_at),
    };

    // The `created` audit lists the attributes in the order Eloquent sets them.
    let mut new_values = Map::new();
    for (key, value) in [
        ("name", Value::from(folder.name.as_str())),
        ("parent_id", Value::from(folder.parent_id.as_deref())),
        ("user_id", Value::from(folder.user_id)),
        ("id", Value::from(folder.id.as_str())),
    ] {
        new_values.insert(key.to_owned(), value);
    }
    let audit = audit_context(&request, user_id);
    folders::create(&folder, &encode_json(new_values), &audit).await?;

    Ok(PhpJson(StatusCode::CREATED, into_json(folder)).into_response())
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

    let audit = audit_context(&request, user_id);
    folders::delete(&folder.id, &audited_values(&folder), &audit).await?;

    Ok(NoContent.into_response())
}

/// `PlaylistFolderController::update` behind `auth`: `SubstituteBindings` answers a missing folder,
/// then `PlaylistFolderUpdateRequest` validates, and only then does `authorize('own')` refuse
/// another user's folder.
pub async fn update(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated().into_response());
    };

    let folder_id = request.route("playlist_folder").unwrap_or_default();
    let Some(mut folder) = folders::find(folder_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\PlaylistFolder] {folder_id}"),
        ));
    };

    let mut errors = Vec::new();
    let name = match validated_name(&request) {
        Ok(name) => name,
        Err(messages) => {
            errors.push(("name", messages));
            None
        }
    };
    let parents = folders::parents_owned_by(user_id).await?;
    let parent_id = match validated_parent_id(&request, &parents) {
        Ok(parent_id) => parent_id,
        Err(message) => {
            errors.push(("parent_id", vec![message]));
            None
        }
    };
    if !errors.is_empty() {
        return Ok(validation_failed(errors));
    }

    if folder.user_id != user_id {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }
    if let Some(Some(parent_id)) = &parent_id
        && folders::moving_would_create_cycle(&folder.id, parent_id, &parents)
    {
        return Ok(validation_failed(vec![("parent_id", vec![CYCLE])]));
    }

    let mut old_values = Map::new();
    let mut new_values = Map::new();
    if let Some(name) = name
        && name != folder.name
    {
        old_values.insert("name".to_owned(), Value::from(folder.name));
        new_values.insert("name".to_owned(), Value::from(name.as_str()));
        folder.name = name;
    }
    if let Some(parent_id) = parent_id
        && parent_id != folder.parent_id
    {
        old_values.insert("parent_id".to_owned(), Value::from(folder.parent_id));
        new_values.insert("parent_id".to_owned(), Value::from(parent_id.as_deref()));
        folder.parent_id = parent_id;
    }
    if !new_values.is_empty() {
        let audit = audit_context(&request, user_id);
        folders::update(
            &folder,
            &encode_json(old_values),
            &encode_json(new_values),
            &audit,
        )
        .await?;
    }

    Ok(PhpJson(StatusCode::OK, into_json(folder)).into_response())
}

/// `name`: `sometimes`, `required`, `string`, `max:191`. `None` when it is absent; a failed
/// `required` stops the other rules, whose errors add up.
fn validated_name(request: &Request) -> Result<Option<String>, Vec<&'static str>> {
    let name = match present_input(request, "name") {
        None => return Ok(None),
        Some(Value::Null) => return Err(vec![NAME_REQUIRED]),
        Some(Value::Object(items)) if items.is_empty() => return Err(vec![NAME_REQUIRED]),
        Some(name) => name,
    };

    let mut messages = Vec::new();
    if !name.is_string() {
        messages.push(NAME_NOT_A_STRING);
    }
    if php_size(&name) > NAME_MAX {
        messages.push(NAME_TOO_LONG);
    }
    match name {
        Value::String(name) if messages.is_empty() => Ok(Some(name)),
        _ => Err(messages),
    }
}

/// `parent_id`: `sometimes`, `nullable`, `uuid`, then `exists` among the signed-in user's folders,
/// skipped after a failed `uuid`. `None` when it is absent, `Some(None)` to move to the root.
fn validated_parent_id(
    request: &Request,
    parents: &HashMap<String, Option<String>>,
) -> Result<Option<Option<String>>, &'static str> {
    match present_input(request, "parent_id") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(id)) if folders::is_uuid(&id) => {
            if parents.contains_key(&id) {
                Ok(Some(Some(id)))
            } else {
                Err(PARENT_INVALID)
            }
        }
        Some(_) => Err(PARENT_NOT_A_UUID),
    }
}

/// `$request->input($field)`, `None` when the field is absent. An array comes as an object.
/// `wrapped_input()` alone answers alike for a scalar and a list of one, and for an empty list,
/// `null` and no input.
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

/// Laravel's `ValidationException` rendered as JSON.
fn validation_failed(errors: Vec<(&str, Vec<&str>)>) -> Response {
    let first = errors
        .first()
        .and_then(|(_, messages)| messages.first())
        .copied()
        .unwrap_or_default();
    let count: usize = errors.iter().map(|(_, messages)| messages.len()).sum();
    let message = match count {
        0 | 1 => first.to_owned(),
        2 => format!("{first} (and 1 more error)"),
        _ => format!("{first} (and {} more errors)", count - 1),
    };

    let errors: Map<String, Value> = errors
        .into_iter()
        .map(|(field, messages)| (field.to_owned(), Value::from(messages)))
        .collect();
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));
    PhpJson(StatusCode::UNPROCESSABLE_ENTITY, Value::Object(body)).into_response()
}

fn audit_context(request: &Request, user_id: i64) -> AuditContext {
    AuditContext {
        user_id: Some(user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    }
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
    encode_json(fields)
}

fn encode_json(fields: Map<String, Value>) -> String {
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
