//! The password reset link request screen and form (`PasswordResetLinkController`), on the PHP
//! app's session.

use futago_laravel::identity;
use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php;
use futago_laravel::reset_password::{self, Status};
use laravel::http::{Redirect, Request};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidationError};
use serde_json::Value;

use crate::models::User;

/// `route('dashboard')`.
const DASHBOARD: &str = "/dashboard";

/// The rules of `PasswordResetLinkController::store`.
#[laravel::input]
#[validate(anyone)]
struct ResetLinkInput {
    #[validate(required, email)]
    email: String,
}

/// The fields read before validation, of any type: the CSRF field and the old input.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    token: Option<Value>,
    email: Option<Value>,
}

/// Laravel's `guest` middleware sends a signed-in user to `route('dashboard')`.
pub async fn create(request: Request) -> Response {
    if identity::user_id(&request).is_ok() {
        return Redirect::to(DASHBOARD).into_response();
    }

    view("auth.forgot_password", ()).into_response()
}

/// `POST /forgot-password`: CSRF, `guest`, validation, `Password::sendResetLink` and `back()` with
/// its status or error.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    legacy_form::verify_csrf(config, &session, &request, sent.token.as_ref())?;

    if is_signed_in(config, &mut session, &request).await? {
        let response = Redirect::to(DASHBOARD).into_response();
        return legacy_form::respond(config, session, response, None).await;
    }

    let redirect = match request.validate::<ResetLinkInput>().await {
        Ok(input) => {
            let status = reset_password::send_reset_link(&input.email).await?;
            if !session.from_cookie() {
                // The form is in a Rust session: sending a PHP session cookie would replace it
                // and lose the flash.
                return Ok(back_in_rust_session(&session, &request, status).into_response());
            }
            back(&mut session, &request, &input.email, status)
        }
        Err(ValidationError::Invalid(errors)) => {
            let old_input = [
                ("_token", sent.token.as_ref()),
                ("email", sent.email.as_ref()),
            ];
            legacy_form::back_with_errors(&mut session, &request, &old_input, errors)?
        }
        Err(ValidationError::Failed(error)) => return Err(error),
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

/// `back()->with('status', ...)`, or `back()->withInput(...)->withErrors(...)`. Not
/// `legacy_form::back_with_errors`: the controller redirects a client expecting JSON too.
fn back(session: &mut LegacySession, request: &Request, email: &str, status: Status) -> Redirect {
    if status == Status::Sent {
        session.flash("status", status.message().into());
    } else {
        let old_input = vec![("email".into(), email.into())];
        session.flash("_old_input", php::Value::Array(old_input));
        session.flash_errors(&[("email".to_owned(), vec![status.message().to_owned()])]);
    }
    Redirect::to(legacy_form::previous_url(session, request))
}

/// [`back`] for a client without a PHP session cookie.
fn back_in_rust_session(session: &LegacySession, request: &Request, status: Status) -> Redirect {
    let redirect = Redirect::to(legacy_form::previous_url(session, request));
    if status == Status::Sent {
        redirect.with("status", status.message())
    } else {
        redirect
            .with_input(request)
            .with_errors(InvalidInput::new().with("email", status.message()))
    }
}
