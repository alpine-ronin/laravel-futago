# Using futago

futago ports a PHP Laravel application to [Laravel Rust](https://github.com/laravel/rust-framework) route by route and checks
each port against the PHP app, response by response. This guide covers installing it, setting up an app pair, and the
commands of a port: `plan`, `assess`, `port`, `corpus`, `replay` and `score`. The [development notes](development.md)
record how each part was built and measured.

## Requirements

- Rust `1.99` or later (the repository pins `1.100.0` in `rust-toolchain.toml`), with Clippy and rustfmt.
- Docker with Compose v2: Postgres and the PHP apps run in containers, so no host PHP or Composer is needed.
- Git, Node.js and npm (the setup scripts build the apps' front-end assets).
- [phpgraph](https://github.com/alpine-ronin/phpgraph) `2.6` or later on `PATH`: `plan`, `assess`, `corpus` and
  `port` read its graph of the PHP code.
- For `futago port` only: a coding agent, authenticated (by default [Claude Code](https://docs.claude.com/en/docs/claude-code),
  `claude`; see ["Choose the agent"](#choose-the-agent)), Kekkai (`kekkai`) and `bento-mcp` on `PATH`. A port calls a
  paid model.

`scripts/check-prereqs.sh` checks them all and names what is missing.

## Install

futago is not on crates.io. Install the `futago` binary for Linux or macOS (x86_64, aarch64) from the latest GitHub
release, checked against its SHA-256, in `~/.local/bin`:

```sh
curl -fsSL https://raw.githubusercontent.com/alpine-ronin/laravel-futago/main/install.sh | sh
```

`sh -s -- 0.1.1` installs a given release, `FUTAGO_INSTALL_DIR=/usr/local/bin` installs elsewhere, and running the
script again updates futago. On another system, build it from source:

```sh
cargo install --locked --git https://github.com/alpine-ronin/laravel-futago --tag v0.1.1 futago-cli
```

Commands run from the root of a clone of this repository: it holds the compose file, the setup scripts and patches,
the `futago-laravel` crate the generated Rust apps depend on, the convention checker `futago port` runs, and the app
configs.

```sh
git clone https://github.com/alpine-ronin/laravel-futago.git
cd laravel-futago
```

## Set up an app pair

A pair is a PHP app under `apps/<name>-legacy` (or `apps/legacy`) and its Laravel Rust twin under `apps/<name>-next`.
Four pairs are set up by scripts; each clones the PHP app at a pinned commit, applies the patch from `patches/` when
there is one, seeds its database on the compose Postgres and serves PHP in a container:

| App | Config | Setup | PHP |
|---|---|---|---|
| Ping CRM (Inertia) | `futago.toml` | `scripts/setup-legacy.sh` | `:8000` |
| RealWorld (JSON API, JWT) | `futago.realworld.toml` | `scripts/setup-realworld.sh` | `:8010` |
| Chirper (Blade, Breeze) | `futago.chirper.toml` | `scripts/setup-chirper.sh` | `:8012` |
| koel (JSON API, Sanctum) | `futago.koel.toml` | `scripts/setup-koel.sh` | `:8014` |

Build the PHP image once, then run the app's script:

```sh
docker compose --profile legacy build legacy
scripts/setup-chirper.sh
export FUTAGO_CONFIG=futago.chirper.toml
```

> **Warning:** the setup scripts run `migrate:fresh --seed`, which empties the app's database on the compose
> Postgres. Use them only on a local database kept for futago.

Every command reads the config named by `FUTAGO_CONFIG`, otherwise `futago.toml`. Its `[app]` section names the pair:
the PHP and Rust directories, the seeded database, the test database, the front end (`inertia`, `blade` or `json`),
the authentication (`identity` or `bearer`) and the seed hints the corpus needs. The development notes'
["Another app: the `[app]` section"](development.md#another-app-the-app-section) lists every key. For a new PHP app, copy
one of the four configs and create the Rust app with `futago scaffold <name>-next`.

## Commands

```text
futago plan       migration order of the routes, from the phpgraph graph
futago assess     portability estimate of a PHP app before any generation
futago env        disposable database copies and both apps: up, reset, down, check, testing
futago corpus     requests from routes, tests, validation rules and HAR files: train and held-out splits
futago port       generate one route with Claude Code, at most three attempts
futago replay     send corpus requests to both apps and store the comparisons
futago score      held-out parity and behaviour coverage
futago routes     sync the proxy route table from `php artisan route:list`
futago report     comparison counts, parity and latency by route
futago diff       newest differences for one route
futago set-mode   switch a route between legacy, shadow and rust
futago scaffold   create a Laravel Rust app wired to futago-laravel
```

`futago <command> --help` describes each one.

### Plan and assess

```sh
futago plan
futago assess apps/chirper-legacy
```

`plan` orders the routes from the graph in `<legacy>/phpgraph-out` (rebuilt when older than the PHP files): reads
first, then writes, each with its score and the reasons. `assess` estimates which routes the generator can port from
the graph, `composer.json` and the Laravel Rust version of the Rust app. Both cost nothing.

### Environment and corpus

```sh
futago corpus        # train.jsonl and held-out.jsonl under the [app] corpus directory
futago env up        # two copies of the seeded database, PHP and Rust started on them
futago env check     # the copies are identical and writes stay isolated
futago env down
```

Build the corpus before the first port: `futago port` probes the route with its train requests. The held-out split is
never shown to the generator: it is only replayed to score the ports.

### Port a route

```sh
futago port 'GET /chirps' --dry-run     # preflight, PHP answers and prompt; no agent, $0
futago port 'GET /chirps'               # paid: runs Claude Code
```

`--dry-run` writes the Rust app's test setup (`env testing`), stores the PHP app's answers to the route's train
probes under `<next>/tests/php/<route>/` and prints the prompt; it needs the seeded database and the PHP app running
(the setup script starts it; write routes need `futago env up`). A real port needs a clean git tree, declares the
route's Kekkai scope, runs the agent with the phpgraph and bento MCP servers, then checks the app's tests, `cargo fmt`
and the Laravel Rust conventions. The result, its cost and its diff go to `.futago/ports/`; nothing is committed.

To port a list under one spend cap, and to replay the held-out split afterwards:

```sh
scripts/port-batch.sh routes.txt 3 "my batch"   # one route per line; stops at $3
scripts/replay-held-out.sh
```

`port-batch.sh` commits each ready route and resets the others; it stops at the cap, on a usage limit, or when the
disk runs low. See ["Batches and held-out replay"](development.md#batches-and-held-out-replay).

#### Choose the agent

The port runs Claude Code unless the app's config has an `[agent]` section:

```toml
[agent]
preset = "codex"            # "claude" (default), "codex" or "cursor-agent"
# or any other CLI; {prompt} or {prompt_file} is required, {mcp_config} is optional:
# command = ["my-agent", "run", "--mcp", "{mcp_config}", "{prompt_file}"]
```

Every agent gets the same prompt, the phpgraph, bento and Kekkai MCP servers, `DATABASE_URL` set to the test
database, and must end its answer with a `FUTAGO_PORT_READY`, `FUTAGO_PORT_BLOCKED` or `FUTAGO_PORT_NEEDS_WORK` line.
futago itself checks Kekkai's scope, the tests, `cargo fmt` and the conventions after each attempt, whatever the agent.

| Preset | Runs | MCP servers | Limits | Cost in the report |
|---|---|---|---|---|
| `claude` | `claude --print --output-format json` | `--mcp-config`, `--strict-mcp-config` | tool allow-list (edits, `cargo`, `kekkai`, `phpgraph`, `npm`, `git diff`/`status`), Kekkai hooks | yes |
| `codex` | `codex exec --json --sandbox workspace-write` | `-c mcp_servers.<name>.*` overrides, tools approved, each server required (Codex stops if one fails to start) | writes only in the repository and `CARGO_HOME`; network on (Postgres) | no (tokens only) |
| `cursor-agent` | `cursor-agent --print --output-format json --trust --approve-mcps` | `.cursor/mcp.json`, written for the call | `.cursor/cli.json` permissions (read, write, `cargo`, `kekkai`, `phpgraph`, `npm`, the three MCP servers) | no |
| `command` | the given command line | `{mcp_config}`, a Claude Code-format file | none of its own | no |

The `codex` preset follows codex-cli 0.180.0 and has not had a real port yet: report problems as issues.
Codex and cursor-agent also load the MCP servers of the user's own config (`~/.codex/config.toml`,
`~/.cursor/mcp.json`). The cursor-agent preset writes `.cursor/mcp.json` and `.cursor/cli.json` at the repository root
for each call and removes them after; it stops if either already exists. A `command` agent's standard output is its
answer; a non-zero exit is an agent error, reported with its standard error. The port report's `"agent"` names the
agent used.

### Replay and score

```sh
futago env up
futago replay --split held-out --allow-writes > replay.log
futago score
futago env down
```

`replay` sends each request to both apps and stores the comparison in `.futago/comparisons.sqlite`. Writes are only
sent with `--allow-writes`, and only against the `env up` copies. `score` prints the held-out parity (requests whose
answers match) and the behaviour coverage (probes of the PHP behaviours that the Rust app passes).

### Serve through the proxy

`cargo run -p futago-proxy` serves PHP and, per route, compares or serves the Rust app (`legacy`, `shadow`, `rust`
modes, with readiness thresholds and automatic rollback). The [development notes](development.md#proxy-legacy-shadow-and-rust-modes) describe it.
