# Requests: input, validation, responses (laravel-rust 0.2.0)

Read before reading request input, validating a form or JSON body, or building a response. The official
`validation-and-input` skill shows the conventions; this file lists what agents get wrong. Every `rust` block below
is compile-checked against 0.2.0; the wrong side of each pair is checked to fail.

## Traps: wrong → right

### 1. No validator facade, no rule strings: rules are attributes on an input struct

Wrong: `Validator::make`, `$request->validate([...])`, `"required|max:255"`, `FormRequest<T>`, or checking fields by
hand and building a 422 body.

```rust,fragment,compile_fail,E0433
let input = serde_json::json!({ "title": "" });
Validator::make(&input, &[("title", "required|max:255")]).validate()?;
```

Right: a `#[laravel::input]` struct (`fills = Model` lets `create!(Model { ..form })` take its fields) with
`#[validate(..)]` rules on the fields and an authorization rule on the struct, taken as `Valid(form): Valid<T>`.
A failure never reaches the handler: the framework answers `422` JSON, or redirects back with the errors and old
input on a `web` form.

```rust
use laravel::model::{create, model};
use laravel::prelude::*;

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
    pub body: String,
}

#[laravel::input(fills = Post)]
#[validate(anyone)]
pub struct StorePost {
    #[validate(required, max_length(255), unique(Post::title))]
    title: String,
    #[validate(required)]
    body: String,
}

pub async fn store(Valid(form): Valid<StorePost>) -> laravel::Result<Json<Post>> {
    let post = create!(Post { ..form }).await?;
    Ok(Json(post))
}
```

### 2. PHP rule names do not exist

Wrong: `max(255)`, `min(3)`, `in(..)`, `nullable`, `sometimes`, `integer`, `numeric`, `boolean`, `array`.

```rust,compile_fail
#[laravel::input]
#[validate(anyone)]
pub struct StoreTag {
    #[validate(required, max(50))]
    name: String,
}
```

Right: the Rust names, and the field type for the rest.

| PHP rule | laravel-rust |
|---|---|
| `max:255` / `min:3` on a string | `max_length(255)` / `min_length(3)` |
| `max` / `min` on a number | `max_value(..)` / `min_value(..)` |
| `max` / `min` on an array | `max_items(..)` / `min_items(..)` |
| `in:a,b` | `one_of("a", "b")`, or a fieldless enum deriving `laravel::Enum` |
| `nullable` | an `Option<T>` field |
| `sometimes` | a `Sometimes<T>` field (absent ≠ `null`) |
| `integer`, `numeric`, `boolean`, `array` | the field type (`i64`, `f64`, `bool`, `Vec<T>`) |
| `unique:posts,title` / `exists:..` | `unique(Post::title)` / `exists(..)` with the typed column; `each(unique(..))` on a `Vec` |

```rust
#[laravel::input]
#[validate(anyone)]
pub struct StoreTag {
    #[validate(required, min_length(2), max_length(50))]
    name: String,
    #[validate(one_of("red", "green", "blue"))]
    color: Option<String>,
    #[validate(min_value(0), max_value(100))]
    weight: i64,
}
```

### 3. `Valid<T>` needs an authorization rule on the struct

Wrong: an input struct without `#[validate(anyone)]`, `#[validate(authenticated)]` or `#[validate(authorize(..))]`
used with `Valid<T>`, `ValidRequest<T>` or `request.validate()`.

```rust,compile_fail,E0277
use laravel::prelude::*;

#[laravel::input]
pub struct Search {
    #[validate(required)]
    term: String,
}

pub async fn search(Valid(form): Valid<Search>) -> String {
    form.term
}
```

Right: state who may send it. (`request.parse::<T>()`, which skips rules, does not need it.)

```rust
use laravel::prelude::*;

#[laravel::input]
#[validate(anyone)]
pub struct Search {
    #[validate(required)]
    term: String,
}

pub async fn search(Valid(form): Valid<Search>) -> String {
    form.term
}
```

### 4. `Json<T>` as an argument needs an input type, not only `Deserialize`

Wrong: `#[derive(Deserialize)] struct Note` then `Json(note): Json<Note>`: "Laravel can't read `Note` from request
input".

```rust,compile_fail,E0277
use laravel::prelude::*;

#[derive(serde::Deserialize)]
pub struct Note {
    text: String,
}

pub async fn store(Json(note): Json<Note>) -> String {
    note.text
}

pub fn routes(route: &mut Router) {
    route.post("/notes", store);
}
```

Right: `#[laravel::input]` (or `#[derive(Deserialize, laravel::validation::Validate)]`). Prefer `Valid<T>` when the
body has rules: `Json<T>` decodes but does not run them.

```rust
use laravel::prelude::*;

#[laravel::input]
pub struct Note {
    text: String,
}

pub async fn store(Json(note): Json<Note>) -> String {
    note.text
}

pub fn routes(route: &mut Router) {
    route.post("/notes", store);
}
```

### 5. No `Response::json(..)`: return `Json`, with a status tuple when needed

Wrong: `Response::json(json!({..})).status(422)`, `response()->json(..)`.

```rust,compile_fail,E0599
use laravel::prelude::*;

pub async fn status() -> Response {
    Response::json(serde_json::json!({ "ok": true }))
}
```

Right: `Json(value)` is `200`; `(StatusCode, Json(value))` sets the status; `laravel::http::Created(value)` is `201`
and `NoContent` is `204`. When branches return different types, call `.into_response()` on each.

```rust
use laravel::prelude::*;

pub async fn status(Query(q): Query<Probe>) -> Response {
    if q.deep {
        (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({ "ok": false }))).into_response()
    } else {
        Json(serde_json::json!({ "ok": true })).into_response()
    }
}

#[laravel::query]
pub struct Probe {
    #[default = false]
    deep: bool,
}
```

### 6. `request.session()` returns a `Result`

Wrong: `request.session().put(..)` (the session exists only on `web` routes, so the accessor can fail).

```rust,fragment,compile_fail,E0599
use laravel::prelude::*;

async fn remember(request: Request) -> laravel::Result<()> {
    request.session().put("theme", "dark");
    Ok(())
}
```

Right: `request.session()?`, or take the `Session` extractor (in the prelude). No `session()` helper.

```rust
use laravel::prelude::*;

pub async fn remember(session: Session) -> Redirect {
    session.put("theme", "dark");
    Redirect::to("/")
}

pub async fn remember_from_request(request: Request) -> laravel::Result<String> {
    request.session()?.flash("status", "saved");
    Ok("ok".to_string())
}
```

### 7. Return validation failures, do not render them

Wrong (compiles, wrong shape): catching a failed `request.validate()` and returning a hand-made JSON or redirect.
The framework already picks JSON `422`, a redirect back with flashed errors, or a `422` page, by request kind.

Right: `Valid<T>` (rejects before the handler), or `request.validate::<T>().await?` in a handler that returns
`laravel::Result`. Match `ValidationError::Invalid` only to change the rendering on purpose. To add an error after
the rules (a business check), see [errors.md](errors.md).

## Checklist

- [ ] Input structs are `#[laravel::input]` (only `fills = Model` as argument), with `#[validate(anyone |
      authenticated | authorize(..))]` when used with `Valid<T>`.
- [ ] Rules use Rust names (`max_length`, `min_value`, `one_of`), `Option<T>` for nullable, `Sometimes<T>` for
      "may be absent".
- [ ] No `flatten`, `with`, `deserialize_with`, `from`, `try_from`, `transparent` serde attributes in input structs.
- [ ] `Valid<T>`, `ValidRequest<T>`, `Json<T>` or `Request` is the last argument; `Valid<T>` and `Request` together
      is `ValidRequest<T>`.
- [ ] Query strings: `#[laravel::query]` + `Query<T>`; `#[default = 1]`, not `#[default(1)]`; a required field
      missing is a `400`.
- [ ] Responses: `Json`, `(StatusCode, ..)`, `Created`, `NoContent`, `Redirect`; `.into_response()` when branches
      differ.
- [ ] Session: `Session` extractor or `request.session()?`; flash and `Redirect::with` need the `web` group.
- [ ] Cookies: `request.cookie(..)` is `Option<String>`; set them with `.with_cookie((name, value))` on the response.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `#[laravel::input]`: `laravel-rust-http-macros-0.2.0/src/input.rs:28`; docs `validation.md:67`.
- Rule parser and names: `laravel-rust-validation-macros-0.2.0/src/validation/entries.rs:98`, `:356`.
- Authorization rule required by `Valid<T>`: `laravel-rust-http-0.2.0/src/validation/mod.rs:618`; docs
  `validation.md:86`.
- `FromInput` (bound of `Json<T>` and `request.parse()`): `laravel-rust-http-0.2.0/src/validation/mod.rs:554`;
  `Json` as extractor: `laravel-rust-http-0.2.0/src/validation/request.rs:366`.
- Responses: `laravel-rust-http-0.2.0/src/http/into_response.rs:255`, `src/http/json.rs:34`,
  `src/http/success.rs:23`; docs `responses.md:234`.
- `Request::session`: `laravel-rust-http-0.2.0/src/session/request.rs:25`; `Session::put`/`flash`:
  `laravel-rust-http-0.2.0/src/session/mod.rs:190`, `:227`.
- Validation failure rendering: `laravel-rust-http-0.2.0/src/validation/invalid_input.rs:192`; docs
  `validation.md:261`.
