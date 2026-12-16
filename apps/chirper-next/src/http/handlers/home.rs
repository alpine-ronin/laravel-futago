//! The welcome page (the `/` closure of `routes/web.php`), on the PHP app's session.

use futago_laravel::legacy_auth;
use futago_laravel::legacy_form;
use futago_laravel::legacy_session::{self, LegacySession};
use laravel::http::Request;
use laravel::prelude::*;

use crate::models::User;

/// `GET /`: public, its links depend on `Auth::check()`.
pub async fn show(request: Request) -> laravel::Result<Response> {
    let config = legacy_session::require_config()?;
    let mut session = LegacySession::start(config, &request).await;

    let signed_in = legacy_auth::current_user(
        config,
        &mut session,
        &request,
        |id| User::find(id),
        |user: &User| user.remember_token.as_deref(),
    )
    .await?
    .is_some();

    let page = view("welcome", data! { signed_in }).into_response();
    if !session.from_cookie() && legacy_auth::user_id(&session).is_none() {
        // No PHP session, and the remember cookie opened none: a new one would replace the Rust
        // session that holds the CSRF token of the login form.
        return Ok(page);
    }
    legacy_form::respond(config, session, page, None).await
}
