<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/alpine-ronin/laravel-futago/main/docs/brand/logo-dark.svg">
    <img src="https://raw.githubusercontent.com/alpine-ronin/laravel-futago/main/docs/brand/logo.svg" alt="futago" width="380">
  </picture>
</h1>

<p align="center"><b>A PHP Laravel app and its Laravel for Rust twin, compared response by response.</b></p>

<p align="center">
  <img src="https://img.shields.io/badge/laravel--rust-0.5.0-12161C" alt="laravel-rust 0.5.0">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-12161C" alt="MIT license"></a>
</p>

laravel-futago is a spike to check, step by step, the parity between a PHP Laravel application and its Laravel Rust port: the proxy serves PHP in `shadow` mode and compares the Rust responses in the background. Phases 0 to 7 prepared the environment, implemented `futago-diff`, installed Ping CRM, added `futago-graph` with `futago plan`, built the shadow proxy, ported the first routes and validated real traffic. Steps 6 to 9 of the current plan add readiness and rollback, the held-out corpus, the parity and behavioural coverage score, then the feasibility estimate before generation.

To install and use futago, read [`docs/usage.md`](docs/usage.md); the rest of this file is the spike log. Changes by version are in [`CHANGELOG.md`](CHANGELOG.md).

The crates, the `futago` binary, `futago.toml`, the `FUTAGO_*` environment variables and the `X-Futago-*` headers keep their short `futago` name.

## Spike status

| Phase | Status |
|---|---|
| 0 — Environment | Done: tools, Rust workspace, PostgreSQL and PHP image verified |
| 1 — `futago-diff` | Done: JSON/Inertia/HTML response comparator with unit and property tests |
| 2 — Ping CRM and phpgraph | Done: Ping CRM pinned, running on Postgres, graph generated and schema documented |
| 3 — Graph and `futago plan` | Done: phpgraph graph read and routes ordered with an explainable score |
| 4 — Shadow proxy | Done: legacy/Rust routing, bounded shadow comparison, SQLite, health and metrics |
| 5 — Laravel Rust, first route | Done: `GET /` returns the same Inertia props as Ping CRM through a signed identity |
| 6 — CLI and traffic | Done: `report`, `diff`, `set-mode` and a multi-user GET/HEAD scenario |
| 7 — Demo | Done: real `GET /` parity at 100 % over 200 comparisons, `ready` state, hot switch to `rust` mode verified |
| Step 6 — Readiness and rollback | Done: multi-user/HTML/Inertia/query/time coverage, PHP mirror in `rust` mode and automatic fallback to `legacy` |
| Step 7 — Corpus with held-out | Done: local corpus covering 32 configured routes, train/held-out splits and comparative replay |
| Step 8 — Behavioural inventory | Done: overall held-out parity `9.4 %`, behavioural coverage `48.9 %`, per-route detail |
| Step 9 — Porting feasibility | Done: 27 routes assessed, 26 estimated portable (`96.3 %`), Glide image processing blocked |
| Step 11 — Laravel Rust conventions | Verified by `kekkai check`: a raw text response is refused, `apps/next` compliant; `check_changes` unavailable |
| Step 13 — End to end | Done (accepted with a caveat): held-out parity `96.6 %` (`28/29`), Ping CRM `96.3 %` (`26/27`), coverage `48.9 %` (`68/139`); 16 routes ported (pages, `POST /contacts`, `/organizations`, `/users`, csrf-cookie), login/logout and Ignition kept on PHP, `GET /img/{path}` (Glide) blocked; 9 unported `PUT`/`DELETE` writes match only on missing-id probes; known spend `$12.76`. See `FINDINGS.md`. |
| Plan 2, Step 1 — Real-id writes | Done: write probes on seeded ids replayed on fresh copies with row diff. Honest held-out baseline `68.3 %` (`28/41`), Ping CRM `66.7 %` (`26/39`), coverage `59.7 %` (`83/139`); the 12 real-id probes of the 9 unported writes mismatch. Plan 1 archived in `docs/plans/01-ping-crm-pipeline.md`. |
| Plan 2, Step 2 — Port remaining writes | Done: all 9 writes ported; final held-out parity `97.6 %` (`40/41`), Ping CRM `97.4 %` (`38/39`), coverage `59.7 %` (`83/139`). `GET /img/{path}` is the only counted mismatch. |
| Plan 2, Step 3 — Reusable framework layer | Done: `futago-laravel` and `futago scaffold` provide shared redirects, Inertia, Sanctum, and error-view behavior; live parity is unchanged. |
| Plan 2, Step 5 — Non-portable packages | Done: `futago assess` lists Glide and Ignition with the routes they reach and the decision recorded in `futago.toml` `[[packages]]`; `futago port` refuses while a package is undecided. `GET /img/{path}` is kept on PHP: held-out parity `42/42` (`100 %`), coverage `83/139` (`59.7 %`). |
| Plan 2, Step 6 — Coverage | Done: `futago corpus` adds behaviour probes (anonymous on `auth` routes, signed-in on `guest` routes, wrong credentials, missing ids, list filters, validation cases). Rust now redirects guests to `/login` like Laravel's `auth` middleware. Held-out parity `81/81` (`100 %`), coverage `122/139` (`87.8 %`). |
| Plan 2, Step 7 — Second app (sessions 1–8, partial) | RealWorld (Conduit) JSON API: 19/19 routes estimated portable; L5-Swagger and Ignition stay on PHP. The Rust app now matches the held-out article list, article detail, tags, and profile probes; profile parity is `2/2`. After session 8 replay: `8/37` requests match, `futago score` parity is `6/32` (`18.8 %`), behavior coverage `19/19` (`100 %`), with 2 unsafe skips and 0 upstream failures. The profile endpoint was implemented directly after the generator hit its usage limit (`$0` spend). Step 7 remains in progress; details in `FINDINGS.md`. |
| Plan 3 — RealWorld to 95 % | Done: all 19 RealWorld API routes served by Rust; held-out parity `98.2 %` (`56/57`; the RealWorld routes `56/56`, the miss is `GET /sanctum/csrf-cookie`), coverage `19/19`; Ping CRM still `81/81`. Port spend `$21.45` of `$35` (whole app `$27.88`, about `$1.47` per route). See `FINDINGS.md` "Plan 3, Step 7". |
| Plan 4 — Harden, then a third app | Done 2026-12-16, archived in `docs/plans/04-third-app.md` (Plan 3 in `docs/plans/03-realworld-parity.md`; tool gaps, shared `futago-laravel` layer, then a third app, `$40` port budget). Step 2: RealWorld held-out `58/58`, coverage from the PHP code `77/79`; Ping CRM `81/81`, `122/139`. Step 3: RealWorld's hand-copied helpers moved into `futago-laravel` (`json_api`, `cast`, `form_request`, `bearer`), scaffold adds `requests`/`resources` modules; scores unchanged. Steps 4–6: third app Chirper (Laravel 12, Blade, Breeze auth), 25/25 routes served by Rust, held-out `68/68` (`100 %`), coverage `70/79`, `$35.43` of port spend (`$1.42` per route, RealWorld `$1.47`), hand edits on 4 routes; Ping CRM `81/81` and RealWorld `58/58` still hold. See `FINDINGS.md` "Plan 4, Step 6". |
| Plan 5 — Gaps, then a fourth app with the tool frozen | Started 2026-12-16: Plan 5 in `PLAN.md`: close the Chirper gaps (coverage, shared rate-limit helpers, generator tests against PHP bytes and the app schema, setup) at `$0`, then a fourth app (50+ routes; uploads, queued jobs, Livewire or API resources) ported with `crates/`, `templates/` and `scripts/` frozen, measuring routes at parity with no hand edit. Budget set by the user in Step 3. Step 1 done 2026-12-17: `authorizeResource`, `Gate::authorize` and `can:` count as authorize, guest pages get an anonymous probe, a `signed` route a validly signed one; Chirper held-out `75/76` (`98.7 %`, the miss a slot-whitespace gap the new owner probe found), coverage `84/85`; Ping CRM `82/82`, `123/139`; RealWorld `58/58`, `77/79`. Step 3 done 2026-12-17: fourth app koel (MIT, Laravel 13, JSON API, Sanctum; solidtime dropped for its UUID users), budget `$290`; route keys on UUID/ULID tables and `routes sync` skipping Subsonic's segment parameters added before the freeze; koel assess 114/207 portable (92 blocked by `DB::raw`), baseline held-out `32/664`, coverage `590/784`; tool tagged `plan5-freeze`. Done 2026-12-24 (Steps 4–5): koel 99/114 ready, held-out `286/645`, 72 routes (`63.2 %`) at parity with no hand edit, hand edits on 12, `$201.41` (`$2.03` per ready route); Ping CRM `82/82`, RealWorld `58/58`, Chirper `75/76` hold. Tool gaps ranked in `FINDINGS.md` "Plan 5, Step 5". |

## Observed prerequisites

| Tool | Version / where it runs |
|---|---|
| Rust, Cargo, Clippy, rustfmt | `1.100.0`, via `~/.cargo/bin` |
| Docker / Compose | `28.1.1` / `v2.35.1` |
| Git | `2.34.1` |
| Laravel CLI | `0.5.0` |
| Node.js / npm | `v26.14.0` (LTS Lithium) / `11.21.3`, Node installed with nvm |
| PHP / Composer | `8.3.37` / `2.10.3`, in the `legacy` Docker image (`pdo_pgsql`, `gd`, `exif` enabled) |
| phpgraph | `2.6.1`, release binary in `~/.local/bin` |
| Kekkai | `0.2.0`, release binary in `~/.local/bin` |
| bento-mcp / Laravel Rust | `0.5.0` / `0.5.0`; bento's kit `v0.5.0` targets the same version |
| oha / k6 | `1.17.0` / `v2.4.0` |

Host tools are installed in `~/.cargo/bin`, `~/.local/bin`, `~/.laravel/bin` and nvm. If a new session does not load these paths, run:

```sh
export PATH="$HOME/.local/bin:$PATH"
source "$HOME/.cargo/env"
source "$HOME/.config/laravel-cli/env.sh"
source "$HOME/.nvm/nvm.sh"
nvm use default
```

Ping CRM's PHP stays in Docker; the Laravel CLI and Node are installed on the host for later phases. No host PHP or Composer is required.

## Check and start the environment

Build the PHP image first, then run the full prerequisites check:

```sh
docker compose --profile legacy build legacy
scripts/check-prereqs.sh
```

Start the shared PostgreSQL and check that it accepts connections:

```sh
docker compose up -d postgres
docker compose exec -T postgres sh -c 'pg_isready -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

The expected result is `accepting connections`. PostgreSQL uses a named volume; the default host port is `5432` and can be changed in `.env` with `FUTAGO_PG_PORT`. The default user, password and database are `pingcrm`; `POSTGRES_USER` and `POSTGRES_PASSWORD` can also be set in `.env` for local development.

The `legacy` service is behind the `legacy` profile and mounts `apps/legacy` on `/var/www/html`. The build uses the host network for the `apt` commands: the isolated BuildKit network of the development environment could not resolve `deb.debian.org`.

## Legacy: Ping CRM and phpgraph

From the repository root, set up Ping CRM and start its service:

```sh
scripts/setup-legacy.sh
```

The script clones `inertiajs/pingcrm` at commit `59c77d038f47758417119c28d840025caa9aac6d` into `apps/legacy`, configures Postgres access, installs Composer/npm dependencies, generates the Laravel key, migrates and seeds the database, builds the Vite assets, then starts `legacy` on <http://localhost:8000>. The script loads nvm from `~/.nvm/nvm.sh` if npm is not already on the `PATH`.

> **Warning:** the `migrate:fresh --seed` command resets every table of the `pingcrm` database. Only use it with the local database dedicated to the spike.

The shared database is reachable from the PHP container under the host name `postgres`. Starting and checking Postgres remain available separately:

```sh
docker compose up -d postgres
docker compose exec -T postgres sh -c 'pg_isready -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

To regenerate the graph:

```sh
phpgraph build apps/legacy -o apps/legacy/phpgraph-out
```

The output is ignored along with the nested Ping CRM checkout. [`docs/phpgraph-graph-schema.md`](docs/phpgraph-graph-schema.md) describes the observed `graph.json` schema. The Claude MCP configuration is in `.mcp.json`: it runs `phpgraph` from `PATH` on `apps/legacy`, and `futago port` points it at the `[app]` legacy app of the active config.

After setup, the UI is available at <http://localhost:8000>; the demo account seeded by Ping CRM is `johndoe@example.com` / `secret`.

## Migration order: `futago plan`

From the repository root, print the order computed from the phpgraph graph:

```sh
cargo run -p futago-cli -- plan
```

The command reads `apps/legacy/phpgraph-out/graph.json`. If the file is missing or older than the latest PHP file found under `apps/legacy`, it runs `phpgraph build apps/legacy -o apps/legacy/phpgraph-out` before computing the plan. Each route shows its handler, the methods reachable through `calls` edges, the models touched, the dependencies, the score and the reasons it is classified as a write.

The score is deliberately explainable: number of distinct non-model dependency targets + two points per model touched. Routes other than `GET`/`HEAD` are classified as writes and placed after all read routes; known write method names are an additional signal. This detection is heuristic: called methods are only followed when phpgraph provides a method node, and writes hidden behind unresolved or unknown calls may be missed. The order observed for Ping CRM and the details of the heuristics are recorded in [`FINDINGS.md`](FINDINGS.md).

## Porting feasibility: `futago assess` (Step 9)

Before generating a port, assess the routes from Ping CRM, phpgraph, `composer.json` and the capabilities documented by bento for the locked `laravel-rust` version:

```sh
cargo run -p futago-cli -- assess apps/legacy
```

The command refreshes the phpgraph graph if it is missing or older than the PHP sources. It classifies each route with its handler and a reason; a route phpgraph links to no method is read at its declaration (file and line of the route node): a closure, `Route::view` or `Route::redirect` is handled in the route file (`closure at routes/web.php:7`), its statement is checked for raw SQL like a handler's sources and `futago port` gives it to the generator; a runtime package that is not catalogued or explicitly incompatible conservatively blocks the routes, while `require-dev` dependencies are excluded. Raw SQL calls found in the files linked to the handler and Glide image processing are reported as blockers. The other routes are portability estimates, not proof of parity: authentication across the two runtimes, custom bindings and soft-delete filters still have to be adapted and verified. On Ping CRM, the report assessed in Step 9 counts 26 portable routes out of 27 (`96.3 %`); `GET /img/{path}` is blocked for lack of a documented Glide equivalent. Details and limits are in [`FINDINGS.md`](FINDINGS.md).

Packages with no Laravel Rust equivalent (Glide, Ignition, Livewire, Filament, Nova, and any uncatalogued `require` package) are listed in their own section, with the routes they reach: through the handler's reachable PHP files (package namespace, plus the image-route heuristic for Glide) and, for routes a package registers itself and phpgraph does not see (`/_ignition/*`), through the path prefixes of the `futago.toml` routes. Each needs a decision in `futago.toml`:

```toml
[[packages]]
name = "league/glide-symfony"
decision = "keep_legacy" # port | keep_legacy | exclude
```

`keep_legacy` marks the package's routes `KEPT_ON_PHP` (and warns when a matching `futago.toml` route lacks `keep_legacy = true`), `exclude` marks them `EXCLUDED`, and `port` lifts the package blocker so the route can be ported by hand. Kept and excluded routes are left out of the portable share. `futago port` refuses to start while any listed package has no decision, and refuses a route that is kept on PHP or excluded. `futago score` reads only the routes' `keep_legacy` marker, so an `exclude` decision does not take a route out of the score. On Ping CRM, both Glide and Ignition are `keep_legacy`, and all 26 routes left to migrate are estimated portable.

## Laravel Rust application conventions (Step 11)

`kekkai check` runs `scripts/check-next-conventions.py` on the `apps/next` sources. Routes wire handlers without touching models directly; handlers may depend on models and policies, while those do not depend on the HTTP layer. Modules use `snake_case`; public handler actions use the CRUD names `index`, `show`, `create`, `store`, `edit`, `update`, `destroy` or `restore`. Only the public async functions a route module uses are handlers: the action names and the response rules (no raw string, no inline body) apply to them, so a helper keeps its own name and may build a value from a literal. A body PHP sends as it is goes through `futago_laravel::php_response::{PhpJson, PhpText}`. A route with no controller action (a closure) is ported to `src/http/handlers/<its static path segments>.rs` with its HTTP method's action (`show`, `store`, `update`, `destroy`). Besides the app's own dependencies, a port may use only the reviewed crates `futago_laravel` re-exports: `image` (PNG, JPEG, GIF, WebP, AVIF) and `ammonia` (HTML, or SVG with an allowlist).

The check forbids in handlers the Axum `Path<T>` extractors, Eloquent `Model::create` creations, `.where()` chains, raw SQLx queries and `todo!`/`unimplemented!` implementations. A raw text response or an inline-built JSON body is also refused: use an Inertia page, a redirect or a typed DTO. Framework contract strings (Inertia component, redirect path and flash keys/messages) remain allowed. This pattern-based static check complements tests and compilation; it does not replace a syntactic Rust analysis.

In this installation, `kekkai check_changes` does not exist; `kekkai check` is the available command and runs the configured check. The checker's synthetic cases can be validated with `python3 scripts/check-next-conventions.py --self-test`.

## Route porting loop (Step 12)

`futago port <route>` loads the phpgraph graph, declares the matching Kekkai scope and launches Claude Code with the phpgraph and bento MCP contexts. It writes `.futago/ports/mcp.json` from `.mcp.json` with phpgraph serving the `[app]` legacy app and bento reading its next app, and the scope adds the `mod.rs` (or `src/lib.rs`) files that declare a new handler or model. The generator makes at most three attempts, checks the tests and the Laravel Rust conventions, then marks the route for human review; it does not commit. Permission or scope blocks stop the attempts immediately.

The command can trigger paid LLM calls: ask for permission before running it. Its cost and the last diff are kept per run under `.futago/ports/` in timestamped `.json` and `.diff` files; a failure at the cap leaves these artefacts available.

The `apps/next` tests refresh their database. `futago port` uses the `[app]` `test_database` on the compose PostgreSQL (`futago_test` for Ping CRM, `realworld_test` for RealWorld), or `FUTAGO_TEST_DATABASE_URL` when it is set; the name must contain `test`, never the shared `pingcrm` database. Before any LLM call, the command stops and names what is missing: `cargo` found nowhere (rustup's `$CARGO_HOME/bin` or `~/.cargo/bin` first, even off `PATH`, then `$CARGO`, then `PATH`; the agent gets its directory first on `PATH`), or a test database that does not exist. After a ready attempt it also runs `cargo fmt --check` on the Rust files the port added or changed (scaffold files it did not touch are left out):

```sh
cargo run -p futago-cli -- port 'GET /contacts'
cargo run -p futago-cli -- port 'GET /contacts' --dry-run   # preflight, answers, prompt; no agent, $0
```

Before the agent, `futago port` runs `env testing` (below) and stores the PHP app's answers to the route's train probes under `<next>/tests/php/<route-slug>/` (the PHP upstream of the config, or the `env up` one when it runs): `<id>.json` gives `method`, `host`, `target`, `user_id` and `status`, and names the body file. Write probes (every one `replay --allow-writes` sends) need `futago env up`: before each, the PHP copy is recreated from the template and the PHP app restarted (the Rust app is left alone), and `<id>.json` adds `rows`, the cells PHP changed (`rows/<table>/<id>/<column>`, as replay's row diff); the PHP copy is reset once more after the last write. The prompt asks for a test per `2xx` answer that compares the whole page with `futago_laravel::php_page::assert_same`, which compares as replay does (`futago_diff::normalize_html`: CSRF tags dropped, whitespace between tags removed), and for tables built from the PHP schema, never by the test. Held-out answers are never stored.

`cargo run -p futago-cli -- env testing` writes, from the config, `<next>/.env.testing` (`DATABASE_URL` and `FUTAGO_TEST_DATABASE_URL` on `[app] test_database`; git-ignored) and `<next>/tests/php/schema.sql`, the `pg_dump --schema-only` of the seeded `[app] database` without `SET` lines and the `migrations` table. Plain `cargo test` in the app then finds its database, and its tests build the PHP tables with `.refresh_database().seed_once(app::testing::legacy_schema)` (`futago_laravel::legacy_schema::create`, in the scaffold's `src/testing.rs`), so a column the PHP table lacks fails the test.

### Batches and held-out replay

`scripts/port-batch.sh <routes-file> <cap-usd> [label]` ports a list of routes (one per line, `#` comments allowed) under one spend cap with the release binary (`cargo build --release -p futago-cli`, then `./target/release/futago port`). It is paid: ask before running it. It puts `scripts/claude-cap.sh` first on `PATH` as `claude`: each agent call gets the money left as `--max-budget-usd` (`LC_ALL=C`, since a locale with decimal commas makes the CLI reject it) and its cost goes to the batch ledger. The last call can still overrun its budget by a few cents. A ready route is committed as `<label>: port <route> (generated, unedited)`; a failed one is reset (`git checkout`, `git clean` of the `[app] next` directory) after its diff is saved. The batch stops at the cap, on a Claude usage limit, on a `blocked` result that cost `$0` (most often an unreported usage limit or a setup error), on a full disk or below `FUTAGO_BATCH_MIN_FREE_GB` (`25` by default) free. Other `blocked` and capped routes are recorded and the batch goes on. Status and cost come from the report named in futago's output. `results.tsv`, one log per route and the ledger go to `FUTAGO_BATCH_DIR` (`.futago/batches/<time>` by default).

`scripts/replay-held-out.sh [out-dir]` builds the release binary, recreates the environment (`env down`, `env up`), runs `replay --split held-out --allow-writes` and `score` into `replay.log` and `score.log` (`.futago/replays/<time>` by default), then takes the environment down. It costs `$0`.

```sh
export FUTAGO_CONFIG=futago.koel.toml FUTAGO_ENV_LEGACY_IMAGE=futago-koel CARGO_BUILD_JOBS=4
scripts/port-batch.sh routes.txt 3 "Plan 6 Step 8"
scripts/replay-held-out.sh
```

The command's name check does not by itself guarantee isolation: the URL must really point to a separate disposable database. The `GET /contacts` route stays in `legacy` mode in `futago.toml` until a later parity validation.

## Proxy: legacy, shadow and rust modes

The initial configuration is in [`futago.toml`](futago.toml). Start Ping CRM first, then run the proxy from the repository root:

```sh
cargo run -p futago-proxy
```

By default the proxy listens on `127.0.0.1:8081`, reads `futago.toml` and stores comparisons in `.futago/comparisons.sqlite`. `FUTAGO_BIND` changes the listen address and `FUTAGO_CONFIG` the configuration file. The file is re-read every 500 ms; an invalid configuration is logged and the last valid configuration stays active.

Undeclared routes and all methods other than `GET`/`HEAD` are served by PHP only. A `shadow` route sends the request (cookies and headers included) to PHP and Rust at the same time, returns the PHP response to the client and finishes the comparison in the background. At most `shadow.channel_capacity` comparisons are in flight (value read at startup); beyond that, the copy is dropped and counted without waiting. A request or PHP response larger than `shadow.max_body_bytes` (1 MiB by default) passes through without comparison and is counted in `futago_shadow_oversize_total`. `legacy` and `rust` routes stream bodies without buffering them. A declared `rust` route serves the Rust response, without switching write methods to Rust.

The local endpoints `GET /_futago/health` (SQLite status) and `GET /_futago/metrics` (Prometheus) are not forwarded upstream. Detailed results are recorded in `comparisons`; `route_stats` keeps the counters, the consecutive streak and the reason for any rollback. `ready` is recomputed with the active configuration and requires, by default, 200 consecutive matches, two signed users, one HTML GET, one Inertia GET, two query shapes and a window of at least 60 s. Dropped-copy counters are visible immediately in the metrics and written periodically to SQLite; oversize counters stay in memory (metrics only).

The initial shadow routes are `GET|HEAD /` and `GET|HEAD /login`, the first ones of the approved plan. `GET|HEAD /` is ported; `GET|HEAD /login` is not yet and will produce a mismatch if called in shadow. The first Phase 6 runs had revealed a difference between PHP's HTML `data-page` and Rust's `<script data-page="app">`, and a different case of `charset` in `content-type`. In Phase 7 the diff now extracts both Inertia pages and only normalises the case-insensitive media type and `charset`; other parameters and application props stay strict. The 200 real comparisons of `GET|HEAD /` matched with no dropped copy. The other paths of the scenario are still served by PHP only.

## Route table and Inertia version (Step 3)

`futago routes sync` rebuilds the `[[routes]]` table from `php artisan route:list --json` and keeps the mode of routes already configured. Every route missing from the table is added as `legacy`; a route that no longer exists in Laravel is removed. The command uses the host PHP if available, otherwise `docker compose exec -T legacy php artisan route:list --json`:

```sh
cargo run -p futago-cli -- routes sync
```

Patterns follow Laravel's method list (`GET|HEAD /`), binding parameters (`/contacts/{contact}/edit`) and optional parameters (`{user?}`). A parameter inside a segment (koel's Subsonic `/rest/getSong{format?}`) has no pattern: `routes sync` names those routes and leaves them out, so PHP serves them and the score ignores them. `where` constraints are not in `route:list --json`: a route such as `/img/{path}` (constraint `.*`) is therefore only matched on one segment, and deeper image paths stay served by PHP. The mode is kept when an old pattern targets the same path with at least one common method, which lets `GET /` become `GET|HEAD /` without falling back to `legacy`. Comparisons already stored under the old pattern remain visible in `report` under their old key.

On the Rust side, `HandleInertiaRequests::version` computes the same MD5 as Laravel from Ping CRM's Vite manifest (`../legacy/public/build/manifest.json` by default, or `FUTAGO_LEGACY_PUBLIC`), with the same priority `ASSET_URL` then `mix-manifest.json`. `FUTAGO_INERTIA_VERSION` is no longer needed: after `npm run build` in `apps/legacy`, the version follows without a restart or environment variable.

## Disposable environments: `futago env`

`futago env up` starts PHP and Laravel Rust on two disposable copies of the seeded database. The command creates a `pingcrm_template` template database from `pingcrm` once, recreates `pingcrm_legacy` and `pingcrm_next` by template copy, then starts both applications: PHP on <http://127.0.0.1:8001> and Laravel Rust on <http://127.0.0.1:8002>. It also writes a proxy configuration `.futago/env/futago.toml` pointing to these ports:

```sh
cargo run -p futago-cli -- env up
FUTAGO_CONFIG=.futago/env/futago.toml cargo run -p futago-proxy
```

`GET /` on the Rust side stays protected by the signed identity; `env check` therefore checks the databases without going through a session. The other commands:

```sh
cargo run -p futago-cli -- env check   # identical copies + write isolation
cargo run -p futago-cli -- env reset   # recreate the copies and restart the apps
cargo run -p futago-cli -- env down    # stop the PHP container and the Rust process group
cargo run -p futago-cli -- env testing # the Rust app's .env.testing and tests/php/schema.sql
```

`env up` and `futago port` find rustup's `cargo` even when `~/.cargo/bin` is not on `PATH` (a background or non-login shell), and stop with `` `cargo` not found `` when there is none. A shell command of your own still needs it on `PATH`: `cargo build | grep …` in such a shell prints nothing, as if it passed; use `set -o pipefail` or export `PATH="$HOME/.cargo/bin:$PATH"` first.

`env up` starts the compose `postgres` service and waits for its health check. Before starting either app it refuses a PHP or Rust port that already answers, naming the port, so a stale server cannot pass the readiness probe. The Rust app runs under `setsid`, in its own session and process group: it survives the caller's terminal or a piped output, and `env down` or `env reset` kill the whole group (`cargo run` and its `serve` child), only when a process of the group is still the Rust app's. When the Rust app fails its readiness wait, `env up` stops that group before it reports the error, so the port is free for the next try. The Rust app gets `FUTAGO_LEGACY_ENV` and `FUTAGO_LEGACY_STORAGE` from `[app] legacy`, so it reads that app's PHP session, not Ping CRM's `../legacy` default; a scaffolded app registers `futago_laravel::FutagoServiceProvider` (the signed identity's config) and prepends `legacy_cookies`.

### Another app: the `[app]` section

`env`, `corpus`, `replay`, `port`, `score`, `routes sync`, `plan` and the port check of `assess` read the application pair from the `[app]` section of the active configuration (`FUTAGO_CONFIG`, otherwise `futago.toml`). Without the section, every value keeps Ping CRM's layout:

```toml
[app]
name = "Ping CRM"                 # app name in `futago score` output
legacy = "apps/legacy"            # PHP app; phpgraph output in <legacy>/phpgraph-out
next = "apps/next"                # Laravel Rust app (its Cargo.lock gives the laravel-rust version)
database = "pingcrm"              # seeded source; copies are <database>_template, _legacy, _next
test_database = "futago_test"    # refreshed by the Laravel Rust tests during `futago port`
ready_path = "/login"             # PHP readiness probe of `env up`
check_tables = ["users", "contacts", "organizations", "accounts"]   # compared by `env check`
identity = true                   # FUTAGO_IDENTITY_SECRET required in <legacy>/.env
php_command = ["docker", "compose", "exec", "-T", "legacy", "php"]  # `routes sync` without host PHP
corpus = ".futago/corpus"         # default corpus directory
frontend = "inertia"              # "inertia": GET ports render an Inertia page; "blade": a MiniJinja view; "json": a JSON API
routes_file = "src/routes/web.rs" # route file of the port scope, relative to `next`
handler_actions = []              # handler names the convention checker accepts besides the resource actions
auth = "identity"                 # replay sends the proxy identity header; "bearer" asks PHP for a token instead
# token_command = '…'             # bearer: PHP expression run in tinker, `{user_id}` replaced by the corpus user
# token_header = "Authorization: Token {token}"   # bearer: header sent to both apps
route_keys = {}                   # e.g. { slug = "articles.slug" }: probes use the seeded rows 1 and 2 by that column
                                  # (UUID/ULID keys: the 1st and 2nd rows in key order)
```

With `frontend = "json"`, `futago corpus` rewrites its requests for a JSON API: `accept: application/json`, form bodies sent as JSON under the root key the route's FormRequest validates (`validationData()` returning `$this->input('user')`, looked up through `extends`), and seeded ids replaced by the `route_keys` column read from the source database. With `auth = "bearer"`, `futago replay` runs `token_command` once in tinker for every user of the selected records: in the `futago env` PHP container (`futago-env-legacy`) when it serves this app, so the token comes from the app and database copy replay compares, otherwise on the host PHP or through `php_command`. It then sends the same PHP-issued token to both apps, so a port must accept PHP's tokens. A JWT in a response body (a `header.claims.signature` string whose header names an `alg`) is compared by its header and claims, with `iat`, `nbf` and `exp` allowed to differ by up to 5 seconds and the signature ignored: the two apps answer a moment apart, so a token issued on a second boundary would otherwise never match. Whether each app accepts the other's tokens is checked by sending them, not by the diff. In the same way, a date under a `[diff] timestamp_keys` key (default `createdAt` and `updatedAt`, which a write sets to "now") may differ by up to `timestamp_tolerance_seconds` (default `5`).

`futago.chirper.toml` sets it for the third app, Chirper (Laravel 12, Blade, Breeze auth; `scripts/setup-chirper.sh` clones it into `apps/chirper-legacy`, serves PHP on `:8012` and writes `apps/chirper-next/.env` with PHP's `APP_KEY`): signed identity as Ping CRM, `frontend = "blade"` (form bodies in the corpus, behaviours read from the PHP code by `score`, GET ports translate Blade views into MiniJinja templates under `resources/views/`), corpus `.futago/chirper/corpus`. The repository has no licence: local use only.

`futago.realworld.toml` sets it for RealWorld (name `RealWorld`, `apps/realworld-legacy`, `apps/realworld-next`, database `realworld`, no identity secret, corpus `.futago/realworld/corpus`, `frontend = "json"`, ports in `src/routes/api.rs`, the PHP action names `list`, `feed`, `login`… allowed, bearer tokens from `App\Jwt\Generator::token`, `slug` and `username` route keys). `futago port` runs `scripts/check-next-conventions.py --source <next>/src --allow-action <name>…` with these values. The comparison database stays `.futago/comparisons.sqlite`, shared with the proxy.

Three optional keys describe seed data the PHP code cannot show; `futago corpus` reads them from the source database only when they are set. `owner_keys` (`param = "table.column"` holding the owner's user id): a route a policy guards (`$this->authorize(...)` or `Gate::authorize(...)` in the handler, the `can:` middleware, or `$this->authorizeResource(...)` in the controller's constructor for `show`, `edit`, `update` and `destroy`) is sent as the bound record's owner, plus a `forbidden` probe as another seeded user; on a `GET` route too, such as an edit form. Chirper sets `owner_keys = { chirp = "chirps.creator_id" }`. `parent_keys` (`param = "table.column"` holding the parent's id): for `.../{slug}/comments/{id}`, the probe uses the first child of the seeded parent. `seeded_login` (`field = "table.column"` or a literal): a route whose required fields are exactly these keys gets a valid login probe; without it, an `email`/`password` form gets no real-id probe. RealWorld sets `owner_keys = { slug = "articles.author_id", id = "comments.author_id" }`, `parent_keys = { id = "comments.article_id" }` and `seeded_login = { email = "users.email", password = "password" }`.

`env up` starts the Rust app with rustup's `cargo` from `$CARGO_HOME/bin` (or `~/.cargo/bin`) even when that directory is not on `PATH`, then the `cargo` that runs Futago (`$CARGO`), then `cargo` from `PATH`. Creating both copies takes less than a second; the first Laravel Rust start can take about 30 s if it has to compile. PHP runs in a second `futago-legacy` container with `APP_ENV=futago-legacy` and reads `apps/legacy/.env.futago-legacy` (generated), without changing `.env`. Ports are changed with `FUTAGO_ENV_LEGACY_PORT` and `FUTAGO_ENV_NEXT_PORT`; `FUTAGO_ENV_REFRESH_TEMPLATE=1` rebuilds the template after a new seed. State and log files are under `.futago/env/`.

## Write parity: `POST /contacts` (Step 5)

After `futago env up`, replay the same forms on Ping CRM and Laravel Rust:

```sh
cargo run -p futago-cli -- env reset
bash scripts/contact-parity.sh
```

The script logs in as seeded users `1` and `2`, checks that a cross-site POST without a CSRF token is rejected (HTTP `419`), then sends invalid and valid requests with their tokens. It compares redirects, Inertia errors/flash, row counts and every stored contact field (except generated timestamps). Each run adds two contacts to each disposable database; run `env reset` again before a new comparison to start from the seed.

## CLI diagnostics and traffic (Phase 6)

Commands run from the repository root. `report` reads the active configuration (`FUTAGO_CONFIG`, otherwise `futago.toml`) and the comparisons persisted in `.futago/comparisons.sqlite`:

```sh
cargo run -p futago-cli -- report
cargo run -p futago-cli -- diff 'GET|HEAD /' --last 5
cargo run -p futago-cli -- set-mode 'GET|HEAD /' shadow
```

`report` shows the mode, number of comparisons, parity rate, consecutive streak, legacy/Rust p50/p95 latencies, `ready` state, dropped copies and the reasons for non-readiness or rollback. A route configured `rust` but automatically rolled back is shown as `legacy*`. Percentiles are computed by nearest rank over all recorded comparisons. `diff` shows the latest mismatches (five by default), explicitly marks the HTML fallback as degraded and colours status/values in a terminal; colour is disabled when output is redirected or `NO_COLOR` is set. `set-mode` atomically changes the mode of the declared route while preserving TOML comments. Switching to `rust` is refused until every coverage criterion is met, unless `--force` is given; re-applying the current `rust` mode clears an automatic rollback. A route marked `keep_legacy = true` in `futago.toml` stays on PHP by design (today the three Laravel Ignition debug routes): the configuration refuses any other mode, `routes sync` keeps the marker and `futago score` excludes it from parity (not from coverage) and shows it separately.

After starting Postgres, Ping CRM, Laravel Rust and the proxy as described above, generate a short scenario with two seeded users:

```sh
scripts/traffic.sh
# Or: scripts/traffic.sh http://127.0.0.1:8081 johndoe@example.com:secret other@example.com:password
```

The script checks the proxy health, logs in with each account through `POST /login` via the proxy (one cookie jar per account), reads the current Inertia version directly from PHP (`FUTAGO_LEGACY_URL`, default `http://127.0.0.1:8000`), then sends through the proxy an HTML GET on `/`, two Inertia GETs on `/` with different query shapes, GETs on the filtered/paginated lists and edit pages, and a HEAD on `/`. It makes no writes. To collect readiness, keep the route in `shadow` mode; the script only sends safe requests. `FUTAGO_PROXY_URL` replaces the default proxy address. Without arguments, the accounts are `johndoe@example.com:secret` and seeded user `2` (email read from Postgres, factory password `password`); other `email:password` accounts can be passed as arguments.

## Full demo: shadow → coverage-ready → rust (Phase 7 and Step 6)

This demo assumes that Postgres, Ping CRM and its assets are already prepared, and that the Rust dependencies have been downloaded. The configuration leaves `GET|HEAD /` in `shadow` and requires the coverage criteria documented above. From the root, start Laravel Rust in a first terminal on a free port (for example `8092` if `8080` is already taken):

```sh
cd apps/next
export FUTAGO_IDENTITY_SECRET=$(sed -n 's/^FUTAGO_IDENTITY_SECRET=//p' ../legacy/.env)
APP_ENV=local \
DATABASE_URL='postgres://pingcrm:pingcrm@127.0.0.1:5432/pingcrm' \
SESSION_DRIVER=memory \
cargo run -- serve --host 127.0.0.1 --port 8092
```

In a second terminal at the root, start the proxy with the same secret:

```sh
mkdir -p .futago
sed 's|^next = "http://127.0.0.1:8080"|next = "http://127.0.0.1:8092"|' futago.toml > .futago/phase6.toml
export FUTAGO_CONFIG=.futago/phase6.toml
export FUTAGO_IDENTITY_SECRET=$(sed -n 's/^FUTAGO_IDENTITY_SECRET=//p' apps/legacy/.env)
cargo run -p futago-proxy
```

In a third terminal at the root, run safe scenarios with seeded users `1` and `2`, logged in through the real login form. Each pass sends the HTML GET, two Inertia GETs with distinct query shapes and a HEAD on `/`, in addition to the other read pages:

```sh
export FUTAGO_CONFIG=.futago/phase6.toml
set -e
for round in $(seq 1 100); do
    scripts/traffic.sh http://127.0.0.1:8081 >/dev/null
done
FUTAGO_CONFIG="$FUTAGO_CONFIG" cargo run -p futago-cli -- report
FUTAGO_CONFIG="$FUTAGO_CONFIG" cargo run -p futago-cli -- diff 'GET|HEAD /' --last 5
FUTAGO_CONFIG="$FUTAGO_CONFIG" cargo run -p futago-cli -- set-mode 'GET|HEAD /' rust
```

The switch is refused until `report` shows `ready=yes`; do not use `--force` for the demo. After the switch, validate a single request; the full traffic script must run in `shadow`, because the asynchronous PHP mirror in `rust` mode can overlap the reading of the session file. To reset the demo, run `cargo run -p futago-cli -- set-mode 'GET|HEAD /' shadow`. The historical Phase 7 measure of 200/200 matches and `ready=yes` used the previous criterion (streak only); Step 6 now also requires diversity and the time window, so that old measure does not validate the new criteria. The historical latencies remain a local scenario, not a load test nor a performance conclusion.

## Traffic corpus with held-out (Step 7)

From the repository root, generate the Ping CRM corpus:

```sh
cargo run -p futago-cli -- corpus
# HAR captures can be added, including several files:
cargo run -p futago-cli -- corpus --har captures/pingcrm.har --output-dir .futago/corpus
```

The command crosses the phpgraph routes with the `[[routes]]` table of the active configuration, extracts literal HTTP calls from the PHP tests and from `scripts/traffic.sh`, then adds invalid cases from the `required` rules of the recognised FormRequests. Each route gets at least one train and one held-out example; the assignment is deterministic. The files `manifest.json`, `train.jsonl` and `held-out.jsonl` are generated under `.futago/corpus/` (local data ignored by Git). Authentication/cookie headers, known sensitive parameters and sensitive form fields are not kept in the captures; multipart bodies and HAR bodies over 64 KiB are omitted. PHP calls with dynamic arguments are not extracted.

The replay uses held-out by default, does not follow redirects, signs the identity with `FUTAGO_IDENTITY_SECRET` (or the local value from `apps/legacy/.env`) and appends the comparisons to `.futago/comparisons.sqlite`. It also writes `.futago/corpus/held-out-results.jsonl`, keyed by the corpus's stable identifiers, to isolate the score from unrelated shadow traffic:

```sh
cargo run -p futago-cli -- replay \
  --split held-out \
  --legacy-url http://127.0.0.1:8000 \
  --next-url http://127.0.0.1:8093
cargo run -p futago-cli -- score
```

On the Rust side, the Inertia page `url` is rebuilt like Laravel's `Request::fullUrl()`: trailing slash removed, query keys sorted and re-encoded as RFC 3986 (Symfony's `normalizeQueryString`). `/contacts?search=a&trashed=with&page=2` therefore gives `/contacts?page=2&search=a&trashed=with` on both sides.

The replay sends the same `Host` header to both apps (the one of the legacy URL), and the proxy forwards the client's `Host` to both upstreams: absolute pagination and redirect URLs are therefore comparable. The URLs can be omitted to reuse the upstreams of the active configuration. Writes imported from HAR or PHP tests, and the real-id write probes, are skipped by default. `--allow-writes` needs the disposable environment (`futago env up`) and uses its ports unless URLs are given: reads run first, then each write runs on fresh copies (`env reset` before it) and is compared on its response **and** on the rows each app changed from the template (`rows/<table>/<id>/<column>`; timestamps, `password` and `remember_token` compared only as changed or not; Laravel bookkeeping tables such as `sessions` and `migrations` ignored). The corpus probes every write route with a path id on seeded records: id `1` in train, id `2` in held-out, with an invalid and a valid body built from the handler's inline `validate([...])` rules. A write whose handler takes a FormRequest instead (rules read from its `rules()` array, also over several lines or merged with `parent::rules()`) gets an invalid and a valid body on every split, routes without a path id included (a static held-out path gets `?futago_probe=held-out`), sent as seeded user `1` or `2` on `auth` routes and as the owner when the handler authorizes. The Laravel Ignition mutations (`POST /_ignition/execute-solution` and `POST /_ignition/update-config`) stay blocked even with this option. A write whose handler only adds a missing row (`syncWithoutDetaching`, `firstOrCreate`, `updateOrCreate`: RealWorld's follow and favourite) gets one more probe per split, the same request with `?futago_repeat=2`, that the replay sends twice in a row on the same fresh copy before comparing the second answer and the rows; a row without an `id` column (a pivot) is keyed by its content and occurrence, so a duplicate row shows in the row diff.

The corpus also adds behaviour probes (`behavior-probe:<split>:<kind>`), one per split. Train uses seeded user or id `1` and held-out uses `2`; static paths on held-out get `?futago_probe=anonymous`. The kinds are an anonymous request on each route whose definition chains `->middleware('auth')` or sits in a `Route::middleware('auth:api')->group(...)` block (a guard suffix counts as `auth`); an anonymous `GET` and a signed-in request and a wrong-credential login on `guest` routes; on a `GET` route with the `signed` middleware, a signed-in request for the seeded user whose path is that user's id (a `{hash}` segment: the sha1 of the user's email) with `expires=4102444800`, tagged `signed-url:`, to which the replay adds the `signature` that the PHP app's `APP_KEY` (from its `.env`) gives the absolute URL on the shared `Host`; the `99999999` id on dynamic `GET` routes; each key of the handler's `filter(Request::only(...))`; and empty required fields for `store` handlers with inline `validate([...])`. Validation cases and wrong credentials carry the `validation-case:` and `invalid-credentials:` tags that `futago score` reads; real-id invalid write probes are tagged `validation-case:` too. A behaviour probe that repeats a request another source generated leaves that request's split unchanged. Behaviour writes are replayed only with `--allow-writes`. First measure on 6 December 2026: 32 routes, 37 train and 34 held-out examples; 32 held-out examples were sent to both apps, two Ignition mutations were skipped, with 3 matching responses, 29 mismatches and no transport error.

## Parity score and behavioural coverage (Step 8)

After `replay --split held-out`, run `cargo run -p futago-cli -- score`. The command checks that each identifier of the current held-out file has exactly one result of the same split and route; it therefore refuses a score built on a missing, incomplete or stale replay. Rerun the replay after each corpus regeneration.

The latest score (8 December 2026, Plan 2 Step 6, replay with `--allow-writes` on `futago env`) is `81/81` (`100 %`) for held-out parity and `79/79` (`100 %`) on the Ping CRM routes linked by phpgraph. Behavioural coverage is `122/139` (`87.8 %`) over the 27 phpgraph routes. `GET /img/{path}` (Glide) is `keep_legacy` and is shown with the Ignition health check under kept on PHP (`1/3` matched); two unsafe Ignition mutations are skipped. Still uncovered: soft-deleted bindings (the seed has no soft-deleted record), the demo-user guard (it only fires with `APP_ENV=demo`), the login lockout (it needs five attempts in a row), the guest `2xx` on `POST /login` (that route always redirects) and the missing-image `404` (PHP answers `500`). The output lists each route's unexercised behaviours and mismatch categories, which can overlap for one response.

The denominator combines the routes, handlers and binding methods of the phpgraph graph with the Ping CRM behaviours verified in the controllers and routes: auth/guest middleware, validations, list filters, existing/missing binding (`404`), login branches and the demo account guard. Coverage is based on held-out probes and PHP responses, not on line or branch instrumentation. No policy class was found in the graph and `LoginRequest::authorize()` always authorises the request; no policy `403` path is therefore invented. System routes missing from the graph are shown but excluded from the behavioural denominator.

For a JSON API or a Blade app (`frontend = "json"` or `"blade"`) the behaviours come from the PHP code instead, read the way `futago corpus` reads it: every route has its handler replayed; `auth` or `guest` route middleware adds the signed-in and anonymous cases; validation (inline `validate([...])` or the FormRequest's `rules()`) a rejected invalid body; a policy (see `owner_keys`) the owner's answer and another user's `403`; a `firstOrFail`/`findOrFail` lookup on a dynamic route an existing record and a `404` for an unknown key; an idempotent write (see the corpus) the repeated write. An anonymous request on a `guest` route and the owner's request on a policy count as allowed on a `2xx`, or on a write on any `2xx` or `3xx`: a form post redirects whether it succeeds or fails validation. `futago score` also proposes `keep_legacy` for framework routes (no phpgraph route node) that Rust does not match yet, such as RealWorld's `GET /sanctum/csrf-cookie`. RealWorld on 10 December 2026 (Plan 4 Step 2): held-out `58/58` (`100 %`), coverage `77/79` (`97.5 %`); the two uncovered `404`s are an anonymous probe answered `401` (`POST /api/articles/{slug}/comments`) and a FormRequest answering `422` before the lookup (`PUT /api/articles/{slug}`).

## Laravel Rust: first route

`apps/next` was generated with the Laravel CLI and `--rust`. The lockfile resolves `laravel-rust` `0.5.0`, the version bento's kit `v0.5.0` targets. The app's skills and `AGENTS.md` still come from the skeleton it was generated with. laravel-rust answers a CSRF mismatch with `403` since `0.3`; `FutagoServiceProvider` maps it back to PHP's `419`.

To create another Laravel Rust app with Futago's shared framework compatibility layer, run from the repository root:

```sh
cargo run -p futago-cli -- scaffold billing
```

This creates `apps/billing` with the `futago-laravel` dependency, Laravel-compatible redirects and Inertia settings, the Sanctum CSRF-cookie route, and the shared error views. Keep generated apps under `apps/` so the local crate path resolves. The proxy and `futago replay` must forward the client's `Host` header to both apps for absolute redirects and `Redirect::back()` to match.

After starting Postgres and Ping CRM, run the Rust application from `apps/next`:

```sh
export FUTAGO_IDENTITY_SECRET=$(sed -n 's/^FUTAGO_IDENTITY_SECRET=//p' ../legacy/.env)
APP_ENV=local \
DATABASE_URL='postgres://pingcrm:pingcrm@127.0.0.1:5432/pingcrm' \
SESSION_DRIVER=memory \
cargo run -- serve --host 127.0.0.1 --port 8080
```

`DATABASE_URL` points to the existing shared database; no schema or migration is created on the Rust side. Rust reads the Inertia version from Ping CRM's Vite manifest, so no variable has to be updated after rebuilding the PHP assets; `FUTAGO_LEGACY_PUBLIC` changes the PHP public directory (by default `../legacy/public` from `apps/next`). If port `8080` is already taken, choose a free port and update the `next` upstream in `futago.toml`.

## Signed shared identity

The proxy reads Ping CRM's `laravel_session` cookie, checks its MAC and decrypts it with the `APP_KEY` of `apps/legacy/.env` (AES-256-CBC, `CookieValuePrefix` prefix), reads the session of the `file` driver in `apps/legacy/storage/framework/sessions` and extracts the `web` guard user from it. It then sends both apps `X-Futago-Identity: v1.<user>.<unix>.<HMAC-SHA256>`, signed with `FUTAGO_IDENTITY_SECRET`; any `X-Futago-Identity` header sent by the client is removed. The `[identity]` section of `futago.toml` gives the paths and the cookie name; it is only read at startup.

PHP (`FutagoIdentity` middleware, patch `patches/pingcrm-futago-identity.patch`) and Rust (`src/http/identity.rs`) check the signature and a maximum age (`FUTAGO_IDENTITY_MAX_AGE`, 60 s by default, 5 s of clock skew tolerated). A missing header lets PHP use its own session; an unsigned, forged or expired header gives `401` on both sides. `scripts/setup-legacy.sh` generates the secret in `apps/legacy/.env`: `php artisan serve` only passes the `.env` variables to its workers, so a variable passed by Docker Compose does not reach them.

A `GET /` request with this header returns the `Dashboard/Index` component. The real comparison gave `200` on both sides and identical values for `component`, `url`, `errors`, `auth.user` (including `account`) and `flash`. The comparator projects the Inertia envelope onto `component`, `props` and `url`, ignores the version and removes the `props.head` generated by Laravel Rust; other application props stay strictly compared.

## Login and logout on the PHP session

`POST /login` and `DELETE /logout` are served by Rust (`rust` mode) and work on Ping CRM's own session, so a user signed in by Rust keeps browsing the pages PHP still serves, and the proxy's signed identity keeps working unchanged. The shared crate `futago-laravel` reads and writes that session as Laravel 11 does: `php` (PHP `serialize()`), `legacy_session` (`file` driver with shared/exclusive locks, `EncryptCookies` with the `v2` prefix, `XSRF-TOKEN`, `VerifyCsrfToken`, flash ageing, `migrate`/`regenerate`/`invalidate`), `legacy_auth` (`login_web_*` key, `remember_web_*` cookie) and `legacy_rate_limiter` (`RateLimiter` on the `file` cache store). It reads `APP_KEY` and the session settings from `FUTAGO_LEGACY_ENV` (default `../legacy/.env`) and the storage from `FUTAGO_LEGACY_STORAGE` (default `../legacy/storage`), relative to `apps/next`.

The handlers (`apps/next/src/http/handlers/authenticated_session.rs`) follow `AuthenticatedSessionController` and `LoginRequest`: CSRF, `guest` redirect, validation with errors and old input flashed into the PHP session, five-attempt throttle, bcrypt check with rehash, remember-me cookie and token, session regeneration and `url.intended`; logout cycles a non-empty `remember_token` without touching `updated_at`, forgets the remember cookie and invalidates the session. Two pieces of wiring make it work beside laravel-rust's own session:

- `legacy_cookies`, prepended to the `web` group, keeps the raw `Cookie` header (laravel-rust's `EncryptCookies` drops cookies its key cannot decrypt) and, for a client holding a PHP session cookie, drops the `laravel_session`/`XSRF-TOKEN` cookies laravel-rust sets with its own key, which would otherwise replace PHP's in the browser; it then sends the PHP cookies the handlers attached.
- `legacy_csrf` replaces `PreventRequestForgery` on the two routes: with a PHP session cookie the handler checks the token against the PHP session; without one laravel-rust checks it against the Rust session, and validation errors go to the Rust session the client holds. `futago replay` uses that second path, since it primes each app's cookies separately.

## Rust checks

The toolchain is pinned to Rust `1.100.0` with Clippy and rustfmt. From the repository root:

```sh
cargo build --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo test --workspace
```

## Current limits

- Second app: `scripts/setup-realworld.sh` clones RealWorld into `apps/realworld-legacy` (ignored), creates the `realworld` database, raises Carbon to `2.73.0` because the locked `2.58` breaks on PHP 8.3, seeds with Faker (random data) and serves PHP on `:8010`. Only `futago assess` runs on it: `env`, `corpus`, `replay`, `port`, `score`, `routes sync` and `plan` still use `apps/legacy`, `apps/next` and `pingcrm` directly.
- `apps/legacy` holds the Ping CRM checkout ignored by the repository; the signed identity middleware is versioned as a patch and re-applied by `scripts/setup-legacy.sh`. A checkout that still carries the old `pingcrm-local-auth.patch` must first get back to its pinned state: `git -C apps/legacy checkout bootstrap/app.php` and delete `apps/legacy/app/Http/Middleware/FutagoUserHeader.php`.
- `GET /` and `GET /contacts` are ported on the Rust side; `GET /login` stays in shadow without a port and is not covered by the validated parity. `GET /contacts` stays configured `legacy` in the proxy until its parity is validated; the other lists and edit pages are not ported yet.
- The proxy only mirrors `GET` and `HEAD`. A write (`POST`, `PUT`, `PATCH`, `DELETE`) is never shadowed: it stays on PHP unless its route is declared `rust`, and then Rust alone serves it, with no PHP mirror and no live comparison. Write parity comes from `futago replay --allow-writes`; `set-mode` has no readiness data for writes, so `POST /login` and `DELETE /logout` are set to `rust` in `futago.toml` directly.
- The identity comes from the PHP session through the proxy; Rust does not read the Laravel cookie itself and only handles integer user ids of the `file` driver (PHP serialisation).
- The login throttle key holds the client IP each app sees: locally PHP in Docker sees the bridge gateway and Rust sees `127.0.0.1`, so failed attempts on one app do not count on the other; both apps must see the same client IP (trusted forwarded headers) for a shared lockout. Non-ASCII emails also get a different key than PHP's `htmlentities` folding.
- Rust's guest redirect (`authenticate` route middleware) lives in `apps/next`, not yet in `futago-laravel` or the scaffold template. It stores `url.intended` in the PHP session like `redirect()->guest()`. The `apps/next` tests read `../legacy/.env` and write PHP session files into `apps/legacy/storage`, because the legacy session settings come from process variables that the test builder does not set.
- A page Rust serves to a client with a PHP session does not refresh the PHP session cookie's expiry, and its flash messages (from the ported writes) go to the Rust session, not PHP's. A `419` from Rust does not write the new PHP session PHP would have started.
- In `rust` mode, the client can receive the Rust response before the PHP mirror has finished rewriting its session. Reading the file without a lock can then produce a missing signed header and a Rust `401`; the `flock` lead documented in `FINDINGS.md` is still open.
- `futago env` compares the copies by row counts, not by a full fingerprint; the applications are detached and unsupervised, and the template is not refreshed when the seed changes (`FUTAGO_ENV_REFRESH_TEMPLATE=1` to rebuild it).
- Only one local load measure exists (`oha`, 30 s at 50 req/s on `GET /`, see `FINDINGS.md`); no representative memory or performance measure has been made.

The exploratory measures, their limits and the observed differences are recorded in [`FINDINGS.md`](FINDINGS.md). The full demo can be reproduced in under five minutes when the services and dependencies are already prepared; the first setup is not included in that time.

## License

MIT. futago is an independent project, not affiliated with Laravel.
