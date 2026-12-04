# Views, templates and Inertia (laravel-rust 0.2.0)

Read before writing a handler that renders a view or an Inertia page, a template, or the Inertia middleware. Every
`rust` block below is compile-checked against 0.2.0; the wrong side of each pair is checked to fail. Template
(`html`) blocks are not checked.

## Traps: wrong → right

### 1. `view(name, data! { .. })`, not `View::make(..)` or `.with(..)`

Wrong: PHP's `view('greeting')->with('name', $name)` or `View::make(..)`. There is no `View::make`, and `View` takes no data through a `with(key, value)` method.

```rust,compile_fail,E0599
use laravel::prelude::*;
use laravel::view::View;

pub async fn show() -> View {
    view("greeting", ()).with("name", "James")
}
```

Right: all the data in the second argument, with `data!` (`name` borrows a local, `name => value` takes a value) or
any `Serialize` value; `()` means no data. Dots in the name are directories (`posts.show` is
`resources/views/posts/show.html`). A missing view is a `500` when the response renders, not a compile error.

```rust
use laravel::prelude::*;
use laravel::view::View;

pub async fn show() -> View {
    let name = String::from("James");

    view("greeting", data! { name, title => "Welcome" }).with_status(200)
}
```

### 2. Only `view` and `data!` come from the prelude

Wrong: `use laravel::prelude::*;` then `-> View`, `-> Page`, `props!` or `Head` without importing them.

```rust,compile_fail,E0425
use laravel::prelude::*;

pub async fn show() -> View {
    view("greeting", ())
}
```

Right: import them from their modules: `laravel::view::{View, Html}`, `laravel::inertia::{self, Page, props}`,
`laravel::head::{self, Head}`.

```rust
use laravel::head::{self, Head};
use laravel::prelude::*;
use laravel::view::View;

pub async fn show() -> laravel::Result<View> {
    head::merge(Head::new().title("Pricing").description("Plans and prices"));

    Ok(view("pricing", ()))
}
```

### 3. A data key named like a template helper hides the helper

Wrong (compiles; the page fails with "is not callable"): `data! { url => .., route => .., error => .. }`. The
template functions `url`, `route`, `error`, `old`, `session`, `head`, `vite`, `csrf_token`, `csrf_field` are globals,
and a data key of the same name shadows them for the whole template.

Right: name the key after what it holds.

```rust
use laravel::prelude::*;
use laravel::view::View;

pub async fn show() -> View {
    let share_url = String::from("https://example.com/p/1");
    let error_message: Option<String> = None;

    view("posts.show", data! { share_url, error_message })
}
```

### 4. Inertia prop callbacks own what they capture

Wrong: a `lazy`/`optional`/`defer` callback that borrows a handler local or the request. Callbacks run after the
handler returns, so they must be `'static`.

```rust,compile_fail,E0373
use laravel::inertia::{self, Page, props};

pub async fn dashboard() -> Page {
    let team = String::from("core");

    inertia::render("Dashboard", props! { members => inertia::lazy(|| async { team.len() }) })
}
```

Right: `async move ||` with owned (cloned) values. A callback returning `Result<T, E>` where both sides are
`Serialize` is ambiguous for `lazy`: use `inertia::try_lazy`.

```rust
use laravel::inertia::{self, Page, props};

pub async fn dashboard() -> Page {
    let team = String::from("core");

    inertia::render(
        "Dashboard",
        props! {
            team => team.clone(),
            members => inertia::lazy(async move || team.len()),
        },
    )
}
```

### 5. `props!` keeps your key casing

Wrong (compiles; the client sees `can_edit`, and `props.canEdit` is `undefined`): `props! { can_edit }` for a
JavaScript client that expects camelCase.

Right: name the key explicitly. Every prop, shared or not, reaches the browser: never pass a whole user row with
secrets; `PasswordHash` and `RememberToken` are not `Serialize`, so they cannot leak by accident.

```rust
use laravel::inertia::{self, Page, props};

pub async fn edit() -> Page {
    let can_edit = true;

    inertia::render("Posts/Edit", props! { canEdit => can_edit })
}
```

### 6. Inertia and session helpers work only in the `web` group

Wrong (run time `500`): `inertia::render(..)` in an `api` route, or `csrf_token()`, `csrf_field()`, `session(..)`
in a template rendered from one. `Request::inertia()` is `None` there.

Right: Inertia pages and session-backed views go in the `web` routes, and the Inertia middleware is appended to the
`web` group (`src/app.rs` of the skeleton):

```
.with_middleware(|middleware, _| {
    middleware.web(|web| {
        web.append(inertia::middleware(HandleInertiaRequests));
    });
})
```

`share` in the middleware reads the user before the handler runs: redirect after login or logout, or the page keeps
showing the previous user.

### 7. Template traps (MiniJinja, not Blade)

Templates are Jinja (`{{ }}`, `{% if %}`, `{% extends "layouts.app" %}`, `{% block %}`), not Blade (`@if`,
`@extends`, `{!! !!}`). View names are dotted, not paths.

| Wrong | Right |
|---|---|
| `{{ head() }}` in the Inertia root view (error) | `{{ inertia_head }}` |
| `data-items="{{ items\|tojson }}"` (breaks the attribute) | `data-items="{{ items\|js }}"` or single quotes |
| `{% set total = total + x %}` inside a loop (lost after it) | `{% set ns = namespace(total=0) %}` then `{% set ns.total = ns.total + x %}` |
| `{!! html !!}`, `\|raw` | Output is auto-escaped; pass `Html::raw(..)` from Rust for trusted markup only |

```html
{% extends "layouts.app" %}
{% block content %}
  {% set ns = namespace(total=0) %}
  {% for order in orders %}{% set ns.total = ns.total + order.amount %}{% endfor %}
  <div data-orders='{{ orders|tojson }}'>{{ ns.total }}</div>
{% endblock %}
```

## Checklist

- [ ] `view("dotted.name", data! { .. })`; `View`, `Page`, `props!`, `Head` imported explicitly.
- [ ] No data key named `url`, `route`, `error`, `old`, `session`, `head`, `vite`, `csrf_token`, `csrf_field`.
- [ ] Inertia: middleware appended to the `web` group, pages rendered only from `web` routes.
- [ ] Prop callbacks are `async move ||` over owned values; `try_lazy` for `Result` callbacks.
- [ ] Prop keys in the casing the client expects; no secrets in props (shared ones included).
- [ ] `resources/views` deployed with the binary, or embedded with `laravel::embed!("resources/views")`.
- [ ] Outside debug mode the root view and Vite manifest are cached at startup: restart after `npm run build`.
- [ ] Features `minijinja` and `inertia` (default) kept on; without `minijinja` no engine renders `.html`.
- [ ] Tests: `assert_view_*` see only data passed to `view(..)`, not shared data; Inertia pages with
      `response.assert_inertia()`.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `view`, `View`, `data!`: `laravel-rust-http-0.2.0/src/view/mod.rs:64`, `:323`; prelude
  `laravel-rust-0.2.0/src/prelude.rs:46`; docs `views.md:44`, `:55`.
- Helper names and shadowing: `laravel-rust-http-0.2.0/src/view/jinja.rs:134`, `:538`; docs `templates.md:60`.
- Inertia `render`, `lazy`, `try_lazy`, `props!`: `laravel-rust-http-0.2.0/src/inertia/mod.rs:1034`;
  `inertia-laravel-rust-0.1.1/src/props/mod.rs:221`, `:239`, `:274`, `:297`; docs `inertia.md:104`, `:112`, `:197`,
  `:261`, `:386`, `:400`.
- Templates: `laravel-rust-http-0.2.0/src/view/jinja.rs:153`, `:389`; docs `templates.md:65`, `:112`, `:293`,
  `:656`; head `docs/head.md:64`.
- Caching and embedding: docs `inertia.md:148`, `views.md:262`, `:340`.
