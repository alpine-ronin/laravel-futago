# ORM: models, queries, relations (laravel-rust 0.2.0)

Read before writing a model, a query, a relation or a create/update. The official `database-and-models` skill shows
the conventions; this file lists what agents get wrong. Every `rust` block below is compile-checked against 0.2.0;
the wrong side of each pair is checked to fail.

## Traps: wrong → right

### 1. There is no `Model` derive, and `#[model]` already derives `Clone`, `Debug`, `Serialize`

Wrong: `#[derive(Model)]`, `#[derive(sqlx::FromRow)]`, or re-deriving what the attribute adds.

```rust,compile_fail,E0119
use laravel::model::model;

#[derive(Clone, Debug)]
#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
}
```

Right: the attribute alone. The table defaults to the pluralised snake name (`BlogPost` → `blog_posts`); pass
`table = ".."` only to override it. Add `Deserialize` yourself if you need it; no `sqlx` dependency.

```rust
use laravel::model::model;
use laravel::time::Timestamp;

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
    pub body: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
```

### 2. No where-chains or column-name strings: columns are typed constants

Wrong: `where`, `where_eq`, `orWhere`, `"column"` strings on a model query.

```rust,fragment,compile_fail,E0599
use laravel::model::model;

#[model]
pub struct User {
    pub id: i64,
    pub email: String,
}

let user = User::query().where_eq("email", "a@b.c").first().await?;
```

Right: `filter` with the generated column constants (`User::email`), combined with `&`, `|`, `!`.

```rust,fragment
use laravel::model::model;

#[model]
pub struct User {
    pub id: i64,
    pub email: String,
    pub votes: i64,
}

let user: Option<User> = User::query().filter(User::email.eq("a@b.c")).first().await?;
let top: Vec<User> = User::query()
    .filter(User::votes.gt(100) & !User::email.ends_with("@test.local"))
    .order_by(User::votes.desc())
    .get()
    .await?;
```

### 3. Writes are macros, not `Model::create(&[..])`

Wrong: an array of `(column, value)` pairs, PHP style.

```rust,fragment,compile_fail,E0061
use laravel::model::model;

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
}

let post = Post::create(&[("title", "Hello")]).await?;
```

Right: `create!` with a struct literal (missing required columns are a compile error); `update!` on a `mut` binding.
`..input` fills from a `Fill`/`#[laravel::input(fills = Post)]` struct and comes last.

```rust,fragment
use laravel::model::{create, model, update};

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
    #[default]
    pub views: i64,
}

let mut post = create!(Post { title: "Hello" }).await?;
update!(post { title: "Hello again", views += 1 }).await?;
```

### 4. `update!`, `update()`, `increment`, `refresh` need `let mut`

```rust,fragment,compile_fail,E0596
use laravel::model::{model, update};

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
}

let post = Post::find_or_fail(1).await?;
update!(post { title: "x" }).await?;
```

Right: `let mut post = Post::find_or_fail(1).await?;`. `post.delete()` consumes the model instead.

### 5. Relations are fields, not methods returning `has_many(..)`

Wrong: PHP relation methods.

```rust,compile_fail,E0599
use laravel::model::model;

#[model]
pub struct Author {
    pub id: i64,
}

#[model]
pub struct Book {
    pub id: i64,
    pub author_id: i64,
}

impl Author {
    pub fn books(&self) -> laravel::model::HasMany<Book> {
        self.has_many::<Book>("author_id")
    }
}
```

Right: a field with a relation attribute. The foreign key defaults to `<parent>_id`; the macro also generates
`author.books()` (a query builder) and `Author::books` (the descriptor for `with`, `has`, `with_count`).

```rust
use laravel::model::{BelongsTo, HasMany, model};

#[model]
pub struct Author {
    pub id: i64,
    pub name: String,

    #[has_many]
    pub books: HasMany<Book>,
}

#[model]
pub struct Book {
    pub id: i64,
    pub author_id: i64,
    pub title: String,

    #[belongs_to]
    pub author: BelongsTo<Author>,
}
```

### 6. Relations never lazy-load: reading one not loaded panics (run time)

Wrong (compiles, panics): `let book = Book::find_or_fail(id).await?; book.author.name`.

Right: eager-load with `with` on the query, or `load` on a model you already hold. `try_loaded()` returns an
`Option` instead of panicking.

```rust,fragment
use laravel::model::{BelongsTo, HasMany, model};

#[model]
pub struct Author {
    pub id: i64,
    pub name: String,
    #[has_many]
    pub books: HasMany<Book>,
}

#[model]
pub struct Book {
    pub id: i64,
    pub author_id: i64,
    #[belongs_to]
    pub author: BelongsTo<Author>,
}

let book = Book::query().with(Book::author).find_or_fail(1).await?;
let name = &book.author.name;

let mut author = Author::find_or_fail(1).await?;
author.load(Author::books).await?;
let count = author.books.len();
let _ = (name, count);
```

### 7. No manual 404: `find_or_fail`, or route model binding

Wrong: axum's `Path` and a hand-written 404 (`Path` is not in the framework).

```rust,compile_fail,E0531
use laravel::model::model;
use laravel::prelude::*;

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
}

async fn show(Path(id): Path<i64>) -> laravel::Result<Json<Post>> {
    let post = Post::find(id).await?.ok_or_else(|| laravel::abort(404))?;
    Ok(Json(post))
}
```

Right: declare the model as a handler argument; the route parameter is the snake-case model name (`{post}` for
`Post`, `{blog_post}` for `BlogPost`). A missing row or an unparseable key returns 404. `{post:slug}` binds by another
column. Inside a handler that has the id another way, `Post::find_or_fail(id)` returns the 404 error too.

```rust
use laravel::model::model;
use laravel::prelude::*;

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
}

fn web(route: &mut Router) {
    route.get("/posts/{post}", show);
    route.get("/blog/{post:title}", show);
}

async fn show(post: Post) -> Json<Post> {
    Json(post)
}
```

Two parameters of the same model (`/users/{user}/friends/{friend}`): take `user: User`, and resolve the other with
`request.model::<User>("friend").await?`. Only the raw value: `Params(id): Params<i64>`.

### 8. `#[column("name")]` takes parentheses; `#[model(table = "..")]` takes `=`

```rust,compile_fail
use laravel::model::model;

#[model(table = "blog_posts")]
pub struct Post {
    pub id: i64,
    #[column = "post_title"]
    pub title: String,
}
```

Right: `#[column("post_title")] pub title: String`.

### 9. A field may not be named like a generated method

`update`, `delete`, `find`, `create`, `query`, `load`, `fill`, `refresh`, `is`, ... are generated methods; a field
with that name does not compile. Rename the field and keep the column with `#[column("..")]`.

```rust,compile_fail
use laravel::model::model;

#[model]
pub struct Task {
    pub id: i64,
    pub delete: bool,
}
```

```rust
use laravel::model::model;

#[model]
pub struct Task {
    pub id: i64,
    #[column("delete")]
    pub marked_for_deletion: bool,
}
```

### 10. `impl Hooks` needs `#[model(hooks)]`

Without the `hooks` argument the macro emits an empty `impl Hooks`, and yours conflicts with it.

```rust,compile_fail,E0119
use laravel::model::{Draft, Hooks, model};

#[model]
pub struct Post {
    pub id: i64,
    pub title: String,
}

impl Hooks for Post {
    async fn creating(draft: &mut Draft<Self>) -> laravel::Result<()> {
        let _ = draft;
        Ok(())
    }
}
```

Right: `#[model(hooks)]` on the struct, same `impl`. With hooks, `create!`'s missing-column check moves to run time.

```rust
use laravel::model::{Draft, Hooks, model};

#[model(hooks)]
pub struct Post {
    pub id: i64,
    pub title: String,
}

impl Hooks for Post {
    async fn creating(draft: &mut Draft<Self>) -> laravel::Result<()> {
        let _ = draft;
        Ok(())
    }
}
```

## Checklist

- [ ] `#[model]` alone; no `derive(Clone, Debug, Serialize, Model, sqlx::FromRow)`; no `sqlx` dependency.
- [ ] Primary key is a field named `id` or marked `#[key]`.
- [ ] Nullable columns are `Option<_>`; columns with a database default are `#[default]`.
- [ ] `PasswordHash`, `RememberToken`, `Encrypted<T>` fields carry `#[serde(skip)]`.
- [ ] Queries use `Model::query().filter(Model::col.op(..))`; no string column names on a model.
- [ ] Creates/updates use `create!` / `update!`; bindings to update are `let mut`.
- [ ] Every relation read follows a `with(..)` or `load(..)`.
- [ ] Handlers take `post: Post` for `{post}` instead of an id and a manual 404.
- [ ] Mass writes (`update!(query { .. })`, `insert`, `upsert`, `update_values`) skip hooks and events: use
      per-model writes when hooks must run.
- [ ] `DB_CONNECTION` is a connection *name* (default `postgres`); `DATABASE_URL` configures that connection. A name
      that matches no connection creates a new one.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `#[model]` derives and arguments: `laravel-rust-model-macros-0.2.0/src/model.rs:1419`, `:55`; docs `models.md:91`.
- Reserved field names: `laravel-rust-model-macros-0.2.0/src/model.rs:66`, `:1342`.
- Hooks: `laravel-rust-model-macros-0.2.0/src/model.rs:217`; `laravel-rust-database-0.2.0/src/model/lifecycle.rs:59`.
- `filter`, columns: `laravel-rust-database-0.2.0/src/db/builder.rs:306`, `src/model/column.rs:101`; docs `models.md:492`.
- `create!`, `update!`: `laravel-rust-0.2.0/src/model/mod.rs:168`, `:634`; docs `models.md:900`, `models.md:1236`.
- Relations and loading: `laravel-rust-model-macros-0.2.0/src/relation.rs:101`;
  `laravel-rust-database-0.2.0/src/model/loaded.rs:449`; docs `model-relationships.md:851`.
- Route model binding: `laravel-rust-0.2.0/src/model/route.rs:1`; `laravel-rust-http-0.2.0/src/routing/request.rs:164`;
  docs `models.md:773`.
- `DB_CONNECTION`: `laravel-rust-core-0.2.0/src/config/database.rs:105`.
