use futago_laravel::legacy_session::legacy_csrf;
use laravel::http::Method;
use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;

use crate::http::handlers::{
    authenticated_session, chirp, confirmable_password, dashboard, email_verification_notification,
    email_verification_prompt, home, new_password, password, password_reset_link, profile,
    registered_user, verify_email,
};

pub fn routes(route: &mut Router) {
    futago_laravel::routes(route);

    route.get("/", home::show);

    route.get("/dashboard", dashboard::show);

    route.get("/register", registered_user::create);
    route
        .post("/register", registered_user::store)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route.get("/login", authenticated_session::create);
    route
        .post("/login", authenticated_session::store)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);
    route
        .post("/logout", authenticated_session::destroy)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route.get("/forgot-password", password_reset_link::create);
    route
        .post("/forgot-password", password_reset_link::store)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route.get("/reset-password/{token}", new_password::create);
    route
        .post("/reset-password", new_password::store)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route.get("/verify-email", email_verification_prompt::show);
    route.get("/verify-email/{id}/{hash}", verify_email::update);
    route
        .post(
            "/email/verification-notification",
            email_verification_notification::store,
        )
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route.get("/confirm-password", confirmable_password::show);
    route
        .post("/confirm-password", confirmable_password::store)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route
        .put("/password", password::update)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route.get("/profile", profile::edit);
    route
        .patch("/profile", profile::update)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);
    route
        .delete("/profile", profile::destroy)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route.get("/chirps", chirp::index);
    route
        .post("/chirps", chirp::store)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);
    route.get("/chirps/{chirp}/edit", chirp::edit);
    route
        .on(
            &[Method::PUT, Method::PATCH],
            "/chirps/{chirp}",
            chirp::update,
        )
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);
    route
        .delete("/chirps/{chirp}", chirp::destroy)
        .without_middleware::<PreventRequestForgery>()
        .middleware(legacy_csrf);

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
