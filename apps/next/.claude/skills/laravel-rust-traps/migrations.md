# Migrations and schema (laravel-rust 0.2.0)

Read before creating or changing a table. Every `rust` block below is compile-checked against 0.2.0; the wrong side
of each pair is checked to fail.

## Traps: wrong → right

### 1. No `Migration` trait, no `up`/`down`: one `migrate` function per file

Wrong: a PHP-style class, `#[async_trait]`, a `Schema` facade.

```rust,compile_fail,E0405
use laravel::db::schema::Blueprint;

pub struct CreatePostsTable;

#[async_trait::async_trait]
impl Migration for CreatePostsTable {
    async fn up(&self, schema: &Schema) -> laravel::Result<()> {
        schema.create("posts", |table: &mut Blueprint| { table.id(); }).await
    }
    async fn down(&self, schema: &Schema) -> laravel::Result<()> {
        schema.drop_if_exists("posts").await
    }
}
```

Right: a file `database/migrations/<YYYY_MM_DD_HHMMSS>_<name>.rs` (what `make:migration <name>` creates) with a
top-level `pub async fn migrate`. Its one parameter is `&mut AnyTransaction<'_>` (runs in a transaction) or
`&AnyConnection` (no transaction). Migrations run forward only: a file defining `up` or `down` is a compile error,
and there is no rollback, reset or refresh command.

```rust
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("posts", |table| {
            table.id();
            table.foreign_id("user_id").constrained().cascade_on_delete();
            table.string("title");
            table.string("slug").unique();
            table.text("body").nullable();
            table.timestamp("published_at").nullable();
            table.timestamps();

            table.index(["user_id", "published_at"]);
        })
        .await
}
```

### 2. A file outside the registered directory never runs (no error at all)

Wrong: `migrations/*.sql`, `src/database/*.rs`, or a `database/migrations/` directory never registered. Nothing
fails; the tables are just missing at run time.

Right: declare the directory once at module level and register it on the application builder (the official
skeleton already does), and add a `build.rs` so that adding or removing a file triggers a rebuild (`migrations!`
reads the directory at compile time).

```rust
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure().with_migrations(migrations())
}
```

`build.rs` at the crate root:

```rust
fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
}
```

### 3. Schema calls are lazy: each one needs `.await`

`tx.schema().create(..)` returns a `Change`, which does nothing until awaited (the compiler only warns). Each
statement takes its own `tx.schema()` and its own `.await?`.

Wrong (compiles with a warning, creates nothing): `tx.schema().create("tags", |t| { t.id(); }); Ok(())`.

```rust
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tags", |table| {
        table.id();
        table.string("name").unique();
    }).await?;

    tx.schema().alter("posts", |table| {
        table.foreign_id("tag_id").nullable().constrained().null_on_delete();
    }).await
}
```

### 4. Column modifiers go before `.constrained()` / `.references(..)`

They return a `ForeignKeyDefinition`, which has no `nullable`, `default`, ...

```rust,compile_fail,E0599
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema().alter("posts", |table| {
        table.foreign_id("editor_id").constrained().nullable();
    }).await
}
```

Right: `table.foreign_id("editor_id").nullable().constrained();`. `.constrained()` guesses the table by pluralising
the column (`editor_id` → `editors`); for anything else use `.references("users")`.

### 5. `timestamps()` takes no column modifiers; enum columns are `enumeration`

`timestamps()` returns `Timestamps` (only `.precision(..)`); its columns are already nullable. There is no `enum`
method (`enum` is a Rust keyword).

```rust,compile_fail,E0599
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema().create("orders", |table| {
        table.id();
        table.timestamps().nullable();
    }).await
}
```

```rust
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema().create("orders", |table| {
        table.id();
        table.enumeration("status", ["pending", "paid", "shipped"]);
        table.timestamps();
    }).await
}
```

### 6. Framework tables come from macros, never hand-written

Wrong: writing `jobs`, `failed_jobs`, `cache`, `sessions` tables in SQL or with the schema builder, from PHP
Laravel's layout. The framework reads its own schema.

Right: one migration file containing only the macro, e.g.
`database/migrations/0001_01_01_000002_create_jobs_table.rs`:

```rust
laravel::queue::tables!();
```

The macros: `laravel::queue::tables!()`, `laravel::cache::tables!()`, `laravel::workflow::tables!()` (plural), but
`laravel::session::table!()`, `laravel::feature::table!()` (singular). They take no argument, and the file holds
nothing else.

## Other run-time traps

- `.change()` redefines the whole column: repeat `.nullable()`, `.default(..)`, ... or they are dropped.
- `&AnyConnection` migrations are recorded only after `Ok`; a failure half-way leaves earlier statements applied.
  MySQL/MariaDB DDL commits implicitly even inside a transaction migration.
- `Schema::without_foreign_key_constraints` fails on `tx.schema()`; call it on
  `laravel::db::default_connection()?.schema()`.
- `migrate:fresh` drops every table on the connection, not only the framework's.
- On a server, run `./<binary> migrate --force` (the `laravel` CLI is not there; production prompts without `--force`).

### 7. `migrations!` is a module-level declaration, not an expression (changed in 0.2.0)

Wrong: the 0.1 form, still in older examples and in models' memory. It stops with "declare migrations at module
level".

```rust,compile_fail
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;

pub fn configure() -> ApplicationBuilder {
    Application::configure().with_migrations(laravel::db::migrations!("database/migrations"))
}
```

Right: `laravel::db::migrations!(fn migrations = "database/migrations");` at module level, then
`.with_migrations(migrations())` (trap 2). In a service provider: `app.migrations().add(migrations())`. Add `pub` or
`pub(crate)` before `fn` to call it from another module.

## Checklist

- [ ] File in `database/migrations/`, named `<timestamp>_<name>.rs`, created with `make:migration` when possible.
- [ ] One `pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()>`; no `up`/`down`, no trait.
- [ ] Every `tx.schema()...` is awaited; `?` on all but the last.
- [ ] `.nullable()` / `.default(..)` before `.constrained()`; `.references("table")` for irregular plurals.
- [ ] `laravel::db::migrations!(fn migrations = "database/migrations");` at module level, `.with_migrations(migrations())`
  registered once.
- [ ] `build.rs` has `cargo::rerun-if-changed=database/migrations`.
- [ ] Framework tables (`jobs`, `cache`, `sessions`, ...) through their `tables!`/`table!` macro.
- [ ] Model fields match the columns: `nullable()` ↔ `Option<_>`, a database default ↔ `#[default]`.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `migrate` signature, no `up`/`down`: `laravel-rust-database-macros-0.2.0/src/migrations.rs:182`, `:190`, `:216`.
- Registration: `laravel-rust-0.2.0/src/foundation/mod.rs:751`; docs `migrations.md:253`.
- Module-level form and its error: `laravel-rust-database-macros-0.2.0/src/migrations.rs:25`; docs `upgrade.md`
  (v0.2.0).
- `build.rs`: `laravel-rust-0.2.0/src/db/mod.rs:108`; docs `migrations.md:265`.
- Lazy `Change`: `laravel-rust-database-0.2.0/src/db/schema.rs:309`.
- Foreign keys: `laravel-rust-database-0.2.0/src/db/schema/blueprint.rs:1043`, `:1058`.
- `timestamps`, `enumeration`: `laravel-rust-database-0.2.0/src/db/schema/blueprint.rs:318`, `:227`.
- Table macros: `laravel-rust-database-macros-0.2.0/src/lib.rs:63`; `laravel-rust-0.2.0/src/queue.rs:117`.
- Canonical migration: docs `schema.md:34`.
