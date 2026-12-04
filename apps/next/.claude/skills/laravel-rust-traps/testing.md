# Testing: `#[laravel::test]`, requests, fakes (laravel-rust 0.2.0)

Read before writing a test. Every `rust` block below is compile-checked against 0.2.0; the wrong side of each pair is
checked to fail. The blocks name their factory (`app = test_app`); in a project from the skeleton, plain
`#[laravel::test]` calls `app::testing::create`, which needs the library target named `app` and a `src/testing.rs`
(see 1).

## Traps: wrong → right

### 1. No `TestClient`: `#[laravel::test]` hands the test an `Application`

Wrong: `TestClient::new(app::configure()).await`, `#[tokio::test]` with `reqwest` against a served port, or
`#[tokio::test]` calling framework code (`hash::make`, `config()`, models: they panic without the application
context).

```rust,compile_fail,E0432
use laravel::testing::TestClient;

#[tokio::test]
async fn status_is_ok() {
    let client = TestClient::new().await;
    client.get("/api/status").await;
}
```

Right: `use laravel::testing::prelude::*;` and `#[laravel::test] async fn name(app: Application)`. Requests are
built on `app` (`get`, `post`, `put`, `patch`, `delete`), sent by `.await`, and return a `TestResponse` whose
assertions chain. No server, no port, CSRF passes. A `422` with field errors is `assert_invalid(&["field"])`; a form
redirect with errors is `assert_redirect_back_with_errors(&["field"])`.

```rust
use laravel::testing::prelude::*;

fn test_app() -> Application {
    Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).create()
}

#[laravel::test(app = test_app)]
async fn status_is_ok(app: Application) {
    app.get("/api/status").await.assert_ok();
}

#[laravel::test(app = test_app)]
async fn a_post_needs_a_title(app: Application) {
    app.post("/api/posts")
        .json(serde_json::json!({ "title": "" }))
        .await
        .assert_unprocessable()
        .assert_invalid(&["title"]);
}
```

The skeleton's `src/testing.rs` defines `create()` and `configure()` (`crate::configure().for_testing(..)
.with_envs([..]).refresh_database()`); without that module or with another library name, every test must pass
`app = ..`. One test with other settings: `fn app_in_euros() -> Application {
app::testing::configure().with_env("BILLING_CURRENCY", "eur").create() }` and `#[laravel::test(app = app_in_euros)]`.

### 2. `acting_as` is on the request, not on the application

Wrong: PHP's `$this->actingAs($user)->get(..)` translated as `app.acting_as(&user).get(..)`.

```rust,compile_fail,E0599
use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel::testing::prelude::*;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
}

fn test_app() -> Application {
    Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).create()
}

#[laravel::test(app = test_app)]
async fn dashboard(app: Application) -> laravel::Result<()> {
    let user = User::find_or_fail(1).await?;
    app.acting_as(&user).get("/dashboard").await.assert_ok();
    Ok(())
}
```

Right: `app.get(..).acting_as(&user).await`. It does not log the user into the session: `assert_authenticated*`
read the session login and do not see it. To test the login itself, post the form and assert
`assert_authenticated_as(&user)`; cookies are carried to the next request only with `with_cookies_from(&response)`.

```rust
use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::{self, PasswordHash};
use laravel::model::{create, model};
use laravel::testing::prelude::*;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
}

fn test_app() -> Application {
    Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).create()
}

#[laravel::test(app = test_app)]
async fn users_see_their_dashboard(app: Application) -> laravel::Result<()> {
    let password = hash::make("secret-password").await?;
    let user = create!(User { email: "ada@example.com", password }).await?;

    app.get("/dashboard").acting_as(&user).await.assert_ok();
    app.get("/dashboard").await.assert_redirect();

    let response = app
        .post("/login")
        .form(serde_json::json!({ "email": "ada@example.com", "password": "secret-password" }))
        .await;
    response.assert_redirect().assert_authenticated_as(&user);
    app.get("/dashboard").with_cookies_from(&response).await.assert_ok();
    Ok(())
}
```

### 3. A fake is a guard: `let _ = queue::fake();` drops it at once

Wrong (compiles, no warning): `let _ = queue::fake();` or `queue::fake();` as a statement. The guard is dropped on the
spot; tests then run every job inline on `sync`, and `assert_pushed` has nothing to read. Same for `mail::fake()`,
`event::fake()`, `notification::fake()`, `http::client::fake()`.

Right: bind it for the whole test (`let queue = queue::fake();`); `only::<J>()`/`except::<J>()` consume and return
it, so bind their result. To run a job's `handle` in a test, `app.job(job)` and assert on the outcome.

```rust
use laravel::queue::{self, Queueable, job};
use laravel::testing::prelude::*;

#[derive(Queueable)]
pub struct SendWelcomeEmail {
    pub user_id: i64,
}

#[job(name = "testing.send-welcome-email")]
impl SendWelcomeEmail {
    async fn handle(self) -> laravel::Result<()> {
        Ok(())
    }
}

fn test_app() -> Application {
    Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).create()
}

#[laravel::test(app = test_app)]
async fn registering_queues_the_welcome_email(app: Application) {
    let queue = queue::fake().only::<SendWelcomeEmail>();

    app.post("/register")
        .form(serde_json::json!({ "email": "ada@example.com" }))
        .await
        .assert_redirect();

    queue.assert_pushed_where::<SendWelcomeEmail>(|job| job.user_id == 1);
}

#[laravel::test(app = test_app)]
async fn the_welcome_email_job_succeeds(app: Application) {
    app.job(SendWelcomeEmail { user_id: 1 }).await.assert_succeeded();
}
```

### 4. Database assertions are futures

Wrong (compiles, checks nothing): `app.assert_database_has("posts", json!({..}));` without `.await`, or
`app.seed(..)` without `.await`.

Right: `.await` each one. They need the `database` feature and, in practice, `refresh_database()` in the test
factory (a migrated copy per test, rolled back after).

```rust
use laravel::testing::prelude::*;

fn test_app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .refresh_database()
        .create()
}

#[laravel::test(app = test_app)]
async fn storing_a_post_saves_it(app: Application) {
    app.post("/api/posts")
        .json(serde_json::json!({ "title": "Hello" }))
        .await
        .assert_created();

    app.assert_database_has("posts", serde_json::json!({ "title": "Hello" })).await;
    app.assert_database_count("posts", 1).await;
}
```

## Checklist

- [ ] `use laravel::testing::prelude::*;` and `#[laravel::test]`; no `#[tokio::test]` around framework code.
- [ ] The library target is `app` with `src/testing.rs` (`create`, `configure`), or every test names `app = ..`.
- [ ] Requests: `app.get(..)` + builders (`json`, `form`, `header`, `token`, `acting_as`) + `.await`.
- [ ] `acting_as` on the request; `assert_authenticated*` only after a real login.
- [ ] Fakes bound to a named variable for the whole test; `only`/`except` rebound.
- [ ] Without `queue::fake()`, jobs run inline (`QUEUE_CONNECTION=sync`); `event::fake()` also stops listeners.
- [ ] Database assertions and `seed` are `.await`ed; `refresh_database()` in the factory.
- [ ] `assert_json` is a subset match; equality is `assert_exact_json`.
- [ ] Time: `app.travel(5.minutes())`, `app.freeze_time()`; read time with `laravel::now()`.
- [ ] Services: `app.swap(fake)` before the request that builds them.
- [ ] Console: `app.command("name --flag").await.assert_successful()`; a `success` line goes to stderr
      (`assert_error_output_contains`).

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `#[laravel::test]`, default factory `::app::testing::create`: `laravel-rust-macros-0.2.0/src/testing.rs:11`, `:34`,
  `:64`; docs `testing.md:46`, `:113`, `:153`.
- `MakesHttpRequests`, `TestRequest`: `laravel-rust-0.2.0/src/testing/request.rs:50`, `:293`, `:313`; docs
  `testing.md:184`.
- `acting_as`, `with_cookies_from`, `assert_authenticated_as`: `laravel-rust-0.2.0/src/testing/request.rs:384`,
  `:263`, `laravel-rust-0.2.0/src/testing/response.rs:1776`; docs `testing.md:290`, `:349`, `:368`.
- `assert_invalid`, `assert_redirect_back_with_errors`: `laravel-rust-0.2.0/src/testing/response.rs:1455`; docs
  `testing.md:553`.
- `queue::fake` guard: `laravel-rust-queue-0.2.0/src/queue/fake.rs:72`, `:83`; `app.job`
  `laravel-rust-0.2.0/src/testing/queue.rs:56`; sync in tests `laravel-rust-0.2.0/src/foundation/mod.rs:417`; docs
  `testing.md:883`, `queues.md:1652`.
- Database assertions: `laravel-rust-0.2.0/src/testing/database.rs:71`, `:352`; `refresh_database`
  `laravel-rust-0.2.0/src/foundation/mod.rs:831`; docs `testing.md:748`, `:858`.
