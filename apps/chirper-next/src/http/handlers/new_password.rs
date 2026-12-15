//! The password reset screen and form (`NewPasswordController`), on the PHP app's session.

use std::collections::BTreeMap;

use futago_laravel::identity;
use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacyConfig, LegacySession};
use futago_laravel::php;
use futago_laravel::reset_password::{self, ResetStatus};
use laravel::hash::Password;
use laravel::http::{Redirect, Request};
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidationError};
use serde_json::Value;

use crate::models::User;

/// `route('dashboard')`.
const DASHBOARD: &str = "/dashboard";

/// `route('login')`.
const LOGIN: &str = "/login";

/// The query string of the link `ResetPassword` mails.
#[laravel::query]
struct ResetLinkQuery {
    email: Option<String>,
}

/// The rules of `NewPasswordController::store`.
#[laravel::input]
#[validate(anyone)]
struct NewPasswordInput {
    #[validate(required)]
    token: String,
    #[validate(required, email)]
    email: String,
    #[validate(required, confirmed, password)]
    password: Password,
}

/// The fields read before validation, of any type: the CSRF field and the old input.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    csrf_token: Option<Value>,
    token: Option<Value>,
    email: Option<Value>,
}

/// Laravel's `guest` middleware sends a signed-in user to `route('dashboard')`. The token is only
/// checked when the form is posted, as in PHP.
pub async fn create(Params(token): Params<String>, request: Request) -> laravel::Result<Response> {
    if identity::user_id(&request).is_ok() {
        return Ok(Redirect::to(DASHBOARD).into_response());
    }

    let ResetLinkQuery { email } = request.query().await?;
    Ok(view("auth.reset_password", data! { token, email }).into_response())
}

/// `POST /reset-password`: CSRF, `guest`, validation, `Password::reset`, then the login screen
/// with its status, or back to the form with its error.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;
    let sent = request.parse::<SentFields>()?;
    legacy_form::verify_csrf(config, &session, &request, sent.csrf_token.as_ref())?;

    if is_signed_in(config, &mut session, &request).await? {
        let response = Redirect::to(DASHBOARD).into_response();
        return legacy_form::respond(config, session, response, None).await;
    }

    let redirect = match request.validate::<NewPasswordInput>().await {
        Ok(input) => {
            let status =
                reset_password::reset(&input.email, &input.token, input.password.as_str()).await?;
            if !session.from_cookie() {
                // The form is in a Rust session: sending a PHP session cookie would replace it
                // and lose the flash.
                return Ok(redirect_in_rust_session(&input.email, status).into_response());
            }
            redirect(&mut session, &request, &input.email, status)
        }
        Err(ValidationError::Invalid(errors)) => {
            let old_input = [
                ("_token", sent.csrf_token.as_ref()),
                ("token", sent.token.as_ref()),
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

/// `redirect()->route('login')->with('status', ...)`, or
/// `back()->withInput($request->only('email'))->withErrors(...)`. Not
/// `legacy_form::back_with_errors`: the controller redirects a client expecting JSON too.
fn redirect(
    session: &mut LegacySession,
    request: &Request,
    email: &str,
    status: ResetStatus,
) -> Redirect {
    if status == ResetStatus::Reset {
        session.flash("status", status.message().into());
        return Redirect::to(LOGIN);
    }
    let old_input = vec![("email".into(), email.into())];
    session.flash("_old_input", php::Value::Array(old_input));
    session.flash_errors(&[("email".to_owned(), vec![status.message().to_owned()])]);
    Redirect::to(legacy_form::previous_url(session, request))
}

/// [`redirect`] for a client without a PHP session cookie: its previous URL is in the Rust
/// session. Not `with_input`, which would keep the reset token too.
fn redirect_in_rust_session(email: &str, status: ResetStatus) -> Redirect {
    if status == ResetStatus::Reset {
        return Redirect::to(LOGIN).with("status", status.message());
    }
    Redirect::back()
        .with("_old_input", BTreeMap::from([("email", email)]))
        .with_errors(InvalidInput::new().with("email", status.message()))
}
