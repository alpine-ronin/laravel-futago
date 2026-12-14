//! The password reset screen (`NewPasswordController`), on the PHP app's session.

use futago_laravel::identity;
use laravel::http::{Redirect, Request};
use laravel::prelude::*;

/// `route('dashboard')`.
const DASHBOARD: &str = "/dashboard";

/// The query string of the link `ResetPassword` mails.
#[laravel::query]
struct ResetLinkQuery {
    email: Option<String>,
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
