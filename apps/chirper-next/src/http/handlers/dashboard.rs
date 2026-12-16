//! The dashboard (the `/dashboard` closure of `routes/web.php`), on the PHP app's session.

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{Key, Value};
use laravel::http::{Redirect, Request};
use laravel::prelude::*;

use crate::models::User;

/// `route('login')`.
const LOGIN: &str = "/login";
/// `route('verification.notice')`.
const VERIFICATION_NOTICE: &str = "/verify-email";

/// `GET /dashboard`: `auth`, `verified`, then the page.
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
        if request.expects_json() {
            laravel::abort!(401, "Unauthenticated.");
        }
        return redirect_guest(config, session, &request, LOGIN).await;
    };
    if user.email_verified_at.is_none() {
        if request.expects_json() {
            laravel::abort!(403, "Your email address is not verified.");
        }
        return redirect_guest(config, session, &request, VERIFICATION_NOTICE).await;
    }

    let page = view("dashboard", data! { user, current_route => "dashboard" });
    if !has_php_session(&session) {
        // Only the signed identity: the logout forms are in a Rust session, which a PHP session
        // cookie would replace.
        return Ok(page.into_response());
    }
    // The posted logout forms are checked against the PHP session's CSRF token.
    request.session()?.put("_token", session.token());
    legacy_form::respond(config, session, page.into_response(), None).await
}

/// Whether the browser has a PHP session, or the remember cookie just opened one.
fn has_php_session(session: &LegacySession) -> bool {
    session.from_cookie() || legacy_auth::user_id(session).is_some()
}

/// `redirect()->guest($path)` on a `GET`: the intended URL is the requested one. Not
/// `legacy_form::unauthenticated`, which is for writes.
async fn redirect_guest(
    config: &LegacyConfig,
    mut session: LegacySession,
    request: &Request,
    path: &str,
) -> laravel::Result<Response> {
    let response = Redirect::to(path).into_response();
    if !has_php_session(&session) {
        // The form they are sent to is in a Rust session: a PHP session cookie would make its
        // CSRF token fail.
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
