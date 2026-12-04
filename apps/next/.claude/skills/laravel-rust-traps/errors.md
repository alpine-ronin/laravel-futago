# Errors: `laravel::Result`, abort, status codes (laravel-rust 0.2.0)

Read before writing a handler that can fail, an early exit (`abort`), or error mapping in `with_errors`. Every
`rust` block below is compile-checked against 0.2.0; the wrong side of each pair is checked to fail.

## Traps: wrong → right

### 1. `Result` is not in the prelude

Wrong: `use laravel::prelude::*;` then `-> Result<T>`: that is std's `Result`, which needs two type parameters.

```rust,compile_fail,E0107
use laravel::prelude::*;

pub async fn status() -> Result<String> {
    Ok("ok".to_string())
}
```

Right: `laravel::Result<T>` (its error defaults to `laravel::Error`); `laravel::Error` is not in the prelude either.

```rust
use laravel::prelude::*;

pub async fn status() -> laravel::Result<Json<serde_json::Value>> {
    Ok(Json(serde_json::json!({ "ok": true })))
}
```

### 2. `laravel::abort(403);` as a statement does nothing

Wrong (compiles with an `unused_must_use` warning, the handler goes on): PHP's `abort(403);`. `abort` returns an
`Error` value; dropping it aborts nothing.

Right: the `abort!` macro (it expands to `return Err(..)`), `return Err(laravel::abort(..))`, or
`abort_if`/`abort_unless` with `?`. The function must return `laravel::Result`.

```rust
use laravel::prelude::*;

pub async fn admin(request: Request) -> laravel::Result<String> {
    if request.header("x-role") != Some("admin") {
        laravel::abort!(403);
    }
    laravel::abort_if(request.header("x-locked").is_some(), 423)?;
    if request.header("x-quota").is_some() {
        return Err(laravel::abort(429).with_header("retry-after", "60"));
    }
    Ok("welcome".to_string())
}
```

### 3. `?` does not turn `None` into a 404

Wrong: `?` on an `Option` in a function returning `laravel::Result`, or `.context(..)` on an `Option`.

```rust,fragment,compile_fail,E0277
let maybe_id: Option<i64> = None;
let id = maybe_id?;
let _ = id;
```

Right: `.or_abort(404)?` (the `OrAbort` trait, in the prelude) for an `Option`; `.context(..)` (`ErrorContext`) only on
a `Result`, and its text is never shown to clients. For a model by id, prefer route model binding or
`Model::find_or_fail(id)` (see [orm.md](orm.md)).

```rust,fragment
use laravel::prelude::*;

let maybe_id: Option<i64> = Some(1);
let id = maybe_id.or_abort(404)?;
let parsed: i64 = "42".parse::<i64>().context("parsing the page number")?;
let _ = (id, parsed);
```

### 4. String errors do not convert, and their text is hidden

Wrong: `Err("Quota reached")?`, `Result<T, String>`, `map_err(|e| e.to_string())?`.

```rust,compile_fail,E0277
pub async fn reserve(left: u32) -> laravel::Result<String> {
    if left == 0 {
        Err("Quota reached")?;
    }
    Ok("reserved".to_string())
}
```

Right: `laravel::abort_with(status, message)` when the client must read the message (shown even outside debug
mode). `laravel::Error::msg(..)` is a `500` whose message only appears in debug mode and logs. Any
`std::error::Error + Send + Sync` converts with `?` as a `500`.

```rust
pub async fn reserve(left: u32) -> laravel::Result<String> {
    if left == 0 {
        return Err(laravel::abort_with(409, "Quota reached"));
    }
    if left > 1_000 {
        return Err(laravel::Error::msg(format!("impossible quota {left}")));
    }
    Ok("reserved".to_string())
}
```

### 5. Status codes are `u16` or `StatusCode`, nothing else

Wrong: an `i32`, `u32` or `usize` status (and `abort(42)` compiles, then panics: not a status code).

```rust,fragment,compile_fail,E0277
let status: i32 = 404;
return Err(laravel::abort(status));
```

Right: `u16` literals or `StatusCode` constants.

```rust,fragment
use laravel::prelude::*;

let missing = true;
if missing {
    return Err(laravel::abort(StatusCode::NOT_FOUND));
}
```

### 6. A business rule failing after validation is `invalid!`, not a hand-built 422

Wrong (compiles, wrong shape): `(StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"errors": ..})))` built by hand when
a check the rules cannot express fails. A browser form then gets JSON instead of a redirect back with errors.

Right: `laravel::validation::invalid!(field => "message")` returns the same error as a failed rule (redirect back on
forms, `422` JSON on the API).

```rust
use laravel::validation::invalid;

pub async fn invite(already_invited: bool) -> laravel::Result<String> {
    if already_invited {
        invalid!(email => "That email is already invited.");
    }
    Ok("invited".to_string())
}
```

### 7. `tokio::spawn` loses the request context

Wrong (compiles, fails at run time): `tokio::spawn(async { .. })` around code that uses the framework (config,
database, queue): the spawned task has no application context, and `laravel::config()` and friends panic there.

Right: `laravel::task::spawn` (and `spawn_blocking`) share the caller's context and tracing span. Errors come back
through the handle and nobody reports them; for fire-and-forget work that graceful shutdown waits for, use
`laravel::task::background`.

```rust,fragment
let handle = laravel::task::spawn(async { 40 + 2 });
let answer = handle.await?;
let _ = answer;
```

## Checklist

- [ ] Fallible handlers return `laravel::Result<T>`; `laravel::Error` is written with its path.
- [ ] Early exits: `laravel::abort!(status)`, `return Err(laravel::abort(..))`, `abort_if(..)?`; never a bare
      `laravel::abort(..);`.
- [ ] `Option` → `.or_abort(404)?`; `Result` → `?` or `.context(..)?`; no string errors.
- [ ] Messages for clients: `abort_with(status, msg)`; `Error::msg`/`context` text is for logs.
- [ ] Statuses are `u16` or `StatusCode`.
- [ ] Field-level errors after validation: `invalid!(field => "..")`.
- [ ] Foreign error types get a status with `errors.status::<E>(503)` in `with_errors`; own types with
      `#[derive(laravel::errors::Status)] #[status(409)]` next to `thiserror::Error`. `laravel::Error` itself does not
      implement `std::error::Error`, so it cannot be the `E` there.
- [ ] A custom renderer (`errors.render`) sets the status itself (else `200`) and handles JSON requests.
- [ ] Background work: `laravel::task::spawn`, not `tokio::spawn`.
- [ ] Logs: `tracing::info!(..)` (no `Log` facade); the `log` crate also works.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `laravel::Result`, `Error`: `laravel-rust-core-0.2.0/src/error.rs:17`, `:59`; prelude contents
  `laravel-rust-0.2.0/src/prelude.rs:47`.
- `abort`, `abort!`, `abort_with`, `abort_if`: `laravel-rust-core-0.2.0/src/error.rs:694`, `:655`, `:716`, `:738`;
  docs `errors.md:189`, `:222`.
- `OrAbort`, `ErrorContext`: `laravel-rust-core-0.2.0/src/error.rs:875`; docs `errors.md:195`.
- `Error::msg` hidden outside debug: `laravel-rust-core-0.2.0/src/error.rs:114`; docs `errors.md:39`, `:71`.
- `IntoStatusCode`: `laravel-rust-core-0.2.0/src/http/status.rs:5`.
- `invalid!`: `laravel-rust-http-0.2.0/src/validation/invalid_input.rs:287`; docs `errors.md:258`.
- `Errors::status`/`render`: `laravel-rust-http-0.2.0/src/errors/mod.rs:171`, `:215`; docs `errors.md:148`, `:420`.
- `laravel::task::spawn`: `laravel-rust-core-0.2.0/src/task.rs:204`; docs `tracing.md:156`.
