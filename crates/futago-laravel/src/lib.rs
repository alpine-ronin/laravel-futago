//! Framework behaviour that a laravel-rust app needs to answer like the Laravel PHP app it
//! replaces, whatever the app: redirect shape, Inertia page `url`, version and errors, Sanctum's
//! csrf-cookie route, and the PHP app's own session for routes that sign users in or out while
//! both apps serve the same browser. `futago scaffold` wires it into a new app.
//!
//! The proxy and `futago replay` must forward the client's `Host` to both apps: redirects and
//! `Redirect::back()` are built from it.

pub mod inertia;
pub mod inertia_url;
pub mod legacy_auth;
pub mod legacy_rate_limiter;
pub mod legacy_session;
pub mod php;
pub mod redirects;
pub mod sanctum;

use laravel::prelude::*;

pub use redirects::laravel_redirects;

/// Registers the routes Laravel packages add to every app: `GET /sanctum/csrf-cookie`.
pub fn routes(route: &mut Router) {
    route.get("/sanctum/csrf-cookie", sanctum::csrf_cookie);
}
