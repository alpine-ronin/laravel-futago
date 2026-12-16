//! The user's profile (`ProfileController`), on the PHP app's session.

use std::collections::BTreeMap;

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php::{self, Key, Value};
use laravel::hash;
use laravel::http::{Redirect, Request};
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, Rule, Rules, ValidatesRequest, ValidationError};
use serde_json::Value as Json;

use crate::models::User;

/// `route('login')`.
const LOGIN: &str = "/login";
/// `route('profile.edit')`.
const PROFILE: &str = "/profile";
/// The bag of `validateWithBag`, whose errors open the deletion modal.
const DELETION_BAG: &str = "userDeletion";

/// The rules of `ProfileUpdateRequest`.
#[laravel::input]
struct ProfileInput {
    #[validate(required, max_length(255))]
    name: String,
    #[validate(required, lowercase, email, max_length(255))]
    email: String,
}

/// The id of the user whose profile is validated, in the request's extensions. Not the `unique`
/// rule's `ignore = user`, which doesn't know the PHP session's user.
#[derive(Clone, Copy)]
struct ProfileOwner(i64);

impl ValidatesRequest for ProfileInput {
    async fn authorize(_request: &Request) -> laravel::Result<bool> {
        Ok(true)
    }

    /// `Rule::unique(User::class)->ignore($this->user()->id)`.
    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        let &ProfileOwner(id) = request.extension().or_abort(401)?;
        let unique = Rule::unique(User::email).ignore(id);
        Ok(rules.field("email", [Rule::from(unique)]))
    }
}

/// The rules of `ProfileController::destroy`, but `current_password`: laravel-rust's rule doesn't
/// know the PHP session's user. [`refuse_deletion`] checks it.
#[laravel::input]
#[validate(anyone)]
struct DeletionInput {
    #[validate(required)]
    password: String,
}

/// The fields read before validation, of any type: the CSRF field and the old input.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    token: Option<Json>,
    #[serde(rename = "_method")]
    method: Option<Json>,
    name: Option<Json>,
    email: Option<Json>,
}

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

/// `PATCH /profile`: CSRF, `auth`, validation, then the new name and email. A new email has to be
/// verified again.
pub async fn update(mut request: Request) -> laravel::Result<Response> {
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
        Some(user) => {
            request.extensions_mut().insert(ProfileOwner(user.id));
            update_profile(&mut session, &request, &sent, user)
                .await?
                .into_response()
        }
    };
    if !has_php_session(&session) {
        // As in `edit`: the next form is in a Rust session.
        return Ok(response);
    }
    legacy_form::respond(config, session, response, None).await
}

/// Changes the user's name and email, or sends the form back with its errors.
async fn update_profile(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    mut user: User,
) -> laravel::Result<Redirect> {
    let input = match request.validate::<ProfileInput>().await {
        Ok(input) => input,
        Err(ValidationError::Invalid(errors)) => {
            let old_input = [
                ("_token", sent.token.as_ref()),
                ("_method", sent.method.as_ref()),
                ("name", sent.name.as_ref()),
                ("email", sent.email.as_ref()),
            ];
            return legacy_form::back_with_errors(session, request, &old_input, errors);
        }
        Err(ValidationError::Failed(error)) => return Err(error),
    };

    let email_verified_at = user.email_verified_at.filter(|_| input.email == user.email);
    update!(user {
        name: input.name,
        email: input.email,
        email_verified_at: email_verified_at,
    })
    .await?;

    let redirect = Redirect::to(PROFILE);
    if !has_php_session(session) {
        return Ok(redirect.with("status", "profile-updated"));
    }
    session.flash("status", "profile-updated".into());
    Ok(redirect)
}

/// `DELETE /profile`: CSRF, `auth`, the password, `Auth::logout()`, then the account's deletion,
/// `session()->invalidate()`, `regenerateToken()` and `Redirect::to('/')`.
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
        return refuse_write(config, session, response).await;
    };
    if let Some(redirect) = refuse_deletion(&mut session, &request, &sent, &user).await? {
        return refuse_write(config, session, redirect.into_response()).await;
    }

    legacy_auth::forget_user(&mut session);
    let forgotten = config
        .request_cookie(&request, legacy_auth::RECALLER_COOKIE)
        .map(|_| config.forget_cookie(legacy_auth::RECALLER_COOKIE));
    let response = match delete_account(user).await {
        Ok(()) => {
            session.invalidate();
            session.regenerate_token();
            Redirect::to("/").into_response()
        }
        // The chirps' foreign key refuses to delete their creator. As in PHP, the user is already
        // signed out then, so the session is saved with the error.
        Err(error) => error.into_response(),
    };
    legacy_form::respond(config, session, response, forgotten).await
}

/// Answers a refused deletion, saving the PHP session if the browser has one.
async fn refuse_write(
    config: &LegacyConfig,
    session: LegacySession,
    response: Response,
) -> laravel::Result<Response> {
    if !has_php_session(&session) {
        // As in `edit`: the next form is in a Rust session.
        return Ok(response);
    }
    legacy_form::respond(config, session, response, None).await
}

/// `validateWithBag('userDeletion', ...)`: the redirect back to the form, unless the password is
/// the user's.
async fn refuse_deletion(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    user: &User,
) -> laravel::Result<Option<Redirect>> {
    let errors = match request.validate::<DeletionInput>().await {
        Ok(input) if hash::check(&input.password, user.password.as_str()).await => return Ok(None),
        Ok(_) => InvalidInput::new().with("password", "The password is incorrect."),
        Err(ValidationError::Invalid(errors)) => errors,
        Err(ValidationError::Failed(error)) => return Err(error),
    };
    let old_input = [
        ("_token", sent.token.as_ref()),
        ("_method", sent.method.as_ref()),
    ];
    let errors = errors.for_form(DELETION_BAG);
    let redirect = legacy_form::back_with_errors(session, request, &old_input, errors)?;
    name_error_bag(session);
    Ok(Some(redirect))
}

/// `SessionGuard::logout`'s new remember token, which outlives a refused deletion, then
/// `$user->delete()`.
async fn delete_account(mut user: User) -> laravel::Result<()> {
    if user
        .remember_token
        .as_deref()
        .is_some_and(|token| !token.is_empty())
    {
        update!(user {
            remember_token: Some(laravel::str::random(60)),
        })
        .await?;
    }
    user.delete().await?;
    Ok(())
}

/// Moves the errors `legacy_form::back_with_errors` just flashed from the `default` bag, the only
/// one it knows, to [`DELETION_BAG`].
fn name_error_bag(session: &mut LegacySession) {
    let Some(Value::Object(class, mut properties)) = session.get("errors").cloned() else {
        return;
    };
    for (_, bags) in &mut properties {
        if let Value::Array(bags) = bags {
            for (name, _) in bags {
                *name = Key::from(DELETION_BAG);
            }
        }
    }
    session.put("errors", Value::Object(class, properties));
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
