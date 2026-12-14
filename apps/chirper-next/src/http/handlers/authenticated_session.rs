//! Login and logout on the PHP app's session, so users signed in here keep browsing the pages PHP
//! still serves (`AuthenticatedSessionController`, `LoginRequest` and the `web` guard).

use std::time::{Duration, Instant};

use futago_laravel::identity;
use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_rate_limiter::RateLimiter;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use laravel::hash::{self, PasswordHash};
use laravel::http::{Redirect, Request};
use laravel::model::{model, update};
use laravel::prelude::*;
use laravel::task;
use laravel::validation::{InvalidInput, ValidationError};
use serde_json::Value;

/// `route('dashboard', absolute: false)`.
const DASHBOARD: &str = "/dashboard";
/// `route('login')`.
const LOGIN: &str = "/login";
/// `LoginRequest::ensureIsNotRateLimited`: five attempts, then a lockout.
const MAX_ATTEMPTS: i64 = 5;
/// `RateLimiter::hit`'s default decay.
const DECAY_SECONDS: u64 = 60;
/// `SessionGuard::hasValidCredentials`'s timebox: a failure never answers sooner, so its timing
/// doesn't tell whether the email exists.
const FAILED_ATTEMPT_TIME: Duration = Duration::from_millis(200);

/// The columns the `web` guard reads.
#[model(table = "users")]
struct GuardUser {
    id: i64,
    email: String,
    #[serde(skip)]
    password: PasswordHash,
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

/// The fields read before validation, of any type: the CSRF field, the old input and `remember`.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    token: Option<Value>,
    email: Option<Value>,
    remember: Option<Value>,
}

/// Laravel's `guest` middleware sends a signed-in user to `route('dashboard')`.
pub async fn create(request: Request) -> Response {
    if identity::user_id(&request).is_ok() {
        return Redirect::to(DASHBOARD).into_response();
    }

    view("auth.login", ()).into_response()
}

/// `POST /login`: CSRF, `guest`, `LoginRequest` and its `authenticate()`, then
/// `session()->regenerate()` and `redirect()->intended(route('dashboard'))`.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    legacy_form::verify_csrf(config, &session, &request, sent.token.as_ref())?;

    let signed_in = current_user(config, &mut session, &request).await?;
    let (redirect, recaller) = if signed_in.is_some() {
        (Redirect::to(DASHBOARD), None)
    } else {
        log_in(config, &mut session, &request, &sent).await?
    };
    legacy_form::respond(config, session, redirect.into_response(), recaller).await
}

/// `POST /logout`: CSRF, `auth`, then `Auth::guard('web')->logout()`, `session()->invalidate()`,
/// `regenerateToken()` and `redirect('/')`.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    legacy_form::verify_csrf(config, &session, &request, sent.token.as_ref())?;

    let Some(mut user) = current_user(config, &mut session, &request).await? else {
        let response = legacy_form::unauthenticated(&mut session, &request, LOGIN)?;
        return legacy_form::respond(config, session, response, None).await;
    };
    if user
        .remember_token
        .as_deref()
        .is_some_and(|token| !token.is_empty())
    {
        cycle_remember_token(&mut user).await?;
    }
    let forgotten = config
        .request_cookie(&request, legacy_auth::RECALLER_COOKIE)
        .map(|_| config.forget_cookie(legacy_auth::RECALLER_COOKIE));
    session.invalidate();
    session.regenerate_token();
    legacy_form::respond(
        config,
        session,
        Redirect::to("/").into_response(),
        forgotten,
    )
    .await
}

/// `SessionGuard::user()`: the proxy's signed identity, else the session's user, else a valid
/// `remember_web_*` cookie, which signs the user into the session as PHP does.
async fn current_user(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
) -> laravel::Result<Option<GuardUser>> {
    if let Ok(id) = identity::user_id(request) {
        return GuardUser::find(id).await;
    }
    if let Some(id) = legacy_auth::user_id(session)
        && let Some(user) = GuardUser::find(id).await?
    {
        return Ok(Some(user));
    }
    let Some(recaller) = legacy_auth::recaller(config, request) else {
        return Ok(None);
    };
    let Some(user) = GuardUser::find(recaller.id).await? else {
        return Ok(None);
    };
    if !recaller.matches(user.remember_token.as_deref()) {
        return Ok(None);
    }
    legacy_auth::log_in(session, user.id);
    Ok(Some(user))
}

/// Validation, the rate limiter and `Auth::attempt`: the redirect to answer, with the
/// `remember_web_*` cookie when the user asked to be remembered.
async fn log_in(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
) -> laravel::Result<(Redirect, Option<String>)> {
    let input = match request.validate::<LoginInput>().await {
        Ok(input) => input,
        Err(ValidationError::Invalid(errors)) => {
            return Ok((back(session, request, sent, errors)?, None));
        }
        Err(ValidationError::Failed(error)) => return Err(error),
    };

    let limiter = RateLimiter::new(config);
    let throttle_key = format!("{}|{}", input.email.to_lowercase(), request.ip());
    if limiter.too_many_attempts(&throttle_key, MAX_ATTEMPTS)? {
        let seconds = limiter.available_in(&throttle_key)?;
        let errors = InvalidInput::new().with(
            "email",
            format!("Too many login attempts. Please try again in {seconds} seconds."),
        );
        return Ok((back(session, request, sent, errors)?, None));
    }

    let Some(mut user) = attempt(&input).await? else {
        limiter.hit(&throttle_key, DECAY_SECONDS)?;
        let errors =
            InvalidInput::new().with("email", "These credentials do not match our records.");
        return Ok((back(session, request, sent, errors)?, None));
    };

    legacy_auth::log_in(session, user.id);
    let recaller = if is_truthy(sent.remember.as_ref()) {
        Some(remember(config, &mut user).await?)
    } else {
        None
    };
    limiter.clear(&throttle_key)?;
    session.regenerate(false);
    let target = session
        .pull_intended()
        .unwrap_or_else(|| DASHBOARD.to_owned());
    Ok((Redirect::to(target), recaller))
}

/// `EloquentUserProvider`'s lookup by email, bcrypt check and `rehashPasswordIfRequired`.
async fn attempt(input: &LoginInput) -> laravel::Result<Option<GuardUser>> {
    let started = Instant::now();
    let user = GuardUser::query()
        .filter(GuardUser::email.eq(input.email.clone()))
        .first()
        .await?;
    if let Some(mut user) = user
        && hash::check(&input.password, user.password.as_str()).await
    {
        if hash::needs_rehash(user.password.as_str()) {
            update!(user {
                password: hash::make(&input.password).await?,
            })
            .await?;
        }
        return Ok(Some(user));
    }
    task::sleep(FAILED_ATTEMPT_TIME.saturating_sub(started.elapsed())).await;
    Ok(None)
}

/// `SessionGuard::ensureRememberTokenIsSet`, then the recaller cookie.
async fn remember(config: &LegacyConfig, user: &mut GuardUser) -> laravel::Result<String> {
    if user.remember_token.as_deref().is_none_or(str::is_empty) {
        cycle_remember_token(user).await?;
    }
    Ok(legacy_auth::recaller_cookie(
        config,
        user.id,
        user.remember_token.as_deref().unwrap_or_default(),
        user.password.as_str(),
    ))
}

/// `SessionGuard::cycleRememberToken`.
async fn cycle_remember_token(user: &mut GuardUser) -> laravel::Result<()> {
    update!(user {
        remember_token: Some(laravel::str::random(60)),
    })
    .await?;
    Ok(())
}

/// Back to the form with the old input, without the password.
fn back(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    errors: InvalidInput,
) -> laravel::Result<Redirect> {
    let old_input = [
        ("_token", sent.token.as_ref()),
        ("email", sent.email.as_ref()),
        ("remember", sent.remember.as_ref()),
    ];
    legacy_form::back_with_errors(session, request, &old_input, errors)
}

/// `$request->boolean('remember')`: PHP's `FILTER_VALIDATE_BOOLEAN`.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_i64() == Some(1),
        Some(Value::String(text)) => {
            matches!(
                text.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "on" | "yes"
            )
        }
        _ => false,
    }
}
