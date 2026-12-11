use futago_laravel::identity;
use laravel::http::{Redirect, Request};
use laravel::prelude::*;

/// Laravel's `guest` middleware sends a signed-in user to `route('dashboard')`.
pub async fn create(request: Request) -> Response {
    if identity::user_id(&request).is_ok() {
        return Redirect::to("/dashboard").into_response();
    }

    view("auth.login", ()).into_response()
}
