# Routing: routes, handlers, middleware, URLs (laravel-rust 0.2.0)

Read before writing a route file, a handler signature, a middleware or a link to a route. The official
`writing-laravel-rust-apps` skill shows the layout; this file lists what agents get wrong. Every `rust` block below
is compile-checked against 0.2.0; the wrong side of each pair is checked to fail.

## Traps: wrong → right

### 1. No `Path<T>`: route parameters are `Params<T>`, or a bound model

Wrong: axum's `Path` extractor, then a lookup and a hand-made 404.

```rust,compile_fail,E0531
use laravel::prelude::*;

async fn show(Path(id): Path<i64>) -> String {
    id.to_string()
}
```

Right: `Params<T>` for a raw value (a value that fails to parse is a 404). For a model id, take the model itself: see
[orm.md](orm.md) trap 7 (route model binding).

```rust
use laravel::prelude::*;

pub fn routes(route: &mut Router) {
    route.get("/archive/{year}/{month?}", archive);
}

async fn archive(Params((year, month)): Params<(u16, Option<u8>)>) -> String {
    format!("{year}-{month:?}")
}
```

### 2. `.api(..)` already adds `/api`

Wrong (compiles, 404 at run time): `route.get("/api/status", status)` inside the routes given to `.api(..)`: it is
served at `/api/api/status`.

Right: paths in the api file are relative to the prefix. Change the prefix with `routing.api_prefix("/v1")`. The api
group has no session and no CSRF middleware; `.routes(..)` has no group at all.

```rust
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;

pub fn configure() -> ApplicationBuilder {
    Application::configure().with_routing(|routing, _| {
        routing.web(web).api(api).health("/up");
    })
}

fn web(route: &mut Router) {
    route.get("/", async || "home");
}

fn api(route: &mut Router) {
    route.get("/status", async || Json(serde_json::json!({ "ok": true }))); // GET /api/status
}
```

### 3. The body extractor is the last argument, and there is only one

Wrong: `Valid<T>`, `Json<T>` or `Request` before another argument. The error is the opaque "the trait `Handler<_>`
is not implemented".

```rust,compile_fail,E0277
use laravel::prelude::*;

#[derive(serde::Deserialize, laravel::validation::Validate)]
struct Note {
    text: String,
}

async fn store(Json(note): Json<Note>, Params(id): Params<i64>) -> String {
    format!("{id}: {}", note.text)
}

pub fn routes(route: &mut Router) {
    route.post("/notes/{id}", store);
}
```

Right: parts extractors first (`Params`, a bound model, `Authenticated<U>`, `Session`, `Query<T>`, `Inject<T>`),
then at most one body extractor. When a handler does not register, put `#[laravel::routing::debug_handler]` on it to
get a per-argument error.

```rust
use laravel::prelude::*;

#[derive(serde::Deserialize, laravel::validation::Validate)]
struct Note {
    text: String,
}

#[laravel::routing::debug_handler]
async fn store(Params(id): Params<i64>, Json(note): Json<Note>) -> String {
    format!("{id}: {}", note.text)
}

pub fn routes(route: &mut Router) {
    route.post("/notes/{id}", store);
}
```

### 4. No named routes: links come from the handler

Wrong: `->name('posts.show')` / `route('posts.show', $id)` habits.

```rust,compile_fail,E0599
use laravel::prelude::*;

async fn show(Params(id): Params<i64>) -> String {
    id.to_string()
}

pub fn routes(route: &mut Router) {
    route.get("/posts/{id}", show).name("posts.show");
}
```

Right: `route!(handler, params)` returns `laravel::Result<String>` (use `?`); `redirect!(handler, params)` returns a
`Redirect` directly. Extra `key = value` pairs go to the query string. Only `resource!` routes have a `name(..)`.

```rust
use laravel::prelude::*;

async fn show(Params(id): Params<i64>) -> String {
    id.to_string()
}

async fn link() -> laravel::Result<String> {
    route!(show, 42)
}

async fn back_to_post() -> Redirect {
    redirect!(show, 42)
}

pub fn routes(route: &mut Router) {
    route.get("/posts/{id}", show);
    route.get("/link", link);
    route.post("/back", back_to_post);
}
```

### 5. A route group does nothing until `.group(..)`

Wrong (compiles with an `unused_must_use` warning, the routes never exist):
`route.prefix("/admin").middleware(Authenticate);` followed by `route.get(..)` calls.

Right: group attributes before `.group(|route| ..)`, route-level middleware after the route call.

```rust
use laravel::http::middleware::Throttle;
use laravel::prelude::*;

pub fn routes(route: &mut Router) {
    route.prefix("/admin").middleware(Throttle::per_minute(30)).group(|route| {
        route.get("/stats", async || "stats"); // GET /admin/stats
    });
    route.post("/messages", async || "sent").middleware(Throttle::per_minute(60));
}
```

### 6. Middleware: `Next::run` returns a `Response`, not a `Result`; imports are not in the prelude

Wrong: `next.run(request).await?`, a `Middleware`/`Next`/`middleware` import from the prelude, or a PHP-style
`handle($request, Closure $next)` trait impl.

```rust,compile_fail,E0277
use laravel::http::{Next, Request, Response, middleware};

#[middleware]
pub async fn require_token(request: Request, next: Next) -> laravel::Result<Response> {
    let response = next.run(request).await?;
    Ok(response)
}
```

Right: `#[middleware]` on an `async fn` with adjacent `request: Request, next: Next` (extractors may come before,
`Clone` parameters after) returning `Response` or `laravel::Result<Response>`. The function name is the type to
attach. Stop a request with `laravel::abort!(..)`.

```rust
use laravel::http::{Next, Request, Response, middleware};
use laravel::prelude::Router;

#[middleware]
pub async fn require_token(request: Request, next: Next) -> laravel::Result<Response> {
    if request.header("x-api-token") != Some("secret") {
        laravel::abort!(403);
    }
    Ok(next.run(request).await)
}

pub fn routes(route: &mut Router) {
    route.get("/private", async || "ok").middleware(require_token);
}
```

### 7. Global middleware cannot be removed per route

Wrong (compiles, no effect): `.without_middleware::<TrimStrings>()` on a route to skip a global middleware. Global
middleware run before routing (they also see no session, no user and no current route).

Right: change the global stack in `with_middleware`; route-level `without_middleware` only removes group or route
middleware (CSRF on a webhook, for example).

```rust
use laravel::foundation::ApplicationBuilder;
use laravel::http::middleware::{PreventRequestForgery, TrimStrings};
use laravel::prelude::*;

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_middleware(|middleware, _| {
            middleware.remove::<TrimStrings>();
        })
        .with_routing(|routing, _| {
            routing.web(web);
        })
}

fn web(route: &mut Router) {
    route
        .post("/webhooks/stripe", async || "ok")
        .without_middleware::<PreventRequestForgery>();
}
```

## Checklist

- [ ] Route files are `pub fn routes(route: &mut Router)`, registered in `with_routing` (`web`, `api`, `routes`).
- [ ] Paths in the `.api(..)` file do not start with `/api`.
- [ ] Parameters: `Params<T>` (tuple for several, `Option` for `{x?}`), or the model type for `{post}`; no `Path`.
- [ ] One body extractor (`Valid<T>`, `Json<T>`, `Request`), last; `#[debug_handler]` when a handler is rejected.
- [ ] Handlers returning `?` errors return `laravel::Result<T>`.
- [ ] Links: `route!(handler, ..)?` and `redirect!(handler, ..)`; no route names, no hard-coded paths in links.
- [ ] Every `prefix(..)`/`middleware(..)`/`domain(..)` group ends with `.group(|route| ..)`.
- [ ] `Middleware`, `Next`, `middleware`, `Method` come from `laravel::http`; `debug_handler`, `resource` from
      `laravel::routing`.
- [ ] `Throttle` keys by IP unless placed after authentication; routes with the same limit share a counter unless
      `.bucket(..)` is set.
- [ ] `health(path)` runs before all middleware and fails startup if it shadows a route.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `Routing::web`/`api`/`routes`/`api_prefix`/`health`: `laravel-rust-http-0.2.0/src/routing/files.rs:26`, `:33`,
  `:39`, `:78`, `:72`; docs `routing.md:81`.
- `Params<T>`: `laravel-rust-http-0.2.0/src/routing/params.rs:42`; docs `routing.md:197`.
- Handler argument rule: `laravel-rust-http-0.2.0/src/routing/handler.rs:89`, `:70`; docs `handlers.md:119`.
- No route names: `laravel-rust-http-0.2.0/src/routing/router.rs:537`; `route!`/`redirect!`:
  `laravel-rust-http-0.2.0/src/url.rs:36`, `:91`; docs `urls.md:35`.
- `RouteGroup` `#[must_use]`: `laravel-rust-http-0.2.0/src/routing/router.rs:407`, `:521`.
- `#[middleware]` parser: `laravel-rust-http-macros-0.2.0/src/middleware.rs:8`; `Next::run`:
  `laravel-rust-http-0.2.0/src/http/middleware/pipeline.rs:119`; docs `middleware.md:39`.
- Global middleware and `MiddlewareConfig::remove`: `laravel-rust-http-0.2.0/src/http/middleware/pipeline.rs:1095`;
  docs `middleware.md:207`, `csrf.md:118`.
- Prelude contents: `laravel-rust-0.2.0/src/prelude.rs:36`; `laravel::http` re-exports:
  `laravel-rust-0.2.0/src/http.rs:32`.
