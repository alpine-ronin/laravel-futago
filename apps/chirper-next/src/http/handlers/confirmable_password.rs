//! The password confirmation screen and form (`ConfirmablePasswordController`), on the PHP app's
//! session.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use futago_laravel::identity;
use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{self, Key, Value};
use laravel::hash;
use laravel::http::{Redirect, Request};
use laravel::prelude::*;
use laravel::task;
use laravel::validation::InvalidInput;
use serde_json::Value as Json;

use crate::models::User;

/// `route('dashboard', absolute: false)`.
const DASHBOARD: &str = "/dashboard";
/// `route('login')`.
const LOGIN: &str = "/login";
/// `SessionGuard::hasValidCredentials`'s timebox: a failure never answers sooner.
const FAILED_ATTEMPT_TIME: Duration = Duration::from_millis(200);

/// The posted fields, of any type: PHP has no validation rule here.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    token: Option<Json>,
    password: Option<Json>,
}

/// `GET /confirm-password`: `auth`, then the form.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;

    if current_user(config, &mut session, &request)
        .await?
        .is_none()
    {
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

/// `POST /confirm-password`: CSRF, `auth`, `Auth::guard('web')->validate()`, then
/// `auth.password_confirmed_at` and `redirect()->intended(route('dashboard'))`.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    legacy_form::verify_csrf(config, &session, &request, sent.token.as_ref())?;

    let Some(user) = current_user(config, &mut session, &request).await? else {
        let response = legacy_form::unauthenticated(&mut session, &request, LOGIN)?;
        if !session.from_cookie() {
            // As in `guest`: the login form is in a Rust session.
            return Ok(response);
        }
        return legacy_form::respond(config, session, response, None).await;
    };

    let redirect = if is_password_of(&user, sent.password.as_ref()).await {
        let now = laravel::now().timestamp().as_second();
        put_nested(
            &mut session,
            "auth",
            "password_confirmed_at",
            Value::Int(now),
        );
        let target = session
            .pull_intended()
            .unwrap_or_else(|| DASHBOARD.to_owned());
        Redirect::to(target)
    } else {
        let errors = InvalidInput::new().with("password", "The provided password is incorrect.");
        let old_input = [("_token", sent.token.as_ref())];
        legacy_form::back_with_errors(&mut session, &request, &old_input, errors)?
    };
    legacy_form::respond(config, session, redirect.into_response(), None).await
}

/// `SessionGuard::hasValidCredentials`. Unlike `Auth::attempt`, it never rehashes the password.
async fn is_password_of(user: &User, password: Option<&Json>) -> bool {
    let started = Instant::now();
    if let Some(password) = password.and_then(Json::as_str)
        && hash::check(password, user.password.as_str()).await
    {
        return true;
    }
    task::sleep(FAILED_ATTEMPT_TIME.saturating_sub(started.elapsed())).await;
    false
}

/// `SessionGuard::user()`: the proxy's signed identity, else the session's user, else a valid
/// `remember_web_*` cookie, which signs the user into the session as PHP does.
async fn current_user(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
) -> laravel::Result<Option<User>> {
    if let Ok(id) = identity::user_id(request) {
        return User::find(id).await;
    }
    if let Some(id) = legacy_auth::user_id(session)
        && let Some(user) = User::find(id).await?
    {
        return Ok(Some(user));
    }
    let Some(recaller) = legacy_auth::recaller(config, request) else {
        return Ok(None);
    };
    let remembered = User::find(recaller.id)
        .await?
        .filter(|user| recaller.matches(user.remember_token.as_deref()));
    if let Some(user) = &remembered {
        legacy_auth::log_in(session, user.id);
    }
    Ok(remembered)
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

    let intended = Value::from(request.full_url());
    put_nested(&mut session, "url", "intended", intended);
    legacy_form::respond(config, session, response, None).await
}

/// `session()->put("$group.$key", $value)`.
fn put_nested(session: &mut LegacySession, group: &str, key: &str, value: Value) {
    let mut entries = session
        .get(group)
        .and_then(Value::as_array)
        .map(<[_]>::to_vec)
        .unwrap_or_default();
    entries.retain(|(entry, _)| *entry != Key::from(key));
    entries.push((Key::from(key), value));
    session.put(group, Value::Array(entries));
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
