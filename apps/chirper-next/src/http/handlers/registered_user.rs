//! The registration screen and form (`RegisteredUserController`), on the PHP app's session.

use futago_laravel::identity;
use futago_laravel::legacy_auth;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php;
use futago_laravel::verify_email;
use laravel::hash::Password;
use laravel::http::{Redirect, Request};
use laravel::model::create;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidationError};
use serde_json::Value;

use crate::models::User;

/// `route('dashboard')`.
const DASHBOARD: &str = "/dashboard";

/// The rules of `RegisteredUserController::store`.
#[laravel::input]
#[validate(anyone)]
struct RegisterInput {
    #[validate(required, max_length(255))]
    name: String,
    #[validate(required, lowercase, email, max_length(255), unique(User::email))]
    email: String,
    #[validate(required, confirmed, password)]
    password: Password,
}

/// The fields read before validation, of any type: the CSRF field and the old input.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    token: Option<Value>,
    name: Option<Value>,
    email: Option<Value>,
}

/// Laravel's `guest` middleware sends a signed-in user to `route('dashboard')`.
pub async fn create(request: Request) -> Response {
    if identity::user_id(&request).is_ok() {
        return Redirect::to(DASHBOARD).into_response();
    }

    view("auth.register", ()).into_response()
}

/// `POST /register`: CSRF, `guest`, validation, `User::create`, the `Registered` event's
/// verification email, `Auth::login` and `redirect(route('dashboard'))`.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    let token = sent.token.as_ref().and_then(Value::as_str);
    // Without a PHP session cookie, `legacy_csrf` already ran laravel-rust's check.
    if session.from_cookie() && !session.tokens_match(config, &request, token) {
        laravel::abort!(419, "CSRF token mismatch.");
    }

    let redirect = if is_signed_in(config, &mut session, &request).await? {
        Redirect::to(DASHBOARD)
    } else {
        register(config, &mut session, &request, &sent).await?
    };

    let cookies = session.save(config).await?;
    let mut response = redirect.into_response();
    legacy_session::attach_cookies(&mut response, &cookies);
    Ok(response)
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

/// Creates the user and signs them in, or sends the form back with its errors.
async fn register(
    config: &LegacyConfig,
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
) -> laravel::Result<Redirect> {
    let input = match request.validate::<RegisterInput>().await {
        Ok(input) => input,
        Err(ValidationError::Invalid(errors)) => {
            return back_with_errors(session, request, sent, errors);
        }
        Err(ValidationError::Failed(error)) => return Err(error),
    };

    let user = create!(User {
        name: input.name,
        email: input.email,
        password: input.password,
    })
    .await?;
    verify_email::send(config, user.id, &user.email).await?;
    legacy_auth::log_in(session, user.id);

    Ok(Redirect::to(DASHBOARD))
}

/// The exception handler's `invalid()`: back to `url()->previous()` with the errors and the old
/// input, without the passwords, flashed into the PHP session. laravel-rust answers the others: a
/// client expecting JSON, and one without a PHP session cookie, whose form is in a Rust session.
fn back_with_errors(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    errors: InvalidInput,
) -> laravel::Result<Redirect> {
    if request.expects_json() || !session.from_cookie() {
        return Err(ValidationError::Invalid(errors).into());
    }
    let old_input = [
        ("_token", &sent.token),
        ("name", &sent.name),
        ("email", &sent.email),
    ]
    .into_iter()
    .filter_map(|(field, value)| Some((field.into(), value.as_ref()?.as_str()?.into())))
    .collect();
    session.flash("_old_input", php::Value::Array(old_input));
    let errors: Vec<_> = errors
        .errors()
        .iter()
        .map(|(field, messages)| (field.clone(), messages.clone()))
        .collect();
    session.flash_errors(&errors);

    let previous = request
        .header("referer")
        .filter(|referer| !referer.is_empty())
        .or_else(|| session.previous_url())
        .map_or_else(|| request.origin(), str::to_owned);
    Ok(Redirect::to(previous))
}
