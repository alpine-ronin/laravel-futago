use laravel::prelude::*;

use crate::http::handlers::{article, auth, profile, tags};

/// JSON API routes; Laravel serves them under `/api` in the stateless `api` middleware group.
pub fn routes(route: &mut Router) {
    route.get("/articles", article::list);
    route.get("/articles/{slug}", article::show);
    route.get("/profiles/{username}", profile::show);
    route.get("/tags", tags::list);
    route.post("/users/login", auth::login);
    route.post("/users", auth::register);
}
