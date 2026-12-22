use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{php_json_response, unauthenticated};
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::playlist::{self as playlists, Playlist};
use crate::models::playlist_collaboration_token;

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

/// `CreatePlaylistCollaborationTokenController` behind `auth`: `SubstituteBindings` answers a
/// missing playlist, then `RestrictPlusFeatures` calls `abort(404)` on the community license, then
/// `PlaylistPolicy::inviteCollaborators` refuses another user's playlist or a smart one. The
/// resource of a model just created answers 201.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let playlist_id = request.route("playlist").unwrap_or_default();
    let Some(playlist) = playlists::find(playlist_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\Playlist] {playlist_id}"),
        ));
    };
    if !is_plus().await? {
        return Ok(exception_response(StatusCode::NOT_FOUND, ""));
    }

    let owners = playlists::owners(std::slice::from_ref(&playlist.id)).await?;
    let Some(owner) = owners.get(&playlist.id) else {
        return Ok(exception_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server Error",
        ));
    };
    if owner.id != user_id || Playlist::is_smart(playlist.rule_groups().as_ref()) {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }

    let token = playlist_collaboration_token::create(&playlist.id).await?;

    let mut fields = Map::new();
    fields.insert(
        "type".to_owned(),
        Value::from("playlist_collaboration_tokens"),
    );
    fields.insert("token".to_owned(), Value::from(token));
    Ok(php_json_response(
        StatusCode::CREATED,
        &Value::Object(fields),
    ))
}

/// `LicenseService::isPlus()`, as `activate_license` checks it: whether the latest license is
/// valid, asking the license API when its status is not cached.
async fn is_plus() -> laravel::Result<bool> {
    let Some(license) = license::latest().await? else {
        return Ok(false);
    };
    if let Some(is_valid) = license::cached_status(license.id).await? {
        return Ok(is_valid);
    }

    let Ok(serialized_key) = license.decrypt_key() else {
        license::cache_status(license.id, false, STATUS_CACHE_TTL).await?;
        return Ok(false);
    };
    let (key, instance_id) = match license.credentials(&serialized_key) {
        Ok(credentials) => credentials,
        Err(error) => {
            laravel::report(error);
            return Ok(false);
        }
    };

    let validation = client::post(VALIDATE_LICENSE_URL)
        .header("accept", "application/json")
        .form([
            ("license_key", key.as_str()),
            ("instance_id", instance_id.as_str()),
        ])
        .ensure_successful()
        .await;
    let response = match validation {
        Ok(response) => response,
        Err(client::Error::Status(response)) if matches!(response.status().as_u16(), 400 | 404) => {
            license::cache_status(license.id, false, STATUS_CACHE_TTL).await?;
            return Ok(false);
        }
        Err(error) => {
            laravel::report(error);
            license::cache_status(license.id, false, UNKNOWN_STATUS_CACHE_TTL).await?;
            return Ok(false);
        }
    };

    match store_validated(&response).await {
        Ok(license_id) => {
            license::cache_status(license_id, true, STATUS_CACHE_TTL).await?;
            Ok(true)
        }
        Err(error) => {
            laravel::report(error);
            Ok(false)
        }
    }
}

async fn store_validated(response: &client::Response) -> laravel::Result<i64> {
    license::update_or_create(&response.json()?).await
}

/// Laravel's non-debug exception JSON, pretty-printed, which
/// `futago_laravel::json_api::model_not_found`'s compact body does not match byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
