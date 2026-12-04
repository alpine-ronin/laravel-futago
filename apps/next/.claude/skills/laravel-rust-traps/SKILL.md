---
name: laravel-rust-traps
description: Mistakes agents make in Laravel for Rust (the `laravel-rust` crate, 0.2.0), each with the verified fix. Use before writing or changing laravel-rust code (models, queries, migrations, handlers, validation, auth, jobs, tests, views, services, commands), and on any compile error or run-time surprise in a laravel-rust project. Complements the official laravel/rust skills; PHP Laravel habits do not carry over.
---

# Laravel Rust traps (laravel-rust 0.2.0)

Laravel for Rust looks like PHP Laravel and is not: no facades, no global helpers, no string column names, no
`up`/`down`, no lazy relations. The official skills (`writing-laravel-rust-apps`, `database-and-models`, ...) show the
conventions; this skill lists what goes wrong and the code that is right. Every fix here is compile-checked against
`laravel-rust` 0.2.0.

When unsure of a name, check the source before inventing one: the crate ships its docs at
`~/.cargo/registry/src/*/laravel-rust-0.2.0/docs/`, and the code is next to it.

## Top 10

| # | Wrong (PHP or other-framework reflex) | Right |
|---|---|---|
| 1 | `impl Migration { up / down }`, `Schema::create`, files in `migrations/` or `src/` | `database/migrations/<ts>_<name>.rs` with `pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()>`, registered with `laravel::db::migrations!(fn migrations = "database/migrations");` at module level + `.with_migrations(migrations())`. Other files never run, silently. |
| 2 | `#[derive(Model)]`, `#[derive(Clone, Debug, Serialize, sqlx::FromRow)]` on a model | `#[laravel::model::model]` alone; it derives `Clone`, `Debug`, `Serialize`. |
| 3 | `Validator::make`, `"required\|max:255"`, `FormRequest`, validating by hand | `#[laravel::input(fills = Post)] #[validate(anyone)] struct StorePost { #[validate(required, max_length(255))] title: String }`, taken as `Valid(form): Valid<StorePost>` (last argument). |
| 4 | `Post::where("col", v)`, `Post::create(&[("title", v)])`, `self.has_many::<Book>(..)` | `Post::query().filter(Post::col.eq(v))`, `create!(Post { title }).await?`, relation fields `#[has_many] books: HasMany<Book>`. |
| 5 | `use laravel::prelude::*;` then `-> Result<T>` | `-> laravel::Result<T>`: `Result` is not in the prelude. |
| 6 | `Path(id): Path<i64>` + `Post::find(id)` + manual 404 | `route.get("/posts/{post}", show)` + `async fn show(post: Post)` (404 built in); raw value: `Params(id): Params<i64>`. |
| 7 | `Response::json(..).status(422)` | `Json(value)`, or `(StatusCode::UNPROCESSABLE_ENTITY, Json(value))`. |
| 8 | `route.get("/api/status", ..)` in the `.api(..)` routes | `route.get("/status", ..)`: `.api(..)` already adds `/api` (else `/api/api/status`, a run-time 404). |
| 9 | Hand-written `jobs` / `failed_jobs` / `sessions` / `cache` tables | A migration file holding only `laravel::queue::tables!();` (also `cache::tables!`, `session::table!`). |
| 10 | `Job { .. }.dispatch();`, `auth.login(..);`, `tx.schema().create(..);` | `.await` them: they are lazy futures, and without `.await` nothing happens (only a warning). |

Also frequent: a relation read without `with(..)`/`load(..)` panics; `laravel::abort(403);` as a statement does
nothing (`return Err(laravel::abort(403))` or `laravel::abort!(403)`); a new migration file is ignored without a
`build.rs` `cargo::rerun-if-changed=database/migrations`; `let _ = queue::fake();` drops the fake at once.

## By domain

Read the file for the code you are about to write:

- [orm.md](orm.md): `#[model]`, queries and typed columns, `create!`/`update!`, relations and eager loading,
  route model binding, hooks.
- [migrations.md](migrations.md): migration files and registration, `build.rs`, schema builder order, framework
  table macros.
- [routing.md](routing.md): route files, `.api(..)` prefix, `Params<T>`, handler argument order, links without
  route names, groups, middleware.
- [requests.md](requests.md): `#[laravel::input]` and validation rules, `Valid<T>`, `Json<T>` input, responses and
  status codes, session.
- [errors.md](errors.md): `laravel::Result`, `abort!`, `Option` → 404, client-visible messages, `invalid!`,
  `laravel::task::spawn`.
- [auth.md](auth.md): user model, `Auth<U>` login and `attempt`, `Password` fields, `Authenticated<U>` and
  `Authenticate`, login page marking, hashing, `#[policy]` and `authorize`.
- [queues.md](queues.md): `#[derive(Queueable)]` + `#[job]`, options and retries, awaited `dispatch`, `Inject<T>` in
  `handle`, durable vs background work, `#[schedule::tasks]`.
- [testing.md](testing.md): `#[laravel::test]` and the test factory, request builders and assertions, `acting_as`,
  fake guards, awaited database assertions.
- [views.md](views.md): `view(..)` + `data!`, imports outside the prelude, helper-name keys, Inertia props and
  callbacks, `web`-only Inertia, MiniJinja template traps.
- [bootstrap.md](bootstrap.md): package vs crate name, features, `#[async_trait]`, service factories and
  `#[singleton]`, config sections, `#[laravel::once]`, module discovery.
- [cli.md](cli.md): `#[command]` functions and clap, registering command structs, console output and `table`,
  processes and `ensure_successful`, synchronous `main`.

## On a compile error

1. `cannot find` a type, trait, macro or method: the name is invented. Find the real one in the domain file above,
   or `grep -rn` the crate source; do not guess a second name.
2. An error inside a macro expansion (`#[model]`, `create!`, `#[job]`, `migrations!`): read the macro's message; it
   usually names the fix (field to rename, column missing from `create!`, ...).
3. `the trait bound ... Handler ... is not satisfied`: a body extractor (`Valid<T>`, `Json<T>`) that is not the last
   argument, or a non-extractor argument. Add `#[laravel::routing::debug_handler]` to the handler for a readable
   error.
