//! The chirps (`ChirpController`), on the PHP app's session.

use std::collections::BTreeMap;

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{self, Key, Value};
use laravel::http::{Redirect, Request};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::validation::ValidationError;
use laravel::view::View;
use serde_json::Value as Json;

use crate::models::{Chirp, User};

/// `route('chirps.index')`.
const CHIRPS: &str = "/chirps";
/// `route('login')`.
const LOGIN: &str = "/login";
/// `route('verification.notice')`.
const VERIFICATION_NOTICE: &str = "/verify-email";
/// `Model::$perPage`.
const PER_PAGE: u64 = 15;

/// The rules of `ChirpStoreRequest` and `ChirpUpdateRequest`.
#[laravel::input]
#[validate(anyone)]
struct ChirpInput {
    #[validate(required, max_length(255))]
    message: String,
}

/// The fields read before validation, of any type: the CSRF field and the old input.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    token: Option<Json>,
    #[serde(rename = "_method")]
    method: Option<Json>,
    message: Option<Json>,
}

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
        return refuse_guest(config, session, &request).await;
    };
    if user.email_verified_at.is_none() {
        return refuse_unverified(config, session, &request).await;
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
    show_page(config, session, &request, page).await
}

/// `GET /chirps/{chirp}/edit`: the form of one of the user's own chirps. Laravel's middleware
/// priority finds the chirp after `auth` and before `verified`.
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
    let chirp: Chirp = request.model("chirp").await?;
    if user.email_verified_at.is_none() {
        return refuse_unverified(config, session, &request).await;
    }
    // `ChirpPolicy::update`.
    if chirp.creator_id != user.id {
        laravel::abort!(403, "This action is unauthorized.");
    }

    let page = view(
        "chirps.edit",
        data! { user, chirp, current_route => "chirps.edit" },
    );
    show_page(config, session, &request, page).await
}

/// `POST /chirps`: CSRF, `auth`, `verified`, validation, then the user's new chirp, whose `Created`
/// event notifies the others. `ChirpPolicy::create` allows everyone.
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
        Some(user) if user.email_verified_at.is_none() => unverified(&mut session, &request)?,
        Some(user) => create_chirp(&mut session, &request, &sent, &user)
            .await?
            .into_response(),
    };
    finish_write(config, session, response).await
}

/// `PUT|PATCH /chirps/{chirp}`: CSRF, `auth`, the chirp, `verified`, `ChirpPolicy::update`,
/// validation, then the new message.
pub async fn update(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    legacy_form::verify_csrf(config, &session, &request, sent.token.as_ref())?;

    let Some(user) = legacy_auth::current_user(
        config,
        &mut session,
        &request,
        |id| User::find(id),
        |user: &User| user.remember_token.as_deref(),
    )
    .await?
    else {
        let response = legacy_form::unauthenticated(&mut session, &request, LOGIN)?;
        return finish_write(config, session, response).await;
    };
    let chirp: Chirp = request.model("chirp").await?;
    if user.email_verified_at.is_none() {
        let response = unverified(&mut session, &request)?;
        return finish_write(config, session, response).await;
    }
    if chirp.creator_id != user.id {
        laravel::abort!(403, "This action is unauthorized.");
    }

    let response = update_chirp(&mut session, &request, &sent, chirp)
        .await?
        .into_response();
    finish_write(config, session, response).await
}

/// `DELETE /chirps/{chirp}`: CSRF, `auth`, the chirp, `verified`, `ChirpPolicy::delete`, then the
/// deletion.
pub async fn destroy(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    legacy_form::verify_csrf(config, &session, &request, sent.token.as_ref())?;

    let Some(user) = legacy_auth::current_user(
        config,
        &mut session,
        &request,
        |id| User::find(id),
        |user: &User| user.remember_token.as_deref(),
    )
    .await?
    else {
        let response = legacy_form::unauthenticated(&mut session, &request, LOGIN)?;
        return finish_write(config, session, response).await;
    };
    let chirp: Chirp = request.model("chirp").await?;
    if user.email_verified_at.is_none() {
        let response = unverified(&mut session, &request)?;
        return finish_write(config, session, response).await;
    }
    if chirp.creator_id != user.id {
        laravel::abort!(403, "This action is unauthorized.");
    }

    chirp.delete().await?;
    finish_write(config, session, Redirect::to(CHIRPS).into_response()).await
}

/// Creates the chirp, or sends the form back with its errors.
async fn create_chirp(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    user: &User,
) -> laravel::Result<Redirect> {
    let input = match request.validate::<ChirpInput>().await {
        Ok(input) => input,
        Err(error) => return back_to_form(session, request, sent, error),
    };

    create!(Chirp {
        creator_id: user.id,
        message: input.message,
    })
    .await?;
    Ok(Redirect::to(CHIRPS))
}

/// Changes the chirp's message, or sends the form back with its errors.
async fn update_chirp(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    mut chirp: Chirp,
) -> laravel::Result<Redirect> {
    let input = match request.validate::<ChirpInput>().await {
        Ok(input) => input,
        Err(error) => return back_to_form(session, request, sent, error),
    };

    update!(chirp {
        message: input.message
    })
    .await?;
    Ok(Redirect::to(CHIRPS))
}

/// Sends an invalid form back with its errors and old input.
fn back_to_form(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    error: ValidationError,
) -> laravel::Result<Redirect> {
    match error {
        ValidationError::Invalid(errors) => {
            let old_input = [
                ("_token", sent.token.as_ref()),
                ("_method", sent.method.as_ref()),
                ("message", sent.message.as_ref()),
            ];
            legacy_form::back_with_errors(session, request, &old_input, errors)
        }
        ValidationError::Failed(error) => Err(error),
    }
}

/// The `verified` middleware's answer to an unverified user on a write: it redirects as `auth`
/// does, to its own screen.
fn unverified(session: &mut LegacySession, request: &Request) -> laravel::Result<Response> {
    if request.expects_json() {
        laravel::abort!(403, "Your email address is not verified.");
    }
    legacy_form::unauthenticated(session, request, VERIFICATION_NOTICE)
}

/// The response to a write, with the PHP session saved when the browser has one.
async fn finish_write(
    config: &LegacyConfig,
    session: LegacySession,
    response: Response,
) -> laravel::Result<Response> {
    if !has_php_session(&session) {
        // As in `index`: the next form is in a Rust session.
        return Ok(response);
    }
    legacy_form::respond(config, session, response, None).await
}

/// Whether the browser has a PHP session, or the remember cookie just opened one.
fn has_php_session(session: &LegacySession) -> bool {
    session.from_cookie() || legacy_auth::user_id(session).is_some()
}

/// The page, with the PHP session's token, errors and old input when the browser has one.
async fn show_page(
    config: &LegacyConfig,
    session: LegacySession,
    request: &Request,
    page: View,
) -> laravel::Result<Response> {
    if !has_php_session(&session) {
        // Only the signed identity: the form is in a Rust session, which a PHP session cookie
        // would replace.
        return Ok(page.into_response());
    }
    show_php_session(&session, request)?;
    legacy_form::respond(config, session, page.into_response(), None).await
}

/// The `auth` middleware's answer to a guest on a `GET`.
async fn refuse_guest(
    config: &LegacyConfig,
    session: LegacySession,
    request: &Request,
) -> laravel::Result<Response> {
    if request.expects_json() {
        laravel::abort!(401, "Unauthenticated.");
    }
    redirect_guest(config, session, request, LOGIN).await
}

/// The `verified` middleware's answer to an unverified user on a `GET`.
async fn refuse_unverified(
    config: &LegacyConfig,
    session: LegacySession,
    request: &Request,
) -> laravel::Result<Response> {
    if request.expects_json() {
        laravel::abort!(403, "Your email address is not verified.");
    }
    redirect_guest(config, session, request, VERIFICATION_NOTICE).await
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
    // As in PHP, `old()` gives its default only when the field is absent: an emptied one is null.
    let old_message = session
        .get("_old_input")
        .and_then(|input| input.get("message"))
        .map(|message| ("message", message.as_str()));
    view_session.now("_old_input", BTreeMap::from_iter(old_message));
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
