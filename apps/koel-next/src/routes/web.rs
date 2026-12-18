use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;

use crate::http::handlers::{auth, oidc, remote};

pub fn routes(route: &mut Router) {
    futago_laravel::routes(route);

    route.get("/auth/google/redirect", auth::create);
    route.get("/auth/oidc/redirect", oidc::create);
    route.get("/remote", remote::show);

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
