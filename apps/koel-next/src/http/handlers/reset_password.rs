use std::time::{Duration, Instant};

use futago_laravel::form_request::regex_matches;
use futago_laravel::legacy_rate_limiter::{RateLimiter, sha1_hex};
use futago_laravel::legacy_session;
use laravel::config::Section;
use laravel::db;
use laravel::hash::MAX_PASSWORD_BYTES;
use laravel::http::{NoContent, StatusCode, client};
use laravel::mail::{self, Mailable, Message};
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};

use super::profile::php_json_response;
use super::remote::{APP_NAME, KoelGlobals};
use crate::http::guards;
use crate::models::user::{self as users, AuditContext, PasswordResetUser};

/// `config('auth.passwords.users.expire')`, in seconds.
const EXPIRE_SECONDS: i64 = 60 * 60;

/// `PasswordBroker`'s `Timebox`: the least time a failed reset takes, so that a fast answer doesn't
/// tell that the address has no account.
const TIMEBOX: Duration = Duration::from_millis(200);

/// `NotPwnedVerifier`'s API.
const PWNED_PASSWORDS_API: &str = "https://api.pwnedpasswords.com/range";

/// The `PasswordChanged` mail, with the community edition's branding.
#[derive(Debug, Clone)]
pub struct PasswordChanged {
    pub name: String,
}

impl Mailable for PasswordChanged {
    fn build(&self) -> laravel::Result<Message> {
        let changed = format!("The password of your {APP_NAME} account was changed.");
        let unexpected = "If this wasn't expected, reset your password right away.";

        Ok(Message::new()
            .subject("Your password was changed")
            .html(format!(
                "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"></head>\n<body>\n\
                 <p>Hey {},</p>\n<p>{changed}</p>\n<p>{unexpected}</p>\n</body>\n</html>\n",
                escape(&self.name)
            ))
            .text(format!(
                "Hey {},\n\n{changed}\n\n{unexpected}\n",
                self.name
            )))
    }
}

/// The fields of the query string, which `$request->input()` falls back to.
#[laravel::query]
struct QueryFields {
    token: Option<Value>,
    email: Option<Value>,
    password: Option<Value>,
}

/// The validated fields. `password` is `None` when it was not sent, as `sometimes` allows.
struct Credentials {
    token: Value,
    email: String,
    password: Option<String>,
}

/// `ResetPasswordController`, a public route: an empty 204, or the same error for an unknown
/// address as for a wrong or expired token. `#[DisabledInDemo]` runs before `ResetPasswordRequest`
/// validates, and lets an admin through.
pub async fn store(koel: Section<KoelGlobals>, request: Request) -> laravel::Result<Response> {
    if koel.demo && !is_admin(&request).await? {
        let message = Value::from("This action is disabled in demo mode.");
        let body = Value::Object(Map::from_iter([("message".to_owned(), message)]));
        return Ok(php_json_response(StatusCode::FORBIDDEN, &body));
    }

    let credentials = match validated(&request).await? {
        Ok(credentials) => credentials,
        Err(errors) => return Ok(validation_failed(&errors)),
    };
    let (Some(password), Some(token)) = (credentials.password, php_string(&credentials.token))
    else {
        // `tryResetPasswordUsingBroker(string $email, string $password, string $token)`.
        return Ok(type_error());
    };

    let started = Instant::now();
    let reset = try_reset(&request, &credentials.email, &password, &token).await;
    if !matches!(reset, Ok(true)) {
        laravel::task::sleep(TIMEBOX.saturating_sub(started.elapsed())).await;
    }

    if reset? {
        Ok(NoContent.into_response())
    } else {
        Ok(validation_failed(&[(
            "token",
            "Invalid or expired token.".to_owned(),
        )]))
    }
}

async fn is_admin(request: &Request) -> laravel::Result<bool> {
    match guards::user_id(request).await? {
        Some(user_id) => Ok(users::role(user_id).await? == "admin"),
        None => Ok(false),
    }
}

/// `AuthenticationService::tryResetPasswordUsingBroker()`. `futago_laravel::reset_password` can't
/// be used: it has Breeze's table and `remember_token`, and none of Koel's side effects.
async fn try_reset(
    request: &Request,
    email: &str,
    password: &str,
    token: &str,
) -> laravel::Result<bool> {
    let Some(user) = users::find_for_password_reset(email).await? else {
        return Ok(false);
    };
    if !token_exists(&user.email, token).await? {
        return Ok(false);
    }

    let hashed_password = laravel::hash::make(bcrypt_input(password))
        .await?
        .into_string();
    let audit = AuditContext {
        user_id: guards::user_id(request).await?,
        url: request.full_url(),
        ip_address: request.ip().to_string(),
        user_agent: Some(request.header("user-agent").unwrap_or_default().to_owned()),
    };
    users::reset_password(&user, &hashed_password, &audit).await?;
    cancel_pending_email_change(&user).await?;
    users::destroy_tokens(user.id).await?;
    notify_password_changed(&user).await;

    let email = &user.email;
    db::query!("DELETE FROM password_resets WHERE email = {email}")
        .delete()
        .await?;

    Ok(true)
}

/// `DatabaseTokenRepository::exists()`.
async fn token_exists(email: &str, token: &str) -> laravel::Result<bool> {
    let expired_at = laravel::now().timestamp().as_second() - EXPIRE_SECONDS;
    let hashed_token = db::query!(
        "SELECT token FROM password_resets WHERE email = {email} \
         AND created_at > to_timestamp({expired_at}) AT TIME ZONE 'UTC' LIMIT 1"
    )
    .select_one_as::<String>()
    .await?;

    match hashed_token {
        Some(hashed_token) => Ok(laravel::hash::check(token, hashed_token).await),
        None => Ok(false),
    }
}

/// What bcrypt reads of a password: PHP ignores the bytes after the 72nd, where
/// `laravel::hash::make()` refuses them. When a character straddles that limit the password is left
/// whole, and refused, since no `str` gives the hash PHP would store.
fn bcrypt_input(password: &str) -> &str {
    password.get(..MAX_PASSWORD_BYTES).unwrap_or(password)
}

/// `EmailChangeService::cancelPendingChange()`, from `UserObserver::updated()`. As long as the PHP
/// app is there, the pending change is in its file cache.
async fn cancel_pending_email_change(user: &PasswordResetUser) -> laravel::Result<()> {
    let key = &user.latest_email_change_cache_key;
    match legacy_session::config() {
        Some(config) => RateLimiter::new(config).clear(key)?,
        None => {
            laravel::cache::forget(key).await?;
        }
    }

    Ok(())
}

/// `SecurityNoticeService::notifyPasswordChanged()`: nothing without a real mailer, and a failure
/// is only reported. Sent now, as on Koel's `sync` queue.
async fn notify_password_changed(user: &PasswordResetUser) {
    if ["", "log", "array"].contains(&laravel::config().mail.default.as_str()) {
        return;
    }

    let notice = PasswordChanged {
        name: user.name.clone(),
    };
    if let Err(error) = mail::to(&user.email).send(notice).await {
        laravel::report(error);
    }
}

/// `ResetPasswordRequest`: the validated fields, or every message of each field that failed. The
/// fields don't go through `form_request::wrapped_input`, which trims the password.
async fn validated(
    request: &Request,
) -> laravel::Result<Result<Credentials, Vec<(&'static str, String)>>> {
    let mut body: Map<String, Value> = request.parse()?;
    let query: QueryFields = request.query().await?;
    let token = body.remove("token").or(query.token).unwrap_or(Value::Null);
    let email = body.remove("email").or(query.email).unwrap_or(Value::Null);
    let password = body.remove("password").or(query.password);

    let mut errors = Vec::new();
    if is_blank(&token) {
        errors.push(("token", "The token field is required.".to_owned()));
    }
    let email = match email {
        email if is_blank(&email) => {
            errors.push(("email", "The email field is required.".to_owned()));
            None
        }
        Value::String(email) if valid_email(&email).await? => Some(email),
        _ => {
            errors.push((
                "email",
                "The email must be a valid email address.".to_owned(),
            ));
            None
        }
    };
    if let Some(password) = &password {
        let messages = password_errors(password).await?;
        errors.extend(messages.into_iter().map(|message| ("password", message)));
    }

    Ok(match email {
        Some(email) if errors.is_empty() => Ok(Credentials {
            token,
            email,
            password: password.as_ref().and_then(php_string),
        }),
        _ => Err(errors),
    })
}

/// What `required` refuses, once empty strings are null.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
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

    let string = password.as_str();
    // The validator only runs implicit rules on a blank string, and `Password` is not one.
    let is_php_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\x0B');
    if string.is_some_and(|string| string.chars().all(is_php_space)) {
        return Ok(Vec::new());
    }

    let mut errors = Vec::new();
    if string.is_none() {
        errors.push("The password must be a string.".to_owned());
    }
    let size = match password {
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.len(),
        scalar => php_string(scalar).unwrap_or_default().chars().count(),
    };
    if size < min {
        errors.push(format!("The password must be at least {min} characters."));
    }

    let Some(string) = string.filter(|_| is_production) else {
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
        .timeout(30.seconds())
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

/// A value passed to a `string` parameter without strict types, `None` for a `TypeError`.
fn php_string(value: &Value) -> Option<String> {
    match value {
        Value::String(string) => Some(string.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(true) => Some("1".to_owned()),
        Value::Bool(false) => Some(String::new()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Laravel's non-debug JSON for a `TypeError`.
fn type_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "{\n    \"message\": \"Server Error\"\n}",
    )
        .with_header("content-type", "application/json")
}

/// Laravel's `ValidationException` rendered as JSON, its message counting the errors after the
/// first one.
fn validation_failed(errors: &[(&str, String)]) -> Response {
    let first = errors.first().map_or("", |(_, message)| message);
    let message = match errors.len() {
        0 | 1 => first.to_owned(),
        2 => format!("{first} (and 1 more error)"),
        count => format!("{first} (and {} more errors)", count - 1),
    };
    let mut fields: Map<String, Value> = Map::new();
    for (field, message) in errors {
        let messages = fields
            .entry(*field)
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(messages) = messages {
            messages.push(Value::from(message.as_str()));
        }
    }

    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from(message));
    body.insert("errors".to_owned(), Value::Object(fields));

    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &Value::Object(body))
}

/// Blade's `{{ }}`: `htmlspecialchars()` with `ENT_QUOTES`.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
}
