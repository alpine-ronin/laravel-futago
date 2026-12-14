//! The registration screen (`RegisteredUserController`).

use futago_laravel::identity;
use laravel::http::{Redirect, Request};
use laravel::prelude::*;

/// `route('dashboard')`.
const DASHBOARD: &str = "/dashboard";

/// Laravel's `guest` middleware sends a signed-in user to `route('dashboard')`.
pub async fn create(request: Request) -> Response {
    if identity::user_id(&request).is_ok() {
        return Redirect::to(DASHBOARD).into_response();
    }

    view("auth.register", ()).into_response()
}
