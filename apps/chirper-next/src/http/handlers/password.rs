//! The profile page's password form (`PasswordController`), on the PHP app's session.

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacySession};
use futago_laravel::php::{Key, Value};
use laravel::hash::{self, Password};
use laravel::http::{Redirect, Request};
use laravel::model::update;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidationError};
use serde_json::Value as Json;

use crate::models::User;

/// `route('login')`.
const LOGIN: &str = "/login";
/// The bag of `validateWithBag`, which keeps these errors out of the profile page's other forms.
const ERROR_BAG: &str = "updatePassword";

/// The rules of `PasswordController::update`, but `current_password`: laravel-rust's rule doesn't
/// know the PHP session's user. [`validate`] checks it.
#[laravel::input]
#[validate(anyone)]
struct PasswordInput {
    #[validate(required)]
    current_password: String,
    #[validate(required, password, confirmed)]
    password: Password,
}

/// The fields read before validation, of any type: the CSRF field, the old input and the password
/// to check.
#[laravel::input]
struct SentFields {
    #[serde(rename = "_token")]
    token: Option<Json>,
    #[serde(rename = "_method")]
    method: Option<Json>,
    current_password: Option<Json>,
}

/// `PUT /password`: CSRF, `auth`, validation, then the new password.
pub async fn update(request: Request) -> laravel::Result<Response> {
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
        Some(user) => update_password(&mut session, &request, &sent, user)
            .await?
            .into_response(),
    };
    if !has_php_session(&session) {
        // The next form is in a Rust session, which a PHP session cookie would replace.
        return Ok(response);
    }
    legacy_form::respond(config, session, response, None).await
}

/// Changes the user's password, or sends the form back with its errors.
async fn update_password(
    session: &mut LegacySession,
    request: &Request,
    sent: &SentFields,
    mut user: User,
) -> laravel::Result<Redirect> {
    let input = match validate(request, sent, &user).await {
        Ok(input) => input,
        Err(ValidationError::Invalid(errors)) => {
            let old_input = [
                ("_token", sent.token.as_ref()),
                ("_method", sent.method.as_ref()),
            ];
            let redirect = legacy_form::back_with_errors(session, request, &old_input, errors)?;
            name_error_bag(session);
            return Ok(redirect);
        }
        Err(ValidationError::Failed(error)) => return Err(error),
    };

    update!(user {
        password: input.password,
    })
    .await?;

    if !has_php_session(session) {
        return Ok(Redirect::back().with("status", "password-updated"));
    }
    session.flash("status", "password-updated".into());
    Ok(Redirect::to(legacy_form::previous_url(session, request)))
}

/// `validateWithBag('updatePassword', ...)`. As in PHP, a wrong current password is reported along
/// with the new one's errors, and first.
async fn validate(
    request: &Request,
    sent: &SentFields,
    user: &User,
) -> Result<PasswordInput, ValidationError> {
    let result = request.validate::<PasswordInput>().await;
    let is_refused = matches!(
        &result,
        Err(ValidationError::Invalid(errors)) if errors.errors().contains_key("current_password")
    );
    let mut errors = InvalidInput::new();
    if !is_refused
        && let Some(password) = sent.current_password.as_ref().and_then(Json::as_str)
        && !hash::check(password, user.password.as_str()).await
    {
        errors = errors.with("current_password", "The password is incorrect.");
    }

    match result {
        Ok(input) if errors.is_empty() => return Ok(input),
        Ok(_) => {}
        Err(ValidationError::Invalid(others)) => {
            for (field, messages) in others.errors() {
                for message in messages {
                    errors = errors.with(field.as_str(), message.as_str());
                }
            }
        }
        Err(error) => return Err(error),
    }
    Err(ValidationError::Invalid(errors.for_form(ERROR_BAG)))
}

/// Moves the errors `legacy_form::back_with_errors` just flashed from the `default` bag, the only
/// one it knows, to [`ERROR_BAG`].
fn name_error_bag(session: &mut LegacySession) {
    let Some(Value::Object(class, mut properties)) = session.get("errors").cloned() else {
        return;
    };
    for (_, bags) in &mut properties {
        if let Value::Array(bags) = bags {
            for (name, _) in bags {
                *name = Key::from(ERROR_BAG);
            }
        }
    }
    session.put("errors", Value::Object(class, properties));
}

/// Whether the browser has a PHP session, or the remember cookie just opened one.
fn has_php_session(session: &LegacySession) -> bool {
    session.from_cookie() || legacy_auth::user_id(session).is_some()
}
