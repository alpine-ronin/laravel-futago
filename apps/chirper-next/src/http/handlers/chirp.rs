//! The chirps (`ChirpController`), on the PHP app's session.

use std::collections::BTreeMap;

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{self, Key, Value};
use laravel::http::{Redirect, Request};
use laravel::prelude::*;

use crate::models::{Chirp, User};

/// `route('login')`.
const LOGIN: &str = "/login";
/// `route('verification.notice')`.
const VERIFICATION_NOTICE: &str = "/verify-email";
/// `Model::$perPage`.
const PER_PAGE: u64 = 15;

/// `GET /chirps`: `auth`, `verified`, then the form and a page of chirps, the latest first.
/// `ChirpPolicy::viewAny` allows everyone.
pub async fn index(request: Request) -> laravel::Result<Response> {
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

    let chirps = Chirp::query()
        .with(Chirp::creator)
        .order_by(Chirp::created_at.desc())
        .paginate(PER_PAGE)
        .await?;
    let page = view(
        "chirps.index",
        data! { user, chirps, current_route => "chirps.index" },
    );

    if !has_php_session(&session) {
        // Only the signed identity: the form is in a Rust session, which a PHP session cookie
        // would replace.
        return Ok(page.into_response());
    }
    show_php_session(&session, &request)?;
    legacy_form::respond(config, session, page.into_response(), None).await
}

/// Whether the browser has a PHP session, or the remember cookie just opened one.
fn has_php_session(session: &LegacySession) -> bool {
    session.from_cookie() || legacy_auth::user_id(session).is_some()
}

/// `redirect()->guest($path)` on a `GET`: the intended URL is the requested one.
async fn redirect_guest(
    config: &LegacyConfig,
    mut session: LegacySession,
    request: &Request,
    path: &str,
) -> laravel::Result<Response> {
    let response = Redirect::to(path).into_response();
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

/// Gives this request's views the PHP session's CSRF token, which the posted form is checked
/// against, and the errors and old input flashed there.
fn show_php_session(session: &LegacySession, request: &Request) -> laravel::Result<()> {
    let view_session = request.session()?;
    view_session.put("_token", session.token());
    let errors = BTreeMap::from([("message", flashed_errors(session, "message"))]);
    view_session.now("errors", BTreeMap::from([("default", errors)]));
    let old_message = session
        .get("_old_input")
        .and_then(|input| input.get("message"))
        .and_then(Value::as_str);
    view_session.now("_old_input", BTreeMap::from([("message", old_message)]));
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
