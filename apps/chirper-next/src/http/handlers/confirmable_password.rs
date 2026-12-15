//! The password confirmation screen (`ConfirmablePasswordController`), on the PHP app's session.

use std::collections::BTreeMap;

use futago_laravel::identity;
use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{self, Key, Value};
use laravel::http::{Redirect, Request};
use laravel::prelude::*;

use crate::models::User;

/// `route('login')`.
const LOGIN: &str = "/login";

/// `GET /confirm-password`: `auth`, then the form.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;

    if !is_signed_in(config, &mut session, &request).await? {
        return guest(config, session, &request).await;
    }
    if !session.from_cookie() && legacy_auth::user_id(&session).is_none() {
        // Only the signed identity: the form is in a Rust session, which a PHP session cookie
        // would replace.
        return Ok(view("auth.confirm_password", ()).into_response());
    }

    show_php_session(&session, &request)?;
    let response = view("auth.confirm_password", ()).into_response();
    legacy_form::respond(config, session, response, None).await
}

/// `SessionGuard::check()`: the proxy's signed identity, else the session's user, else a valid
/// `remember_web_*` cookie, which signs the user into the session as PHP does.
async fn is_signed_in(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
) -> laravel::Result<bool> {
    if let Ok(id) = identity::user_id(request) {
        return Ok(User::find(id).await?.is_some());
    }
    if let Some(id) = legacy_auth::user_id(session)
        && User::find(id).await?.is_some()
    {
        return Ok(true);
    }
    let Some(recaller) = legacy_auth::recaller(config, request) else {
        return Ok(false);
    };
    let remembered = User::find(recaller.id)
        .await?
        .filter(|user| recaller.matches(user.remember_token.as_deref()));
    if let Some(user) = &remembered {
        legacy_auth::log_in(session, user.id);
    }
    Ok(remembered.is_some())
}

/// The `auth` middleware's answer to a guest. Not `legacy_form::unauthenticated`, which is for
/// writes: on a `GET`, the intended URL is the requested one.
async fn guest(
    config: &LegacyConfig,
    mut session: LegacySession,
    request: &Request,
) -> laravel::Result<Response> {
    if request.expects_json() {
        laravel::abort!(401, "Unauthenticated.");
    }
    let response = Redirect::to(LOGIN).into_response();
    if !session.from_cookie() {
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

/// Gives this request's views the PHP session's CSRF token, which the posted form is checked
/// against, and the errors flashed there.
fn show_php_session(session: &LegacySession, request: &Request) -> laravel::Result<()> {
    let view_session = request.session()?;
    view_session.put("_token", session.token());
    let errors = BTreeMap::from([("password", flashed_errors(session, "password"))]);
    view_session.now("errors", BTreeMap::from([("default", errors)]));
    Ok(())
}

/// `$errors->get($field)` on the `ViewErrorBag` of the PHP session.
fn flashed_errors<'a>(session: &'a LegacySession, field: &str) -> Vec<&'a str> {
    session
        .get("errors")
        .and_then(|errors| property(errors, "\0*\0bags"))
        .and_then(|bags| bags.get("default"))
        .and_then(|bag| property(bag, "\0*\0messages"))
        .and_then(|messages| messages.get(field))
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|(_, message)| message.as_str())
        .collect()
}

/// A property of a PHP object, by its serialized name.
fn property<'a>(object: &'a Value, name: &str) -> Option<&'a Value> {
    match object {
        Value::Object(_, properties) => php::lookup(properties, name),
        _ => None,
    }
}
