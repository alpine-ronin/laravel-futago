# Console commands and processes (laravel-rust 0.2.0)

Read before writing a console command, its output or prompts, `main`, or code that runs an external process. Every
`rust` block below is compile-checked against 0.2.0; the wrong side of each pair is checked to fail.

## Traps: wrong → right

### 1. Arguments are clap, through `laravel::console::clap`, not a signature string

Wrong: an Artisan signature (`#[command("posts:publish {id} {--force}")]`), `$this->argument('id')`, or a separate
`clap` dependency (its version may differ from the framework's, and the derive then does not fit). In the harness,
which has no `clap` dependency, the import fails:

```rust,compile_fail,E0432
use clap::Parser;

#[derive(Parser)]
pub struct PublishPost {
    id: i64,
}
```

Right: a `#[command("name")]` function whose parameters are the arguments (doc comments become the help text,
`#[arg(..)]` is clap's), plus injected `&mut Console`, `Inject<T>`, `Section<T>`. Discovered automatically if its
module is declared with `mod`.

```rust
use laravel::console::{Console, command};

/// Publish a draft post.
#[command("posts:publish")]
pub async fn publish_post(
    /// The ID of the post to publish.
    id: i64,
    /// Publish it again if it is already published.
    #[arg(long)]
    force: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    console.success(format!("Post {id} published (force: {force})."));

    Ok(())
}
```

### 2. Command structs are never discovered

Wrong (compiles; `posts:archive` is "not defined"): a `#[derive(clap::Parser)]` struct with
`#[laravel::console::command] impl`, and no registration.

Right: register it with `commands.add::<T>()` in `with_commands`. Derive through the re-export:
`use laravel::console::clap;` then `#[derive(clap::Parser)]`.

```rust
use laravel::console::{Console, clap};
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;

/// Archive old posts.
#[derive(clap::Parser)]
#[command(name = "posts:archive")]
pub struct ArchivePosts {
    /// Archive posts older than this many days.
    #[arg(long, default_value_t = 365)]
    days: u32,
}

#[laravel::console::command]
impl ArchivePosts {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        console.info(format!("Archiving posts older than {} days.", self.days));

        Ok(())
    }
}

pub fn configure() -> ApplicationBuilder {
    Application::configure().with_commands(|commands, _config| {
        commands.add::<ArchivePosts>();
    })
}
```

A command may not define `-n`, `-q`, `-v` (or `--no-interaction`, `--quiet`, `--verbose`): startup stops.

### 3. `table` rows are arrays sized like the headers

Wrong: rows as `Vec`s.

```rust,compile_fail,E0271
use laravel::console::{Console, command};

#[command("users:list")]
pub async fn list_users(console: &mut Console) -> laravel::Result<()> {
    let rows = vec![vec!["Ada".to_string(), "ada@example.com".to_string()]];
    console.table(["Name", "Email"], rows);

    Ok(())
}
```

Right: each row is `[C; N]` with the headers' `N`. `info`, `warn`, `error` write to stderr; only `line` and `table`
write to stdout (tests read stderr with `assert_error_output_contains`).

```rust
use laravel::console::{Console, command};

#[command("users:list")]
pub async fn list_users(console: &mut Console) -> laravel::Result<()> {
    let users = [("Ada".to_string(), "ada@example.com".to_string())];
    console.table(["Name", "Email"], users.iter().map(|(name, email)| [name, email]));

    Ok(())
}
```

### 4. `process::run` is `Ok` for a non-zero exit

Wrong (compiles; a failed `git pull` goes unnoticed): `process::run(["git", "pull"]).await?;` and reading the
output. Also wrong: `Process::new(["node report.js"])` (one item is the program name: it fails to start), or
`Process::shell(format!(".. {input}"))` with untrusted input.

Right: `.ensure_successful()?` when a non-zero exit is a failure; one argument per item.

```rust
use laravel::prelude::*;
use laravel::process::{self, Process};

pub async fn deploy() -> laravel::Result<String> {
    process::run(["git", "pull"]).await?.ensure_successful()?;

    let result = Process::new(["node", "report.js"])
        .timeout(2.minutes())
        .run()
        .await?
        .ensure_successful()?;

    Ok(result.output().into_owned())
}
```

Dropping a `RunningProcess` kills the child (and its process group on Unix): keep the handle until it is done.

### 5. `main` is synchronous

Wrong (run time: exits with status 1): `#[tokio::main] async fn main() { app::configure().run() }`. The application
starts its own runtime.

Right (`src/main.rs`; not compiled here because the harness library is not named `app`):

```
use std::process::ExitCode;

fn main() -> ExitCode {
    app::configure().run()
}
```

## Other run-time traps

- Prompts do nothing until `.await`ed; under `-n` or without a terminal they fail with `NonInteractive` unless they
  have a default. A progress bar borrows the console: finish it before the next output or prompt.
- Trapping a signal does not exit: return `Ok(130)` yourself.
- Command tests run real side effects (`key:generate` rewrites `.env`); `serve` cannot run in a test; scripting one
  prompt answer means scripting all of them.

## Checklist

- [ ] Commands: `#[command("group:name")]` functions in declared modules, or structs registered with
      `commands.add::<T>()`.
- [ ] `clap` only through `laravel::console::clap`; no `-n`/`-q`/`-v` options of your own.
- [ ] Results to stdout with `line`/`table`; messages with `info`/`warn`/`error` (stderr).
- [ ] Every `process::run` whose failure matters ends with `.ensure_successful()?`; no untrusted input in `shell`.
- [ ] `fn main() -> ExitCode { app::configure().run() }`, no `#[tokio::main]`.

## Sources

Relative to `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/`.

- `clap` re-export, discovery: `laravel-rust-console-0.2.0/src/console/mod.rs:49`, `:380`; docs `console.md:49`,
  `:140`, `:172`, `:210`.
- Reserved options: `laravel-rust-console-0.2.0/src/console/arguments.rs:114`.
- Output: `laravel-rust-console-0.2.0/src/console/output.rs:431`, `:626`; docs `console.md:228`, `:248`.
- Prompts, progress, signals: `laravel-rust-console-0.2.0/src/console/prompt.rs:24`, `:174`,
  `laravel-rust-console-0.2.0/src/console/progress.rs:60`, `laravel-rust-console-0.2.0/src/console/signals.rs:481`;
  docs `console.md:484`, `:533`, `:610`, `:760`.
- `main`: `laravel-rust-0.2.0/src/foundation/console.rs:55`; docs `lifecycle.md:28`.
- Processes: `laravel-rust-schedule-0.2.0/src/process/result.rs:98`, `laravel-rust-schedule-0.2.0/src/process/mod.rs:141`,
  `laravel-rust-0.2.0/src/process.rs:36`, `:44`; docs `processes.md:62`, `:119`, `:131`, `:335`.
