use std::path::{Component, Path};

use laravel::config::Section;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::playlist::ImagesDisk;
use super::profile::{
    ProfileConfig, avatar_field, current_user_resource, php_json_response, php_truthy_str,
    unauthenticated,
};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::user::{
    self as users, AuditContext, DeletableUser, OrganizationUser, OrphanedFiles,
};

/// `Permission::MANAGE_USERS`.
const MANAGE_USERS: &str = "manage users";

/// `UserController::index`: behind `auth`, `authorize('manage', User::class)`, then
/// `UserResource::collection()` of every user of the signed-in user's organization.
pub async fn index(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(current_user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    let Some(organization_id) = users::organization_id(current_user_id).await? else {
        return Ok(unauthenticated());
    };

    if !users::has_permission_to(current_user_id, MANAGE_USERS).await? {
        return Ok(forbidden());
    }

    let organization_users = users::all_in_organization(&organization_id).await?;
    let mut roles = users::roles_in_organization(&organization_id).await?;
    let current_role_level = users::role_level(&users::role(current_user_id).await?);

    let mut resources = Vec::with_capacity(organization_users.len());
    for user in organization_users {
        if user.id == current_user_id {
            let current_user = users::signed_in(current_user_id)
                .await?
                .ok_or_else(|| laravel::Error::msg("The signed-in user vanished."))?;
            resources.push(current_user_resource(current_user, &koel, &profile)?);
            continue;
        }

        let role = users::sole_role(roles.remove(&user.id).unwrap_or_default())?;
        let can_update_or_destroy = current_role_level >= users::role_level(&role);
        resources.push(other_user_resource(
            user,
            role,
            can_update_or_destroy,
            &koel,
            &profile,
        ));
    }

    Ok(php_json_response(StatusCode::OK, &Value::Array(resources)))
}

/// `config('koel.storage_driver')` and `config('koel.backup_on_delete')`.
#[derive(Clone, Section)]
pub struct SongFilesConfig {
    #[env("STORAGE_DRIVER", default = "local")]
    pub storage_driver: String,
    #[env("BACKUP_ON_DELETE", default = true)]
    pub backup_on_delete: bool,
}

/// `UserController::destroy` behind `auth`: `SubstituteBindings` answers a missing user before
/// `UserPolicy::destroy` runs. Koel's queue connection is `sync`, so `DeleteUserJob` runs within
/// the request.
pub async fn destroy(
    images: Section<ImagesDisk>,
    profile: Section<ProfileConfig>,
    song_files: Section<SongFilesConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(current_user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let public_id = request.route("user").unwrap_or_default();
    let Some(mut user) = users::find_deletable(public_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\User] {public_id}"),
        ));
    };
    if !can_destroy(current_user_id, &user).await? {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }

    let audit = AuditContext {
        user_id: Some(current_user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    users::request_deletion(&mut user, &audit).await?;
    let files = users::delete(&user, &audit).await?;

    remove_song_files(&files, &song_files);
    for image in &files.images {
        delete_image(image, &images, &profile);
    }

    Ok(NoContent.into_response())
}

/// `UserPolicy::destroy`.
async fn can_destroy(current_user_id: i64, user: &DeletableUser) -> laravel::Result<bool> {
    if !users::has_permission_to(current_user_id, MANAGE_USERS).await?
        || user.id == current_user_id
        || users::organization_id(current_user_id).await?.as_deref()
            != Some(user.organization_id.as_str())
    {
        return Ok(false);
    }

    let current_role = users::role(current_user_id).await?;
    let role = users::role(user.id).await?;
    Ok(users::role_level(&current_role) >= users::role_level(&role))
}

/// `DeleteSongFilesJob` and `DeleteTranscodeFilesJob`, which log a file they can't remove and go
/// on. Only the `local` storage is supported.
fn remove_song_files(files: &OrphanedFiles, config: &SongFilesConfig) {
    let is_local_driver = matches!(config.storage_driver.as_str(), "local" | "");
    for song in &files.songs {
        let path = &song.location;
        let removed = if !is_local_driver || !song.is_local() {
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

    for transcode in &files.transcodes {
        let path = &transcode.location;
        let removed = if transcode.is_local() {
            std::fs::remove_file(path)
        } else {
            Err(std::io::ErrorKind::Unsupported.into())
        };
        if let Err(error) = removed
            && error.kind() != std::io::ErrorKind::NotFound
        {
            laravel::report(laravel::Error::msg(format!(
                "Failed to remove transcode file {path}: {error}"
            )));
        }
    }
}

/// `ModelImageObserver::onModelDeleted()`: removes the image from the `images` disk. Only the
/// `local` driver is supported.
fn delete_image(file_name: &str, images: &ImagesDisk, profile: &ProfileConfig) {
    let relative_path = Path::new(file_name.trim_start_matches('/'));
    let stays_on_disk = relative_path
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    if images.driver != "local" || !php_truthy_str(file_name) || !stays_on_disk {
        return;
    }

    let path = laravel::config()
        .app
        .public_path(profile.image_storage_dir.trim_start_matches('/'))
        .join(relative_path);
    // PHP wraps this in `rescue(..., report: false)`: an image that cannot be removed never fails
    // the request.
    let _ = std::fs::remove_file(path);
}

/// Laravel's non-debug exception JSON: `JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES |
/// JSON_UNESCAPED_UNICODE`, which `futago_laravel::json_api::model_not_found`'s compact body
/// does not match byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

/// `UserResource::toArray()` for a user other than the signed-in one: the fields behind
/// `when($isCurrentUser)` are left out. `UserPolicy::update` and `destroy` both reduce to
/// `canManage` here, the permission and the organization being already checked.
fn other_user_resource(
    user: OrganizationUser,
    role: String,
    can_update_or_destroy: bool,
    koel: &KoelGlobals,
    profile: &ProfileConfig,
) -> Value {
    let mut permissions = Map::new();
    permissions.insert("edit".to_owned(), Value::Bool(can_update_or_destroy));
    permissions.insert("delete".to_owned(), Value::Bool(can_update_or_destroy));

    let avatar = avatar_field(user.avatar.as_deref(), &user.email, koel, profile);
    let is_prospect = user.invitation_token.as_deref().is_some_and(php_truthy_str);
    let is_admin = role == "admin";

    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("users")),
        ("id", Value::from(user.public_id)),
        ("name", Value::from(user.name)),
        ("email", Value::from(user.email)),
        ("avatar", avatar),
        ("is_prospect", Value::Bool(is_prospect)),
        ("sso_provider", Value::from(user.sso_provider)),
        ("sso_id", Value::from(user.sso_id)),
        ("is_admin", Value::Bool(is_admin)),
        ("role", Value::from(role)),
        ("permissions", Value::Object(permissions)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    Value::Object(fields)
}

/// Laravel's `AuthorizationException` rendered as JSON.
fn forbidden() -> Response {
    let mut body = Map::new();
    body.insert(
        "message".to_owned(),
        Value::from("This action is unauthorized."),
    );
    php_json_response(StatusCode::FORBIDDEN, &Value::Object(body))
}
