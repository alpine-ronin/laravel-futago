//! The registration screen and form (`RegisteredUserController`), on the PHP app's session.

use futago_laravel::identity;
use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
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
    legacy_form::verify_csrf(config, &session, &request, sent.token.as_ref())?;

    let redirect = if is_signed_in(config, &mut session, &request).await? {
        Redirect::to(DASHBOARD)
    } else {
        register(config, &mut session, &request, &sent).await?
    };

    legacy_form::respond(config, session, redirect.into_response(), None).await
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

/// Back to the form with the old input, without the passwords.
fn back_with_errors(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    errors: InvalidInput,
) -> laravel::Result<Redirect> {
    let old_input = [
        ("_token", sent.token.as_ref()),
        ("name", sent.name.as_ref()),
        ("email", sent.email.as_ref()),
    ];
    legacy_form::back_with_errors(session, request, &old_input, errors)
}
