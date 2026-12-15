//! The user's profile (`ProfileController`), on the PHP app's session.

use std::collections::BTreeMap;

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{self, Key, Value};
use laravel::http::{Redirect, Request};
use laravel::prelude::*;

use crate::models::User;

/// `route('login')`.
const LOGIN: &str = "/login";

/// The messages of each field, in each bag of a `ViewErrorBag`.
type ErrorBags<'a> = BTreeMap<&'a str, BTreeMap<&'a str, Vec<&'a str>>>;

/// `GET /profile`: `auth`, then the profile, password and account deletion forms. An unverified
/// user gets them too.
pub async fn edit(request: Request) -> laravel::Result<Response> {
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

    let page = view(
        "profile.edit",
        data! { user, current_route => "profile.edit" },
    );
    if !has_php_session(&session) {
        // Only the signed identity: the forms are in a Rust session, which a PHP session cookie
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

/// Gives this request's views the PHP session's CSRF token, which the posted forms are checked
/// against, and the status, errors and old input flashed there.
fn show_php_session(session: &LegacySession, request: &Request) -> laravel::Result<()> {
    let view_session = request.session()?;
    view_session.put("_token", session.token());
    view_session.now("status", session.get("status").and_then(Value::as_str));
    view_session.now("errors", flashed_errors(session));
    // As in PHP, `old()` gives its default only when the field is absent: an emptied one is null.
    let old_input: BTreeMap<_, _> = ["name", "email"]
        .into_iter()
        .filter_map(|field| {
            let value = session.get("_old_input")?.get(field)?;
            Some((field, value.as_str()))
        })
        .collect();
    view_session.now("_old_input", old_input);
    Ok(())
}

/// The `ViewErrorBag` of the PHP session: the profile form's errors are in `default`, the others'
/// in `updatePassword` and `userDeletion`.
fn flashed_errors(session: &LegacySession) -> ErrorBags<'_> {
    let bags = session
        .get("errors")
        .and_then(|errors| property(errors, "\0*\0bags"));
    ["default", "updatePassword", "userDeletion"]
        .into_iter()
        .filter_map(|name| {
            let messages = property(bags?.get(name)?, "\0*\0messages")?;
            Some((name, field_messages(messages)))
        })
        .collect()
}

/// The messages of a `MessageBag`, by field.
fn field_messages(messages: &Value) -> BTreeMap<&str, Vec<&str>> {
    [
        "name",
        "email",
        "current_password",
        "password",
        "password_confirmation",
    ]
    .into_iter()
    .filter_map(|field| {
        let messages = messages.get(field)?.as_array()?;
        let messages = messages.iter().filter_map(|(_, message)| message.as_str());
        Some((field, messages.collect()))
    })
    .collect()
}

/// A property of a PHP object, by its serialized name.
fn property<'a>(object: &'a Value, name: &str) -> Option<&'a Value> {
    match object {
        Value::Object(_, properties) => php::lookup(properties, name),
        _ => None,
    }
}
