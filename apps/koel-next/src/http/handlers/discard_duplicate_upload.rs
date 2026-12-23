use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::Value;

use super::profile::unauthenticated;
use super::remote::KoelGlobals;
use super::user::SongFilesConfig;
use crate::http::guards;
use crate::models::duplicate_upload::{self as uploads, DuplicateUpload};
use crate::models::user;

/// `DiscardDuplicateUploadController` behind `auth`: `SubstituteBindings` answers a missing upload,
/// then `#[DisabledInDemo]` refuses everyone but admins, and only then does `authorize('own')`
/// refuse another user's upload. Koel's queue connection is `sync`, so `DeleteSongFilesJob` runs
/// within the request, before the row is deleted.
pub async fn destroy(
    koel: Section<KoelGlobals>,
    song_files: Section<SongFilesConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let upload_id = request.route("duplicateUpload").unwrap_or_default();
    let Some(upload) = uploads::find(upload_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\DuplicateUpload] {upload_id}"),
        ));
    };
    if koel.demo && user::role(user_id).await? != "admin" {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is disabled in demo mode.",
        ));
    }
    if upload.user_id != user_id {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }
    if !upload.has_known_storage() {
        laravel::report(laravel::Error::msg(format!(
            "\"{}\" is not a valid backing value for enum App\\Enums\\SongStorageType",
            upload.storage
        )));
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        ));
    }

    remove_file(&upload, &song_files);
    uploads::delete(&upload.id).await?;

    Ok(NoContent.into_response())
}

/// `DeleteSongFilesJob`, which logs a file it can't remove and goes on. Only the `local` storage is
/// supported, as in `user::destroy`.
fn remove_file(upload: &DuplicateUpload, config: &SongFilesConfig) {
    // `SongStorageServiceProvider` falls back to `LocalStorage` for any other driver.
    let is_local_driver = !matches!(
        config.storage_driver.as_str(),
        "s3" | "dropbox" | "sftp" | "webdav"
    );
    let path = &upload.location;
    let removed = if !is_local_driver || !upload.is_local() {
        Err(std::io::ErrorKind::Unsupported.into())
    } else if config.backup_on_delete {
        std::fs::rename(path, format!("{path}.bak"))
    } else {
        std::fs::remove_file(path)
    };
    if let Err(error) = removed {
        laravel::report(laravel::Error::msg(format!(
            "Failed to remove song file {path}: {error}"
        )));
    }
}

/// Laravel's non-debug exception JSON, pretty-printed: `json_api::model_not_found`'s compact body
/// does not match it byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
