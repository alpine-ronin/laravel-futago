//! Login and logout on the PHP app's session, so users signed in here keep browsing the pages PHP
//! still serves (`AuthenticatedSessionController`, `LoginRequest` and the `web` guard).

use std::time::{Duration, Instant};

use futago_laravel::identity;
use futago_laravel::legacy_auth;
use futago_laravel::legacy_rate_limiter::RateLimiter;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php;
use laravel::hash::{self, PasswordHash};
use laravel::http::{Redirect, Request, StatusCode};
use laravel::model::{model, update};
use laravel::prelude::*;
use laravel::task;
use laravel::validation::{InvalidInput, ValidationError};
use serde_json::{Value, json};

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
    verify_csrf(config, &session, &request, &sent)?;

    let signed_in = current_user(config, &mut session, &request).await?;
    let (redirect, recaller) = if signed_in.is_some() {
        (Redirect::to(DASHBOARD), None)
    } else {
        log_in(config, &mut session, &request, &sent).await?
    };
    respond(config, session, redirect.into_response(), recaller).await
}

/// `POST /logout`: CSRF, `auth`, then `Auth::guard('web')->logout()`, `session()->invalidate()`,
/// `regenerateToken()` and `redirect('/')`.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    verify_csrf(config, &session, &request, &sent)?;

    let Some(mut user) = current_user(config, &mut session, &request).await? else {
        let response = unauthenticated(&mut session, &request);
        return respond(config, session, response, None).await;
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
    respond(
        config,
        session,
        Redirect::to("/").into_response(),
        forgotten,
    )
    .await
}

/// `VerifyCsrfToken`. Without a PHP session cookie, `legacy_csrf` already ran laravel-rust's check.
fn verify_csrf(
    config: &LegacyConfig,
    session: &LegacySession,
    request: &Request,
    sent: &SentFields,
) -> laravel::Result<()> {
    let token = sent.token.as_ref().and_then(Value::as_str);
    if session.from_cookie() && !session.tokens_match(config, request, token) {
        laravel::abort!(419, "CSRF token mismatch.");
    }
    Ok(())
}

/// Saves the PHP session and sends its cookies, and the `remember_web_*` one, with the response.
async fn respond(
    config: &LegacyConfig,
    session: LegacySession,
    mut response: Response,
    recaller: Option<String>,
) -> laravel::Result<Response> {
    let mut cookies = session.save(config).await?;
    cookies.extend(recaller);
    legacy_session::attach_cookies(&mut response, &cookies);
    Ok(response)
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

/// The `auth` middleware's answer to a guest: `401` for a client expecting JSON, else
/// `redirect()->guest(route('login'))`, which on a write remembers the previous URL as intended.
/// Not a middleware here: PHP checks the CSRF token first, and the handler does that.
fn unauthenticated(session: &mut LegacySession, request: &Request) -> Response {
    if request.expects_json() {
        let body = Json(json!({ "message": "Unauthenticated." }));
        return (StatusCode::UNAUTHORIZED, body).into_response();
    }
    let intended = previous_url(session, request);
    let mut url = match session.get("url") {
        Some(php::Value::Array(entries)) => entries.clone(),
        _ => Vec::new(),
    };
    url.retain(|(key, _)| *key != php::Key::from("intended"));
    url.push(("intended".into(), intended.into()));
    session.put("url", php::Value::Array(url));
    Redirect::to(LOGIN).into_response()
}

/// `url()->previous()`.
fn previous_url(session: &LegacySession, request: &Request) -> String {
    request
        .header("referer")
        .filter(|referer| !referer.is_empty())
        .or_else(|| session.previous_url())
        .map_or_else(|| request.origin(), str::to_owned)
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
            return Ok((back_with_errors(session, request, sent, errors)?, None));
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
        return Ok((back_with_errors(session, request, sent, errors)?, None));
    }

    let Some(mut user) = attempt(&input).await? else {
        limiter.hit(&throttle_key, DECAY_SECONDS)?;
        let errors =
            InvalidInput::new().with("email", "These credentials do not match our records.");
        return Ok((back_with_errors(session, request, sent, errors)?, None));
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

/// The exception handler's `invalid()`: back to `url()->previous()` with the errors and the old
/// input, without the password, flashed into the PHP session. laravel-rust answers the others: a
/// client expecting JSON, and one without a PHP session cookie, whose form is in a Rust session.
fn back_with_errors(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    errors: InvalidInput,
) -> laravel::Result<Redirect> {
    if request.expects_json() || !session.from_cookie() {
        return Err(ValidationError::Invalid(errors).into());
    }
    let old_input = [
        ("_token", &sent.token),
        ("email", &sent.email),
        ("remember", &sent.remember),
    ]
    .into_iter()
    .filter_map(|(field, value)| Some((field.into(), value.as_ref()?.as_str()?.into())))
    .collect();
    session.flash("_old_input", php::Value::Array(old_input));
    let errors: Vec<_> = errors
        .errors()
        .iter()
        .map(|(field, messages)| (field.clone(), messages.clone()))
        .collect();
    session.flash_errors(&errors);

    Ok(Redirect::to(previous_url(session, request)))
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
