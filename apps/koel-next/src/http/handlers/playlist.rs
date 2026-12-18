use futago_laravel::json_api::json_date;
use laravel::config::Section;
use laravel::http::StatusCode;
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::http::handlers::playlist_folder_playlists;
use crate::models::playlist::{self as playlists, Owner, Playlist};

/// `PlaylistController::index` behind `auth`: `PlaylistResource::collection()` of
/// `PlaylistRepository::getAllAccessibleByUser($this->user)`. On the community license the
/// accessible playlists are the user's own, and none is collaborative (`isPlus()` is false).
pub async fn index(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let owned = playlists::all_owned_by(user_id).await?;
    let ids: Vec<String> = owned.iter().map(|playlist| playlist.id.clone()).collect();
    let mut owners = playlists::owners(&ids).await?;
    let mut folder_ids = playlists::folder_ids_of_user(&ids, user_id).await?;

    let mut resources = Vec::with_capacity(owned.len());
    for playlist in owned {
        let owner = owners
            .remove(&playlist.id)
            .ok_or_else(|| laravel::Error::msg("Playlist has no owner"))?;
        let folder_id = folder_ids.remove(&playlist.id);
        resources.push(playlist_resource(
            playlist, owner, folder_id, user_id, &koel, &profile,
        )?);
    }

    Ok(php_json_response(StatusCode::OK, &Value::Array(resources)))
}

/// `Route::apiResource('playlists', PlaylistController::class)` behind `auth`: `PlaylistController`
/// has no `show` method, so PHP gives the same answer as the playlist-folder playlist routes,
/// Koel's unauthenticated body for a guest and Laravel's non-debug server error otherwise,
/// without resolving the playlist.
pub async fn show(request: Request) -> laravel::Result<Response> {
    playlist_folder_playlists::show(request).await
}

/// `PlaylistResource::toArray()` outside the embed route. `PlaylistPolicy::edit` and `delete`
/// both reduce to `ownedBy($user)`.
fn playlist_resource(
    playlist: Playlist,
    owner: Owner,
    folder_id: Option<String>,
    user_id: i64,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> laravel::Result<Value> {
    let rule_groups = playlist.rule_groups();
    let is_smart = Playlist::is_smart(rule_groups.as_ref());
    let limit = playlist.smart_playlist_limit()?;
    let order = playlist.smart_order()?;
    let cover = playlist
        .cover
        .as_deref()
        .filter(|cover| !cover.is_empty() && *cover != "0")
        .map(|cover| image_storage_url(cover, koel, profile));
    let owned_by_user = owner.id == user_id;

    let mut permissions = Map::new();
    permissions.insert("edit".to_owned(), Value::Bool(owned_by_user));
    permissions.insert("delete".to_owned(), Value::Bool(owned_by_user));

    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("playlists")),
        ("id", Value::from(playlist.id)),
        ("name", Value::from(playlist.name)),
        ("description", Value::from(playlist.description)),
        ("folder_id", Value::from(folder_id)),
        ("user_id", Value::from(owner.public_id.clone())),
        ("owner_id", Value::from(owner.public_id)),
        ("is_smart", Value::Bool(is_smart)),
        ("is_collaborative", Value::Bool(false)),
        ("rules", rule_groups.unwrap_or(Value::Null)),
        ("limit", limit),
        ("order", order),
        ("cover", Value::from(cover)),
        ("created_at", json_date(playlist.created_at)),
        ("permissions", Value::Object(permissions)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    Ok(Value::Object(fields))
}

/// `image_storage_url()`: the images disk's URL when one is set, as its local adapter joins it,
/// otherwise `static_url()` of the image storage directory.
fn image_storage_url(file_name: &str, koel: &KoelGlobals, profile: &ProfileConfig) -> String {
    match profile
        .image_storage_url
        .as_deref()
        .filter(|url| php_truthy_str(url))
    {
        Some(url) => format!(
            "{}/{}",
            url.trim_end_matches('/'),
            file_name.trim_start_matches('/')
        ),
        None => static_url(
            &koel.cdn_url,
            &format!("{}/{file_name}", profile.image_storage_dir),
        ),
    }
}

/// Koel's `static_url()`: the CDN when one is set, otherwise `asset()`.
fn static_url(cdn_url: &str, name: &str) -> String {
    let cdn_url = cdn_url.trim_matches(|character| character == '/' || character == ' ');
    if cdn_url.is_empty() {
        laravel::url::to(name)
    } else {
        format!("{cdn_url}/{}", name.trim_start_matches('/').trim())
    }
}
