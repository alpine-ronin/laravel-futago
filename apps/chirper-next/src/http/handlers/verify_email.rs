//! The link of the verification email (`VerifyEmailController`), on the PHP app's session.

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_rate_limiter::{self, RateLimiter};
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{Key, Value};
use laravel::http::{Redirect, Request};
use laravel::model::update;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::models::User;

/// `route('dashboard', absolute: false).'?verified=1'`.
const VERIFIED_DASHBOARD: &str = "/dashboard?verified=1";
/// `route('login')`.
const LOGIN: &str = "/login";
/// `throttle:6,1`.
const MAX_ATTEMPTS: i64 = 6;
const DECAY_SECONDS: u64 = 60;

/// `GET /verify-email/{id}/{hash}`: `auth`, `throttle:6,1`, `signed`, then the user's email is
/// marked as verified. Laravel's middleware priority runs `throttle` before `signed`, so a bad
/// link counts as an attempt.
pub async fn update(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;

    let Some(user) = legacy_auth::current_user(
        config,
        &mut session,
        &request,
        |id| User::find(id),
        |user: &User| user.remember_token.as_deref(),
    )
    .await?
    else {
        return refuse_guest(config, session, &request).await;
    };

    let limiter = RateLimiter::new(config);
    // Laravel's key for a signed-in user, shared by every `throttle:<max>,<minutes>` route.
    let throttle_key = legacy_rate_limiter::sha1_hex(&user.id.to_string());
    let response = if limiter.too_many_attempts(&throttle_key, MAX_ATTEMPTS)? {
        legacy_rate_limiter::too_many_attempts(MAX_ATTEMPTS, limiter.available_in(&throttle_key)?)
    } else {
        let attempts = limiter.hit(&throttle_key, DECAY_SECONDS)?;
        // As in PHP, a refused link's error page has the limit's headers and the session too.
        let mut response = verify_user(config, &mut session, &request, user)
            .await
            .map_or_else(IntoResponse::into_response, IntoResponse::into_response);
        legacy_rate_limiter::add_limit_headers(
            &mut response,
            MAX_ATTEMPTS,
            (MAX_ATTEMPTS - attempts).max(0),
        );
        response
    };
    if !has_php_session(&session) {
        // Only the signed identity: the next form is in a Rust session, which a PHP session
        // cookie would replace.
        return Ok(response);
    }
    legacy_form::respond(config, session, response, None).await
}

/// `signed`, `EmailVerificationRequest::authorize`, then the controller. Its `Verified` event has
/// no listener in the PHP app.
async fn verify_user(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
    mut user: User,
) -> laravel::Result<Redirect> {
    if !has_valid_signature(config, request) {
        laravel::abort!(403, "Invalid signature.");
    }
    let is_users_link = request.route("id") == Some(user.id.to_string().as_str())
        && request.route("hash") == Some(legacy_rate_limiter::sha1_hex(&user.email).as_str());
    if !is_users_link {
        laravel::abort!(403, "This action is unauthorized.");
    }

    if user.email_verified_at.is_none() {
        // Whole seconds, as PHP writes them: PostgreSQL would round the fraction up.
        let now = Timestamp::from_second(laravel::now().timestamp().as_second())?;
        update!(user {
            email_verified_at: Some(now),
        })
        .await?;
    }
    let target = session
        .pull_intended()
        .unwrap_or_else(|| VERIFIED_DASHBOARD.to_owned());
    Ok(Redirect::to(target))
}

/// `UrlGenerator::hasValidSignature`, with the PHP app's key. Not laravel-rust's
/// `ValidateSignature`, which checks the Rust app's own signatures.
fn has_valid_signature(config: &LegacyConfig, request: &Request) -> bool {
    let mut signed = Vec::new();
    let mut signature = "";
    let mut expires = None;
    for parameter in request.uri().query().unwrap_or_default().split('&') {
        let (name, value) = parameter.split_once('=').unwrap_or((parameter, ""));
        if name == "signature" {
            signature = value;
            continue;
        }
        if name == "expires" {
            expires = Some(value);
        }
        signed.push(parameter);
    }

    let url = request.url();
    let original = format!("{}?{}", url.trim_end_matches('/'), signed.join("&"));
    let expected = config.url_signature(original.trim_end_matches('?'));
    // Comparing HMACs of both keeps the time taken from telling how much of it matches.
    let is_correct = config.url_signature(&expected) == config.url_signature(signature);

    let now = laravel::now().timestamp().as_second();
    is_correct && expires.is_none_or(|expires| expires.parse().is_ok_and(|at: i64| now <= at))
}

/// Whether the browser has a PHP session, or the remember cookie just opened one.
fn has_php_session(session: &LegacySession) -> bool {
    session.from_cookie() || legacy_auth::user_id(session).is_some()
}

/// The `auth` middleware's answer to a guest. Not `legacy_form::unauthenticated`, which is for
/// writes: on a `GET`, the intended URL is the requested one, so the link works after the login.
async fn refuse_guest(
    config: &LegacyConfig,
    mut session: LegacySession,
    request: &Request,
) -> laravel::Result<Response> {
    if request.expects_json() {
        laravel::abort!(401, "Unauthenticated.");
    }
    let response = Redirect::to(LOGIN).into_response();
    if !has_php_session(&session) {
        // The login form they are sent to is in a Rust session: a PHP session cookie would make
        // its CSRF token fail.
        return Ok(response);
    }

    let mut url = session
        .get("url")
        .and_then(Value::as_array)
        .map(<[_]>::to_vec)
        .unwrap_or_default();
    url.retain(|(key, _)| *key != Key::from("intended"));
    url.push((Key::from("intended"), Value::from(request.full_url())));
    session.put("url", Value::Array(url));
    legacy_form::respond(config, session, response, None).await
}
