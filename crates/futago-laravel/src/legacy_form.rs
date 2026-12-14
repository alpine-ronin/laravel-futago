//! What every Blade form route on the PHP app's session repeats around its own work: the CSRF
//! check, the `auth` middleware's answer to a guest, the redirect back with errors and old input,
//! and saving the session with the response.

use laravel::http::{Redirect, Request, Response};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidationError};
use serde_json::Value as Json;

use crate::legacy_session::{self, LegacyConfig, LegacySession};
use crate::php;

/// `VerifyCsrfToken`, with the `_token` field the handler read from the body. Without a PHP
/// session cookie, `legacy_csrf` already ran laravel-rust's check.
///
/// # Errors
///
/// `419` when the session came from a PHP cookie and the token doesn't match it.
pub fn verify_csrf(
    config: &LegacyConfig,
    session: &LegacySession,
    request: &Request,
    token: Option<&Json>,
) -> laravel::Result<()> {
    if session.from_cookie() && !session.tokens_match(config, request, token.and_then(Json::as_str)) {
        laravel::abort!(419, "CSRF token mismatch.");
    }
    Ok(())
}

/// Saves the PHP session and sends its cookies, and any other PHP cookie, with the response.
///
/// # Errors
///
/// When the session file can't be written.
pub async fn respond(
    config: &LegacyConfig,
    session: LegacySession,
    mut response: Response,
    cookies: impl IntoIterator<Item = String>,
) -> laravel::Result<Response> {
    let mut all = session.save(config).await?;
    all.extend(cookies);
    legacy_session::attach_cookies(&mut response, &all);
    Ok(response)
}

/// `url()->previous()`: the `Referer`, else the session's previous URL, else the app's root.
#[must_use]
pub fn previous_url(session: &LegacySession, request: &Request) -> String {
    request
        .header("referer")
        .filter(|referer| !referer.is_empty())
        .or_else(|| session.previous_url())
        .map_or_else(|| request.origin(), str::to_owned)
}

/// The exception handler's `invalid()`: back to `url()->previous()` with the errors and the old
/// input flashed into the PHP session. `old_input` lists the fields to keep, never a password;
/// fields that aren't strings are left out, as `old()` would print nothing for them.
/// laravel-rust answers the others: a client expecting JSON, and one without a PHP session
/// cookie, whose form is in a Rust session.
///
/// # Errors
///
/// The validation error itself for the cases laravel-rust answers.
pub fn back_with_errors(
    session: &mut LegacySession,
    request: &Request,
    old_input: &[(&str, Option<&Json>)],
    errors: InvalidInput,
) -> laravel::Result<Redirect> {
    if request.expects_json() || !session.from_cookie() {
        return Err(ValidationError::Invalid(errors).into());
    }
    let old_input = old_input
        .iter()
        .filter_map(|&(field, value)| Some((field.into(), value?.as_str()?.into())))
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

/// The `auth` middleware's answer to a guest on a write: `401` for a client expecting JSON, else
/// `redirect()->guest($login)`, which on a write remembers the previous URL as the intended one.
/// Not a middleware: PHP checks the CSRF token first, and the handler does that.
///
/// # Errors
///
/// `401` for a client expecting JSON.
pub fn unauthenticated(session: &mut LegacySession, request: &Request, login: &str) -> laravel::Result<Response> {
    if request.expects_json() {
        laravel::abort!(401, "Unauthenticated.");
    }
    let intended = previous_url(session, request);
    let mut url = match session.get("url") {
        Some(php::Value::Array(entries)) => entries.clone(),
        _ => Vec::new(),
    };
    url.retain(|(key, _)| *key != php::Key::from("intended"));
    url.push(("intended".into(), intended.into()));
    session.put("url", php::Value::Array(url));
    Ok(Redirect::to(login).into_response())
}
