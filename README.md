<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alpine-ronin/laravel-futago/main/docs/brand/logo-dark.svg">
    <img src="https://raw.githubusercontent.com/alpine-ronin/laravel-futago/main/docs/brand/logo.svg" alt="futago" width="380">
  </picture>
</h1>

<p align="center"><b>A PHP Laravel app and its Laravel for Rust twin, compared response by response.</b></p>

<p align="center">
  <a href="https://github.com/alpine-ronin/laravel-futago/actions/workflows/ci.yml"><img src="https://github.com/alpine-ronin/laravel-futago/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/alpine-ronin/laravel-futago/releases"><img src="https://img.shields.io/github/downloads/alpine-ronin/laravel-futago/total" alt="Release downloads"></a>
  <img src="https://img.shields.io/badge/laravel--rust-0.5.0-12161C" alt="laravel-rust 0.5.0">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-12161C" alt="MIT license"></a>
</p>

futago moves a Laravel application from PHP to [Laravel Rust](https://github.com/laravel/rust-framework) one route
at a time, and proves each port by sending the same requests to both apps and comparing the answers.

- **Plan:** reads the PHP code through [phpgraph](https://github.com/alpine-ronin/phpgraph) and orders the routes
  from simplest to hardest, reads before writes.
- **Port:** generates a route with Claude Code, inside a declared file scope, checked by the app's tests and the
  Laravel Rust conventions.
- **Prove:** replays a held-out corpus (requests the generator never saw) against disposable copies of the database,
  and compares pages, JSON and the rows each write changes.
- **Switch:** a proxy serves each route from PHP, mirrors it to Rust in `shadow` mode, then serves it from Rust once
  parity holds, with automatic rollback.

## Results

Held-out parity of the four apps it was built on:

| App | Kind | Held-out parity |
|---|---|---|
| Ping CRM | Inertia | `81/81` |
| RealWorld | JSON API, JWT | `58/58` |
| Chirper | Blade, Breeze | `68/68` |
| koel | JSON API, Sanctum | `311/645` (partial: 92 of 207 routes use raw SQL, which futago does not port) |

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/alpine-ronin/laravel-futago/main/install.sh | sh
git clone https://github.com/alpine-ronin/laravel-futago.git && cd laravel-futago
```

The script installs the binary for Linux or macOS in `~/.local/bin`, checked against its SHA-256. futago needs
Rust `1.99`+ (to build the ported apps), Docker, Node.js and phpgraph; porting also needs Claude Code. Commands run
from the clone.

## Quick start

```sh
docker compose --profile legacy build legacy
scripts/setup-chirper.sh                      # PHP app, seeded database
export FUTAGO_CONFIG=futago.chirper.toml

futago plan                                   # migration order
futago corpus                                 # train and held-out requests
futago port 'GET /chirps' --dry-run           # what the generator would get, $0
```

## Documentation

- [Usage](docs/usage.md): requirements, app setup, every command.
- [Changelog](CHANGELOG.md).
- [Development notes](docs/development.md) and [findings](FINDINGS.md): how it was built and measured.

## License

MIT. futago is an independent project, not affiliated with Laravel.
