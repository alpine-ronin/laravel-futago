//! The "resend the verification email" forms (`EmailVerificationNotificationController`), on the
//! PHP app's session.

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_rate_limiter::RateLimiter;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::verify_email;
use laravel::http::{Redirect, Request};
use laravel::prelude::*;
use serde_json::Value as Json;

use crate::models::User;

/// `route('dashboard', absolute: false)`.
const DASHBOARD: &str = "/dashboard";
/// `route('login')`.
const LOGIN: &str = "/login";
/// `throttle:6,1`.
const MAX_ATTEMPTS: i64 = 6;
const DECAY_SECONDS: u64 = 60;

/// The posted fields, of any type: PHP has no validation rule here.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    token: Option<Json>,
}

/// `POST /email/verification-notification`: CSRF, `auth`, `throttle:6,1`, then the email.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    legacy_form::verify_csrf(config, &session, &request, sent.token.as_ref())?;

    let user = legacy_auth::current_user(
        config,
        &mut session,
        &request,
        |id| User::find(id),
        |user: &User| user.remember_token.as_deref(),
    )
    .await?;
    let response = match user {
        None => legacy_form::unauthenticated(&mut session, &request, LOGIN)?,
        Some(user) => throttled_send(config, &mut session, &request, &user).await?,
    };
    if !has_php_session(&session) {
        // The next form is in a Rust session, which a PHP session cookie would replace.
        return Ok(response);
    }
    legacy_form::respond(config, session, response, None).await
}

/// `throttle:6,1` around [`send`].
async fn throttled_send(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
    user: &User,
) -> laravel::Result<Response> {
    let limiter = RateLimiter::new(config);
    // Laravel's key for a signed-in user, shared by every `throttle:<max>,<minutes>` route.
    let key = sha1_hex(config, &user.id.to_string());
    if limiter.too_many_attempts(&key, MAX_ATTEMPTS)? {
        return Ok(too_many_attempts(limiter.available_in(&key)?));
    }
    let attempts = limiter.hit(&key, DECAY_SECONDS)?;
    // As in PHP, the error page of a failed send has the limit's headers and the session too.
    let mut response = send(config, session, request, user)
        .await
        .map_or_else(IntoResponse::into_response, IntoResponse::into_response);
    add_limit_headers(&mut response, (MAX_ATTEMPTS - attempts).max(0));
    Ok(response)
}

/// `EmailVerificationNotificationController::store`.
async fn send(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
    user: &User,
) -> laravel::Result<Redirect> {
    if user.email_verified_at.is_some() {
        let target = session
            .pull_intended()
            .unwrap_or_else(|| DASHBOARD.to_owned());
        return Ok(Redirect::to(target));
    }

    verify_email::send(config, user.id, &user.email).await?;

    if !has_php_session(session) {
        return Ok(Redirect::back().with("status", "verification-link-sent"));
    }
    session.flash("status", "verification-link-sent".into());
    Ok(Redirect::to(legacy_form::previous_url(session, request)))
}

/// PHP's `sha1($text)`, read from the `{hash}` `verification_url` gives an address: the shared
/// code has no other access to it.
fn sha1_hex(config: &LegacyConfig, text: &str) -> String {
    let url = verify_email::verification_url(config, 0, text);
    let path = url.split('?').next().unwrap_or_default();
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

/// `ThrottleRequestsException`, with its headers.
fn too_many_attempts(retry_after: u64) -> Response {
    let mut response = laravel::abort_with(429, "Too Many Attempts.").into_response();
    add_limit_headers(&mut response, 0);
    let headers = response.headers_mut();
    headers.insert("retry-after", retry_after.into());
    let now = laravel::now().timestamp().as_second();
    let reset = now.saturating_add_unsigned(retry_after);
    headers.insert("x-ratelimit-reset", reset.into());
    response
}

fn add_limit_headers(response: &mut Response, remaining: i64) {
    let headers = response.headers_mut();
    headers.insert("x-ratelimit-limit", MAX_ATTEMPTS.into());
    headers.insert("x-ratelimit-remaining", remaining.into());
}

/// Whether the browser has a PHP session, or the remember cookie just opened one.
fn has_php_session(session: &LegacySession) -> bool {
    session.from_cookie() || legacy_auth::user_id(session).is_some()
}
