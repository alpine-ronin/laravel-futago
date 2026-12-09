# Plan 2: from Ping CRM parity to a reusable migration pipeline

Plan 1 (`docs/plans/01-ping-crm-pipeline.md`, Steps 1–13) ended with Ping CRM at held-out parity `28/29` (`96.6 %`)
on coverage `68/139` (`48.9 %`), with a caveat: 9 unported `PUT`/`DELETE`/`restore` writes "match" only because their
probes hit a missing id. This plan makes the number honest, finishes Ping CRM, then turns what was written by hand into
something a second app can reuse. `FINDINGS.md` (Step 13, session 11) lists the blockers and second-app needs it
starts from.

## How to run this plan

- One step per session: take the first step whose "Done when" fails, do only that step, write its Handoff, stop.
- Start each session from this file, `README.md` and `FINDINGS.md` only.
- Before editing, ask the user to run `kekkai scope clear`, then declare the step's scope with kekkai.
- Every step ends with `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --all --check`, `cargo test --workspace` (plus `cargo test` in `apps/next` when it is touched) and a run
  in the real apps, not only unit tests.
- Every paid `futago port` run needs the user's explicit yes, with its estimate, before it starts.
- Stop the session when Claude usage reaches 80% of the credit, at a clean point, after writing the Handoff.

## Step 1: Write probes on real ids, with row diff
- Goal: the corpus probes every write route with a path id on seeded records (id `1` in train, id `2` in held-out),
  with an invalid and a valid body when the route takes one; `futago replay --allow-writes` resets the disposable
  databases (`futago env`) before each write and compares the rows each app changed, not only the response.
- Done when: `futago corpus` writes real-id probes for all 9 `PUT`/`DELETE`/`restore` routes in both splits;
  a unit test shows a row-only difference makes a replay record a mismatch; a live held-out replay with
  `--allow-writes` on `futago env` reports the 9 unported writes as mismatches; `futago score` gives the honest
  held-out baseline, recorded in `FINDINGS.md` with coverage.
- Handoff (2026-12-07, done):
  - Done: real-id write probes in `futago corpus` (seeded id `1` train, `2` held-out; invalid/valid bodies from the
    handler's inline `validate([...])`); `futago replay --allow-writes` on `futago env` resets the copies before each
    write and compares row changes against the template (new `crates/futago-cli/src/rows.rs`); cookie priming now
    sends the shared `Host` (fixed a `Redirect::back()` origin artifact).
  - Measured: 24 real-id probes (12 held-out), 0 earlier records changed split. Live held-out replay: 44 sent,
    29 matched, 15 mismatched, 0 failures, 26 writes on fresh copies. **Baseline: held-out `28/41` (`68.3 %`),
    Ping CRM `26/39` (`66.7 %`), coverage `83/139` (`59.7 %`).** All 12 real-id probes of the 9 unported writes
    mismatch; the other counted mismatch is `GET /img/{path}`.
  - Decisions: a row difference alone makes a mismatch; `*_at`, `password`, `remember_token` compare as changed or
    not; Laravel bookkeeping tables ignored; `--allow-writes` now requires `futago env up` (it resets databases).
  - Open: `restore` probes target non-trashed records (no row change on PHP); seeded ids are fixed constants.
  - Verification: workspace build, clippy `-D warnings`, fmt, `cargo test --workspace` (126, 7 new) pass. `apps/next`
    untouched. `futago env` left up on `:8001`/`:8002`, databases reset after the run.
  - Files touched: `crates/futago-cli/src/{corpus.rs,environment.rs,rows.rs (new),main.rs}`, `PLAN.md` (new; plan 1
    moved to `docs/plans/01-ping-crm-pipeline.md`), `README.md`, `FINDINGS.md`. Local: `.futago/corpus/*`.
  - First action next session: ask for the paid `futago port` batch for Step 2 (9 routes, ~$9–27; start with the
    3 contacts routes), with `futago env up` running; consider making `restore` probes delete first.

## Step 2: Port the remaining writes
- Goal: port the 9 `PUT`/`DELETE`/`restore` routes of contacts, organizations and users with `futago port`, reviewed
  per route against the PHP controller.
- Done when: held-out parity, real-id writes and row diff included, is at least 95 %; spend recorded per route.
  Paid: about `$1` per route measured, `$9–27` in all; approve per batch.
- Handoff: (2026-12-07, done, all 9 routes ported):
  - Done: the 3 contacts routes ported and committed (`8a1a518`, `f9f53d5`, `867cddf`), plus an unpaid fix
    `1bdffb4` (update kept nulling unsent fields; PHP keeps them). Spend `$2.197825` (`$0.86`, `$0.69`, `$0.65`).
  - Measured: held-out `32/41` (`78.0 %`), Ping CRM `30/39` (`76.9 %`), coverage `83/139` (`59.7 %`).
  - Run with `PATH=$HOME/.cargo/bin:$PATH`, `FUTAGO_TEST_DATABASE_URL` and `DATABASE_URL` both on `futago_test`.
    Review each port for partial bodies (unsent fields must stay), soft-delete `updated_at`, restore on live rows.
  - Organizations done (`d351f0c`, `5fdf262`, `792a82b`), no fix needed, `$1.865938`; Step 2 spend `$4.063763`.
    Held-out `36/41` (`87.8 %`), Ping CRM `34/39` (`87.2 %`).
  - Users: `PUT` (`7c31f2c`, `$1.444734`) and `DELETE` (`8ad474a`, `$0.624258`; the port run lost the API to a
    TLS proxy error after writing the code, so it was reviewed and verified by hand) done. Step 2 spend
    `$6.132755`. The demo-environment guard has no HTTP test: `refresh_database` refuses `APP_ENV=demo`.
  - Measured with `--allow-writes`: held-out `39/41` (`95.1 %`, Done when met), Ping CRM `37/39` (`94.9 %`),
    coverage `83/139` (`59.7 %`). Left: `PUT /users/{user}/restore` (`1/2`) and `GET /img/{path}` (Step 5).
  - `PUT /users/{user}/restore` (`56a978c`, `$0.586565`, 1 attempt, no fix needed; finds trashed users, live row
    writes nothing). **Step 2 spend `$6.719320`.**
  - Final, live held-out replay with `--allow-writes` (44 sent, 41 matched, 26 writes on fresh copies): held-out
    `40/41` (`97.6 %`), Ping CRM `38/39` (`97.4 %`), coverage `83/139` (`59.7 %`). Only `GET /img/{path}` left
    (Step 5). Checks: workspace build, clippy, fmt, tests pass; `apps/next` tests pass (36 in `tests/users.rs`).
    `futago env` left up on `:8001`/`:8002`.
  - First action next: Step 3; `README.md`/`FINDINGS.md` still show the Step 1 baseline, update them there or now.

## Step 3: Reusable framework parity layer
- Goal: move what every Laravel app needs and was written by hand in `apps/next` (Laravel redirect shape, Sanctum
  csrf-cookie, Inertia `url` normalisation, error views) into a reusable crate or the generator's template, and keep
  `Host` forwarding documented as a proxy/replay requirement.
- Done when: `apps/next` uses the shared layer with no behaviour change (held-out score unchanged) and the generator's
  template for a new app includes it.
- Handoff (2026-12-07, done):
  - Added workspace crate `futago-laravel` for Laravel redirect responses, the Sanctum CSRF-cookie route, Inertia URL
    normalisation/version/validation errors, and route registration. `apps/next` now delegates to the crate.
  - Added `futago scaffold <name>` and its `templates/laravel-rust-app` template, including the shared crate wiring and
    Laravel-compatible error views. Documented that proxy and replay must forward `Host`.
  - Verification: generated `apps/billing` compiled successfully and was removed; `apps/next` tests pass against
    `futago_test`; live `futago replay --allow-writes` had 44 requests, 2 unsafe skips, 41 matches, 3 mismatches,
    0 upstream failures and 26 writes. `futago score` unchanged at held-out `40/41` (`97.6 %`), Ping CRM `38/39`
    (`97.4 %`), coverage `83/139` (`59.7 %`). Workspace build, Clippy, fmt and 142 tests pass.
  - Next: Step 4, move login and logout off PHP only with an identity/session design that remains shared across apps.

## Step 4: Login and logout off PHP
- Goal: serve `POST /login` and `DELETE /logout` from Rust, with a session store both apps can read, or an auth port
  that keeps the signed identity consistent while the routes move.
- Done when: both routes are ported, held-out parity stays at least 95 %, and a shadow run shows a user logging in on
  Rust and browsing pages served by both apps.
- Handoff (2026-12-08, done):
  - Design (user's choice): Rust writes Ping CRM's own Laravel `file` session. `futago-laravel` gained `php`,
    `legacy_session` (cookies, CSRF, flash, migrate/invalidate, `legacy_cookies` and `legacy_csrf` middleware),
    `legacy_auth` and `legacy_rate_limiter`; `apps/next` serves both routes (`authenticated_session.rs`). The proxy
    serves a write declared `rust` from Rust alone (no mirror, no shadow); `futago.toml` sets both routes to `rust`
    and drops their `keep_legacy`.
  - Numbers: replay `--allow-writes` 44 requests, 43 matched, 1 mismatched (`GET /img`), 26 writes. Score held-out
    `42/43` (`97.7 %`), Ping CRM `40/41` (`97.6 %`), coverage `83/139` (`59.7 %`). Proxy run with users 1 and 2:
    login on Rust, `/` on Rust, `/contacts`, `/reports`, `/organizations` on PHP, logout on Rust. Details in
    `FINDINGS.md`.
  - Checks: workspace build, Clippy, fmt, 149 tests; `apps/next` Clippy and 115 tests on `futago_test`; kekkai passed.
  - Pending (not done): the scaffold template does not yet prepend `legacy_cookies` (templates were out of this
    step's scope); throttle keys differ by client IP between Docker PHP and host Rust; Rust-served pages do not refresh
    the PHP cookie expiry. See README "Current limits".
  - Local note: port 8080 is held by another container here; the runs used Rust on 8090 and a temporary proxy
    config, without changing `futago.toml`'s upstreams.
  - Next: Step 5, start with `futago assess` on Ping CRM and the Glide/Ignition package decision.

## Step 5: Non-portable packages
- Goal: `futago assess` lists packages with no laravel-rust equivalent (Glide, Ignition, Livewire, …) and the routes
  they reach, and asks for a decision per package (port, `keep_legacy`, exclude) before porting starts.
- Done when: the report flags Glide and Ignition on Ping CRM, and `GET /img/{path}` is decided (ported or kept on PHP)
  and scored accordingly.
- Handoff (2026-12-08, done):
  - `futago assess` (`crates/futago-cli/src/assess.rs`) lists non-portable packages (catalogue: Glide, Ignition,
    Livewire, Filament, Nova, plus uncatalogued `require` packages), the routes each reaches and the decision from
    `futago.toml` `[[packages]]` (`port`, `keep_legacy`, `exclude`); `futago port` (`port.rs`) refuses while a
    package is undecided or when the route is kept on PHP or excluded.
  - Decision (user): Glide `keep_legacy`; `GET /img/{path}` carries `keep_legacy = true`. Ignition recorded as
    `keep_legacy` too.
  - Numbers: assess 26/26 to migrate portable, 1 kept on PHP. Score on the Step 4 results: held-out `42/42`
    (`100 %`), Ping CRM `40/40`, coverage `83/139` (`59.7 %`), kept on PHP `1/2`. Details in `FINDINGS.md`.
  - Checks: build, Clippy, fmt, 153 tests; live proxy on `:8095` with the new config served `/img/1` from PHP.
  - Pending: `exclude` is not read by `futago score`; the Step 4 pending items still stand.
  - Next: Step 6, raise coverage from `59.7 %` to at least `80 %` on Ping CRM, starting from the unexercised
    behaviours listed by `futago score`.

## Step 6: Coverage
- Goal: raise probe-based coverage of known behaviours on Ping CRM from `48.9 %` to at least `80 %` (more branches,
  roles, validation cases, real-id writes), without exposing held-out to the generator.
- Done when: `futago score` reports coverage at least `80 %` with held-out parity at least `95 %`.
- Handoff (2026-12-08, done):
  - `futago corpus` adds behaviour probes (`add_behavior_probes` in `corpus.rs`): anonymous on `auth` routes,
    signed-in and wrong-credential on `guest` routes, missing ids, list filters, and store validation cases. Middleware,
    filters and rules are read from the PHP code. Splits are fixed by seeded user or id (`1` train, `2` held-out), and
    no existing record moved.
  - Gap found and fixed: Rust answered `401` to guests where Laravel redirects to `/login`. Added the `authenticate`
    route middleware in `apps/next` (redirect plus `url.intended` in the PHP session; `401` JSON when the request
    expects JSON).
  - Numbers: replay `--allow-writes` 84 requests, 82 matched, 2 mismatched (`/img`, kept on PHP), 43 writes. Score
    held-out `81/81` (`100 %`), Ping CRM `79/79`, coverage `122/139` (`87.8 %`). The 17 behaviours left uncovered,
    and why, are in `FINDINGS.md`.
  - Checks: build, Clippy, fmt, 155 workspace tests; `apps/next` 116 tests on `futago_test`.
  - Pending: move the guest redirect into `futago-laravel` and the scaffold template (widening scope to the crate was
    refused this session); isolate `apps/next` tests from `apps/legacy/storage`; the Step 4 and Step 5 pending items
    still stand.
  - Next: Step 7, pick the second Laravel app (Inertia or JSON, on Postgres) and run `futago assess` on it.

## Step 7: Second app end to end
- Goal: run assess → env up → corpus → port → score on a second Laravel Inertia or JSON app on Postgres, measuring
  active time and cost.
- Done when: `FINDINGS.md` records the second app's parity, coverage, time, cost and what was app-specific.
- Handoff (2026-12-08, session 1, partial):
  - App (user): RealWorld JSON API `f1amy/laravel-realworld-example-app` at `c14fb83` (Laravel 9, Postgres, own JWT),
    set up by `scripts/setup-realworld.sh` in `apps/realworld-legacy` (ignored), database `realworld`, PHP on `:8010`.
    Carbon raised to `2.73.0` for PHP 8.3; the seed is random (Faker).
  - `futago.realworld.toml`: upstreams `:8010`/`:8011`, decisions (user) L5-Swagger and Ignition `keep_legacy`, 27
    routes. `assess.rs` catalogue gained `darkaonline/l5-swagger` with its path prefixes, plus a test.
  - Numbers: `FUTAGO_CONFIG=futago.realworld.toml futago assess apps/realworld-legacy` gives 19/19 to migrate
    portable (`100 %`). 156 workspace tests pass. Active time about 70 min, port spend `$0`.
  - Blocker: `env`, `corpus`, `replay`, `port`, `score`, `routes sync` and `plan` hard-code `apps/legacy`, `apps/next`
    and `pingcrm` (about 78 places in `crates/futago-cli`).
  - Next session: add an `[app]` section to the config (legacy path, next path, database, PHP container or compose
    service) and read it in those commands, keeping Ping CRM's defaults; then `futago scaffold realworld-next` and
    `futago env up` with `FUTAGO_CONFIG=futago.realworld.toml`. Ask the user to run `kekkai scope clear` first.
- Handoff (2026-12-08, session 2, partial):
  - New `crates/futago-cli/src/app.rs`: `[app]` section (`legacy`, `next`, `database`, `ready_path`, `check_tables`,
    `identity`, `php_command`, `corpus`), Ping CRM defaults when absent, names validated before reaching SQL.
    `env`, `corpus`, `replay`, `port`, `score`, `routes sync`, `plan` and `assess` (port check, `Cargo.lock`) read it.
    The comparison database stays `.futago/comparisons.sqlite` (the proxy hard-codes it, outside this step's scope).
  - `futago.realworld.toml` has its `[app]`; `apps/realworld-next` scaffolded and built (own `.env`, ignored);
    `.gitignore` gained `/apps/*/target/`.
  - Run on RealWorld: `env up` (template + copies in 1.61 s, PHP ready 0.64 s, Rust 65 s), `env check` OK on 7 tables,
    PHP `GET /api/tags` 200 and Rust 404 (nothing ported), `corpus` 82 requests (44 train, 38 held-out) in
    `.futago/realworld/corpus`. Ping CRM unchanged: `plan`, `assess apps/legacy` (26/26), its corpus untouched.
    159 workspace tests pass. Active time about 45 min, port spend `$0`. Environment left down.
  - Still Ping CRM-specific for the port: `scripts/check-next-conventions.py` reads `apps/next/src`; `route_scope`
    and the agent prompt assume `src/routes/web.rs` and Inertia pages (RealWorld is JSON under `/api`);
    `scripts/traffic.sh` feeds only Ping CRM's corpus.
  - Next session: `env up` and `replay` the held-out split on RealWorld for the baseline, make the convention checker
    and `route_scope` follow `[app]` (API routes, no Inertia page), then estimate a first `futago port` run and ask
    the user before spending. Ask the user to run `kekkai scope clear` first.
- Handoff (2026-12-08, session 3, partial):
  - `[app]` gained `inertia` (default `true`), `routes_file` (default `src/routes/web.rs`, must stay under
    `src/routes`) and `handler_actions` (extra handler names, lower snake_case). `route_scope` uses `routes_file` and
    adds no page when `inertia = false`; the agent prompt asks a JSON API port to match status, JSON body and auth
    behaviour; `verify_candidate` runs `check-next-conventions.py --source <next>/src --allow-action …` (the
    checker's new flags; default source `apps/next/src`, refuses a directory outside the repository).
  - `futago.realworld.toml`: `inertia = false`, `routes_file = "src/routes/api.rs"`, the PHP action names. The
    realworld-next app now registers an empty `src/routes/api.rs` in the `api` group (`/api` prefix, stateless).
  - Checks: 160 workspace tests pass, clippy and fmt clean, checker self-tests 10/10 and passes on both apps,
    realworld-next clippy and build clean. Real run: `env up`, PHP `/api/tags` 200, Rust 404 with the api group
    wired, `/api/nothing` 404 on both. Port spend `$0`, active time about 35 min. Environment left down.
  - Pre-existing: the scaffold template's files have no final newline, so `cargo fmt --check` fails in
    `apps/realworld-next` (not changed here).
  - Blocker, baseline not taken: `futago replay` refuses because 32/38 held-out requests carry `user_id` and RealWorld
    authenticates with its own HS256 JWT (`App\Jwt\Generator`, HMAC hex over `APP_KEY`, header
    `Authorization: Token <jwt>`), not the futago identity header. The corpus is also Ping CRM-shaped for this app:
    `accept: text/html`, form bodies, and numeric ids (`2`, `99999999`) for `{slug}`/`{username}`.
  - Decision (user, 2026-12-08): replay authenticates a JSON API with `[app] auth = "bearer"` with a
    `token_command` run through `php_command` (tinker, e.g. `Generator::token(User::find({user_id}))`) and a header
    template `Authorization: Token {token}`; the same PHP-issued token goes to both apps, so the Rust port must
    validate PHP's tokens. Then JSON accept/bodies and seeded slugs/usernames in the corpus.
  - Port estimate: Plan 1 spent `$12.76` over about 16 routes (about `$0.80` each, cap 3 attempts); a first
    RealWorld route (`GET /api/tags`, no auth) is about `$0.50`–`$1.50`, all 19 about `$15`. Not run.
  - Next session: implement that token mode in replay and the JSON corpus fixes, take the
    held-out baseline, then ask before a first `futago port "GET /api/tags"`. Ask the user to run
    `kekkai scope clear` first.
- Handoff (2026-12-08, session 4, partial):
  - `[app]` gained `auth` (`identity` default, `bearer`), `token_command`, `token_header` and `route_keys`
    (`name = "table.column"`, names validated). Replay builds an authenticator: identity signer as before, or one
    tinker run (`artisan tinker --execute`, shared `AppConfig::artisan` helper, also used by `routes sync`) that
    prints `futago-token <id> <token>` per user; the same header goes to both apps.
  - Corpus with `inertia = false`: `accept: application/json`, form bodies turned into JSON under the
    FormRequest's `validationData()` root key (followed through `extends`), seeded ids 1/2 replaced by the
    `route_keys` column read from the source database (`environment::seeded_column`).
  - `futago.realworld.toml`: bearer via `App\Jwt\Generator::token(User::findOrFail({user_id}))`, header
    `Authorization: Token {token}`, `slug = "articles.slug"`, `username = "users.username"`; `php_command` gained
    `-e HOME=/tmp` because psysh cannot write `/.config/psysh` in `futago-realworld-legacy`.
  - Numbers: RealWorld corpus 82 requests (43 train, 39 held-out). Held-out baseline with `--allow-writes`: 37 sent,
    2 skipped (Ignition), 2 matched (`HEAD /docs/*` 404 on both), 35 mismatched, 21 writes on fresh copies. The
    tokens work: `HEAD /api/user` 200, unauthenticated comment 401, deleting another user's article 403. Ping CRM
    unchanged: regenerated corpus byte-identical, held-out replay 84 sent, 82 matched, 2 mismatched (`/img`), 43
    writes, as in Step 6. 164 workspace tests pass, clippy and fmt clean. Port spend `$0`, active time about 40 min.
    Environment left down.
  - Gaps noted: RealWorld validates in FormRequests, so real-id writes carry no valid body (only the inline
    `validate([...])` path builds one); the JWT `iat` equals `exp` (Carbon `addSeconds` mutates `$now`), PHP's
    own behaviour that the port must copy; `token_command` runs in the setup container, not `futago-env-legacy`
    (same `APP_KEY`, so the tokens are accepted).
  - Next session: ask the user for a yes on a first `FUTAGO_CONFIG=futago.realworld.toml futago port "GET /api/tags"`
    (estimate `$0.50`–`$1.50`, cap 3 attempts), then replay held-out and record the time and cost. Ask the user to
    run `kekkai scope clear` first.
- Handoff (2026-12-08, session 5, partial):
  - Port runs (user yes each time): run 1 blocked, `$0.23`: the agent got the repository's `.mcp.json` (phpgraph on
    `apps/legacy`, bento on `apps/next`) and its `ls`/`grep` Bash calls were denied. Run 2 blocked, `$0.32`: the scope
    held `src/http/handlers/tags.rs` and `src/models/tag.rs` but not the `mod.rs`/`lib.rs` that declare them (fresh
    scaffold), and the prompt named a missing `AGENTS.md`. Run 3 ready in 2 attempts, `$1.21` (attempt 1 failed the
    checker: inline response body). Total `$1.77`. The port also needs `FUTAGO_TEST_DATABASE_URL` (and
    `DATABASE_URL`): new database `realworld_test` copied from `realworld_template` (realworld-next has no migrations
    and no `refresh_database`, so tests read the PHP schema and seed).
  - `crates/futago-cli/src/port.rs`: writes `.futago/ports/mcp.json` from `.mcp.json` with the `[app]` legacy and
    next paths; scope label names the apps; `module_declarations` adds each new file's `mod.rs` up to the first
    existing folder or `src/lib.rs`; the prompt names the allowed Bash commands, the handler/model layout, reads
    `AGENTS.md` only when present and says the test database holds the PHP schema. Two scope tests updated, one added.
  - Generated (uncommitted, for review): `apps/realworld-next` `Tag` model, `http/handlers/tags.rs` (`TagsResponse`
    DTO, `{"tags": [...]}` in table order), `routes/api.rs`, `tests/tags.rs`, the `mod.rs`/`lib.rs` declarations.
  - Real run: `env up`, `/api/tags` byte-identical on PHP and Rust. Held-out replay with `--allow-writes`: 37 sent,
    2 skipped (Ignition), 3 matched (`/api/tags`, two `/docs`), 34 mismatched, 21 writes. `futago score`: held-out
    parity `1/32` (`3.1 %`), behaviour coverage `19/19` (`100 %`, but the probes are Ping CRM's kinds, thin for a
    JSON API), kept on PHP `2/5`. 165 workspace tests pass, clippy and fmt clean; realworld-next clippy clean, its
    fmt still fails only on the scaffold's `src/app.rs` (pre-existing). Active time about 25 min. Environment up.
  - Still app-specific: `futago score` prints "Ping CRM PHP/Rust parity" for any app.
  - Next session: the user reviews and commits the `GET /api/tags` port (port refuses a dirty tree), then ask for a
    yes on the next routes (no-auth reads first: `GET /api/articles`, `GET /api/articles/{slug}`,
    `GET /api/profiles/{username}`; about `$1.20` each from this run), export `FUTAGO_TEST_DATABASE_URL` to
    `realworld_test`. Ask the user to run `kekkai scope clear` first.
- Handoff (2026-12-08, session 6, partial):
  - Port run 1 of `GET /api/articles` blocked, `$1.02`, no files: the route reads PHP's optional JWT (no `auth:api`,
    but the default guard is `api`), `favorited`/`author.following` appear only with a valid token, and the app had no
    guard, `User` model or HMAC. Decision (user): write the guard by hand in the app, with app dependencies.
  - Hand-written (commit `6af5889`, app-specific work for `FINDINGS.md`): `apps/realworld-next/src/http/guards.rs`,
    `JwtGuard` (`RequestGuard`) copying `App\Auth\JwtGuard` + `App\Jwt\*`: `Authorization: Token`, then trimmed
    `?token=` (PHP `empty()`), strict PHP base64, header merged over `{"alg","typ"}`, PHP `json_encode` re-encoding,
    hex HMAC-SHA256 keyed by the `APP_KEY` string (constant-time), `exp` via PHP `(int)` at microsecond `now`,
    subject must exist. Not copied: the `token` body field (a request guard can't read the body), non-numeric
    subjects (PHP fails in SQL; needs `APP_KEY` to forge). `src/models/user.rs` (`Authenticatable`), deps `hmac`,
    `sha2`, `hex`, `form_urlencoded`, `serde_json` `preserve_order`; 7 unit tests, `tests/guards.rs` (3, via a
    test-only route behind `Authenticate::via::<JwtGuard>()`). About 45 min.
  - Port run 2 of `GET /api/articles` ready in 2 attempts, `$3.08` (attempt 1 `$2.52` failed verification, attempt 2
    `$0.57`). Uncommitted for review: `handlers/article.rs` (558 lines), `models/article.rs`, `tests/article.rs`
    (7 tests), `routes/api.rs`, two `mod.rs`. Session spend `$4.10` of the `$4.60` the user allowed, so
    `GET /api/articles/{slug}` and `GET /api/profiles/{username}` were not run.
  - Checks: realworld-next 24 tests pass on `realworld_test`, clippy clean, fmt fails only on the scaffold's
    `src/app.rs` (pre-existing). Workspace crates untouched.
  - Not done: `env up` + held-out replay + `score` (the auto-mode classifier refused `env up`, which recreates the
    RealWorld copies; needs the user's permission). The replay is also the first check that the guard accepts a
    PHP-issued token in the real app.
  - Next session: user reviews and commits the articles port; with permission, `FUTAGO_CONFIG=futago.realworld.toml`
    `futago env up`, `replay --split held-out --allow-writes`, `score`; then ask for a yes on the two remaining reads
    (estimate now `$1`–`$3` each from this run). Ask the user to run `kekkai scope clear` first.
- Handoff (2026-12-08, session 7, partial):
  - `env up` with the user's permission; Rust starts only with `~/.cargo/bin` on `PATH` (`env up` runs `cargo run`).
    Held-out replay with `--allow-writes`: 37 sent, 2 skipped (Ignition), 4 matched (`/api/tags`, `HEAD /api/articles`
    with user 1's token, two `/docs`), 33 mismatched, 21 writes. `futago score`: held-out parity `2/32` (`6.2 %`),
    coverage `19/19`, kept on PHP `2/5`.
  - Guard checked in the real app: with a PHP-issued token for user 1, `GET /api/articles?limit=50` returns the same
    JSON on both apps (30 articles, 4 `favorited`, 9 `author.following`); with a broken token both return the guest
    view. Raw bytes differ: PHP `json_encode` writes `\/`, Rust `/` (replay compares parsed JSON, so not counted).
  - Port `GET /api/articles/{slug}` (user yes): ready in 1 attempt, `$0.56`; committed `64c7c20` (user ok). Real
    run: existing and missing slug, anonymous and with token, same status and JSON on both apps. Held-out replay and
    `score` not rerun after it.
  - Port `GET /api/profiles/{username}`: blocked at attempt 1, `$0`, no files: Claude's 5-hour usage limit was hit.
  - Checks: only `PLAN.md` changed in futago itself; workspace build/clippy/fmt/test not rerun (no crate touched).
    Port test env: `FUTAGO_TEST_DATABASE_URL` and `DATABASE_URL` =
    `postgres://pingcrm:pingcrm@127.0.0.1:5432/realworld_test`. Active time about 30 min, port spend `$0.56`.
    Environment left up.
  - Next session: rerun `FUTAGO_CONFIG=futago.realworld.toml futago port "GET /api/profiles/{username}"` (user said
    yes, `$1`–`$3` left of the `$6` allowed), then `env up`, held-out replay with `--allow-writes`, `score`. Ask the
    user to run `kekkai scope clear` first.
- Handoff (2026-12-08, session 8, partial):
  - The profile port's first Claude attempt was blocked by the five-hour usage limit (`$0`, no files). Implemented
    `GET /api/profiles/{username}` directly in `apps/realworld-next`: PHP-compatible profile fields, optional
    `following` for valid JWT viewers, and a JSON `404` for missing usernames. Three integration tests cover guest,
    followed/unfollowed, and missing-profile behavior.
  - Fresh `env up` followed by held-out replay: 37 requests, 2 unsafe Ignition routes skipped, 8 matches, 29
    mismatches, no upstream failures, and 21 writes checked on fresh copies. Profile parity is `2/2`; `futago score`
    is `6/32` (`18.8 %`) with `19/19` behavior coverage. The environment remains up.
  - `realworld-next` tests (30), Clippy, and touched-file rustfmt pass. Workspace build, Clippy, fmt, and 165 tests
    pass; `kekkai check` and the Laravel conventions check pass. A stale `port.rs` scope-test expectation was fixed:
    the existing `src/http/mod.rs` already declares `handlers`, so it is not part of the changed scope.
  - Active time about 19 min; no LLM port spend. Step 7 remains partial. Commit the current changes before another
    `futago port` run (the generator requires a clean working tree).
- Handoff (2026-12-09, session 9, done):
  - Decision (user): close the step at 4/19 routes ported, no further spend. `FINDINGS.md` "Plan 2, Step 7 —
    Second app end to end (result)" records parity `6/32` (`18.8 %`, rerun unchanged), coverage `19/19`, about
    5 h 10 min active time, port spend `$6.43`, the app-specific work and the 15 unported routes. The mislabelled
    session-8 heading in `FINDINGS.md` ("session 2") was corrected.
  - Only `FINDINGS.md` and `PLAN.md` changed. The RealWorld environment is still up.
  - Next session: Plan 2 has no step left; start from `FINDINGS.md`'s open items (score label, FormRequest bodies,
    scaffold newline, remaining RealWorld routes) to write the next plan.
