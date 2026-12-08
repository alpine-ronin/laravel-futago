use laravel::prelude::*;

use crate::http::handlers::tags;

/// JSON API routes; Laravel serves them under `/api` in the stateless `api` middleware group.
pub fn routes(route: &mut Router) {
    route.get("/tags", tags::list);
}
