use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;

use crate::http::handlers::{contacts, dashboard};

pub fn routes(route: &mut Router) {
    route.get("/", dashboard::show);
    route.get("/contacts", contacts::index);
    route.post("/contacts", contacts::store);

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
