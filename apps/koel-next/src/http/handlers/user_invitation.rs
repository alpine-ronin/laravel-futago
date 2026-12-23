use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Component, Path};
use std::time::Duration;

use futago_laravel::cast::{php_number_string, php_size};
use futago_laravel::form_request::{regex_matches, wrapped_input};
use futago_laravel::json_api::model_not_found;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session::{self, LegacyConfig};
use futago_laravel::php;
use laravel::config::Section;
use laravel::db;
use laravel::hash::MAX_PASSWORD_BYTES;
use laravel::http::{NoContent, StatusCode, client};
use laravel::mail::{self, Mailable, Message};
use laravel::prelude::*;
use laravel::time::ToSpan;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};

use super::playlist::ImagesDisk;
use super::profile::{
    ProfileConfig, avatar_field, php_json_response, php_truthy_str, unauthenticated,
};
use super::remote::{APP_NAME, KoelGlobals};
use super::user::SongFilesConfig;
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::organization;
use crate::models::user::{
    self as users, AuditContext, Invitation, InvitedUser, OrphanedFiles, Prospect,
};

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

/// `App\Enums\Acl\Role`.
const ROLES: [&str; 4] = ["admin", "manager", "user", "guest"];

/// `Permission::MANAGE_USERS`.
const MANAGE_USERS: &str = "manage users";

/// `User::INVITATION_LIFETIME_DAYS`.
const INVITATION_LIFETIME_DAYS: i64 = 7;

/// `Relation::getMorphClass()` of `App\Models\User`, which Koel's morph map leaves out.
const USER_MORPH_TYPE: &str = "App\\Models\\User";

/// The role `HasUserAttributes::role()` falls back to.
const DEFAULT_ROLE: &str = "user";

/// `NotPwnedVerifier`'s API.
const PWNED_PASSWORDS_API: &str = "https://api.pwnedpasswords.com/range";

/// `Cache::forever()`, which laravel-rust's cache lacks: ten years.
const FOREVER: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// The password in the query string, which `$request->input()` falls back to.
#[laravel::query]
struct PasswordQuery {
    password: Option<Value>,
}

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

    let cutoff = invitation_cutoff()?;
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

/// `now()->subDays(User::INVITATION_LIFETIME_DAYS)`: older invitations have expired.
fn invitation_cutoff() -> laravel::Result<String> {
    Ok(laravel::now()
        .checked_sub(INVITATION_LIFETIME_DAYS.days())?
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string())
}

/// The `UserInvite` mail.
#[derive(Debug, Clone)]
pub struct UserInvite {
    pub invitor: String,
    pub branding: String,
    pub url: String,
}

impl Mailable for UserInvite {
    fn build(&self) -> laravel::Result<Message> {
        let accept = "Click the button below to accept the invitation. The invitation expires in \
                      a week.";
        let (invitor, branding, url) = (
            escape(&self.invitor),
            escape(&self.branding),
            escape(&self.url),
        );

        Ok(Message::new()
            .subject(format!("Invitation to join {}", self.branding))
            .html(format!(
                "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"></head>\n<body>\n\
                 <p>Hey hey,</p>\n<p>{invitor} has invited you to join them on {branding}.\n\
                 {accept}</p>\n<p><a href=\"{url}\">Accept Invitation</a></p>\n<p>Enjoy!</p>\n\
                 </body>\n</html>\n"
            ))
            .text(format!(
                "Hey hey,\n\n{} has invited you to join them on {}.\n{accept}\n\n\
                 Accept Invitation: {}\n\nEnjoy!\n",
                self.invitor, self.branding, self.url
            )))
    }
}

/// `UserInvitationController::invite` behind `auth`: `InviteUserRequest` validates before
/// `authorize('manage', $invitor)`, then every email is invited, or none.
pub async fn store(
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

    // `Role::from()` throws in the rules that follow `Rule::enum()`, which doesn't stop them.
    let role_input = wrapped_input(&request, "role");
    let role = match role_input.get("0").and_then(Value::as_str) {
        Some(role) if ROLES.contains(&role) && !input_is_array(&request, "role") => Some(role),
        _ if role_input.is_empty() => None,
        _ => return Ok(server_error()),
    };
    let is_plus = role.is_some() && is_plus().await?;

    let has_emails = input_is_array(&request, "emails");
    let emails_input = if has_emails {
        wrapped_input(&request, "emails")
    } else {
        Map::new()
    };
    let mut errors = role_errors(role, is_plus, current_user_id).await?;
    errors.extend(emails_errors(&emails_input).await?);
    let (Some(role), true) = (role, errors.is_empty()) else {
        return Ok(validation_errors(errors));
    };

    if !users::has_permission_to(current_user_id, MANAGE_USERS).await? {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }
    // Only `emails.*` has rules: PHP passes a missing or scalar `emails` on to `invite(array)`.
    if !has_emails {
        return Ok(server_error());
    }

    let emails: Vec<String> = emails_input
        .values()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let invitation = Invitation {
        invited_by_id: current_user_id,
        organization_id: &organization_id,
        role,
    };
    let audit = AuditContext {
        user_id: Some(current_user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let prospects = match invite(&emails, &invitation, is_plus, koel.clean_urls, &audit).await {
        Ok(prospects) => prospects,
        Err(error) => {
            laravel::report(error);
            return Ok(server_error());
        }
    };

    let resources = prospects.into_iter().map(|prospect| {
        let avatar = avatar_field(None, &prospect.email, &koel, &profile);
        Value::Object(Map::from_iter(
            [
                ("type", Value::from("users")),
                ("id", Value::from(prospect.public_id)),
                ("name", Value::from("")),
                ("email", Value::from(prospect.email)),
                ("avatar", avatar),
                ("role", Value::from(role)),
                ("is_prospect", Value::Bool(true)),
            ]
            .map(|(key, value)| (key.to_owned(), value)),
        ))
    });
    // The collection keeps the keys of `emails` unless they are all numeric.
    let body = if emails_input.keys().all(|key| is_numeric(key)) {
        Value::Array(resources.collect())
    } else {
        Value::Object(emails_input.keys().cloned().zip(resources).collect())
    };

    Ok(php_json_response(StatusCode::OK, &body))
}

/// `UserInvitationService::invite()`. Koel's queue connection is `sync`, so the mails are sent
/// within the transaction and one that fails cancels every invitation.
async fn invite(
    emails: &[String],
    invitation: &Invitation<'_>,
    is_plus: bool,
    clean_urls: bool,
    audit: &AuditContext,
) -> laravel::Result<Vec<Prospect>> {
    let invitor = users::name(invitation.invited_by_id)
        .await?
        .unwrap_or_default();
    let branding = if is_plus {
        organization::branding_name(invitation.organization_id).await?
    } else {
        None
    };
    let branding = branding.unwrap_or_else(|| APP_NAME.to_owned());

    db::transaction(async |_| {
        let prospects = users::create_prospects(emails, invitation, audit).await?;
        for prospect in &prospects {
            let mail = UserInvite {
                invitor: invitor.clone(),
                branding: branding.clone(),
                url: invitation_url(&prospect.invitation_token, clean_urls),
            };
            mail::to(&prospect.email).send(mail).await?;
        }
        Ok(prospects)
    })
    .await
}

/// `client_url("invitation/accept/$token")`, on `APP_URL` whatever the request's host.
fn invitation_url(token: &str, clean_urls: bool) -> String {
    let fragment = if clean_urls { "" } else { "#/" };
    let config = laravel::config();
    let app_url = config.app.url.trim_end_matches('/');

    format!("{app_url}/{fragment}invitation/accept/{token}")
}

/// `ValidatesRole::roleRule()` for a missing or known role: `AvailableRole` and
/// `UserCanManageRole` add up.
async fn role_errors(
    role: Option<&str>,
    is_plus: bool,
    current_user_id: i64,
) -> laravel::Result<Vec<(String, Vec<String>)>> {
    let mut messages = Vec::new();
    match role {
        None => messages.push("The role field is required.".to_owned()),
        Some(role) => {
            if !is_plus && !["admin", DEFAULT_ROLE].contains(&role) {
                messages.push(format!("Invalid role {role}."));
            }
            let current_role = users::role(current_user_id).await?;
            if users::role_level(&current_role) < users::role_level(role) {
                messages.push(format!(
                    "The role {role} is not manageable by the current user's role {current_role}."
                ));
            }
        }
    }

    Ok(if messages.is_empty() {
        Vec::new()
    } else {
        vec![("role".to_owned(), messages)]
    })
}

/// `emails.*`: `required`, `email`, then `unique`, each failure stopping the next rule. Laravel
/// expands the wildcard after the other fields, so these errors follow `role`'s.
async fn emails_errors(emails: &Map<String, Value>) -> laravel::Result<Vec<(String, Vec<String>)>> {
    let mut valid_emails = Vec::new();
    for email in emails.values().filter_map(Value::as_str) {
        if valid_email(email).await? {
            valid_emails.push(email);
        }
    }
    let taken_emails = users::taken_emails(&valid_emails).await?;

    let mut errors = Vec::new();
    for (key, input) in emails {
        let field = format!("emails.{key}");
        let is_blank = match input {
            Value::Null => true,
            Value::Array(items) => items.is_empty(),
            Value::Object(items) => items.is_empty(),
            _ => false,
        };
        let message = match input.as_str() {
            _ if is_blank => format!("The {field} field is required."),
            Some(email) if valid_emails.contains(&email) => {
                if !taken_emails.iter().any(|taken| taken == email) {
                    continue;
                }
                format!("The email {email} is already registered.")
            }
            _ => format!("The {field} must be a valid email address."),
        };
        errors.push((field, vec![message]));
    }
    Ok(errors)
}

/// PHP's `is_numeric()` on an array key.
fn is_numeric(key: &str) -> bool {
    key.trim().parse::<f64>().is_ok_and(f64::is_finite)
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

/// `AcceptUserInvitationRequest`'s fields as `accept(string $token, string $name, ?string
/// $password)` takes them: `None` for an array, a `TypeError`.
struct Acceptance {
    token: Option<String>,
    name: Option<String>,
    password: String,
}

/// `UserInvitationController::accept`, a public route: the prospect gets its name and password,
/// then is logged in with the API and audio tokens.
pub async fn update(request: Request) -> laravel::Result<Response> {
    // PHP's `throttle` middleware resolves the user, so a bearer token whose id part is not an
    // integer fails the request.
    let signed_in_id = guards::user_id(&request).await?;

    let acceptance = match acceptance(&request).await? {
        Ok(acceptance) => acceptance,
        Err(errors) => return Ok(validation_errors(errors)),
    };
    let (Some(token), Some(name)) = (acceptance.token, acceptance.name) else {
        return Ok(server_error());
    };
    let Some(user) = users::find_invited(&token, &invitation_cutoff()?).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            "The invitation token is invalid.",
        ));
    };

    let audit = AuditContext {
        user_id: signed_in_id,
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    if let Err(error) = accept_invitation(&user, &name, &acceptance.password, &audit).await {
        laravel::report(error);
        return Ok(server_error());
    }

    // Past this point the invitation stays accepted, as in PHP, whether or not the login succeeds.
    if user.has_two_factor {
        // Nothing catches `RequiresTwoFactorException` here.
        return Ok(server_error());
    }
    if user.is_pending_deletion {
        return Ok(unauthenticated());
    }

    let api_token = users::create_token(user.id, r#"["*"]"#).await?;
    let audio_token = users::create_token(user.id, r#"["audio"]"#).await?;
    remember_audio_token(&api_token, &audio_token).await?;

    let body = Map::from_iter([
        ("token".to_owned(), Value::from(api_token)),
        ("audio-token".to_owned(), Value::from(audio_token)),
    ]);
    Ok(php_json_response(StatusCode::OK, &Value::Object(body)))
}

/// `UserInvitationService::accept()`, then what `UserObserver::updated()` does of a changed
/// password.
async fn accept_invitation(
    user: &InvitedUser,
    name: &str,
    password: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    // PHP's bcrypt ignores the bytes after the 72nd, where `make()` refuses them. When a character
    // straddles that limit the password is left whole, and refused, since no `str` gives the hash
    // PHP would store.
    let password = password.get(..MAX_PASSWORD_BYTES).unwrap_or(password);
    let hashed_password = laravel::hash::make(password).await?.into_string();
    users::accept_invitation(user, name, &hashed_password, audit).await?;

    let key = &user.latest_email_change_cache_key;
    match legacy_session::config() {
        Some(config) => RateLimiter::new(config).clear(key)?,
        None => {
            laravel::cache::forget(key).await?;
        }
    }

    Ok(())
}

/// `Cache::forever("app.composite-tokens.$apiToken", $audioToken)`, in this app's cache for its
/// logout routes, and in the PHP app's for the password change it still serves.
async fn remember_audio_token(api_token: &str, audio_token: &str) -> laravel::Result<()> {
    let key = format!("app.composite-tokens.{api_token}");
    laravel::cache::put(&key, audio_token, FOREVER).await?;

    if let Some(config) = legacy_session::config()
        && let Err(error) = legacy_cache_forever(config, &key, audio_token)
    {
        laravel::report(error);
    }

    Ok(())
}

/// `Cache::forever()` on the PHP app's `file` store: the furthest 10-digit expiry, then the
/// serialized value.
fn legacy_cache_forever(config: &LegacyConfig, key: &str, value: &str) -> io::Result<()> {
    let hash = sha1_hex(key);
    let directory = config.cache().join(&hash[..2]).join(&hash[2..4]);
    fs::create_dir_all(&directory)?;

    let mut contents = b"9999999999".to_vec();
    contents.extend(php::serialize(&php::Value::from(value)));

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(&hash))?;
    file.lock()?;
    file.set_len(0)?;
    file.write_all(&contents)
}

/// `AcceptUserInvitationRequest`: the validated fields, or every message of each field that failed.
/// The password doesn't go through `wrapped_input`, which trims it.
async fn acceptance(
    request: &Request,
) -> laravel::Result<Result<Acceptance, Vec<(String, Vec<String>)>>> {
    let mut errors = Vec::new();
    for field in ["name", "token"] {
        if wrapped_input(request, field).is_empty() {
            errors.push((
                field.to_owned(),
                vec![format!("The {field} field is required.")],
            ));
        }
    }

    let mut body: Map<String, Value> = request.parse()?;
    let query: PasswordQuery = request.query().await?;
    let password = body
        .remove("password")
        .or(query.password)
        .unwrap_or(Value::Null);
    let messages = password_errors(&password).await?;
    if !messages.is_empty() {
        errors.push(("password".to_owned(), messages));
    }

    Ok(match password {
        Value::String(password) if errors.is_empty() => Ok(Acceptance {
            token: string_argument(request, "token"),
            name: string_argument(request, "name"),
            password,
        }),
        _ => Err(errors),
    })
}

/// An input passed to a `string` parameter without strict types, `None` for a `TypeError`.
fn string_argument(request: &Request, name: &str) -> Option<String> {
    if input_is_array(request, name) {
        return None;
    }

    match wrapped_input(request, name).remove("0")? {
        Value::String(string) => Some(string),
        Value::Number(number) => Some(php_number_string(&number)),
        Value::Bool(true) => Some("1".to_owned()),
        Value::Bool(false) => Some(String::new()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// `required`, which stops the rules that follow, then `Password::defaults()` of
/// `AuthServiceProvider`: `min(6)`, and in production
/// `min(10)->letters()->numbers()->symbols()->uncompromised()`.
async fn password_errors(password: &Value) -> laravel::Result<Vec<String>> {
    let is_php_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B');
    let is_blank = match password {
        Value::Null => true,
        Value::String(string) => string.chars().all(is_php_space),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    };
    if is_blank {
        return Ok(vec!["The password field is required.".to_owned()]);
    }

    let is_production = laravel::config().app.env.is_production();
    let min = if is_production { 10 } else { 6 };
    let mut errors = Vec::new();
    if !password.is_string() {
        errors.push("The password must be a string.".to_owned());
    }
    if php_size(password) < min {
        errors.push(format!("The password must be at least {min} characters."));
    }

    let Some(string) = password.as_str().filter(|_| is_production) else {
        return Ok(errors);
    };
    for (pattern, required) in [
        (r"\p{L}", "letter"),
        (r"\p{Z}|\p{S}|\p{P}", "symbol"),
        (r"\p{N}", "number"),
    ] {
        if !regex_matches(pattern, string).await? {
            errors.push(format!(
                "The password field must contain at least one {required}."
            ));
        }
    }
    if errors.is_empty() && is_compromised(string).await {
        errors.push(
            "The given password has appeared in a data leak. Please choose a different password."
                .to_owned(),
        );
    }

    Ok(errors)
}

/// `NotPwnedVerifier`: only the first five characters of the SHA-1 are sent, and a password passes
/// when the API doesn't answer.
async fn is_compromised(password: &str) -> bool {
    let hash = sha1_hex(password).to_uppercase();
    let (prefix, suffix) = hash.split_at(5);

    let response = client::get(format!("{PWNED_PASSWORDS_API}/{prefix}"))
        .header("Add-Padding", "true")
        .timeout(Duration::from_secs(30))
        .await;
    let response = match response {
        Ok(response) if response.successful() => response,
        Ok(_) => return false,
        Err(error) => {
            laravel::report(error);
            return false;
        }
    };

    response.text().lines().any(|line| {
        line.trim().split_once(':').is_some_and(|(leaked, count)| {
            leaked == suffix && count.parse::<u64>().is_ok_and(|count| count > 0)
        })
    })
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
            return value.is_array() || value.is_object();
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
    validation_errors(vec![(field.to_owned(), vec![message.to_owned()])])
}

/// Laravel's `ValidationException` rendered as JSON.
fn validation_errors(errors: Vec<(String, Vec<String>)>) -> Response {
    let mut messages = errors.iter().flat_map(|(_, messages)| messages);
    let first = messages.next().cloned().unwrap_or_default();
    let message = match messages.count() {
        0 => first,
        1 => format!("{first} (and 1 more error)"),
        others => format!("{first} (and {others} more errors)"),
    };

    let errors = errors
        .into_iter()
        .map(|(field, messages)| (field, Value::from(messages)))
        .collect();
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(errors));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Laravel's non-debug JSON for an unexpected exception.
fn server_error() -> Response {
    exception_response(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
}

/// Blade's `{{ }}`: `htmlspecialchars()` with `ENT_QUOTES`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
}
