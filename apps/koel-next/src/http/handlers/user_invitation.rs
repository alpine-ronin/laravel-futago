use std::path::{Component, Path};

use futago_laravel::form_request::wrapped_input;
use futago_laravel::json_api::model_not_found;
use laravel::config::Section;
use laravel::db;
use laravel::http::{NoContent, StatusCode};
use laravel::prelude::*;
use laravel::time::ToSpan;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};

use super::playlist::ImagesDisk;
use super::profile::{
    ProfileConfig, avatar_field, php_json_response, php_truthy_str, unauthenticated,
};
use super::remote::KoelGlobals;
use super::user::SongFilesConfig;
use crate::http::guards;
use crate::models::user::{self as users, AuditContext, OrphanedFiles};

/// `Permission::MANAGE_USERS`.
const MANAGE_USERS: &str = "manage users";

/// `User::INVITATION_LIFETIME_DAYS`.
const INVITATION_LIFETIME_DAYS: i64 = 7;

/// `Relation::getMorphClass()` of `App\Models\User`, which Koel's morph map leaves out.
const USER_MORPH_TYPE: &str = "App\\Models\\User";

/// The role `HasUserAttributes::role()` falls back to.
const DEFAULT_ROLE: &str = "user";

#[derive(db::FromRow)]
struct UserProspect {
    id: i64,
    public_id: Option<String>,
    name: String,
    email: String,
    avatar: Option<String>,
    invitation_token: Option<String>,
}

/// `UserInvitationController::get`: the prospect a still valid invitation token belongs to, as
/// `UserProspectResource`. The route is public, outside `auth`.
pub async fn show(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let token = match token(&request) {
        Ok(token) => token,
        Err(message) => return Ok(validation_failed("token", message)),
    };

    let cutoff = laravel::now()
        .checked_sub(INVITATION_LIFETIME_DAYS.days())?
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string();
    let Some(user) = db::query!(
        "SELECT id, public_id, name, email, avatar, invitation_token FROM users \
         WHERE invitation_token = {token} AND invited_at >= CAST({cutoff} AS timestamp) \
         ORDER BY id LIMIT 1"
    )
    .select_one_as::<UserProspect>()
    .await?
    else {
        return Ok(model_not_found("The invitation token is invalid."));
    };

    let role = role(user.id).await?;
    let avatar = avatar_field(user.avatar.as_deref(), &user.email, &koel, &profile);
    let is_prospect = user.invitation_token.as_deref().is_some_and(php_truthy_str);

    let mut fields = Map::new();
    for (key, value) in [
        ("type", Value::from("users")),
        ("id", Value::from(user.public_id)),
        ("name", Value::from(user.name)),
        ("email", Value::from(user.email)),
        ("avatar", avatar),
        ("role", Value::from(role)),
        ("is_prospect", Value::Bool(is_prospect)),
    ] {
        fields.insert(key.to_owned(), value);
    }

    Ok(php_json_response(StatusCode::OK, &Value::Object(fields)))
}

/// `UserInvitationController::revoke` behind `auth`: `RevokeUserInvitationRequest` validates before
/// `authorize('manage', User::class)`, then `$user->delete()` runs with `UserObserver`.
pub async fn destroy(
    images: Section<ImagesDisk>,
    profile: Section<ProfileConfig>,
    song_files: Section<SongFilesConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(current_user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    let Some(organization_id) = users::organization_id(current_user_id).await? else {
        return Ok(unauthenticated());
    };

    let email = match revoked_email(&request, &organization_id).await? {
        Ok(email) => email,
        Err(message) => return Ok(validation_failed("email", message)),
    };
    if !users::has_permission_to(current_user_id, MANAGE_USERS).await? {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }
    let Some(prospect) = users::find_deletable_prospect(&email).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            "The invitation token is invalid.",
        ));
    };

    let audit = AuditContext {
        user_id: Some(current_user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let files = users::delete(&prospect, &audit).await?;
    remove_files(&files, &song_files, &images, &profile);

    Ok(NoContent.into_response())
}

/// `RevokeUserInvitationRequest`: `email` is `required`, `email`, then `unique` among the other
/// organizations' users; each failure stops the next rule.
async fn revoked_email(
    request: &Request,
    organization_id: &str,
) -> laravel::Result<Result<String, &'static str>> {
    let input = wrapped_input(request, "email");
    if input.is_empty() {
        return Ok(Err("The email field is required."));
    }

    let email = match input.get("0") {
        Some(Value::String(email))
            if input.len() == 1
                && !input_is_array(request, "email")
                && valid_email(email).await? =>
        {
            email
        }
        _ => return Ok(Err("The email must be a valid email address.")),
    };
    if users::email_taken_outside_organization(email, organization_id).await? {
        return Ok(Err("The email has already been taken."));
    }

    Ok(Ok(email.clone()))
}

async fn valid_email(email: &str) -> laravel::Result<bool> {
    let input = Map::from_iter([("email".to_owned(), Value::from(email))]);

    match Rules::new()
        .field("email", [Rule::email()])
        .validate(&input)
        .await
    {
        Ok(()) => Ok(true),
        Err(ValidationError::Invalid(_)) => Ok(false),
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

/// What `UserObserver` removes from the disks once the user is gone, as `user::destroy` does: a
/// file that cannot be removed is reported and never fails the request. Only the `local` storage
/// and `images` drivers are supported.
fn remove_files(
    files: &OrphanedFiles,
    song_files: &SongFilesConfig,
    images: &ImagesDisk,
    profile: &ProfileConfig,
) {
    let unsupported = || Err(std::io::ErrorKind::Unsupported.into());

    let is_local_driver = matches!(song_files.storage_driver.as_str(), "local" | "");
    for song in &files.songs {
        let path = &song.location;
        let removed = if !is_local_driver || !song.is_local() {
            unsupported()
        } else if song_files.backup_on_delete {
            std::fs::rename(path, format!("{path}.bak"))
        } else {
            std::fs::remove_file(path)
        };
        report_failure("song", path, removed);
    }

    for transcode in &files.transcodes {
        let path = &transcode.location;
        let removed = if transcode.is_local() {
            std::fs::remove_file(path)
        } else {
            unsupported()
        };
        if !matches!(&removed, Err(error) if error.kind() == std::io::ErrorKind::NotFound) {
            report_failure("transcode", path, removed);
        }
    }

    if images.driver != "local" {
        return;
    }
    let images_dir = laravel::config()
        .app
        .public_path(profile.image_storage_dir.trim_start_matches('/'));
    for image in files.images.iter().filter(|image| php_truthy_str(image)) {
        let relative_path = Path::new(image.trim_start_matches('/'));
        let stays_on_disk = relative_path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
        if stays_on_disk {
            // PHP wraps this in `rescue(..., report: false)`.
            let _ = std::fs::remove_file(images_dir.join(relative_path));
        }
    }
}

fn report_failure(kind: &str, path: &str, removed: std::io::Result<()>) {
    if let Err(error) = removed {
        laravel::report(laravel::Error::msg(format!(
            "Failed to remove {kind} file {path}: {error}"
        )));
    }
}

/// Laravel's non-debug exception JSON, pretty-printed: `json_api::model_not_found`'s compact body
/// does not match it byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let body = format!("{{\n    \"message\": {}\n}}", Value::from(message));
    (status, body).with_header("content-type", "application/json")
}

/// `HasUserAttributes::role()`: the user's sole Spatie role as `App\Enums\Acl\Role`, `user` when it
/// has none or an unknown one. `sole()` fails on several roles.
async fn role(user_id: i64) -> laravel::Result<String> {
    let names = db::query!(
        "SELECT roles.name FROM roles \
         JOIN model_has_roles ON model_has_roles.role_id = roles.id \
         WHERE model_has_roles.model_type = {USER_MORPH_TYPE} AND model_has_roles.model_id = {user_id}"
    )
    .select_as::<String>()
    .await?;

    match names.as_slice() {
        [name] if ["admin", "manager", DEFAULT_ROLE, "guest"].contains(&name.as_str()) => {
            Ok(name.clone())
        }
        [] | [_] => Ok(DEFAULT_ROLE.to_owned()),
        _ => Err(laravel::Error::msg(format!(
            "{} items were found.",
            names.len()
        ))),
    }
}

/// `GetUserInvitationRequest`: `token` is `required` then `string`; a failed `required` stops
/// the field's other rules.
fn token(request: &Request) -> Result<String, &'static str> {
    let input = wrapped_input(request, "token");
    if input.is_empty() {
        return Err("The token field is required.");
    }
    match input.get("0") {
        Some(Value::String(token)) if input.len() == 1 && !input_is_array(request, "token") => {
            Ok(token.clone())
        }
        _ => Err("The token must be a string."),
    }
}

/// Whether the `name` input is an array, which `Arr::wrap()` makes look like a lone string: a JSON
/// body's array, or a `name[…]` key in the query string or a form body.
fn input_is_array(request: &Request, name: &str) -> bool {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    if content_type.contains("/json") || content_type.contains("+json") {
        if let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body)
            && let Some(value) = fields.get(name)
        {
            return !value.is_string();
        }
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
        && has_array_key(body, name)
    {
        return true;
    }

    has_array_key(request.uri().query().unwrap_or_default().as_bytes(), name)
}

/// Whether a `parse_str()` input has a `name[…]` key.
fn has_array_key(input: &[u8], name: &str) -> bool {
    input.split(|byte| *byte == b'&').any(|pair| {
        let key = pair.split(|byte| *byte == b'=').next().unwrap_or_default();
        let key = percent_decode(key);
        let key = key.trim_start_matches(' ');
        key.strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('['))
            .is_some_and(|rest| rest.contains(']'))
    })
}

/// `urldecode()`: `+` is a space and `%XX` a byte.
fn percent_decode(input: &[u8]) -> String {
    let mut decoded = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let hex = input
            .get(index + 1..index + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (input[index], hex) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                index += 3;
            }
            (b'+', _) => {
                decoded.push(b' ');
                index += 1;
            }
            (byte, _) => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Laravel's `ValidationException` rendered as JSON for one field.
fn validation_failed(field: &str, message: &str) -> Response {
    let mut errors = Map::new();
    errors.insert(field.to_owned(), Value::from(vec![message]));
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}
