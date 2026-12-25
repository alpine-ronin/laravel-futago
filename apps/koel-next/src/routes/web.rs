use laravel::http::middleware::{PreventRequestForgery, Throttle};
use laravel::prelude::*;

use crate::http::handlers::{
    app_manifest, auth, authorize_dropbox, google_callback, lastfm, new_session, oidc,
    open_i_d_connect_callback, remote, remote_manifest,
};

pub fn routes(route: &mut Router) {
    futago_laravel::routes(route);

    route.get("/auth/google/redirect", auth::create);
    route.get("/auth/google/callback", google_callback::show);
    route
        .get("/demo/new-session", new_session::create)
        .middleware(Throttle::per_minute(10));
    route.get("/auth/oidc/redirect", oidc::create);
    route.get("/auth/oidc/callback", open_i_d_connect_callback::show);
    route.get("/dropbox/authorize/{key}", authorize_dropbox::show);
    route.get("/manifest.json", app_manifest::show);
    route.get("/manifest-remote.json", remote_manifest::show);
    route.get("/remote", remote::show);
    route.get("/lastfm/callback", lastfm::show);

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}
