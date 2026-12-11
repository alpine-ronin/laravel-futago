use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;

use crate::http::handlers::authenticated_session;

pub fn routes(route: &mut Router) {
    futago_laravel::routes(route);

    route.get("/login", authenticated_session::create);

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
