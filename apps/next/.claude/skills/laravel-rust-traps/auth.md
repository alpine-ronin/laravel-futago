# Auth: users, login, guards, hashing, policies (laravel-rust 0.2.0)

Read before writing a user model, a login or logout handler, a protected route, a password hash or check, or a
policy. Every `rust` block below is compile-checked against 0.2.0; the wrong side of each pair is checked to fail.

## Traps: wrong → right

### 1. No `Auth`/`Hash` facade, no login by hand

Wrong: PHP's `Auth::attempt(..)`, or looking the user up, `Hash::check(..)`, then `session.put("user_id", ..)`. There
is no facade; a hand-made login skips session regeneration, rehashing, the remember cookie and the 422/redirect on
failure.

```rust,compile_fail,E0433
use laravel::prelude::*;

pub async fn login(email: String, password: String) -> laravel::Result<Redirect> {
    Auth::attempt(&email, &password).await?;
    Ok(Redirect::to("/dashboard"))
}
```

Right: register the session guard once (`.with_auth(|auth, _| { auth.session::<model::Users<User>>(); })` in
`src/app.rs`), then take the `Auth<U>` extractor and await `attempt`. A wrong password is a validation error on
`email` (redirect back with the message, `422` for JSON). `Auth` is not in the prelude: import `laravel::auth::Auth`.

```rust
use laravel::auth::{Auth, Authenticatable, RememberToken};
use laravel::hash::{Password, PasswordHash};
use laravel::model::model;
use laravel::prelude::*;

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

#[laravel::input]
#[validate(anyone)]
pub struct Login {
    #[transform(lowercase)]
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: Password,
    #[serde(default)]
    remember: bool,
}

pub async fn login(auth: Auth<User>, Valid(form): Valid<Login>) -> laravel::Result<Redirect> {
    auth.attempt(&form.email, &form.password).remember(form.remember).await?;
    Ok(Redirect::to("/dashboard"))
}

pub async fn logout(auth: Auth<User>) -> laravel::Result<Redirect> {
    auth.logout().await?;
    Ok(Redirect::to("/"))
}

pub fn configure() -> laravel::foundation::ApplicationBuilder {
    Application::configure().with_auth(|auth, _| {
        auth.session::<laravel::model::Users<User>>();
    })
}
```

`Redirect::intended(handler, ())` (back to the page the guest first asked for) is the usual success target once a
login page is marked (see 5).

### 2. Password form fields are `Password`, not `String`

Wrong: `password: String` in the form. `attempt`, `validate` and `update_password` take `&Password`.

```rust,compile_fail,E0308
use laravel::auth::Auth;

pub async fn login<U: laravel::auth::Authenticatable>(
    auth: Auth<U>,
    email: String,
    password: String,
) -> laravel::Result<()> {
    auth.attempt(&email, &password).await?;
    Ok(())
}
```

Right: `laravel::hash::Password` (a `Deserialize` newtype: redacted in logs, a validation error past bcrypt's
72 bytes). Convert with `Password::from(..)` where the value is not from a form. See the right side of 1.

### 3. `PasswordHash` and `RememberToken` need `#[serde(skip)]`

Wrong: the user model without `#[serde(skip)]`: `#[model]` derives `Serialize`, which neither type implements (so
the hash can never leak into JSON). The macro error names the fix.

```rust,compile_fail
use laravel::auth::Authenticatable;
use laravel::hash::PasswordHash;
use laravel::model::model;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub email: String,
    pub password: PasswordHash,
}
```

Right: `#[serde(skip)]` on `password` and `remember_token` (right side of 1). The derive finds fields by name (`id`,
`password`, `remember_token`, `email`, `email_verified_at`) or `#[auth(..)]`; log in by another column with
`#[auth(username)]` on it, and name the form field the same. Add `#[transform(lowercase)]` to the form's email:
lookups are case-sensitive on PostgreSQL and SQLite.

### 4. `login`, `attempt` and `dispatch`-like calls are lazy

Wrong (compiles with an `unused_must_use` warning; nobody is logged in): `auth.login(&user);` or
`auth.attempt(..).remember(true);` without `.await`. They return `PendingLogin`/`PendingAttempt`, which run only
when awaited.

Right: `.remember(..)` first, then `.await?`.

```rust
use laravel::auth::{Auth, Authenticatable};

pub async fn sign_in_after_register<U: Authenticatable>(auth: Auth<U>, user: U) -> laravel::Result<()> {
    auth.login(&user).remember(true).await?;
    Ok(())
}
```

### 5. Protect routes with the extractor or the middleware, not inline checks

Wrong (compiles, works, but duplicated and wrong for browsers): `if auth.user().await?.is_none() { return
Err(laravel::abort(401)); }` at the top of each handler. A browser should be redirected to the login form.

Right: `Authenticated(user): Authenticated<User>` (prelude) as a handler argument, or `.middleware(Authenticate)` on
a route or group; a guest is redirected to the page marked `#[laravel::auth::page(login)]`, or gets `401` for JSON.
Without a marked login page every guest gets `401`, a browser too. `Auth<User>` is for optional users
(`auth.user().await?` is an `Option`).

```rust
use laravel::auth::{Authenticatable, Authenticate, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel::prelude::*;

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

#[laravel::auth::page(login)]
pub async fn show_login() -> &'static str {
    "login form"
}

pub async fn dashboard(Authenticated(user): Authenticated<User>) -> laravel::Result<Json<User>> {
    Ok(Json(user))
}

pub async fn settings() -> &'static str {
    "settings"
}

pub fn routes(route: &mut Router) {
    route.get("/login", show_login);
    route.get("/dashboard", dashboard);
    route.get("/settings", settings).middleware(Authenticate);
}
```

`RedirectIfAuthenticated` keeps logged-in users off guest pages (it sends them to the `home` page);
`RequireVerifiedEmail` goes after `Authenticate`.

### 6. Hashing: async free functions, plain password first

Wrong: `Hash::make(..)`/`Hash::check(..)` (no facade), or `laravel::hash::check(..)` used as a `bool` without
`.await`.

```rust,compile_fail,E0308
pub fn matches(plain: &str, hash: &str) -> bool {
    if laravel::hash::check(plain, hash) {
        return true;
    }
    false
}
```

Right: `laravel::hash::make(plain).await?` returns a `PasswordHash`; `laravel::hash::check(plain, hash).await` is a
`bool` (plain first). Both need the application context (they panic in a bare `#[tokio::test]`).
`needs_rehash` is sync. `attempt` already checks and rehashes: call these only for your own flows.

```rust
use laravel::hash::{self, PasswordHash};

pub async fn new_hash(plain: &str) -> laravel::Result<PasswordHash> {
    hash::make(plain).await
}

pub async fn matches(plain: &str, stored: &PasswordHash) -> bool {
    hash::check(plain, stored).await
}
```

### 7. Authorization is a `#[policy]` and `authorize`, not a `Gate`

Wrong: `Gate::allows("update-post", ..)`, a `fn update(&self, ..)` method, or a role check copied into each handler.

```rust,compile_fail,E0433
pub async fn can_update(post_id: i64) -> bool {
    Gate::allows("update-post", post_id)
}
```

Right: an inherent `impl` marked `#[laravel::auth::policy]`; each fn is an ability taking the user first (`&User`:
guests are denied without running it; `Option<&User>` to decide for guests), then at most three arguments, no
`self`. Check with `user.authorize(Policy::ability, arg).await?` (a `403` on denial) or `user.can(..).await?`
(a `bool`), from `Authorizable` in the prelude. Pass `()` for no argument and a tuple for two or three. Helpers go in
a separate `impl` block.

```rust
use laravel::auth::{Authenticatable, RememberToken, policy};
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel::prelude::*;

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

#[model]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub title: String,
}

pub struct PostPolicy;

#[policy]
impl PostPolicy {
    pub fn update(user: &User, post: &Post) -> bool {
        user.id == post.user_id
    }

    pub fn view(_user: Option<&User>, _post: &Post) -> bool {
        true
    }
}

pub async fn edit(Authenticated(user): Authenticated<User>, post: Post) -> laravel::Result<Json<Post>> {
    user.authorize(PostPolicy::update, &post).await?;
    Ok(Json(post))
}
```

A form can authorize itself: `#[validate(authorize(PostPolicy::update, route("post")))]` instead of
`#[validate(anyone)]` (see [requests.md](requests.md)).

## Checklist

- [ ] One session guard, registered in `with_auth` with `model::Users<User>`; a second `auth.session::<..>()` panics
      at startup. API keys or tokens: a `RequestGuard` with `.middleware(Authenticate::via::<G>())` (then
      `login`/`attempt`/`logout` on those routes return `500`).
- [ ] User model: `#[model] #[derive(Authenticatable)]`, `#[serde(skip)]` on `PasswordHash` and `RememberToken`;
      migration with `table.string("password")` and `table.remember_token()`.
- [ ] Imports: `laravel::auth::{Auth, Authenticate, policy, ..}`; only `Authenticated` and `Authorizable` are in the
      prelude.
- [ ] Every `login`/`attempt` is `.await`ed; `.remember(..)` before the await.
- [ ] Form password fields are `laravel::hash::Password`; email fields `#[transform(lowercase)]`.
- [ ] The login handler is `#[laravel::auth::page(login)]` (else guests get `401`); `reset_password` routes have
      `{token}`, `verify_email` routes `{id}` and `{hash}`, or startup fails.
- [ ] Protected routes: `Authenticated<User>` or `Authenticate`; suspended accounts are not filtered by
      `model::Users`: reject them in a middleware or at login.
- [ ] `Passwords::reset` does not log the user in; reset and verification emails need `impl From<&User> for
      Address`, a queue worker and (reset) a shared cache store.
- [ ] Policies: `&User` abilities never run for guests; `before` is a plain fn returning `Option<bool>`.
- [ ] Throttle login with `laravel::rate_limit::{check, hit, clear}` (`ValidRequest<Login>` gives the IP).
- [ ] Tests: `app.get(..).acting_as(&user)`, `assert_authenticated_as(&user)` (see [testing.md](testing.md)).

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- Prelude (`Authenticated`, `Authorizable` only): `laravel-rust-0.2.0/src/prelude.rs:32`; `laravel::auth`
  re-exports `laravel-rust-0.2.0/src/auth/mod.rs:61`.
- `Auth::attempt`, `login`, `logout`, lazy `PendingLogin`/`PendingAttempt`:
  `laravel-rust-http-0.2.0/src/auth/guard.rs:512`, `:486`, `:530`, `:765`, `:801`; docs `authentication.md:156`.
- `Authenticatable` derive and fields: `laravel-rust-http-macros-0.2.0/src/authenticatable.rs:85`; `PasswordHash`,
  `RememberToken` without `Serialize`: `laravel-rust-http-0.2.0/src/auth/mod.rs:843`; docs `authentication.md:42`.
- `with_auth`, one session guard: `laravel-rust-0.2.0/src/foundation/mod.rs:567`,
  `laravel-rust-http-0.2.0/src/auth/mod.rs:525`; docs `authentication.md:96`.
- `Authenticated`, `Authenticate`, `401` without a login page: `laravel-rust-http-0.2.0/src/auth/guard.rs:283`,
  `laravel-rust-http-0.2.0/src/auth/middleware.rs:29`, `laravel-rust-http-0.2.0/src/auth/pages.rs:37`; docs
  `authentication.md:123`, `:289`, `:367`.
- `hash::make`, `check`, `needs_rehash`, `Password`: `laravel-rust-core-0.2.0/src/hash/mod.rs:58`, `:90`, `:122`,
  `:266`; docs `hashing.md:54`.
- `#[policy]`, `Authorizable`: `laravel-rust-http-macros-0.2.0/src/policy.rs:10`, `:140`,
  `laravel-rust-http-0.2.0/src/auth/policy.rs:309`; docs `authorization.md:34`, `:180`, `:282`, `:359`.
- Request guards: `laravel-rust-http-0.2.0/src/auth/mod.rs:490`, `laravel-rust-http-0.2.0/src/auth/middleware.rs:127`;
  docs `authentication.md:492`, `:527`.
