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

/// `DiscardAllDuplicateUploadsController` behind `auth`, then `#[DisabledInDemo]`, which lets admins
/// through. Koel's queue connection is `sync`, so `DeleteSongFilesJob` runs within the request,
/// before the rows are deleted.
pub async fn destroy(
    koel: Section<KoelGlobals>,
    song_files: Section<SongFilesConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if koel.demo && user::role(user_id).await? != "admin" {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is disabled in demo mode.",
        ));
    }

    let uploads = uploads::all_for_user(user_id).await?;
    // PHP reads every upload's `storage` before it dispatches the job: one bad value keeps them all.
    if let Some(upload) = uploads.iter().find(|upload| !upload.has_known_storage()) {
        laravel::report(laravel::Error::msg(format!(
            "\"{}\" is not a valid backing value for enum App\\Enums\\SongStorageType",
            upload.storage
        )));
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        ));
    }

    for upload in &uploads {
        remove_file(upload, &song_files);
    }
    uploads::delete_all(&uploads).await?;

    Ok(NoContent.into_response())
}

/// `DeleteSongFilesJob`, which logs a file it can't remove and goes on. Only the `local` storage is
/// supported, as in `discard_duplicate_upload::destroy`.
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

/// Laravel's non-debug exception JSON, which is pretty-printed.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
