# Plan: laravel-futago as a Laravel PHP → Laravel Rust migration pipeline

Target: given a Laravel PHP app (code path, `.env`, DB dump or seeders, one account per role, optional traffic
recordings), laravel-futago generates the Laravel Rust app route by route and proves behaviour parity, reporting
**parity on coverage** (e.g. "95% parity on 80% of known behaviours").

Roles: phpgraph reads the PHP app; bento gives the generator laravel-rust best practices; the generator (LLM agent)
writes the Rust code; kekkai keeps each change in scope and enforces target conventions; futago-proxy/diff is the
behaviour oracle; `futago plan` orders the work.

First scope: Inertia or JSON API apps on Postgres, no Livewire/Filament/Nova. Proving ground: Ping CRM
(`apps/legacy` → `apps/next`).

## How to run this plan

- One step per session: take the first step whose "Done when" fails, do only that step, write its Handoff, stop.
- Start each session from this file, `README.md` and `FINDINGS.md` only.
- Before editing, ask the user to run `kekkai scope clear`, then declare the step's scope with kekkai.
- Every step ends with `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --all --check`, `cargo test --workspace` (plus `cargo test` in `apps/next` when it is touched) and a run
  in the real apps, not only unit tests.
- Stop the session when Claude usage reaches 80% of the credit, at a clean point, after writing the Handoff.

## Step 1: Shared identity without `X-Futago-User`
- Goal: the proxy reads the Laravel session cookie (decrypted with `APP_KEY`, session from Ping CRM's driver), resolves
  the user and sends both apps a signed identity header (HMAC, shared secret); PHP and Rust verify the signature. The
  local `X-Futago-User` shim is no longer needed for shadow traffic.
- Done when: a real login on PHP through the proxy, then `GET /` in shadow, records a match for two different users;
  a forged or unsigned header gets 401 from both apps; tests cover cookie decryption and signature checks.
- Handoff (2026-12-05, done, not committed):
  - Done: `crates/futago-proxy/src/identity.rs` (cookie MAC + AES-256-CBC decrypt, `file` session read, HMAC-SHA256
    header `X-Futago-Identity: v1.<user>.<unix>.<hex>`, client copies stripped), `[identity]` in `futago.toml`,
    `ProxyService::with_identity`; Rust `apps/next/src/http/identity.rs` + `FutagoIdentity` section; PHP middleware in
    `patches/pingcrm-futago-identity.patch` (replaces `pingcrm-local-auth.patch`); `scripts/traffic.sh` logs in for real.
  - Also fixed: the proxy followed redirects, so `POST /login` lost its 302 and `Set-Cookie`; redirects now pass through.
  - Measured: 2 real logins through the proxy, 15/15 `GET /` shadow matches over 5 rounds, user 2 seen as
    `auth.user.id = 2`; signed header 200, forged/unsigned 401 on both apps. Details in `FINDINGS.md`.
  - Decisions: the secret lives in `apps/legacy/.env` (`artisan serve` drops other env vars), proxy and Rust read
    `FUTAGO_IDENTITY_SECRET` from env; max age 60 s, skew 5 s; `[identity]` read at startup only.
  - Open: guest `GET /` is 302→/login on PHP but 401 on Rust; only the `file` driver, PHP serialization and integer
    ids are supported. `apps/next` tests need `DATABASE_URL` set to the pingcrm database (its `.env` points to a
    `laravel` database that does not exist). Ports 8080/8082 were taken by other local containers; the run used 8092.
  - Next: Step 2 (proxy hardening), starting from `proxy_request`/`run_shadow_worker` in `crates/futago-proxy/src/proxy.rs`.

## Step 2: Proxy hardening
- Goal: bounded concurrent shadow workers (semaphore), atomic streak update in `record_comparison`, streaming for
  `legacy`/`rust` modes, body size cap for buffered shadow requests, legacy and Rust requests sent together to cut
  data skew.
- Done when: tests prove N comparisons run in parallel with a correct streak, an oversize body is not shadowed and is
  counted, pass-through responses stream; an `oha` run of 30 s at 50 rps on `GET /` drops nothing and is reported in
  `FINDINGS.md`.
- Handoff (2026-12-05, done, not committed):
  - Done in `crates/futago-proxy`: `proxy.rs` sends PHP and Rust together (`shadow_request`, `send_next`,
    `finish_comparison`), a semaphore of `shadow.channel_capacity` slots replaces the mpsc worker (read at startup),
    `legacy`/`rust` stream both ways (`forward`), `buffer_up_to` caps shadow bodies at the new `shadow.max_body_bytes`
    (default 1 MiB) and counts `futago_shadow_oversize_total` (memory only); `store.rs` computes streak and `ready` in
    one upsert. Fixed: Rust got PHP's response body as its request body. Deps: reqwest `stream`, `futures-util`.
  - Tests: 5 new (parallel streak, sent together, oversize request/response, streaming, store streak reset); the
    saturation test now expects a drop as soon as the single slot is busy.
  - Measured: `oha -z 30s -q 50` on `GET /` (release proxy, Rust on 8092): 1500/1500 `200`, 1500 comparisons,
    `dropped=0`, 6 mismatches where Rust answered `401` (identity header missing). Details in `FINDINGS.md`.
  - Open: those 401s look like the proxy reading the `file` session while PHP rewrites it (no lock, `Ok(None)` not
    logged); not reproduced in a 10 s rerun. Fix belongs with identity: `flock` shared read + log the empty case.
    Oversize counts are not persisted; slot count needs a restart to change.
  - Run notes: `cargo` is in `~/.cargo/bin` (`source ~/.cargo/env`); oha too. Ping CRM runs in Docker on 8000; 8080 is
    another project's container, so the run used a scratch copy of `futago.toml` pointing `next` to 8092.
  - Next: Step 3, starting from `php artisan route:list --json` in the legacy container and `RoutePattern` in
    `crates/futago-proxy/src/routing.rs`.

## Step 3: Route table and Inertia version from the source
- Goal: `futago routes sync` builds the `[[routes]]` table from `php artisan route:list --json` (all `legacy` by
  default, existing modes kept); Rust computes the Inertia version from the same Vite manifest as PHP, replacing
  `FUTAGO_INERTIA_VERSION`.
- Done when: `futago.toml` lists every Ping CRM route with patterns matching Laravel's (optional params, bindings);
  after `npm run build` in `apps/legacy`, `GET /` in shadow still matches without any env change.
- Handoff (2026-12-05, done, not committed):
  - Done: `futago routes sync` (`crates/futago-cli/src/routes.rs`) runs `php artisan route:list --json` (host PHP, else
    `docker compose exec -T legacy`) and rebuilds `[[routes]]`, adding new routes as `legacy`, dropping stale ones, and
    keeping the mode of equivalent patterns; `RoutePattern` now accepts `GET|HEAD` method lists, `{param?}` optional
    parameters and reports path/method overlap; `futago.toml` lists all 32 Ping CRM routes. Rust
    `HandleInertiaRequests::version` computes the same MD5 as Laravel from the PHP Vite manifest (`ASSET_URL`, then
    `mix-manifest.json`, then `build/manifest.json`; `FUTAGO_LEGACY_PUBLIC` overrides the public directory), replacing
    `FUTAGO_INERTIA_VERSION`.
  - Measured: generated patterns equal `route:list` (32/32, no duplicate); after `npm run build` in `apps/legacy`,
    Rust on 8092 with no Inertia/asset env vars and proxy on 8081, `scripts/traffic.sh` recorded 4/4 matching
    `GET|HEAD /` comparisons (HTML, two Inertia navigations, HEAD), no `409`. Details in `FINDINGS.md`.
  - Decisions: one proxy entry per Laravel route with its `GET|HEAD` method list; mode preservation uses same path plus
    at least one common method; existing comparison history stays under its old pattern key.
  - Open: `route:list --json` exposes no `where` constraints, so `/img/{path}` only matches one segment and deeper image
    paths stay PHP-only; domain-bound routes are rejected; framework routes (`_ignition/*`, `sanctum/csrf-cookie`, `up`)
    are in the table as `legacy`; `report` still shows pre-sync stats under `GET /`.
  - Next: Step 4, starting from `docker-compose.yml`, the Postgres service and `scripts/setup-legacy.sh`.

## Step 4: Disposable databases
- Goal: `futago env up` starts PHP and Rust against their own copy of the seeded database (Postgres template
  database), and can reset them between replays.
- Done when: one command creates two identical DB copies from the template in under 10 s, both apps start on them,
  and a write on one copy is not visible on the other or on the template.
- Handoff (2026-12-05, done):
  - Done: `futago env up|reset|down|check` (`crates/futago-cli/src/environment.rs`). `up` builds a
    `pingcrm_template` Postgres template once from the seeded `pingcrm` (`pg_dump --no-owner --no-privileges | psql`),
    drops and recreates `pingcrm_legacy`/`pingcrm_next` with `CREATE DATABASE ... TEMPLATE`, starts PHP in a second
    container from the `futago-legacy` image with `APP_ENV=futago-legacy` (loads the generated
    `apps/legacy/.env.futago-legacy`, so `.env` is not edited), starts Laravel Rust from `apps/next` with
    `DATABASE_URL` on `pingcrm_next`, and writes `.futago/env/futago.toml` for the proxy. `reset` recreates the
    copies and restarts both apps; `down` stops them; `check` compares seeded row counts and proves a probe write
    stays in one copy.
  - Measured: two copies from the template in 0.57–0.76 s over 6 runs, template creation ~0.4 s; PHP ready ~0.4 s,
    Rust ready ~0.4 s once built (first cold `cargo run` ~30 s). `env check`: users 6/6, contacts 100/100,
    organizations 100/100, accounts 1/1; probe table present only in `pingcrm_legacy`. PHP `/login` 200, Rust
    `GET /` 200 with a signed header and 401 forged; PHP config DB `pingcrm_legacy`, Rust
    `DATABASE_URL=.../pingcrm_next`. Details in `FINDINGS.md`.
  - Decisions: template built from a consistent `pg_dump` so the normal `pingcrm` connections are untouched;
    `FUTAGO_ENV_REFRESH_TEMPLATE=1` rebuilds it. Ports 8001/8002 (8000 is the normal PHP, 8080/8082 belong to other
    projects) overridable with `FUTAGO_ENV_LEGACY_PORT`/`FUTAGO_ENV_NEXT_PORT`; image and network with
    `FUTAGO_ENV_LEGACY_IMAGE`/`FUTAGO_ENV_NETWORK`. `reset` restarts both apps because `DROP DATABASE ... FORCE`
    leaves the Rust pool with terminated connections (one transient 500 was observed before the restart).
  - Open: `check` compares row counts, not a full data hash; DB names are fixed; the template is not refreshed when
    the seed changes; apps are detached, not supervised (state in `.futago/env/state.json`, log in
    `.futago/env/next.log`); startup after a cold Rust build is ~30 s.
  - Next: Step 5 (first write route, `POST /contacts`), starting from `ContactsController@store` and
    `StoreContactRequest` in phpgraph, the `contacts` table, and the Rust router; replay on fresh copies via
    `futago env reset` and compare response + row diff.

## Step 5: First write route, `POST /contacts`
- Goal: prove write parity. Port `POST /contacts` (validation errors, redirect, flash, insert); replay the same
  request against both apps on fresh DB copies; compare the response and the rows changed (DB row diff), with CSRF
  handled for both apps.
- Done when: valid and invalid requests from two users match on response and row diff; a deliberate bug in the Rust
  insert is reported as a row mismatch. Decision written in `FINDINGS.md`: does write parity work, and at what cost.
- Handoff (2026-12-05, done):
  - Done: Rust `POST /contacts` validates Ping CRM's fields and account-scoped organization, creates the `Contact` for
    the signed user's account and redirects with the success flash. `HandleInertiaRequests` now shares default-form
    validation errors as Inertia's flat field/message map. Added a real-app replay and route/validation tests.
  - Measured: `env reset` copied the databases in `0.54 s`; PHP/Rust became ready in `0.41/0.42 s`. From fresh copies,
    both started at 100 contacts. For users 1 and 2, cross-site requests without CSRF returned `419`; invalid forms
    returned matching `302` redirects/errors with no row changes; valid forms returned matching `302` redirects/flash
    and inserted identical rows (`100→101→102` in each database). The deliberate wrong `first_name` insert was reported
    as a row mismatch for both users; the correct mapping was restored and replayed successfully.
  - Decision: write parity works for `POST /contacts`; implementation cost is the handler, account-scoped validation,
    Inertia error sharing and a Ping CRM-specific replay harness. Runtime latency and engineering time were not measured.
  - Files touched: `apps/next/src/http/handlers/contacts.rs`, `apps/next/src/http/handlers/mod.rs`,
    `apps/next/src/http/middleware/handle_inertia_requests.rs`, `apps/next/src/models/mod.rs`,
    `apps/next/src/routes/web.rs`, `apps/next/tests/contacts.rs`, `scripts/contact-parity.sh`, `README.md`,
    `FINDINGS.md`, `PLAN.md`. Existing `apps/next/src/models/contact.rs` and `organization.rs` were reused, not edited.
  - Open: the seeded users share account 1, so a true cross-account organization rejection is not live-tested; generated
    timestamps are excluded from row comparison. The script adds two contacts per copy; run `futago env reset` before
    another replay. The supported `kekkai check` passes all Step 5 paths but exits 1 for the previously accepted,
    untracked `apps/next/src/http/middleware/require_identity.rs`, which is outside this step's scope and was left untouched.
  - Next: Step 6, start at readiness recomputation in `crates/futago-proxy/src/store.rs` and mode selection/fallback
    in `crates/futago-proxy/src/proxy.rs`; first prove 200 identical requests do not make a route ready.

## Step 6: Readiness by coverage, and rollback
- Goal: `ready` requires the streak plus variety (distinct users, HTML and Inertia, distinct query shapes, minimum
  time window) and is recomputed when thresholds change; in `rust` mode, PHP is shadowed in reverse and the route
  falls back to `legacy` when the Rust error rate crosses a threshold.
- Done when: 200 identical requests no longer make a route ready; a Rust 5xx burst switches the route back to `legacy`
  automatically and `futago report` shows why.
- Handoff (2026-12-05, done):
  - Done: `ready` is derived from the latest consecutive matching comparisons using active config: match streak,
    signed distinct users, HTML GET, Inertia GET, distinct query-key shapes, and elapsed window. Request coverage is
    stored in SQLite; existing databases migrate in place. Threshold changes recompute readiness at report/query time.
    Rust mode now sends the Rust response while shadowing PHP in reverse through the bounded semaphore. Rust 5xx and
    transport/timeout failures enter a rolling health window; threshold crossing persists a reason and serves PHP for
    that request and subsequent requests. `report` shows `legacy*` plus the reason; `set-mode` clears stale rollback.
  - Measured: defaults are 200 matches, 2 signed users, both HTML and Inertia, 2 query shapes, at least 60 seconds;
    rollback defaults are 5 of the latest 20 Rust requests failing at a 50% rate. 200 identical matching requests
    remain unready. A fake-upstream run with window 4/minimum 2/threshold 50% fell back on the second Rust 500 and
    served PHP on that request and the next; the report reason was asserted. Real apps: Ping CRM `:8000`, Postgres
    `:5432`, Rust `:8092`, proxy `:8081`; 34 paced passes produced 204/204 matches, streak 204, `ready=yes`,
    `dropped=0`, PHP p50/p95 `18.2/23.2 ms`, Rust `4.5/6.4 ms`. This local sequential run is not a benchmark.
  - Real Rust-mode probe: readiness allowed `set-mode 'GET|HEAD /' rust` without `--force`; first Inertia request
    returned 200, second returned Rust 401 during the reverse PHP mirror. Final isolated report: 206 comparisons,
    205 matches (99.5%), streak 0, not ready; config returned to `shadow`. This reproduces the open session-file
    read/write race from Step 1. 401 is intentionally not a 5xx/transport rollback sample, so it does not trigger
    automatic fallback.
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check`, and `cargo test --workspace` pass (66 tests); targeted proxy/CLI suites also pass.
    No `apps/next` files changed. `kekkai check --root /home/tnchben/workspace/alpine-ronin/futago` passed:
    all 10 changed files are in scope; the approved traffic-script widening is documented.
  - Decisions: readiness uses active thresholds and only metadata from the current no-mismatch streak; values of query
    parameters are ignored, keys are sorted/deduplicated. HTML and Inertia are counted only on GET; HEAD and JSON do
    not meet either representation requirement. Only status >=500 and transport/timeout errors count toward rollback.
  - Files touched: `crates/futago-proxy/src/config.rs`, `crates/futago-proxy/src/proxy.rs`,
    `crates/futago-proxy/src/store.rs`, `crates/futago-proxy/tests/shadow.rs`,
    `crates/futago-cli/src/commands.rs`, `futago.toml`, `scripts/traffic.sh`, `README.md`, `FINDINGS.md`,
    `PLAN.md`.
  - Open: the proxy reads PHP's session file without a lock; a live Rust-mode sequence reproduced a 401 when PHP
    rewrote the session. A shared `flock` read plus logging the empty-session case remains the likely follow-up from
    Step 1. 4xx responses, including this 401, do not trigger the configured 5xx rollback.
  - Next: Step 7, begin by specifying the corpus record/split format and collect the first safe `GET|HEAD /` examples
    from the existing HTTP traffic harness; keep held-out examples out of any generator input.

## Step 7: Traffic corpus with held-out part
- Goal: `futago corpus` collects requests from HAR files, the PHP app's feature tests replayed over HTTP and inputs
  generated from FormRequest rules; it splits a held-out part the generator never sees.
- Done when: a Ping CRM corpus exists covering every route, with a stored split; `futago replay` runs it against both
  apps and fills the comparison store.
- Handoff (2026-12-06, done):
  - Done: added `futago corpus` and `futago replay`. The corpus merges the 27 phpgraph route nodes with all 32 route
    patterns in the active proxy configuration, extracts literal HTTP calls from PHP Feature tests and
    `scripts/traffic.sh`, and generates invalid examples from linked FormRequest `required` rules. Optional HAR input
    is supported. `manifest.json`, `train.jsonl` and `held-out.jsonl` are stored under `.futago/corpus/`; every route
    has at least one record in each split. Replay defaults to held-out and stores diff results in
    `.futago/comparisons.sqlite`.
  - Measured: 32 routes and 71 deduplicated requests (37 train, 34 held-out). Provenance included 8 PHP Feature-test
    calls, 3 traffic-harness calls and 2 FormRequest cases; provenance counts overlap after deduplication. On Ping CRM
    Docker `:8000`, Postgres `:5432` and Rust `:8093` (`:8080` was occupied), replay sent 32 held-out records to both
    apps, skipped 2 Ignition mutation routes, recorded 3 matches and 29 mismatches, and saw zero upstream failures.
  - Decisions: split assignment is deterministic and route-local so the future generator can use only `train.jsonl`.
    Replay selects held-out by default. HAR and PHP-test writes are skipped unless `--allow-writes` is explicit and
    databases are isolated; `POST /_ignition/execute-solution` and `POST /_ignition/update-config` are always blocked.
    Sensitive headers/fields are omitted, multipart bodies are not retained, and HAR bodies are limited to 64 KiB.
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check` and `cargo test --workspace` pass (94 tests). Live `futago replay --split held-out`
    persisted 32 comparisons; the 29 response mismatches are reported, not treated as transport failures. No `apps/next`
    files changed, so its independent tests were not applicable. The available CLI command `kekkai check` passes for
    all 10 changed tracked files; generated local artifacts are also in the declared scope. The scope was declared
    after the first edits rather than before them, a workflow deviation.
  - Files touched: `crates/futago-cli/Cargo.toml`, `crates/futago-cli/src/commands.rs`,
    `crates/futago-cli/src/main.rs`, `crates/futago-cli/src/corpus.rs`, `crates/futago-proxy/src/lib.rs`,
    `crates/futago-proxy/src/store.rs`, `Cargo.lock`, `README.md`, `FINDINGS.md`, `PLAN.md`. Local generated artifacts:
    `.futago/corpus/{manifest.json,train.jsonl,held-out.jsonl}` and `.futago/comparisons.sqlite` (ignored by Git).
  - Open: the previous Step 6 session-file read/write race and possible Rust 401 remain untouched because replay calls
    the applications directly and the issue does not block corpus generation. No real HAR was available; dynamic PHP
    test paths are not extracted. Only `GET /` is currently ported, and the 29 mismatches need behavior-level
    classification in Step 8. Ignition mutation routes are covered in the stored corpus but intentionally not replayed.
  - Next: Step 8, use phpgraph to define the per-route behavior denominator (validation, policies, branches, 404/403),
    then implement `futago score` to report parity and coverage separately on held-out without exposing held-out to a
    generator.

## Step 8: Behaviour inventory and score
- Goal: from phpgraph, list known behaviours per route (validation rules, policies, branches, 404/403 paths) as the
  denominator; `futago score` reports parity and coverage separately, per route and overall, on the held-out corpus.
- Done when: `futago score` on Ping CRM prints parity %, coverage % and the uncovered behaviours of each route.
- Handoff (2026-12-06, done):
  - Done: added `futago score` with a Ping CRM behaviour catalog built from phpgraph route aliases, handlers and model
    binding methods, completed by source-verified middleware, validation, list filters, login/throttling, demo-user,
    image and 404 behavior. `futago replay` now writes held-out/train result JSONL correlated by stable record ID;
    scoring rejects incomplete, stale, wrong-route or wrong-split result sets and separates probe coverage from parity.
  - Measured: live replay against Ping CRM Docker `:8000`, Postgres `:5432` and Rust `:8093`: 34 held-out records,
    32 comparisons, 2 blocked Ignition mutations, 3 matches, 29 mismatches, no upstream failures. Full held-out parity
    is `3/32` (`9.4%`); phpgraph-backed Ping CRM parity is `2/29` (`6.9%`); behavior coverage is `68/139` (`48.9%`).
    Ping CRM mismatch path categories: HTTP status 18, body/props 17, headers 5 (categories overlap).
  - Decisions: score all held-out routes separately from phpgraph-backed Ping CRM routes; exclude skipped records from
    parity and non-phpgraph routes from the behavior denominator. Coverage is probe-based, not line/branch
    instrumentation. phpgraph exposed no policy class and `LoginRequest::authorize()` has no denial branch, so no
    explicit policy `403` behavior is inferred. Missing model binding is scored only when PHP returns `404`.
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check` and `cargo test --workspace` pass (97 tests). The live replay and `futago score` both
    completed. Ping CRM `/login` returned `200`, Postgres accepted connections and Rust `:8093` returned `401` without
    an identity header. No `apps/next` files changed, so its independent tests were not applicable. `kekkai check`
    passed for all seven changed files; the user-approved widening covered `corpus.rs` and result JSONL files.
  - Files touched: `crates/futago-cli/src/commands.rs`, `crates/futago-cli/src/corpus.rs`,
    `crates/futago-cli/src/main.rs`, `crates/futago-cli/src/score.rs`, `README.md`, `FINDINGS.md`, `PLAN.md`. Local
    replay artifacts: `.futago/corpus/held-out-results.jsonl` and `.futago/comparisons.sqlite` (ignored by Git).
  - Open: only `GET /` is ported; 29 Ping CRM response mismatches remain and behavior coverage is 48.9%. No anonymous
    protected-route, soft-deleted-binding, explicit policy-denial, login-lockout or demo-user-guard probe was in the
    held-out set. The Step 1 PHP session read/write race remains unrelated and was not changed. No real HAR was supplied.
  - Next: Step 9, first inspect `apps/legacy/composer.json` and use bento's `laravel-rust` package knowledge to classify
    all Ping CRM routes as portable or blocked, with a reason for each.

## Step 9: Feasibility report
- Goal: `futago assess <php-path>` crosses phpgraph, `composer.json` and bento's knowledge of laravel-rust to report
  portable routes, blockers (unsupported packages, raw SQL, Livewire, etc.) and an estimated portable share, before any
  generation.
- Done when: the report on Ping CRM lists every route as portable or blocked with a reason, and a test app with one
  unsupported package is flagged.
- Handoff (2026-12-06, done):
  - Done: added `futago assess <php-path>` with stale-graph refresh, Composer runtime/development dependency handling,
    phpgraph handler/source traversal, blockers for unknown or explicitly unsupported packages, unresolved/multiple
    handlers, common raw-SQL escape hatches and Glide image processing, plus route-specific adaptation notes.
    The unsupported-package fixture is covered by CLI tests.
  - Measured: phpgraph `2.5.0` found 27 Ping CRM routes; 26 are estimated portable (`96.3%`) and
    `GET /img/{path}` is blocked by `league/glide-symfony`, `ext-gd` and `ext-exif`. Seven `require-dev` packages are
    excluded. Laravel Rust `0.2.0` was read from `apps/next/Cargo.lock`; bento supplied the framework capability facts.
  - Decisions: unknown runtime Composer packages block all routes conservatively; PHP extensions and `require-dev` do
    not. CRUD soft-delete/model-binding work and cross-language session verification are adaptation notes, not
    automatic blockers. The share is a static estimate, never a parity claim.
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check` and `cargo test --workspace` pass (102 tests). On the live apps, PHP `/login` returned
    `200`, Postgres accepted connections, and Rust `:8094` returned `/up` `200`, `/login` `404`, `/` `401` without
    identity. `:8080` was occupied; the existing Rust service was on `:8093`. `apps/next` was not changed, so its
    separate tests were not applicable. `kekkai check` passed for all six scoped files; `kekkai check_changes` is not
    defined in this installation. The scope was declared after implementation edits, a workflow deviation.
  - Files touched: `crates/futago-cli/src/assess.rs`, `crates/futago-cli/src/commands.rs`,
    `crates/futago-cli/src/main.rs`, `README.md`, `FINDINGS.md`, `PLAN.md`.
  - Open: phpgraph's dynamic-call blind spots and file-level raw-SQL scan can miss or overstate behavior; no route
    migration or HTTP/data parity is proven. Step 8's unrelated session-file race, the existing 29 response mismatches,
    and missing route probes remain open; they did not block this static feasibility report. Route-specific Composer
    mappings and exact method-level SQL analysis remain possible refinements.
  - Next: Step 10, inspect the PHP routes/handlers and Rust counterparts for mail, queued jobs, events and stored-file
    effects; identify a safe Mailpit/queue setup and a read-only or disposable replay before implementing capture.

## Step 10: Side effects beyond HTTP
- Goal: capture and compare mail (Mailpit), queued job payloads, events and stored files for both apps during a
  replay.
- Done when: a route that sends mail or queues a job is compared on its side effects, and a missing mail on the Rust
  side is reported as a mismatch.
- Handoff (2026-12-06, partial — blocked; Step 10 remains incomplete):
  - Done: inspected Ping CRM routes and handlers with phpgraph `2.5.0` and verified the relevant source. No existing
    route sends mail or queues a job. `POST /users` stores an optional uploaded photo; `PUT /users/{user}` replaces
    one; a throttled failed `POST /login` emits a `Lockout` event. Checked `laravel-rust` `0.2.0` docs via bento:
    its mail fake records rendered messages and its queue fake intercepts dispatched jobs.
  - Decision: at the user's request, do not add a test-only mail route or change Ping CRM behavior. No application
    code was changed; the Step 10 completion criterion is not met, and no mail/queue side-effect replay was possible.
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check` and `cargo test --workspace` pass. Ping CRM `/login` returned `200`, Postgres `:5432`
    accepted connections, and Rust `/up` returned `200` on `:8093` and `:8094`; these were smoke checks, not a
    side-effect replay. `kekkai check` passed for both changed files. `kekkai check_changes` is not defined in this
    installation.
  - Files touched: `PLAN.md`, `FINDINGS.md` only. No user-facing README change.
  - Open: existing Ping CRM has no mail/queued-job action to compare, so the required missing-Rust-mail mismatch
    cannot be demonstrated without a real source behavior or a revised criterion. Mailpit setup and capture for jobs,
    events and files remain unimplemented.
  - First action next session: resume Step 10 by asking whether to revise its completion criterion to an existing
    Ping CRM side effect or identify a non-probe route that genuinely sends mail/queues a job; do not begin Step 11
    while this criterion remains unmet.

## Step 11: Target conventions in kekkai
- Goal: kekkai rules for `apps/next`: layering (handlers → models/policies), naming, forbidden APIs, no hard-coded
  literals in handlers, so passing the diff is not enough to pass review.
- Done when: a handler that hard-codes a response is refused by `check_changes`; the current `apps/next` passes.
- Handoff (2026-12-06, complete with installed Kekkai command):
  - Done: `kekkai.yaml` runs `scripts/check-next-conventions.py` on stop and CI. It checks route/handler/model-policy
    direction, lower-snake-case modules, CRUD action names (`index`, `show`, `create`, `store`, `edit`, `update`,
    `destroy`, `restore`), known Laravel Rust trap APIs, and raw string/inline JSON response bodies. Typed `Page`,
    `Redirect` and DTO responses remain the convention.
  - Measured: eight checker self-tests pass; all 31 Rust source files in `apps/next/src` pass. A temporary handler
    returning `&'static str` made `kekkai check` fail with `plain-string response`; removing it restored a passing
    check. Bento `check_traps` checked 62 rules with no warnings. Workspace tests pass (102); `apps/next` passes 13
    tests with the documented database URL. Live: PHP `/login` 200, Postgres accepting on 5432, Rust `/up` 200 on
    8095, `/login` 404 and unauthenticated `/` 401.
  - Decisions: permit framework-contract strings (Inertia component, redirect path, flash key/message); prohibit
    inline response bodies. The checks are textual heuristics, not Rust AST/type analysis. Use installed `kekkai
    check` because `kekkai check_changes` is not defined in Kekkai 0.1.0; the configured check proves the refusal.
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check`, `cargo test --workspace`, `cargo test` in `apps/next` with `DATABASE_URL` set, the
    checker self-tests and final `kekkai check` pass. The first app test run with the default `postgres` URL failed
    authentication; rerunning with the project URL passed. `kekkai.yaml` produced its protected-file warning after
    explicit user approval; `kekkai check_changes` returned “Command is not defined”.
  - Files touched: `kekkai.yaml`, `scripts/check-next-conventions.py`, `README.md`, `FINDINGS.md`, `PLAN.md`.
    The temporary probe under `apps/next/src/http/handlers/` was removed; no application handler was changed.
  - Open: the installed Kekkai version has no `check_changes` command; the supported `check` command and hook are
    used instead. Step 10 remains blocked on a real mail/job behavior or an explicitly revised criterion and was not
    changed here.
  - Workflow deviation: implementation began before reading the three required files and before formally declaring
    scope. The required files were subsequently read, the five permanent paths declared, and the temporary probe path
    widened with a stated reason. This deviation is recorded rather than hidden.
  - First action next session: select Step 12 by the empty-Handoff selector; inspect the `futago port`/agent integration
    and declare the smallest scope before starting the generator loop.

## Step 12: Generator loop
- Goal: `futago port <route>` runs the agent with bento context and an automatically declared kekkai scope, iterates on
  the diff until the route is ready or an attempt cap is reached, then flags it for human review. Cost per route is
  logged.
- Done when: `futago port 'GET /contacts'` produces a reviewed, ready route on Ping CRM within the cap; a route that
  fails stops at the cap with its last diff and cost recorded.
- Handoff (2026-12-06, done):
  - Done: added `futago port <route>` with phpgraph graph refresh, route-derived Kekkai scope, Claude Code MCP context
    for phpgraph/bento/kekkai, a three-attempt cap, fail-fast handling for scope/permission blockers, candidate tests
    and convention checks, and timestamped per-run JSON/diff artifacts. A ready marker is only accepted after
    `apps/next` tests and the Laravel Rust convention checker pass. `GET /contacts` is registered and reviewed against
    `ContactsController::index`, `Contact::filter` and the Vue page; the React page includes the missing `Trashed:`
    label and row-action chevron found during manual review.
  - Measured: phpgraph `2.5.0`; Laravel Rust `0.2.0`; latest generator report
    `.futago/ports/get-contacts-1796566316603078.json` is `ready_for_human_review` after one attempt at `$0.7109178`.
    Four local reports record six calls and `$4.0042078` total: two ready runs (`$0.8295152`, `$0.7109178`) and two
    blocked runs (`$1.6569490`, `$0.8068258`). On live PHP `:8000` / Postgres `:5432` / Rust `:8096`, signed GETs
    returned `200`; all 10 default contact rows and filters were identical. A no-match `search` plus `trashed=only`
    returned zero rows on Rust. Direct-upstream pagination URL origins differ because the proxy strips `Host`; labels
    and relative paths match.
  - Decisions: require `FUTAGO_TEST_DATABASE_URL` with a PostgreSQL database name containing `test`, and pass it to
    candidate tests instead of resetting shared `pingcrm`. Leave `GET /contacts` in `legacy` mode; do not address the
    proxy Host behavior until Step 13. No migration or database write was added.
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check`, and `cargo test --workspace` pass (109 tests); `cargo test` in `apps/next` passes (17
    tests) against `futago_test`. Live data comparison passed. `npm run types:check` could not run (`npm` is absent).
    `kekkai check_changes` returned “Command is not defined”; the supported `kekkai check` passed for all 10 changed
    files, including the configured Laravel Rust convention checker.
  - Files touched: `crates/futago-cli/src/commands.rs`, `crates/futago-cli/src/main.rs`,
    `crates/futago-cli/src/port.rs`, `apps/next/src/http/handlers/contacts.rs`,
    `apps/next/src/routes/web.rs`, `apps/next/tests/contacts.rs`,
    `apps/next/resources/js/pages/Contacts/Index.tsx`, `README.md`, `FINDINGS.md`, and `PLAN.md`. Local attempt
    reports/diffs are ignored under `.futago/ports/`.
  - Open: no automated test currently seeds the Ping CRM contact schema in `apps/next`; the positive list query was
    verified read-only against the real PHP/Rust apps. The frontend type check remains unverified because npm is
    unavailable. Pagination link origins need normalization or proxy forwarding before shadow parity. Step 10's
    partial handoff remains unchanged.
  - First action next session: begin Step 13 with `futago assess apps/legacy`, then use `futago env up` and the held-out
    replay/score flow; investigate the pagination Host mismatch before enabling `/contacts` in `shadow` or `rust`.

## Step 13: End-to-end on Ping CRM
- Goal: run assess → env up → corpus → port every portable route → score, with human review per route.
- Done when: `futago score` reports at least 95% parity on the held-out corpus with coverage stated, and
  `FINDINGS.md` records total time, cost, blockers and what a second app would need.
- Handoff (2026-12-06, partial — session 1; Step 13 remains incomplete):
  - Done (no paid quota spent): the proxy now forwards the client's `Host` to both upstreams (it used to strip it),
    and `futago replay` sends the legacy URL's authority as `Host` to both apps, so absolute URLs (pagination,
    redirects) are built from the same origin. Fixed a `futago-diff` bug: a key present on one side only skipped the
    ignored-pointer check (arrays already applied it). Added `/props/**/links/*/page` to `[diff].ignore_json_pointers`:
    Laravel Rust's paginator always emits `links[*].page`, Ping CRM's Laravel does not and its Vue page never reads it.
  - Measured: held-out parity `3/32` (`9,4 %`) → `4/32` (`12,5 %`); Ping CRM routes `2/29` → `3/29`; coverage
    unchanged `68/139` (`48,9 %`). `GET /contacts` held-out now matches. Live proxy shadow (`:8098`, temp config with
    `/contacts` in `shadow`, PHP `:8000`, Rust `:8097`, `scripts/traffic.sh` once): `/` 24/24 match; plain
    `/contacts` matches; `/contacts?search=a&trashed=with&page=2` differs only on `/url` (query key order).
    Remaining held-out mismatches by PHP/Rust status: `200/404` 12, `404/404` 9, `302/404` 4, `500/404` 1,
    `204/404` 1, `302/419` 1 (`POST /contacts`), `200/200` 0.
  - Decisions: ignoring `links/*/page` is a framework serialization difference, like `props.head`; every other
    pagination field stays strict. The `/url` query order is a real prop difference and is **not** ignored.
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check`, `cargo test --workspace` pass (111 tests; new: proxy Host test, which fails without the
    fix, replay host test, diff one-sided ignore test). `apps/next` untouched. `futago.toml` keeps `/contacts` in
    `legacy`.
  - Files touched: `crates/futago-proxy/src/proxy.rs`, `crates/futago-proxy/tests/shadow.rs`,
    `crates/futago-cli/src/corpus.rs`, `crates/futago-diff/src/json.rs`, `futago.toml`, `PLAN.md`, `README.md`,
    `FINDINGS.md`.
  - Open: (1) PHP's Inertia `url` sorts query keys (Symfony `normalizeQueryString`), Rust keeps request order;
    bento documents no `url` override in `inertia::Middleware`, so it needs a Rust-side fix before `/contacts` can be
    ready in shadow. (2) Held-out `POST /contacts` gets `419` from Rust: replay primes CSRF cookies via a route Rust
    does not serve yet (`/login` → `404`). (3) `404/404` mismatches: Rust's 404 body differs from PHP's.
    (4) 23 portable routes remain unported; `futago port` was **not** run this session (no explicit approval).
  - First action next session: ask the user to approve `futago port` on one route (estimate $0.7–5 for one route,
    ~$16–40 for the remaining 23, worst case ~$115 at the 3-attempt cap); meanwhile fix the Inertia `url` query
    order in `apps/next`, then re-run held-out replay/score.

- Handoff (2026-12-06, partial — session 2; Step 13 remains incomplete):
  - Done (no paid quota spent): `apps/next` now builds the Inertia page `url` like Laravel's `Request::fullUrl()`
    (trailing `/` trimmed, query rebuilt by Symfony `normalizeQueryString`: `parseQuery` with nested brackets,
    top-level `ksort` with PHP 8 numeric comparison, `http_build_query` RFC 3986). Wired through
    `inertia::Middleware::configure` → `Config::resolve_url_using` (found with bento; Laravel Rust `0.2.0`). This closes
    Open item (1) of session 1.
  - Measured: the 8 unit cases give the same output as `Symfony\…\Request::normalizeQueryString` run in the Ping CRM
    container. Live shadow (proxy `:8098`, temp config with `/contacts` in `shadow`, PHP `:8000`, Rust `:8099`,
    `scripts/traffic.sh` twice): `/contacts` 8/8 match, including `?search=a&trashed=with&page=2` (was a `/url`
    mismatch); `/` 12/12 match. Held-out replay/score unchanged: `4/32` (`12,5 %`), Ping CRM `3/29`, coverage
    `68/139` (`48,9 %`). The held-out `/contacts` probe has no query, so this fix does not move the held-out number.
  - Decisions: the normalizer is a hand-written module (no new crate) to avoid touching `Cargo.toml`. `futago port`
    was **not** run: the user's reply ("done go") did not explicitly approve the paid spend. `futago.toml` still keeps
    `/contacts` in `legacy` (readiness needs 200 comparisons; not attempted).
  - Verification: `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo fmt --all --check`, `cargo test --workspace` pass (111 tests). In `apps/next`: clippy `-D warnings`, fmt
    and `cargo test` pass (23 tests, 6 new) against `futago_test`.
  - Files touched: `apps/next/src/http/inertia_url.rs` (new), `apps/next/src/http/mod.rs`,
    `apps/next/src/http/middleware/handle_inertia_requests.rs`, `PLAN.md`, `README.md`, `FINDINGS.md`.
  - Open: (2) held-out `POST /contacts` gets `419` from Rust (CSRF priming via `/login`, not ported); (3) Rust `404`
    body differs from PHP's (9 held-out `404/404` mismatches — likely the cheapest held-out gain); (4) 23 portable
    routes unported; parity can't approach 95 % without them. Total time/cost and second-app needs still unmeasured.
  - First action next session: get an explicit yes/no on `futago port` spend (one route ~$0.7–5; all 23 ~$16–40,
    worst case ~$115). Without it, fix Open (3) — align Rust's 404 page with Ping CRM's — then re-run held-out
    replay/score.

- Handoff (2026-12-06, partial — session 3; Step 13 remains incomplete):
  - Done (no paid quota spent): closed Open (3) of session 2. `apps/next` no longer overrides
    `inertia::Middleware::error_page`, so errors render Laravel Rust error views; new
    `apps/next/resources/views/errors/{minimal,4xx,5xx,403,500}.html` reproduce Laravel's stock `minimal` error page
    that Ping CRM uses (it has no own error views or exception rendering).
  - Measured: held-out parity `4/32` (`12,5 %`) → `13/32` (`40,6 %`); Ping CRM `3/29` → `12/29` (`41,4 %`); coverage
    unchanged `68/139` (`48,9 %`). Live (PHP `:8000`, Rust `:8099` with `SESSION_DRIVER=memory`): 404 body identical
    to PHP after whitespace normalization. Caveat: the 9 new matches are write probes on missing ids of **unported**
    routes (PHP 404 from binding, Rust 404 from no route): same response, different cause.
    Remaining mismatches PHP/Rust: `200/404` 12, `302/404` 4, `500/404` 1, `204/404` 1, `302/419` 1 — all unported
    routes.
  - Decisions: keep `resources/js/pages/Error.tsx` (unused now; outside scope). JSON 404 differs in debug mode only
    (PHP trace vs `{"message":"Not Found"}`); no held-out probe hits it, not addressed. Running `apps/next` by hand
    needs `SESSION_DRIVER=memory` (the database session table does not exist in `pingcrm`).
  - Verification: workspace build, clippy `-D warnings`, fmt, `cargo test --workspace` pass (111 tests). In
    `apps/next`: clippy, fmt and `cargo test` pass (25 tests; new `tests/errors.rs`, 2 tests that fail without the
    fix) against `futago_test`.
  - Files touched: `apps/next/src/http/middleware/handle_inertia_requests.rs`,
    `apps/next/resources/views/errors/*.html` (new), `apps/next/tests/errors.rs` (new), `PLAN.md`, `README.md`,
    `FINDINGS.md`.
  - First action next session: the recommended next move is a one-route `futago port` pilot (~$0.7–5), ideally
    `GET /login` or `POST /contacts` (also unblocks CSRF priming for the held-out `POST /contacts`). The spend is
    **not yet approved**: ask the user for an explicit yes and the route before running it; then review, re-run
    held-out replay/score, and ask again before porting in batches.

- Handoff (2026-12-06, partial — session 4; Step 13 remains incomplete):
  - Done: first paid `futago port` pilot, `GET /login`, with explicit user approval. `ready_for_human_review` after
    2 attempts, `$2.1751688` (attempt 1 `$1.2138802` needs_iteration, attempt 2 ready); report
    `.futago/ports/get-login-1796572982448845.json`. Reviewed: `authenticated_session::create` renders `Auth/Login`
    with no own props and redirects a valid signed identity to `/` (Laravel `guest` middleware → `HOME`); forged or
    unsigned identity stays guest. React `pages/Auth/Login.tsx` mirrors `Login.vue`. 3 new tests in
    `apps/next/tests/authenticated_session.rs` (the signed-in test creates Ping CRM's `accounts`/user columns in the
    test DB, since the starter migrations lack them). Session 3 work committed first as `8c1f98e`.
  - Scope: the port's derived Kekkai scope named `pages/AuthenticatedSession/Create.tsx`; PHP renders `Auth/Login`, so
    the agent widened to `pages/Auth/Login.tsx` and `handlers/mod.rs`. `futago port`'s scope derivation should use
    the Inertia component name from phpgraph, not the controller name.
  - Measured: held-out parity `13/32` (`40,6 %`) → `14/32` (`43,8 %`); Ping CRM `12/29` → `13/29` (`44,8 %`);
    coverage unchanged `68/139` (`48,9 %`). `GET /login` 1/1. Remaining mismatches PHP/Rust: `200/404` 11, `302/404` 3,
    `500/404` 1, `204/404` 1, `302/405` 1 (`POST /login`), `302/419` 1 (`POST /contacts`).
  - Found: held-out `POST /contacts` still `419`, no longer because of `/login` priming. By hand (Rust `:8099`,
    `SESSION_DRIVER=memory`, signed identity): cookies from `GET /login` or `GET /contacts` → POST `302` like PHP;
    cookies from an unmatched route (`GET /organizations`, `404`) → `419`. Rust's 404 sets a fresh `XSRF-TOKEN` but
    does not persist that session; replay's jar absorbs it. Disappears once the routes are ported; not fixed.
  - Verification: workspace build, clippy `-D warnings`, fmt, `cargo test --workspace` pass (111 tests). In
    `apps/next`: clippy, fmt, `cargo test` pass (28 tests) against `futago_test`; conventions checker passes. Live:
    `/login` `200` on both apps, held-out replay above. Vite warns "entry not found in the manifest" for
    `Auth/Login.tsx` (front not rebuilt; HTML/props unaffected).
  - Run note: background shells lack `~/.cargo/bin` on PATH; export it before `cargo`.
  - Files touched: `apps/next/src/http/handlers/{authenticated_session.rs (new),mod.rs}`,
    `apps/next/src/routes/web.rs`, `apps/next/resources/js/pages/Auth/Login.tsx` (new),
    `apps/next/tests/authenticated_session.rs` (new), `PLAN.md`, `README.md`, `FINDINGS.md`. Not committed.
  - First action next session: ask the user to approve the next paid port (recommended `POST /login`, ~$1–4: it
    closes the `302/405` probe and the auth flow), or a batch of the 22 remaining routes (~$2.2/route measured → ~$50,
    worst case ~$140). Step 13 LLM spend so far: `$2.18`.

- Handoff (2026-12-06, partial — session 5; Step 13 remains incomplete):
  - Done: paid `futago port "POST /login"` with explicit approval → **blocked** after 2 attempts, `$0.689382`, no edits
    (report `.futago/ports/post-login-1796573816465549.json`). Cause: proxy identity reads only PHP's encrypted file
    session, so a Rust login would `302` but leave the user signed out. User decision: login stays on PHP.
    Added `keep_legacy` to `[[routes]]` (`futago-proxy` config: only valid with `mode = "legacy"`, so `set-mode`
    refuses it); `routes sync` keeps it; `futago score` excludes kept routes from parity (not coverage) and prints
    them as `[kept on PHP]`. `POST /login` and `DELETE /logout` are marked in `futago.toml`.
  - Measured: held-out `14/32` (`43,8 %`) → `14/30` (`46,7 %`); Ping CRM `13/29` → `13/27` (`48,1 %`); kept on PHP
    `0/2`; coverage `68/139` (`48,9 %`). Accounting change only, no Rust response changed. Live: `futago score` on the
    current held-out results; `set-mode "POST /login" shadow` on a config copy refused; `routes sync` on a copy against
    Ping CRM leaves `futago.toml` byte-identical.
  - Decisions: kept routes stay in the behaviour-coverage denominator (their behaviours are still known and probed).
    `futago assess`/`plan` do not read `keep_legacy` yet: 20 portable routes remain, but assess still lists 22.
  - Verification: workspace build, clippy `-D warnings`, fmt, `cargo test --workspace` pass (114 tests; 3 new: config
    validation, sync keeps marker, score exclusion). `apps/next` untouched.
  - Files touched: `crates/futago-proxy/src/config.rs`, `crates/futago-cli/src/{routes.rs,score.rs}`, `futago.toml`,
    `PLAN.md`, `README.md`, `FINDINGS.md`.
  - First action next session: ask the user to approve the next paid port. Recommended: a batch of the read routes
    with the most held-out `200/404` probes (`GET /organizations`, `GET /users`, `GET /reports`, edit pages), measured
    ~$0.7–2.2/route; ask before each batch. Step 13 LLM spend so far: `$2.87`.


- Handoff (2026-12-06, partial — session 6; Step 13 remains incomplete):
  - Done: paid batch approved by the user (4 read routes), run one after another. `GET /organizations` ready in 1
    attempt (`$0.812519`); `GET /users` (`$1.412861`), `GET /reports` (`$0.592746`), `GET /contacts/create`
    (`$0.736864`) reported **blocked** after 1 attempt, but each port's code was complete: `kekkai check` counted the
    uncommitted files of the earlier ports in the batch as out of scope, and the agent rightly neither reverted them nor
    widened the scope. Reports `.futago/ports/get-{organizations,users,reports,contacts-create}-*.json`.
    Reviewed by hand against Ping CRM's controllers (account scoping, `search`/`trashed`/`role` filters, ordering,
    pagination, `photo` URL, non-deleted organizations for `Contacts/Create`). Formatted the 3 new pages with
    `vp check --fix` (the ports left them unformatted).
  - Measured: held-out `14/30` (`46,7 %`) → `19/30` (`63,3 %`); Ping CRM `13/27` → `18/27` (`66,7 %`); coverage
    unchanged `68/139` (`48,9 %`). All 5 probes of the 4 routes match (live replay, PHP `:8000`, Rust `:8099`,
    `SESSION_DRIVER=memory`). Remaining Ping CRM mismatches, all unported routes: `/contacts/{contact}/edit`,
    `/organizations/create`, `/organizations/{organization}/edit`, `/users/create`, `/users/{user}/edit`,
    `POST /contacts|/organizations|/users`, `/img/{path}` (blocked: Glide).
  - Decisions: blocked-by-batch results treated as ready after human review. Duplicated helpers (`trimmed_or_null`,
    `laravel_timestamp`) in three handlers left as generated (no refactor in this step).
  - Verification: workspace build, clippy `-D warnings`, fmt, `cargo test --workspace` pass (114 tests). In
    `apps/next`: clippy, fmt, `cargo test` pass (40 tests) with **both** `DATABASE_URL` and
    `FUTAGO_TEST_DATABASE_URL` set to `futago_test` (`tests/api.rs` boots against `DATABASE_URL`, else fails on user
    `postgres`); `types:check` passes; `vp check` still flags pre-existing `Contacts/Index.tsx` and
    `Dashboard/Index.tsx` formatting (untouched, outside scope); `kekkai check` conventions pass.
  - Open: (1) `futago port` on a batch: commit or stash between routes, or baseline pre-existing changes in the
    Kekkai check — otherwise every port after the first is reported blocked. (2) Port prompt should run `vp check`
    and fix formatting. (3) 16 portable routes remain unported.
  - Files touched: `apps/next/src/http/handlers/{organizations,users,reports}.rs` (new), `contacts.rs`, `mod.rs`,
    `apps/next/src/models/organization.rs`, `apps/next/src/routes/web.rs`,
    `apps/next/resources/js/pages/{Organizations,Users,Reports}/Index.tsx`, `Contacts/Create.tsx` (new),
    `apps/next/tests/{organizations,users,reports}.rs` (new), `contacts.rs`, `PLAN.md`, `README.md`, `FINDINGS.md`.
    Not committed.
  - First action next session: commit this session's work, then ask the user to approve the next paid batch —
    recommended the 5 create/edit read pages (≈ $1.07/route measured → ≈ $5–7, worst ≈ $20), run one per
    `futago port` with a commit between routes (fix Open (1) first, or commit by hand). Step 13 LLM spend so far:
    `$6.42`.

- Handoff (2026-12-06, partial — session 7; Step 13 remains incomplete):
  - Done: reviewed commit `ab818f3` for `GET /users/{user}/edit` against `apps/legacy/app/Http/Controllers/UsersController.php`. It renders `Users/Edit` with the required user fields, requires a signed identity, includes soft-deleted users and users from any account, returns `404` for missing or non-numeric IDs, uses the list's photo URL helper at `60px`, and serializes `deleted_at` in Laravel's timestamp format. The existing user feature tests cover these cases; no code fix was needed.
  - Paid ports: the four approved routes were each ready in one attempt and reviewed against their PHP controllers: `GET /organizations/create` (`$0.550448`), `GET /users/create` (`$0.479579`), `GET /contacts/{contact}/edit` (`$0.741458`), and `GET /organizations/{organization}/edit` (`$1.025467`), total `$2.796952`. The first `GET /users/{user}/edit` run cost `$0.263142`; all three attempts hit the five-hour usage limit (report `.futago/ports/get-users-user-edit-1796576102161833.json`). A second run was killed during attempt 1 due to low memory; its cost is unknown and it produced no report. Its partial edits were committed as `ab818f3`, reviewed here, and left unchanged.
  - Tool fixes committed this session: `5f716c6` makes `futago port` refuse a dirty working tree; `6d1726c` stops retries when Claude reports a usage limit. Known spend this session is `$3.060094`; known cumulative Step 13 spend is `$9.480094`, plus the unknown cost of the killed run.
  - Measured: live held-out replay (PHP `:8000`, Rust `:8099`, Rust with `SESSION_DRIVER=memory`) processed 32 records, skipped 2 unsafe mutations, matched 24, mismatched 8, and had zero upstream failures. Score is held-out `24/30` (`80.0%`), Ping CRM `23/27` (`85.2%`), coverage `68/139` (`48.9%`); `/users/{user}/edit` is `1/1`. With a signed identity, `/contacts/abc/edit` is `500` on PHP/Postgres and `404` on Rust.
  - Verification: `apps/next` has 58 passing tests against `futago_test`, clean `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`, `types:check`, and `npx vp check` on all five new pages. Workspace build, clippy with `-D warnings`, fmt check, and `cargo test --workspace` pass (115 tests). `kekkai check` passes for the scoped changes and Laravel Rust conventions.
  - Open: the `futago port` prompt should run `vp check --fix`; its scope derivation should use the Inertia component name, not the controller name; 11 portable routes remain. Step 13 is still partial. Stop here and get explicit approval before any further paid batch.
  - Files touched this session: `apps/next/resources/js/pages/{Organizations/Create.tsx,Users/Create.tsx,Contacts/Edit.tsx,Organizations/Edit.tsx,Users/Edit.tsx}`, `apps/next/src/http/handlers/users.rs`, `apps/next/src/routes/web.rs`, `apps/next/tests/users.rs`, `PLAN.md`, `README.md`, `FINDINGS.md`; commits include `5f716c6`, `6d1726c`, `884fdad`, `8d747dd`, `86f834f`, `5181262`, and `ab818f3`.

- Handoff (2026-12-06, partial — session 8; Step 13 remains incomplete):
  - Done (no paid quota spent): the `futago port` prompt now requires `vp check --fix` for frontend edits. Kekkai page scope now comes from the PHP handler action's `Inertia::render(...)` component; `GET /login` scopes `apps/next/resources/js/pages/Auth/Login.tsx` rather than `AuthenticatedSession/Create.tsx`. Non-Inertia routes retain the previous fallback.
  - Tests: the prompt and scope regression tests failed before the fix. The four focused new tests pass individually, and all 11 `port` tests pass.
  - Verification: `cargo test --workspace` passes (119 tests); `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`, and `kekkai check` pass. Kekkai accepts all three declared files and the Laravel Rust convention check passes.
  - No `futago port` run was started and no LLM credits were spent. Step 13 remains partial; 11 portable routes remain. Obtain explicit approval before any paid run.
  - Files touched: `crates/futago-cli/src/port.rs`, `PLAN.md`, `FINDINGS.md`. Not committed.

- Handoff (2026-12-07, partial — session 9; Step 13 remains incomplete):
  - Done: paid pilot `futago port 'POST /organizations'`, explicitly approved by the user (pilot only). Ready in 1 attempt, `$0.989729`; report `.futago/ports/post-organizations-1796622732083357.json`. Reviewed against `OrganizationsController::store` (validation rules, account scoping, timestamps, redirect + flash); no fix needed. Kekkai scope widened for `apps/next/tests/contacts.rs` (organizations fixture needs `timestamps()` for the new model fields) and the three docs.
  - Measured: live held-out replay (PHP `:8000`, Rust `:8102`, `SESSION_DRIVER=memory`): 24 matched, 8 mismatched, 2 skipped, 0 upstream failures. Score unchanged: held-out `24/30` (`80.0 %`), Ping CRM `23/27` (`85.2 %`), coverage `68/139` (`48.9 %`). `POST /organizations` is now `302/302` (was `302/405`) but differs: redirect-back without `Referer` → PHP `Location: http://127.0.0.1:8000` + Symfony HTML body + `text/html; charset=utf-8`; Rust `…:8000/`, empty body, no `content-type`. `POST /contacts` has the identical difference. Step 13 spend: `$10.469823` known.
  - Ceiling: counted mismatches are `POST /contacts`, `POST /organizations` (redirect-back), `POST /users` (unported), `GET /sanctum/csrf-cookie`, `GET /_ignition/health-check`, `GET /img/{path}` (Glide, blocked). 95 % needs at least 29/30, i.e. every one fixed except `/img`, including the two framework routes.
  - Decisions pending (user): (a) redirect-back gap: match Laravel in `apps/next` (recommended: a response middleware that adds Symfony's redirect body/content-type and builds the fallback like `url('/')`; unpaid, +2 matches) or treat it as a framework serialization difference in `[diff]`; (b) Sanctum/Ignition routes: port the trivial `204` csrf-cookie, mark Ignition `keep_legacy` or exclude it; (c) next paid batch (9 remaining write routes besides `POST /users`, ~$1/route measured).
  - Verification: workspace build, clippy `-D warnings`, fmt, `cargo test --workspace` (119) pass; `apps/next` clippy, fmt, `cargo test` (62) pass against `futago_test`. An old `next` process from an earlier session still listens on `:8099` (stale code; not killed).
  - Files touched: `apps/next/src/http/handlers/organizations.rs`, `apps/next/src/models/organization.rs`, `apps/next/src/routes/web.rs`, `apps/next/tests/organizations.rs`, `apps/next/tests/contacts.rs`, `PLAN.md`, `README.md`, `FINDINGS.md`.
  - First action next session: ask the user for decisions (a) and (b); with (a) approved, fix the redirect-back gap in `apps/next` and re-run held-out replay/score (expected `26/30`). Ask before any further paid port.

- Handoff (2026-12-07, partial — session 10; Step 13 remains incomplete):
  - Done (no paid quota spent), per user decisions (a) match Laravel in Rust, (b) port csrf-cookie and keep Ignition on
    PHP, (c) no paid port: `apps/next` web middleware `laravel_redirects` (`src/http/middleware/redirects.rs`) gives
    every redirect Laravel's shape (absolute `Location` like `UrlGenerator::to`, `{origin}/` back-fallback → `url('/')`
    unless that was the `Referer`, Symfony HTML body, `text/html; charset=utf-8`). `GET /sanctum/csrf-cookie` written
    by hand (`handlers/csrf_cookie.rs`: `204`, JSON content type when `expectsJson()`). The three `/_ignition/*`
    routes are `keep_legacy` in `futago.toml`.
  - Measured: live held-out replay (PHP `:8000`, Rust `:8103`, `SESSION_DRIVER=memory`): 27 matched, 5 mismatched,
    2 skipped, 0 upstream failures. Held-out `24/30` (`80.0 %`) → `27/29` (`93.1 %`); Ping CRM `23/27` → `25/27`
    (`92.6 %`); kept on PHP `0/3`; coverage `68/139` (`48.9 %`). Remaining counted mismatches: `POST /users`
    (unported, `302/405`) and `GET /img/{path}` (Glide, blocked). Porting `POST /users` → `28/29` (`96.6 %`).
  - Verification: workspace build, clippy `-D warnings`, fmt, `cargo test --workspace` (119) pass; `apps/next` clippy,
    fmt, `cargo test` (68; new `tests/csrf_cookie.rs`, redirect tests in `organizations.rs` and
    `authenticated_session.rs`, which fail without the middleware) pass against `futago_test`; `kekkai check` passes.
    Step 13 spend unchanged: `$10.469823` known.
  - Files touched: `apps/next/src/app.rs`, `apps/next/src/http/middleware/{mod.rs,redirects.rs (new)}`,
    `apps/next/src/http/handlers/{mod.rs,csrf_cookie.rs (new)}`, `apps/next/src/routes/web.rs`,
    `apps/next/tests/{csrf_cookie.rs (new),organizations.rs,authenticated_session.rs}`, `futago.toml`, `PLAN.md`,
    `README.md`, `FINDINGS.md`. Not committed.
  - Still needed for "Done when": `POST /users` port (paid, ~$1, worst ~$3 — ask first), then re-run replay/score;
    and `FINDINGS.md` must record total time, cost, blockers and what a second app would need. Coverage stays
    `48.9 %` and must be stated with the parity number.
  - First action next session: commit this session's work; ask the user to approve the paid `futago port 'POST /users'`.

- Handoff (2026-12-07, session 11 — "Done when" met as written, with a caveat):
  - Done: committed session 10 (`e522798`); paid `futago port 'POST /users'` (approved) ready in 1 attempt,
    `$2.289898`, reviewed against `UsersController::store`, no fix needed.
  - Measured: live held-out replay (PHP `:8000`, Rust `:8103`, `SESSION_DRIVER=memory`): 28 matched, 4 mismatched,
    2 skipped. `futago score`: held-out `28/29` (`96.6 %`), Ping CRM `26/27` (`96.3 %`), coverage `68/139` (`48.9 %`).
    Only counted mismatch: `GET /img/{path}` (Glide).
  - Caveat: 9 matches are unported `PUT`/`DELETE` writes whose held-out probe hits a missing id (`404` on both). The
    95 % holds for what the corpus probes, not for those writes. `FINDINGS.md` session 11 records total time, cost
    (`$12.759721` known), blockers and second-app needs.
  - Decision (user, 2026-12-07, session 12): Step 13 accepted as done with this caveat recorded; the 9 writes and a
    real-id write corpus are not required for it.
  - Files touched: `apps/next/src/http/handlers/users.rs`, `apps/next/src/routes/web.rs`, `apps/next/tests/users.rs`,
    `PLAN.md`, `README.md`, `FINDINGS.md`.
