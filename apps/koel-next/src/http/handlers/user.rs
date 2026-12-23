use std::path::{Component, Path};
use std::time::Duration;

use futago_laravel::cast::{php_number_string, php_size};
use futago_laravel::form_request::regex_matches;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session;
use laravel::config::Section;
use laravel::hash::MAX_PASSWORD_BYTES;
use laravel::http::{NoContent, StatusCode, client};
use laravel::mail::{self, Mailable, Message};
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};

use super::playlist::ImagesDisk;
use super::profile::{
    ProfileConfig, avatar_field, current_user_resource, php_json_response, php_truthy_str,
    unauthenticated,
};
use super::remote::{APP_NAME, KoelGlobals};
use super::reset_password::PasswordChanged;
use crate::http::guards;
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::organization;
use crate::models::user::{
    self as users, AuditContext, EditableUser, NewUser, OrganizationUser, OrphanedFiles,
};

/// `Permission::MANAGE_USERS`.
const MANAGE_USERS: &str = "manage users";

/// `App\Enums\Acl\Role`.
const ROLES: [&str; 4] = ["admin", "manager", "user", "guest"];

/// The roles that don't require Koel Plus.
const COMMUNITY_ROLES: [&str; 2] = ["admin", "user"];

/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

/// `NotPwnedVerifier`'s API.
const PWNED_PASSWORDS_API: &str = "https://api.pwnedpasswords.com/range";

/// The messages of each field that failed, in the order of the rules.
type FieldErrors = Vec<(&'static str, Vec<String>)>;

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

/// The fields of the query string, which `$request->input()` falls back to.
#[laravel::query]
struct UserQuery {
    name: Option<Value>,
    email: Option<Value>,
    password: Option<Value>,
    role: Option<Value>,
}

/// `UserStoreRequest`'s and `UserUpdateRequest`'s input, without the password's trimming
/// `wrapped_input` does. `password` is `None` when it was not sent.
struct UserInput {
    name: Value,
    email: Value,
    password: Option<Value>,
    role: Value,
}

impl UserInput {
    async fn read(request: &Request) -> laravel::Result<Self> {
        let mut body: Map<String, Value> = request.parse()?;
        let query: UserQuery = request.query().await?;
        let mut input = |field: &str, fallback: Option<Value>| body.remove(field).or(fallback);

        Ok(Self {
            name: input("name", query.name).unwrap_or_default(),
            email: input("email", query.email).unwrap_or_default(),
            password: input("password", query.password),
            role: input("role", query.role).unwrap_or_default(),
        })
    }
}

/// `UserController::store` behind `auth`: `UserStoreRequest` validates before
/// `authorize('manage', User::class)`. The request never carries an avatar to
/// `UserService::createUser()`, so no image is stored.
pub async fn store(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(current_user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let input = UserInput::read(&request).await?;
    let role = match &input.role {
        role if is_blank(role) => None,
        Value::String(role) if ROLES.contains(&role.as_str()) => Some(role.as_str()),
        // `Role::from()` throws in the rules that follow `Rule::enum()`, which doesn't stop them.
        _ => return Ok(server_error()),
    };
    let errors = store_errors(&input, role, current_user_id).await?;
    let (Some(role), Some(email), Some(password), true) = (
        role,
        input.email.as_str(),
        input.password.as_ref().and_then(Value::as_str),
        errors.is_empty(),
    ) else {
        return Ok(validation_failed(errors));
    };

    if !users::has_permission_to(current_user_id, MANAGE_USERS).await? {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }
    let Some(name) = string_argument(&input.name) else {
        return Ok(server_error());
    };

    let audit = AuditContext {
        user_id: Some(current_user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let user = match create_user(&name, email, password, role, &audit).await {
        Ok(user) => user,
        Err(error) => {
            laravel::report(error);
            return Ok(server_error());
        }
    };

    // The new user is in the current user's organization, with a role the validation has checked
    // they can manage.
    let resource = other_user_resource(user, role.to_owned(), true, &koel, &profile);
    Ok(php_json_response(StatusCode::CREATED, &resource))
}

/// `UserService::createUser()`, without a transaction, as in PHP.
async fn create_user(
    name: &str,
    email: &str,
    password: &str,
    role: &str,
    audit: &AuditContext,
) -> laravel::Result<OrganizationUser> {
    let organization = organization::current(audit.user_id).await?;
    let new_user = NewUser {
        name,
        email,
        plain_text_password: bcrypt_input(password),
        organization_id: &organization.id,
    };
    let id = users::create(&new_user, audit).await?;
    organization::claim_ownership(&organization, id).await?;
    users::sync_role(id, role).await?;

    Ok(OrganizationUser {
        id,
        public_id: users::public_id(id).await?,
        name: name.to_owned(),
        email: email.to_owned(),
        avatar: None,
        invitation_token: None,
        sso_provider: None,
        sso_id: None,
    })
}

/// What bcrypt reads of a password: PHP ignores the bytes after the 72nd, where
/// `laravel::hash::make()` refuses them. When a character straddles that limit the password is left
/// whole, and refused, since no `str` gives the hash PHP would store.
fn bcrypt_input(password: &str) -> &str {
    password.get(..MAX_PASSWORD_BYTES).unwrap_or(password)
}

/// `UserStoreRequest::rules()`, for a missing or known role.
async fn store_errors(
    input: &UserInput,
    role: Option<&str>,
    current_user_id: i64,
) -> laravel::Result<FieldErrors> {
    let password = input.password.as_ref().unwrap_or(&Value::Null);
    let password_errors = if is_blank(password) {
        vec!["The password field is required.".to_owned()]
    } else {
        password_errors(password).await?
    };

    let mut errors = vec![
        ("name", name_errors(&input.name)),
        ("email", email_errors(&input.email, None).await?),
        ("password", password_errors),
        ("role", role_errors(role, current_user_id).await?),
    ];
    errors.retain(|(_, messages)| !messages.is_empty());
    Ok(errors)
}

/// `UserUpdateRequest::rules()`, for a missing or known role.
async fn update_errors(
    input: &UserInput,
    role: Option<&str>,
    user_id: i64,
    current_user_id: i64,
) -> laravel::Result<FieldErrors> {
    let password_errors = match &input.password {
        // The validator only runs implicit rules on a blank string, and `Password` is not one.
        Some(password) if !(password.is_string() && is_blank(password)) => {
            password_errors(password).await?
        }
        _ => Vec::new(),
    };

    let mut errors = vec![
        ("name", name_errors(&input.name)),
        ("email", email_errors(&input.email, Some(user_id)).await?),
        ("password", password_errors),
        ("role", role_errors(role, current_user_id).await?),
    ];
    errors.retain(|(_, messages)| !messages.is_empty());
    Ok(errors)
}

fn name_errors(name: &Value) -> Vec<String> {
    if is_blank(name) {
        vec!["The name field is required.".to_owned()]
    } else {
        Vec::new()
    }
}

/// `required`, `email`, then `unique:users`, which ignores the `updated_user_id`, each failure
/// stopping the next rule.
async fn email_errors(email: &Value, updated_user_id: Option<i64>) -> laravel::Result<Vec<String>> {
    if is_blank(email) {
        return Ok(vec!["The email field is required.".to_owned()]);
    }

    let email = match email.as_str() {
        Some(email) if valid_email(email).await? => email,
        _ => return Ok(vec!["The email must be a valid email address.".to_owned()]),
    };
    let is_taken = match updated_user_id {
        Some(user_id) => users::email_taken_by_another(email, user_id).await?,
        None => !users::taken_emails(&[email]).await?.is_empty(),
    };
    if is_taken {
        Ok(vec!["The email has already been taken.".to_owned()])
    } else {
        Ok(Vec::new())
    }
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

/// `Password::defaults()` of `AuthServiceProvider`: `min(6)`, and in production
/// `min(10)->letters()->numbers()->symbols()->uncompromised()`.
async fn password_errors(password: &Value) -> laravel::Result<Vec<String>> {
    let is_production = laravel::config().app.env.is_production();
    let min = if is_production { 10 } else { 6 };
    let mut errors = Vec::new();
    if !password.is_string() {
        errors.push("The password must be a string.".to_owned());
    }
    if php_size(password) < min {
        errors.push(format!("The password must be at least {min} characters."));
    }

    let Some(password) = password.as_str().filter(|_| is_production) else {
        return Ok(errors);
    };
    for (pattern, required) in [
        (r"\p{L}", "letter"),
        (r"\p{Z}|\p{S}|\p{P}", "symbol"),
        (r"\p{N}", "number"),
    ] {
        if !regex_matches(pattern, password).await? {
            errors.push(format!(
                "The password field must contain at least one {required}."
            ));
        }
    }
    if errors.is_empty() && is_compromised(password).await {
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

/// `ValidatesRole::roleRule()` for a missing or known role: `AvailableRole` and
/// `UserCanManageRole` add up.
async fn role_errors(role: Option<&str>, current_user_id: i64) -> laravel::Result<Vec<String>> {
    let Some(role) = role else {
        return Ok(vec!["The role field is required.".to_owned()]);
    };

    let mut errors = Vec::new();
    if !COMMUNITY_ROLES.contains(&role) && !is_plus().await? {
        errors.push(format!("Invalid role {role}."));
    }
    let current_role = users::role(current_user_id).await?;
    if users::role_level(&current_role) < users::role_level(role) {
        errors.push(format!(
            "The role {role} is not manageable by the current user's role {current_role}."
        ));
    }
    Ok(errors)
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

/// What `required` refuses.
fn is_blank(value: &Value) -> bool {
    let is_php_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B');
    match value {
        Value::Null => true,
        Value::String(string) => string.chars().all(is_php_space),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

/// A value passed to a `string` parameter without strict types, `None` for a `TypeError`.
fn string_argument(value: &Value) -> Option<String> {
    match value {
        Value::String(string) => Some(string.clone()),
        Value::Number(number) => Some(php_number_string(number)),
        Value::Bool(true) => Some("1".to_owned()),
        Value::Bool(false) => Some(String::new()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Laravel's `ValidationException` rendered as JSON.
fn validation_failed(errors: FieldErrors) -> Response {
    let mut messages = errors.iter().flat_map(|(_, messages)| messages);
    let first = messages.next().cloned().unwrap_or_default();
    let message = match messages.count() {
        0 => first,
        1 => format!("{first} (and 1 more error)"),
        others => format!("{first} (and {others} more errors)"),
    };

    let errors = errors
        .into_iter()
        .map(|(field, messages)| (field.to_owned(), Value::from(messages)))
        .collect();
    let body = Map::from_iter([
        ("message".to_owned(), Value::from(message)),
        ("errors".to_owned(), Value::Object(errors)),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Laravel's non-debug JSON for an unexpected exception.
fn server_error() -> Response {
    exception_response(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
}

/// The `EmailChanged` mail, with the community edition's branding.
#[derive(Debug, Clone)]
pub struct EmailChanged {
    pub name: String,
    pub previous_email: String,
    pub new_email: String,
}

impl Mailable for EmailChanged {
    fn build(&self) -> laravel::Result<Message> {
        let changed = format!(
            "The email address of your {APP_NAME} account was changed from {} to {}.",
            self.previous_email, self.new_email
        );
        let unexpected = "If this wasn't expected, change your password right away.";

        Ok(Message::new()
            .subject("Your email address was changed")
            .html(format!(
                "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"></head>\n<body>\n\
                 <p>Hey {},</p>\n<p>{}</p>\n<p>{unexpected}</p>\n</body>\n</html>\n",
                escape(&self.name),
                escape(&changed)
            ))
            .text(format!(
                "Hey {},\n\n{changed}\n\n{unexpected}\n",
                self.name
            )))
    }
}

/// `UserController::update` behind `auth`: `SubstituteBindings` answers a missing user before
/// `UserUpdateRequest` validates, then `UserPolicy::update` runs. The request never carries an
/// avatar to `UserService::updateUser()`, so the user keeps theirs.
pub async fn update(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(current_user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };

    let public_id = request.route("user").unwrap_or_default();
    let Some(user) = users::find_editable(public_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\User] {public_id}"),
        ));
    };

    let input = UserInput::read(&request).await?;
    let role = match &input.role {
        role if is_blank(role) => None,
        Value::String(role) if ROLES.contains(&role.as_str()) => Some(role.as_str()),
        // `Role::from()` throws in the rules that follow `Rule::enum()`, which doesn't stop them.
        _ => return Ok(server_error()),
    };
    let errors = update_errors(&input, role, user.id, current_user_id).await?;
    let (Some(role), Some(email), true) = (role, input.email.as_str(), errors.is_empty()) else {
        return Ok(validation_failed(errors));
    };

    if !can_manage_user(current_user_id, user.id, &user.organization_id).await? {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "This action is unauthorized.",
        ));
    }
    let Some(name) = string_argument(&input.name) else {
        return Ok(server_error());
    };
    if user.is_prospect {
        return Ok(exception_response(
            StatusCode::FORBIDDEN,
            "Cannot update a user prospect.",
        ));
    }

    let changes = UserChanges {
        name: &name,
        email,
        password: input.password.as_ref().and_then(Value::as_str),
        role,
    };
    let audit = AuditContext {
        user_id: Some(current_user_id),
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    let updated = match update_user(&user, changes, &audit).await {
        Ok(updated) => updated,
        Err(error) => {
            laravel::report(error);
            return Ok(server_error());
        }
    };

    // The policy and the validation have checked that the current user can manage both the user
    // and their new role.
    let resource = other_user_resource(updated, role.to_owned(), true, &koel, &profile);
    Ok(php_json_response(StatusCode::OK, &resource))
}

/// `UserUpdateData`, whose `password` is `None` when it doesn't change.
struct UserChanges<'a> {
    name: &'a str,
    email: &'a str,
    password: Option<&'a str>,
    role: &'a str,
}

/// `UserService::updateUser()`, without a transaction, as in PHP. The identity provider owns the
/// email of a single sign-on user, and a reverse proxy the password too.
async fn update_user(
    user: &EditableUser,
    changes: UserChanges<'_>,
    audit: &AuditContext,
) -> laravel::Result<OrganizationUser> {
    let sso_provider = user.sso_provider.as_deref();
    let email = if sso_provider.is_some_and(php_truthy_str) {
        &user.email
    } else {
        changes.email
    };
    let hashed_password = match changes.password {
        Some(password) if sso_provider != Some("Reverse Proxy") => Some(
            laravel::hash::make(bcrypt_input(password))
                .await?
                .into_string(),
        ),
        _ => None,
    };

    users::update_account(user, changes.name, email, hashed_password.as_deref(), audit).await?;
    if hashed_password.is_some() {
        cancel_pending_email_change(user).await?;
        notify_password_changed(changes.name, email).await;
    }
    if users::role(user.id).await? != changes.role {
        users::sync_role(user.id, changes.role).await?;
    }
    if hashed_password.is_some() {
        users::destroy_tokens(user.id).await?;
    }
    if email != user.email {
        notify_email_changed(changes.name, &user.email, email).await?;
    }

    users::find_organization_user(user.id)
        .await?
        .ok_or_else(|| laravel::Error::msg("The updated user vanished."))
}

/// `EmailChangeService::cancelPendingChange()`, from `UserObserver::updated()`. As long as the PHP
/// app is there, the pending change is in its file cache.
async fn cancel_pending_email_change(user: &EditableUser) -> laravel::Result<()> {
    let key = &user.latest_email_change_cache_key;
    match legacy_session::config() {
        Some(config) => RateLimiter::new(config).clear(key)?,
        None => {
            laravel::cache::forget(key).await?;
        }
    }

    Ok(())
}

/// `mailer_configured()`.
fn is_mailer_configured() -> bool {
    !["", "log", "array"].contains(&laravel::config().mail.default.as_str())
}

/// `SecurityNoticeService::notifyPasswordChanged()`: a failure is only reported. Sent now, as on
/// Koel's `sync` queue.
async fn notify_password_changed(name: &str, email: &str) {
    if !is_mailer_configured() {
        return;
    }

    let notice = PasswordChanged {
        name: name.to_owned(),
    };
    if let Err(error) = mail::to(email).send(notice).await {
        laravel::report(error);
    }
}

/// `EmailChangeService::notifyChange()`: tells both addresses, a failure failing the request, as on
/// Koel's `sync` queue.
async fn notify_email_changed(
    name: &str,
    previous_email: &str,
    new_email: &str,
) -> laravel::Result<()> {
    if !is_mailer_configured() {
        return Ok(());
    }

    let notice = EmailChanged {
        name: name.to_owned(),
        previous_email: previous_email.to_owned(),
        new_email: new_email.to_owned(),
    };
    mail::to(previous_email).send(notice.clone()).await?;
    mail::to(new_email).send(notice).await?;

    Ok(())
}

/// Blade's `{{ }}`: `htmlspecialchars()` with `ENT_QUOTES`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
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
    if !can_manage_user(current_user_id, user.id, &user.organization_id).await? {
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

/// `UserPolicy::update` and `UserPolicy::destroy`, which are the same.
async fn can_manage_user(
    current_user_id: i64,
    user_id: i64,
    organization_id: &str,
) -> laravel::Result<bool> {
    if !users::has_permission_to(current_user_id, MANAGE_USERS).await?
        || user_id == current_user_id
        || users::organization_id(current_user_id).await?.as_deref() != Some(organization_id)
    {
        return Ok(false);
    }

    let current_role = users::role(current_user_id).await?;
    let role = users::role(user_id).await?;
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
