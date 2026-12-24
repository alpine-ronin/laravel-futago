//! Framework behaviour that a laravel-rust app needs to answer like the Laravel PHP app it
//! replaces, whatever the app: redirect shape, Inertia page `url`, version and errors, Sanctum's
//! csrf-cookie route, and the PHP app's own session for routes that sign users in or out while
//! both apps serve the same browser, with the steps every Blade form route repeats on it
//! ([`legacy_form`]). `futago scaffold` wires it into a new app.
//!
//! For JSON APIs: Eloquent's date format and the `404` body ([`json_api`]), a body PHP sends as
//! it is ([`php_response`]), PHP's casts and sizes
//! ([`cast`]), a FormRequest's wrapped input and the `regex`/`url` rules ([`form_request`]), and a
//! token guard an app implements for its own token format ([`bearer`]). For apps whose users verify
//! their email, PHP's signed verification email ([`verify_email`]); for password resets, PHP's
//! reset link and its mail ([`reset_password`]). For apps behind the proxy
//! with `[app] identity = true`, the signed identity header ([`identity`]). Ports use these instead
//! of copying them.
//!
//! The proxy and `futago replay` must forward the client's `Host` to both apps: redirects and
//! `Redirect::back()` are built from it.

pub mod attributes;
pub mod bearer;
pub mod cast;
pub mod form_request;
pub mod identity;
pub mod inertia;
pub mod inertia_url;
pub mod json_api;
pub mod legacy_auth;
pub mod legacy_form;
pub mod legacy_rate_limiter;
pub mod legacy_schema;
pub mod legacy_session;
pub mod php;
pub mod php_page;
pub mod php_response;
pub mod redirects;
pub mod reset_password;
pub mod sanctum;
pub mod verify_email;
pub mod vite;

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::http::middleware::TokenMismatch;
use laravel::prelude::*;

pub use redirects::laravel_redirects;

/// The crates a port may use besides the app's own dependencies: its scope excludes
/// `Cargo.toml`, so these are reached as `futago_laravel::image` and `futago_laravel::ammonia`.
/// `image` decodes, resizes and encodes PNG, JPEG, GIF, WebP and AVIF (a re-encoded image keeps
/// no EXIF data), as `intervention/image` does; `ammonia` sanitizes HTML, as HTMLPurifier does,
/// and SVG with an SVG tag and attribute allowlist, as `enshrined/svg-sanitize` does.
pub use ammonia;
pub use image;

/// Registers the routes Laravel packages add to every app: `GET /sanctum/csrf-cookie`.
pub fn routes(route: &mut Router) {
    route.get("/sanctum/csrf-cookie", sanctum::csrf_cookie);
}

/// Sets this crate's config sections, which an app does not discover outside its own crate, and
/// replaces the `vite` and `attributes` template functions with Laravel PHP's formats ([`vite`],
/// [`attributes`]), answers a CSRF mismatch with PHP's `419`, and finds this crate's views under
/// `futago::`, such as [`verify_email`]'s:
/// `.with_providers(|providers| { providers.add(futago_laravel::FutagoServiceProvider); })`.
pub struct FutagoServiceProvider;

impl ServiceProvider for FutagoServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.set(identity::FutagoIdentity::from_env(env));
    }

    fn register(&self, app: &mut Registrar) {
        let public_dir = app.config().app.public_path("");
        app.views().namespace("futago", laravel::embed!("resources/views"));
        app.views().minijinja(move |environment| {
            vite::register(environment, public_dir.clone());
            attributes::register(environment);
        });

        // laravel-rust 0.3 answers a CSRF mismatch with `403` and an `X-CSRF-Error` header; PHP
        // Laravel answers `419` without one.
        let errors = app.errors();
        errors.status::<TokenMismatch>(419);
        errors.respond(|mut response, error, _request| {
            if error.is::<TokenMismatch>() {
                response.headers_mut().remove("x-csrf-error");
            }
            response
        });
    }
}
