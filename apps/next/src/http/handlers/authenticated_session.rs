use laravel::http::{Redirect, Request};
use laravel::inertia;
use laravel::prelude::*;

use crate::http::identity;

/// Laravel's `guest` middleware sends a signed-in user to `AppServiceProvider::HOME`.
pub async fn create(request: Request) -> Response {
    if identity::user_id(&request).is_ok() {
        return Redirect::to("/").into_response();
    }

    inertia::render("Auth/Login", ()).into_response()
}
