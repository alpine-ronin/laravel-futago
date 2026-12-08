use futago_laravel::legacy_session::legacy_csrf;
use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;

use crate::http::handlers::{authenticated_session, contacts, dashboard, organizations, reports, users};
use crate::http::middleware::authenticate::authenticate;

pub fn routes(route: &mut Router) {
    futago_laravel::routes(route);
    route.get("/login", authenticated_session::create);
    route
        .post("/login", authenticated_session::store)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);
    route
        .delete("/logout", authenticated_session::destroy)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);
    route.middleware(authenticate).group(|route| {
        route.get("/", dashboard::show);
        route.get("/contacts", contacts::index);
        route.get("/contacts/create", contacts::create);
        route.post("/contacts", contacts::store);
        route.get("/contacts/{contact}/edit", contacts::edit);
        route.put("/contacts/{contact}", contacts::update);
        route.delete("/contacts/{contact}", contacts::destroy);
        route.put("/contacts/{contact}/restore", contacts::restore);
        route.get("/reports", reports::index);
        route.get("/organizations", organizations::index);
        route.get("/organizations/create", organizations::create);
        route.post("/organizations", organizations::store);
        route.get("/organizations/{organization}/edit", organizations::edit);
        route.put("/organizations/{organization}", organizations::update);
        route.delete("/organizations/{organization}", organizations::destroy);
        route.put("/organizations/{organization}/restore", organizations::restore);
        route.get("/users", users::index);
        route.get("/users/create", users::create);
        route.post("/users", users::store);
        route.get("/users/{user}/edit", users::edit);
        route.put("/users/{user}", users::update);
        route.delete("/users/{user}", users::destroy);
        route.put("/users/{user}/restore", users::restore);
    });

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
