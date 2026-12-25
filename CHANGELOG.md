# Changelog

All notable changes to futago are recorded here. Versions follow [Semantic Versioning](https://semver.org/).

## 0.1.1 - 2026-12-25

### Added

- Prebuilt `futago` binaries for Linux and macOS (x86_64, aarch64) on each GitHub release, with SHA-256 checksums.
- `install.sh`: installs the binary for this system in `~/.local/bin`.

## 0.1.0 - 2026-12-25

First public source release, installed with `cargo install --git` (see [`docs/usage.md`](docs/usage.md)).

### Added

- `futago-diff`: response comparison with HTML, Inertia and JSON normalisation, row diffs for writes, and JWT and
  timestamp tolerances.
- `futago-proxy`: a proxy serving each route in `legacy`, `shadow` or `rust` mode, with readiness thresholds and
  automatic rollback.
- `futago-graph`: reads the phpgraph graph of the PHP app.
- `futago-laravel`: the shared Laravel compatibility layer of generated apps (Inertia, redirects, signed identity,
  PHP sessions and cookies, legacy schema and PHP page assertions for tests).
- `futago` CLI: `plan`, `assess`, `scaffold`, `env`, `corpus`, `port` (with `--dry-run`), `replay`, `score`, `routes`,
  `report`, `diff` and `set-mode`, driven by an `[app]` config section for any Laravel app pair: Inertia, Blade or
  JSON front ends; signed identity or bearer tokens.
- `scripts/`: setup for Ping CRM, RealWorld, Chirper and koel, a prerequisites check, a capped batch port runner
  and a held-out replay runner.
- CI on GitHub Actions: build, Clippy, rustfmt and the workspace tests.

### Measured

- Held-out parity after the ports: Ping CRM `81/81`, RealWorld `58/58`, Chirper `68/68`, koel `311/645`.
