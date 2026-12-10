use laravel::auth::Authenticate;
use laravel::prelude::*;

use crate::http::guards::JwtGuard;
use crate::http::handlers::{article, auth, comments, favorites, profile, tags, user};

/// JSON API routes; Laravel serves them under `/api` in the stateless `api` middleware group.
pub fn routes(route: &mut Router) {
    route.get("/articles", article::list);
    route
        .post("/articles", article::create)
        .middleware(Authenticate::via::<JwtGuard>());
    route
        .get("/articles/feed", article::feed)
        .middleware(Authenticate::via::<JwtGuard>());
    route.get("/articles/{slug}", article::show);
    route
        .put("/articles/{slug}", article::update)
        .middleware(Authenticate::via::<JwtGuard>());
    route
        .delete("/articles/{slug}", article::delete)
        .middleware(Authenticate::via::<JwtGuard>());
    route.get("/articles/{slug}/comments", comments::list);
    route
        .post("/articles/{slug}/comments", comments::create)
        .middleware(Authenticate::via::<JwtGuard>());
    route
        .delete("/articles/{slug}/comments/{id}", comments::delete)
        .middleware(Authenticate::via::<JwtGuard>());
    route
        .post("/articles/{slug}/favorite", favorites::add)
        .middleware(Authenticate::via::<JwtGuard>());
    route
        .delete("/articles/{slug}/favorite", favorites::remove)
        .middleware(Authenticate::via::<JwtGuard>());
    route.get("/profiles/{username}", profile::show);
    route
        .post("/profiles/{username}/follow", profile::follow)
        .middleware(Authenticate::via::<JwtGuard>());
    route
        .delete("/profiles/{username}/follow", profile::unfollow)
        .middleware(Authenticate::via::<JwtGuard>());
    route.get("/tags", tags::list);
    route
        .get("/user", user::show)
        .middleware(Authenticate::via::<JwtGuard>());
    route
        .put("/user", user::update)
        .middleware(Authenticate::via::<JwtGuard>());
    route.post("/users/login", auth::login);
    route.post("/users", auth::register);
}
