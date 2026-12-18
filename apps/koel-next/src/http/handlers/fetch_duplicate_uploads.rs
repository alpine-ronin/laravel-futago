use futago_laravel::json_api::json_date;
use laravel::db;
use laravel::http::StatusCode;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use crate::http::guards;

#[derive(db::FromRow)]
struct DuplicateUpload {
    id: String,
    song_title: Option<String>,
    artist_name: Option<String>,
    file_name: Option<String>,
    location: String,
    created_at: Option<Timestamp>,
}

/// `FetchDuplicateUploadsController::__invoke` behind `auth`:
/// `DuplicateUploadResource::collection(DuplicateUploadRepository::getAllForUser($user))`. The query
/// has no order, so rows come as the database returns them; `existingSong` is a `belongsTo`, so a
/// left join gives the same `null` title and artist for a missing song.
pub async fn index(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(
            (StatusCode::UNAUTHORIZED, "{\"error\":\"Unauthenticated.\"}")
                .with_header("content-type", "application/json"),
        );
    };

    let uploads = db::query!(
        "SELECT duplicate_uploads.id::text AS id, songs.title AS song_title, \
         songs.artist_name AS artist_name, duplicate_uploads.file_name, \
         duplicate_uploads.location, duplicate_uploads.created_at \
         FROM duplicate_uploads \
         LEFT JOIN songs ON songs.id = duplicate_uploads.existing_song_id \
         WHERE duplicate_uploads.user_id = {user_id}"
    )
    .select_as::<DuplicateUpload>()
    .await?;

    let resources: Vec<Value> = uploads.into_iter().map(into_json).collect();
    Ok((StatusCode::OK, php_json(&Value::Array(resources)))
        .with_header("content-type", "application/json"))
}

/// `DuplicateUploadResource::toArray()`.
fn into_json(upload: DuplicateUpload) -> Value {
    let filename = upload
        .file_name
        .unwrap_or_else(|| php_basename(&upload.location).to_owned());
    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("duplicate-uploads")),
        ("id", Value::from(upload.id)),
        ("song_title", Value::from(upload.song_title)),
        ("artist_name", Value::from(upload.artist_name)),
        ("filename", Value::from(filename)),
        ("created_at", json_date(upload.created_at)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    Value::Object(fields)
}

/// PHP's `basename()` on a `/`-separated path: trailing slashes are dropped first.
fn php_basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// `json_encode` with Laravel's default options, which escape `/` and every character other
/// than ASCII; outside strings, serde_json's compact output has neither.
fn php_json(value: &Value) -> String {
    let mut out = String::new();
    for character in value.to_string().chars() {
        match character {
            '/' => out.push_str("\\/"),
            _ if character.is_ascii() => out.push(character),
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out
}
