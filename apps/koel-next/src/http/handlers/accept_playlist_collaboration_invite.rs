use futago_laravel::form_request::wrapped_input;
use futago_laravel::json_api::json_date;
use laravel::config::Section;
use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::embed::playlist_collaborator_ids;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::playlist::{self as playlists, Owner, Playlist};
use crate::models::playlist_collaboration_token as tokens;

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

/// `AcceptPlaylistCollaborationInviteController` behind `auth`: `RestrictPlusFeatures` calls
/// `abort(404)` on the community license, then `PlaylistCollaborationService::acceptUsingToken()`
/// adds the user to the token's playlist, unless they own it or already collaborate on it.
pub async fn store(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if !is_plus().await? {
        return Ok(exception_response(StatusCode::NOT_FOUND, ""));
    }

    let Some(token) = token_input(&request) else {
        return Ok(server_error());
    };
    let Some(token) = tokens::find(&token).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            "No query results for model [App\\Models\\PlaylistCollaborationToken].",
        ));
    };
    let Some(is_expired) = token.is_expired() else {
        return Ok(server_error());
    };
    if is_expired {
        let message = Value::from("The collaboration invite has expired.");
        return Ok(php_json_response(
            StatusCode::NOT_FOUND,
            &object([("message", message)]),
        ));
    }

    let Some(playlist) = playlists::find(&token.playlist_id).await? else {
        return Ok(server_error());
    };
    let playlist_ids = std::slice::from_ref(&playlist.id);
    let Some(owner) = playlists::owners(playlist_ids).await?.remove(&playlist.id) else {
        return Ok(server_error());
    };

    // PHP loads `collaborators` before it attaches the user and never reloads them, so the first
    // collaborator to join still reads `is_collaborative: false`.
    let collaborators = playlist_collaborator_ids(&playlist.id).await?;
    if owner.id != user_id {
        if !collaborators.contains(&user_id) {
            playlists::add_collaborator(&playlist.id, user_id).await?;
        }
        playlists::make_content_public(&playlist.id, owner.id).await?;
    }

    let folder_id = playlists::folder_ids_of_user(playlist_ids, user_id)
        .await?
        .remove(&playlist.id);
    let cover = image_storage_url(playlist.cover.as_deref(), &koel, &profile);
    let resource = playlist_resource(
        &playlist,
        &owner,
        folder_id,
        cover,
        !collaborators.is_empty(),
        user_id,
    )?;
    Ok(php_json_response(StatusCode::OK, &resource))
}

/// `request('token')` as `acceptUsingToken()`'s `string` parameter takes it: a scalar is
/// converted; null and an array are a `TypeError`, hence `None`.
fn token_input(request: &Request) -> Option<String> {
    if token_is_array(request) {
        return None;
    }
    match wrapped_input(request, "token").remove("0")? {
        Value::String(token) => Some(token),
        Value::Number(token) => Some(token.to_string()),
        Value::Bool(token) => Some(if token { "1" } else { "" }.to_owned()),
        _ => None,
    }
}

/// `wrapped_input()` answers alike for a scalar and a list of one.
fn token_is_array(request: &Request) -> bool {
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();
    if let Ok(Value::Object(input)) = serde_json::from_slice(body)
        && let Some(token) = input.get("token")
    {
        return token.is_array() || token.is_object();
    }

    let query = request.uri().query().unwrap_or_default();
    [&String::from_utf8_lossy(body), query]
        .into_iter()
        .flat_map(|input| input.split('&'))
        .any(|pair| {
            ["token[", "token%5B", "token%5b"]
                .iter()
                .any(|prefix| pair.starts_with(prefix))
        })
}

/// `PlaylistResource::toArray()` outside the embed route, on a Plus license. `PlaylistPolicy::edit`
/// and `delete` both reduce to `ownedBy($user)`.
fn playlist_resource(
    playlist: &Playlist,
    owner: &Owner,
    folder_id: Option<String>,
    cover: Option<String>,
    has_collaborators: bool,
    user_id: i64,
) -> laravel::Result<Value> {
    let rule_groups = playlist.rule_groups();
    let is_smart = Playlist::is_smart(rule_groups.as_ref());
    let owned_by_user = Value::Bool(owner.id == user_id);

    Ok(object([
        ("type", Value::from("playlists")),
        ("id", Value::from(playlist.id.as_str())),
        ("name", Value::from(playlist.name.as_str())),
        ("description", Value::from(playlist.description.as_str())),
        ("folder_id", Value::from(folder_id)),
        ("user_id", Value::from(owner.public_id.as_deref())),
        ("owner_id", Value::from(owner.public_id.as_deref())),
        ("is_smart", Value::Bool(is_smart)),
        (
            "is_collaborative",
            Value::Bool(!is_smart && has_collaborators),
        ),
        ("rules", rule_groups.unwrap_or(Value::Null)),
        ("limit", playlist.smart_playlist_limit()?),
        ("order", playlist.smart_order()?),
        ("cover", Value::from(cover)),
        ("created_at", json_date(playlist.created_at)),
        (
            "permissions",
            object([("edit", owned_by_user.clone()), ("delete", owned_by_user)]),
        ),
    ]))
}

/// `image_storage_url()`: the images disk's URL when one is set, as its local adapter joins it,
/// otherwise `static_url()` of the image storage directory.
fn image_storage_url(
    file_name: Option<&str>,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> Option<String> {
    let file_name = file_name.filter(|name| php_truthy_str(name))?;
    let disk_url = profile.image_storage_url.as_deref();
    Some(match disk_url.filter(|url| php_truthy_str(url)) {
        Some(url) => format!(
            "{}/{}",
            url.trim_end_matches('/'),
            file_name.trim_start_matches('/')
        ),
        None => static_url(
            &koel.cdn_url,
            &format!("{}/{file_name}", profile.image_storage_dir),
        ),
    })
}

/// Koel's `static_url()`: the CDN when one is set, otherwise `asset()`.
fn static_url(cdn_url: &str, name: &str) -> String {
    let cdn_url = cdn_url.trim_matches(['/', ' ']);
    if cdn_url.is_empty() {
        laravel::url::to(name)
    } else {
        format!("{cdn_url}/{}", name.trim_start_matches('/').trim())
    }
}

fn object<'a>(fields: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    let fields: Map<String, Value> = fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    Value::Object(fields)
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

fn server_error() -> Response {
    exception_response(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
}

/// Laravel's non-debug exception JSON, pretty-printed, which
/// `futago_laravel::json_api::model_not_found`'s compact body does not match byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}
