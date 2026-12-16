//! The email verification screen (`EmailVerificationPromptController`), on the PHP app's session.

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{Key, Value};
use laravel::http::{Redirect, Request};
use laravel::prelude::*;

use crate::models::User;

/// `route('dashboard', absolute: false)`.
const DASHBOARD: &str = "/dashboard";
/// `route('login')`.
const LOGIN: &str = "/login";

/// `GET /verify-email`: `auth`, then `redirect()->intended(route('dashboard'))` for a verified
/// user, else the screen.
pub async fn show(request: Request) -> laravel::Result<Response> {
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

    let has_php_session = has_php_session(&session);
    let response = if user.email_verified_at.is_some() {
        let target = session
            .pull_intended()
            .unwrap_or_else(|| DASHBOARD.to_owned());
        Redirect::to(target).into_response()
    } else {
        if has_php_session {
            show_php_session(&session, &request)?;
        }
        view("auth.verify_email", ()).into_response()
    };
    if !has_php_session {
        // Only the signed identity: the forms are in a Rust session, which a PHP session cookie
        // would replace.
        return Ok(response);
    }
    legacy_form::respond(config, session, response, None).await
}

/// Whether the browser has a PHP session, or the remember cookie just opened one.
fn has_php_session(session: &LegacySession) -> bool {
    session.from_cookie() || legacy_auth::user_id(session).is_some()
}

/// The `auth` middleware's answer to a guest. Not `legacy_form::unauthenticated`, which is for
/// writes: on a `GET`, the intended URL is the requested one.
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

/// Gives this request's view the PHP session's CSRF token, which the posted forms are checked
/// against, and the status flashed there.
fn show_php_session(session: &LegacySession, request: &Request) -> laravel::Result<()> {
    let view_session = request.session()?;
    view_session.put("_token", session.token());
    view_session.now("status", session.get("status").and_then(Value::as_str));
    Ok(())
}
