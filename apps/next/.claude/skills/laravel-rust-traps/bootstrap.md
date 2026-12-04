# Bootstrap, services and configuration (laravel-rust 0.2.0)

Read before touching `Cargo.toml`, `src/lib.rs`/`src/app.rs`, a service provider, a container service, a config
section or a memoized function. Every `rust` block below is compile-checked against 0.2.0; the wrong side of each pair
is checked to fail.

## Traps: wrong → right

### 1. The package is `laravel-rust`, the crate is `laravel`

Wrong: `use laravel_rust::..` (the package name), or a second `laravel` package.

```rust,compile_fail,E0433
use laravel_rust::prelude::*;
```

Right: `use laravel::..` everywhere. The application's own library must be named `app` (the macros and the
`#[laravel::test]` factory refer to `app::..`), and the database APIs need a `database-*` feature: the defaults are
only `inertia` and `minijinja`. Rust 1.99+, edition 2024.

```toml
[lib]
name = "app"

[dependencies]
laravel-rust = { version = "0.2.0", features = ["database-postgres"] }
serde = { version = "1", features = ["derive"] }
```

```rust
use laravel::prelude::*;

pub async fn up() -> laravel::Result<&'static str> {
    Ok("ok")
}
```

### 2. `#[async_trait]` is not in the prelude, and the framework does not need it

Wrong: `#[async_trait]` on an impl, assuming the prelude brings it (PHP interfaces translated to async traits).

```rust,compile_fail
use laravel::prelude::*;

pub trait Geocoder {
    async fn lookup(&self, query: &str) -> laravel::Result<(f64, f64)>;
}

pub struct Mapbox;

#[async_trait]
impl Geocoder for Mapbox {
    async fn lookup(&self, _query: &str) -> laravel::Result<(f64, f64)> {
        Ok((0.0, 0.0))
    }
}
```

Right: the framework's extension points are attributes (`#[job]`, `#[command]`, `#[singleton]`, `#[listener]`,
`#[policy]`), not traits to implement. Your own traits use native `async fn` (Rust 1.75+); add the `async-trait`
crate yourself only if you need `dyn Trait` with async methods.

```rust
pub trait Geocoder {
    async fn lookup(&self, query: &str) -> laravel::Result<(f64, f64)>;
}

pub struct Mapbox;

impl Geocoder for Mapbox {
    async fn lookup(&self, _query: &str) -> laravel::Result<(f64, f64)> {
        Ok((0.0, 0.0))
    }
}
```

### 3. A service factory is async, takes the app and returns `laravel::Result<T>`

Wrong: a factory returning the service itself, or `Arc<T>` (the container already shares it).

```rust,compile_fail,E0277
use std::sync::Arc;

use laravel::prelude::*;

pub struct Stripe {
    key: String,
}

pub fn configure() -> laravel::foundation::ApplicationBuilder {
    Application::configure().with_services(|app| {
        app.singleton(|_app| Arc::new(Stripe { key: String::new() }));
    })
}
```

Right: `async |app| Ok(T)` registering `T`, read config with `app.config()` (the global `laravel::config()` panics
inside providers), take it in handlers as `Inject<T>`. Or put `#[singleton]` on an async function next to the service:
its arguments are `Section<T>` and `Inject<T>`, like a handler's. `singleton` closures are `Fn` (called again after a
failed build): clone captured values, don't move them out.

```rust
use laravel::config::Section;
use laravel::container::singleton;
use laravel::prelude::*;

#[derive(Clone, Section)]
pub struct StripeConfig {
    #[env("STRIPE_KEY", required)]
    pub key: String,
}

pub struct Stripe {
    pub key: String,
}

#[singleton]
async fn stripe(config: Section<StripeConfig>) -> laravel::Result<Stripe> {
    Ok(Stripe { key: config.key.clone() })
}

pub async fn charge(stripe: Inject<Stripe>) -> laravel::Result<String> {
    Ok(stripe.key.len().to_string())
}
```

### 4. `#[derive(Section)]` already derives `Default`

Wrong: `#[derive(Default, Section)]`; also `#[env(.., required)]` together with `default = ..` or an `Option` field
(a macro error).

```rust,compile_fail,E0119
use laravel::config::Section;

#[derive(Clone, Default, Section)]
pub struct Search {
    #[env("SEARCH_URL", default = "http://localhost:7700")]
    pub url: String,
}
```

Right: `Section` alone; `required` for a variable the app cannot start without, `default = ..` or `Option<T>` for
the rest. No registration: the section is read at startup, as long as its module is declared with `mod`.

```rust
use laravel::config::Section;

#[derive(Clone, Section)]
pub struct Search {
    #[env("SEARCH_URL", default = "http://localhost:7700")]
    pub url: String,

    #[env("SEARCH_KEY")]
    pub key: Option<String>,
}
```

### 5. `#[laravel::once]` arguments are owned and `Hash`

Wrong: a borrowed argument (`&str`), or a return type that is not `Clone`.

```rust,compile_fail
#[laravel::once]
pub async fn team_size(team: &str) -> laravel::Result<usize> {
    Ok(team.len())
}
```

Right: owned arguments; wrap a large or non-`Clone` result in `Arc`. The body runs once per request, errors
included (a failed call is not retried until the next request).

```rust
#[laravel::once]
pub async fn team_size(team: String) -> laravel::Result<usize> {
    Ok(team.len())
}
```

## Other run-time traps

- A forgotten `mod x;` silently disables every route file, command, job, section and `#[singleton]` in `x`.
- `APP_BASE_PATH` in `.env` is ignored (the `.env` is found from the base path); set it in the process environment.
  An unset `APP_ENV` means production.
- `Application::resolve` returns `Inject<T>` and panics on failure; `Container::resolve` returns
  `laravel::Result<Arc<T>>`: use `?`.
- `laravel::config()` panics outside the application context (providers' `register`, a plain `tokio::spawn`): use
  `app.config()`, `Section<T>`, or `laravel::task::spawn`.

## Checklist

- [ ] `laravel-rust` with the `database-*` feature of the database in use; `[lib] name = "app"`; edition 2024.
- [ ] `use laravel::..`, never `laravel_rust`; `laravel::Result` written out (not in the prelude).
- [ ] Every module declared with `mod`; nothing is discovered in an undeclared module.
- [ ] Services: `async` factories returning `laravel::Result<T>`, or `#[singleton]`/`#[bind]` functions; never `Arc<T>`.
- [ ] Config: `#[derive(Clone, Section)]` structs read through `Section<T>`, not `config('x.y')` strings.
- [ ] No `#[async_trait]` unless the `async-trait` crate is a dependency.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- Crate name and features: `laravel-rust-0.2.0/Cargo.toml:63`, `:113`; docs `installation.md:27`, `:85`.
- Prelude (no `Result`, no `async_trait`): `laravel-rust-0.2.0/src/prelude.rs:18`, `:28`.
- Services: `laravel-rust-0.2.0/src/container/registrar.rs:584`; `laravel-rust-macros-0.2.0/src/service.rs:50`,
  `:65`; resolve `laravel-rust-core-0.2.0/src/container/services.rs:491`,
  `laravel-rust-0.2.0/src/foundation/mod.rs:204`; docs `container.md:79`, `:102`, `:275`.
- Sections: `laravel-rust-macros-0.2.0/src/section.rs:36`, `:72`, `:152`; docs `configuration.md:96`, `:176`.
- `config()` context: `laravel-rust-core-0.2.0/src/config/mod.rs:167`; docs `configuration.md:145`, `:257`,
  `context.md:139`.
- `once`: `laravel-rust-macros-0.2.0/src/once.rs:72`; docs `context.md:79`, `:134`.
- Module discovery: docs `structure.md:149`.
