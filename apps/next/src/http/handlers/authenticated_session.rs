//! Login and logout on the PHP app's session, so users signed in here keep browsing the pages PHP
//! still serves (`AuthenticatedSessionController`, `LoginRequest` and the `web` guard).

use futago_laravel::identity;
use futago_laravel::legacy_auth::{self, Recaller};
use futago_laravel::legacy_rate_limiter::RateLimiter;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use laravel::hash::{self, PasswordHash};
use laravel::http::{Redirect, Request};
use laravel::inertia;
use laravel::model::{model, update};
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::validation::{InvalidInput, ValidationError};

/// `LoginRequest::ensureIsNotRateLimited`: five attempts, then a lockout.
const MAX_ATTEMPTS: i64 = 5;
/// `RateLimiter::hit`'s default decay.
const DECAY_SECONDS: u64 = 60;
/// `Session::$dontFlash` of Laravel's exception handler.
const DONT_FLASH: [&str; 3] = ["password", "password_confirmation", "current_password"];

/// The columns the `web` guard reads; `users` has a `deleted_at`, so trashed users cannot log in.
#[model(table = "users")]
struct GuardUser {
    id: i64,
    email: String,
    #[serde(skip)]
    password: Option<PasswordHash>,
    #[serde(skip)]
    remember_token: Option<String>,
    updated_at: Option<Timestamp>,
    deleted_at: Option<Timestamp>,
}

/// `EloquentUserProvider::updateRememberToken` saves with timestamps off: no `updated_at` here.
#[model(table = "users")]
struct RememberedUser {
    id: i64,
    #[serde(skip)]
    remember_token: Option<String>,
}

/// `LoginRequest::rules()`.
#[laravel::input]
#[validate(anyone)]
struct LoginInput {
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: String,
}

/// The fields read before validation: the old input to flash, `remember` and the CSRF field.
#[laravel::input]
struct SentFields {
    email: Option<String>,
    remember: Option<String>,
    #[serde(rename = "_token")]
    token: Option<String>,
}

/// Laravel's `guest` middleware sends a signed-in user to `AppServiceProvider::HOME`.
pub async fn create(request: Request) -> Response {
    if identity::user_id(&request).is_ok() {
        return Redirect::to("/").into_response();
    }

    inertia::render("Auth/Login", ()).into_response()
}

/// `POST /login`: `guest`, `LoginRequest` validation and `authenticate()`, then
/// `session()->regenerate()` and `redirect()->intended(HOME)`.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    verify_csrf(config, &session, &request, sent.token.as_deref())?;

    let (redirect, cookies) = if current_user(config, &mut session, &request).await?.is_some() {
        (Redirect::to("/"), Vec::new())
    } else {
        log_in(config, &mut session, &request, &sent).await?
    };
    let mut response = respond(config, session, redirect).await?;
    legacy_session::attach_cookies(&mut response, &cookies);
    Ok(response)
}

/// `DELETE /logout`: `Auth::guard('web')->logout()`, `invalidate()`, `regenerateToken()`,
/// then `redirect('/')`. The route has no `auth` middleware, so guests log out too.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    verify_csrf(config, &session, &request, sent.token.as_deref())?;

    let user = current_user(config, &mut session, &request).await?;
    legacy_auth::forget_user(&mut session);
    let mut cookies = Vec::new();
    if legacy_auth::recaller(config, &request).is_some() {
        cookies.push(config.forget_cookie(legacy_auth::RECALLER_COOKIE));
    }
    if let Some(mut user) = user
        && user.remember_token.as_deref().is_some_and(|token| !token.is_empty())
    {
        cycle_remember_token(&mut user).await?;
    }
    session.invalidate();
    session.regenerate_token();

    let mut response = respond(config, session, Redirect::to("/")).await?;
    legacy_session::attach_cookies(&mut response, &cookies);
    Ok(response)
}

/// With a PHP session cookie, `VerifyCsrfToken`; without one, `legacy_csrf` already ran
/// laravel-rust's check.
fn verify_csrf(
    config: &LegacyConfig,
    session: &LegacySession,
    request: &Request,
    field: Option<&str>,
) -> laravel::Result<()> {
    if session.from_cookie() && !session.tokens_match(config, request, field) {
        laravel::abort!(419, "CSRF token mismatch.");
    }
    Ok(())
}

/// `SessionGuard::user()`: the proxy's signed identity, else the session's user, else a valid
/// `remember_web_*` cookie, which signs the user into the session as PHP does.
async fn current_user(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
) -> laravel::Result<Option<GuardUser>> {
    if let Ok(id) = identity::user_id(request) {
        return find_user(id).await;
    }
    if let Some(id) = legacy_auth::user_id(session)
        && let Some(user) = find_user(id).await?
    {
        return Ok(Some(user));
    }
    let Some(recaller) = legacy_auth::recaller(config, request) else {
        return Ok(None);
    };
    let Some(user) = find_user(recaller.id).await? else {
        return Ok(None);
    };
    if !Recaller::matches(&recaller, user.remember_token.as_deref()) {
        return Ok(None);
    }
    legacy_auth::log_in(session, user.id);
    Ok(Some(user))
}

async fn find_user(id: i64) -> laravel::Result<Option<GuardUser>> {
    GuardUser::query()
        .filter(GuardUser::id.eq(id))
        .filter(GuardUser::deleted_at.is_null())
        .first()
        .await
}

/// Validation, the rate limiter, `Auth::attempt` and the redirect that follows, with the
/// `remember_web_*` cookie when the user asked to be remembered.
async fn log_in(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
) -> laravel::Result<(Redirect, Vec<String>)> {
    let input = match request.validate::<LoginInput>().await {
        Ok(input) => input,
        Err(ValidationError::Invalid(errors)) => {
            let errors = errors
                .errors()
                .iter()
                .map(|(field, messages)| (field.clone(), messages.clone()))
                .collect::<Vec<_>>();
            return Ok((back_with_errors(session, request, sent, &errors)?, Vec::new()));
        }
        Err(ValidationError::Failed(error)) => return Err(error),
    };

    let limiter = RateLimiter::new(config);
    let throttle_key = format!("{}|{}", input.email.to_lowercase(), request.ip());
    if limiter.too_many_attempts(&throttle_key, MAX_ATTEMPTS)? {
        let seconds = limiter.available_in(&throttle_key)?;
        let message = format!("Too many login attempts. Please try again in {seconds} seconds.");
        return Ok((
            back_with_errors(session, request, sent, &[("email".to_owned(), vec![message])])?,
            Vec::new(),
        ));
    }

    let Some(mut user) = attempt(&input).await? else {
        limiter.hit(&throttle_key, DECAY_SECONDS)?;
        let message = "These credentials do not match our records.".to_owned();
        return Ok((
            back_with_errors(session, request, sent, &[("email".to_owned(), vec![message])])?,
            Vec::new(),
        ));
    };
    limiter.clear(&throttle_key)?;

    legacy_auth::log_in(session, user.id);
    let mut cookies = Vec::new();
    if is_truthy(sent.remember.as_deref()) {
        if user.remember_token.as_deref().is_none_or(str::is_empty) {
            cycle_remember_token(&mut user).await?;
        }
        let password = user.password.as_ref().map_or("", |hash| hash.as_str());
        cookies.push(legacy_auth::recaller_cookie(
            config,
            user.id,
            user.remember_token.as_deref().unwrap_or_default(),
            password,
        ));
    }
    session.regenerate(false);
    let target = session.pull_intended().unwrap_or_else(|| "/".to_owned());
    Ok((Redirect::to(target), cookies))
}

/// `SessionGuard::attempt` with `EloquentUserProvider`: the user by email, the bcrypt check and
/// `rehashPasswordIfRequired`, which saves a new hash with `updated_at`.
async fn attempt(input: &LoginInput) -> laravel::Result<Option<GuardUser>> {
    let Some(mut user) = GuardUser::query()
        .filter(GuardUser::email.eq(input.email.clone()))
        .filter(GuardUser::deleted_at.is_null())
        .first()
        .await?
    else {
        return Ok(None);
    };
    let Some(stored) = user.password.clone() else {
        return Ok(None);
    };
    if !hash::check(&input.password, stored.as_str()).await {
        return Ok(None);
    }
    if hash::needs_rehash(stored.as_str()) {
        update!(user {
            password: Some(hash::make(&input.password).await?),
        })
        .await?;
    }
    Ok(Some(user))
}

/// `SessionGuard::cycleRememberToken`: a new 60-character token, saved without timestamps.
async fn cycle_remember_token(user: &mut GuardUser) -> laravel::Result<()> {
    let token = laravel::str::random(60);
    let mut remembered = RememberedUser::find_or_fail(user.id).await?;
    update!(remembered {
        remember_token: Some(token.clone()),
    })
    .await?;
    user.remember_token = Some(token);
    Ok(())
}

/// The exception handler's `invalid()`: back to `url()->previous()` with the old input (without
/// passwords) and the errors flashed into the PHP session. A client without a PHP session cookie
/// holds a Rust session, so laravel-rust's own validation response flashes them there.
fn back_with_errors(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    errors: &[(String, Vec<String>)],
) -> laravel::Result<Redirect> {
    if !session.from_cookie() {
        let invalid = errors.iter().fold(InvalidInput::new(), |invalid, (field, messages)| {
            messages.iter().fold(invalid, |invalid, message| {
                invalid.with(field.as_str(), message.as_str())
            })
        });
        return Err(ValidationError::Invalid(invalid).into());
    }
    let old_input = [
        ("email", sent.email.as_deref()),
        ("remember", sent.remember.as_deref()),
        ("_token", sent.token.as_deref()),
    ]
    .into_iter()
    .filter(|(field, _)| !DONT_FLASH.contains(field))
    .filter_map(|(field, value)| value.map(|value| (field.into(), value.into())))
    .collect();
    session.flash("_old_input", futago_laravel::php::Value::Array(old_input));
    session.flash_errors(errors);
    let previous = request
        .header("referer")
        .map(str::to_owned)
        .or_else(|| session.previous_url().map(str::to_owned))
        .unwrap_or_else(|| "/".to_owned());
    Ok(Redirect::to(previous))
}

/// `$request->boolean('remember')`: PHP's `FILTER_VALIDATE_BOOLEAN`.
fn is_truthy(value: Option<&str>) -> bool {
    value.is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
}

/// Saves the PHP session and sends its cookies with the response.
async fn respond(config: &LegacyConfig, session: LegacySession, redirect: Redirect) -> laravel::Result<Response> {
    let cookies = session.save(config).await?;
    let mut response = redirect.into_response();
    legacy_session::attach_cookies(&mut response, &cookies);
    Ok(response)
}
