use laravel::prelude::*;

use crate::http::handlers::{album_songs, api};

/// JSON API routes; Laravel serves them under `/api` in the stateless `api` middleware group.
pub fn routes(route: &mut Router) {
    route.get("/ping", api::show);
    route.get("/albums/{album}/songs/{song}", album_songs::show);
}
