# Queues: jobs, dispatch, scheduling (laravel-rust 0.2.0)

Read before writing a job, a dispatch, a scheduled task or background work. Every `rust` block below is
compile-checked against 0.2.0; the wrong side of each pair is checked to fail. The queue tables come from a migration
holding only `laravel::queue::tables!();` (see [migrations.md](migrations.md)).

## Traps: wrong → right

### 1. A job is `#[derive(Queueable)]` + `#[job]` on an inherent impl, not `impl Job`

Wrong: PHP's `ShouldQueue` shape in Rust: `#[async_trait] impl Job for X` with `fn tries(&self)`, `fn backoff(..)`
and `async fn handle(&self)`. `Job` is implemented by the macro; options are not methods.

```rust,compile_fail,E0407
use laravel::queue::{Attempt, Job, Queueable};

#[derive(Queueable)]
pub struct SendWelcomeEmail {
    pub user_id: i64,
}

impl Job for SendWelcomeEmail {
    fn tries(&self) -> u32 {
        3
    }

    async fn handle(self, _attempt: &Attempt) -> laravel::Result<()> {
        Ok(())
    }
}
```

Right: data in the struct's fields (`#[derive(Queueable)]`), behaviour in a `#[job(..)] impl` with a consuming
`async fn handle(self)`. Options are attribute arguments. The default is **one try, no retry**, and a 60 s timeout.
Set `name` before production: the default name is the type's module path, so moving or renaming the job orphans
payloads already queued. Jobs are discovered automatically, no registration call.

```rust
use laravel::prelude::*;
use laravel::queue::{Queueable, job};

#[derive(Queueable)]
pub struct SendWelcomeEmail {
    pub user_id: i64,
}

#[job(name = "users.send-welcome-email", tries = 3, backoff = [10.seconds(), 1.minutes()], timeout = 2.minutes())]
impl SendWelcomeEmail {
    async fn handle(self) -> laravel::Result<()> {
        let user = self.user_id;
        let _ = user;
        Ok(())
    }
}
```

A model field (`pub user: User`) is stored as its key and reloaded when the job runs; if the row is gone, the job is
deleted (`fail_when_missing_models` to fail instead).

### 2. `dispatch()` does nothing until awaited

Wrong (compiles with an `unused_must_use` warning; nothing is queued): `SendWelcomeEmail { user_id }.dispatch();`, or
`queue::chain(..)`/`queue::batch(..)`/`queue::bulk(..)` without `.await`. They return `#[must_use]` builders that push
only when awaited.

Right: builders (`delay`, `on_queue`, `on_connection`) first, then `.await?`, which returns the `JobId`. Inside
`db::transaction` the push waits for the commit (and is dropped on rollback).

```rust
use laravel::prelude::*;
use laravel::queue::{Queueable, job};

#[derive(Queueable)]
pub struct SendWelcomeEmail {
    pub user_id: i64,
}

#[job(name = "users.send-welcome-email-2")]
impl SendWelcomeEmail {
    async fn handle(self) -> laravel::Result<()> {
        Ok(())
    }
}

pub async fn registered(user_id: i64) -> laravel::Result<()> {
    SendWelcomeEmail { user_id }.dispatch().await?;
    SendWelcomeEmail { user_id }
        .dispatch()
        .delay(10.minutes())
        .on_queue("emails")
        .await?;
    Ok(())
}
```

`dispatch_sync()` runs `handle` now, in the caller (even inside an open transaction).

### 3. Services come as `Inject<T>`, not as plain `handle` arguments

Wrong: `async fn handle(self, mailer: Mailer)` or a service stored in a job field. A job is serialised: its fields are
data only, and `handle` takes only `self`, `Inject<T>`, `Section<T>` and one `&Attempt`.

```rust,compile_fail
use laravel::queue::{Queueable, job};

pub struct Mailer;

#[derive(Queueable)]
pub struct SendDigest {
    pub user_id: i64,
}

#[job]
impl SendDigest {
    async fn handle(self, mailer: Mailer) -> laravel::Result<()> {
        let _ = (self.user_id, mailer);
        Ok(())
    }
}
```

Right: `Inject<T>` (prelude) for a container service, `&Attempt` to read the attempt number or release the job.
`attempt.release(..)`/`delete()`/`fail(..)` apply only when `handle` returns `Ok`, and a release counts as a try.

```rust
use laravel::prelude::*;
use laravel::queue::{Attempt, Queueable, job};

#[laravel::container::singleton]
#[derive(Default)]
pub struct Mailer;

#[derive(Queueable)]
pub struct SendDigest {
    pub user_id: i64,
}

#[job(name = "users.send-digest", tries = 5)]
impl SendDigest {
    async fn handle(self, mailer: Inject<Mailer>, attempt: &Attempt) -> laravel::Result<()> {
        let _ = (self.user_id, &*mailer);
        if attempt.number() < 3 {
            attempt.release(30.seconds());
        }
        Ok(())
    }
}
```

### 4. Durable work is a job, not `tokio::spawn` or `task::background`

Wrong (compiles, loses work): `tokio::spawn(send_email(..))` in a handler (no application context, see
[errors.md](errors.md)), or `laravel::task::background(..)` / an event's `dispatch_background` for work that must
happen: in memory, not retried, lost on a crash or deploy.

Right: a queued job (`.dispatch().await?`) and a running `queue:work`. Keep `task::background` for best-effort work
(warming a cache, a metric).

### 5. Recurring work is a `#[schedule::tasks]` function, plus one cron line

Wrong (compiles, never runs): a `loop { tokio::time::sleep(..) }` spawned at startup, or a PHP-style
`Kernel::schedule`. There is no console kernel.

Right: a `#[schedule::tasks]` function (discovered automatically, usually in `src/console/mod.rs`) and one server cron
entry running `schedule:run` every minute. Times are UTC; missed runs are not backfilled. `on_one_runner` and
overlap locks need a shared cache store.

```rust
use laravel::db;
use laravel::queue::{Queueable, job};
use laravel::schedule::{self, Schedule};

#[derive(Queueable)]
pub struct PruneSessions;

#[job(name = "sessions.prune")]
impl PruneSessions {
    async fn handle(self) -> laravel::Result<()> {
        Ok(())
    }
}

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.call(prune_recent_users).daily();
    schedule.job(PruneSessions).hourly();
}

async fn prune_recent_users() -> laravel::Result<()> {
    db::table("recent_users").delete().await?;
    Ok(())
}
```

## Checklist

- [ ] Migration with `laravel::queue::tables!();` (not hand-written `jobs`/`failed_jobs`); `workflow::tables!()` too
      if workflows are used.
- [ ] Job: `#[derive(Queueable)]` struct + `#[job(name = "..", tries = N, ..)] impl` with `async fn handle(self)`.
- [ ] Every `dispatch()`, `chain`, `batch`, `bulk` is `.await`ed.
- [ ] `handle` arguments: only `Inject<T>`, `Section<T>`, `&Attempt`; fields are serialisable data or models.
- [ ] Retries are explicit (`tries`, `backoff`, or `retry_for`, which replaces `tries`).
- [ ] A worker runs (`queue:work`); without one, reset and verification emails never leave either.
- [ ] Debounce, `max_errors`, `queue:restart`/`pause`, overlap locks use the default cache store: make it shared
      (database or redis), not the per-process memory store.
- [ ] Schedule: `#[schedule::tasks]` + cron `schedule:run` every minute.
- [ ] Listeners: `#[listener]` or `events.listen(..)`, never both (it runs twice).
- [ ] Tests: `let queue = queue::fake();` kept in a named binding (see [testing.md](testing.md)); without a fake,
      tests run jobs inline on `sync`.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `#[job]`, options, `handle` arguments: `laravel-rust-queue-macros-0.2.0/src/job.rs:20`, `:87`, `:163`; `Job`
  trait `laravel-rust-queue-0.2.0/src/queue/job.rs:22`; docs `queues.md:333`, `:361`, `:587`.
- Defaults (1 try, 60 s): `laravel-rust-queue-0.2.0/src/queue/worker.rs:21`; job names
  `laravel-rust-queue-0.2.0/src/queue/job.rs:439`; docs `queues.md:419`.
- `PendingDispatch` (`#[must_use]`, `IntoFuture`), builders: `laravel-rust-queue-0.2.0/src/queue/dispatch.rs:50`,
  `:78`; chain/batch/bulk `laravel-rust-queue-0.2.0/src/queue/chain.rs:340`,
  `laravel-rust-queue-0.2.0/src/queue/batch.rs:804`, `laravel-rust-queue-0.2.0/src/queue/dispatch.rs:235`; docs
  `queues.md:445`, `:492`.
- `Attempt`: `laravel-rust-queue-0.2.0/src/queue/attempt.rs:86`, `:122`; docs `queues.md:663`, `:692`.
- `task::background`: `laravel-rust-core-0.2.0/src/task.rs:283`; docs `tasks.md:170`.
- Scheduling: docs `scheduling.md:41`, `:156`, `:265`.
- `queue::tables!`: `laravel-rust-0.2.0/src/queue.rs:117`; docs `queues.md:108`.
