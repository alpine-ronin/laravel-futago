# Plan 4: harden the pipeline, then a third app

Plan 3 (`docs/plans/03-realworld-parity.md`, Steps 1–7) finished RealWorld at held-out parity `56/57` (`98.2 %`; the
RealWorld routes `56/56`, the miss is the framework route `GET /sanctum/csrf-cookie`), coverage `19/19`, with
`$21.45` of port spend; Ping CRM held `81/81`, coverage `122/139`. Both apps needed hand work and environment
workarounds. This plan fixes the tool gaps and moves the code both apps copied into `futago-laravel` and the scaffold
template, proves the two apps keep their scores, then runs a third Laravel app end to end and measures how much hand
work is left. `FINDINGS.md` "Plan 3, Step 7 — RealWorld result" is the starting point.

## How to run this plan

- One step per session: take the first step whose "Done when" fails, do only that step, write its Handoff, stop.
- Start each session from this file, `README.md` and `FINDINGS.md` only.
- Before editing, ask the user to run `kekkai scope clear`, then declare the step's scope with kekkai.
- Every step ends with `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --all --check`, `cargo test --workspace` (plus `cargo test` in each touched app under `apps/`) and a run
  in the real apps, not only unit tests.
- RealWorld commands use `FUTAGO_CONFIG=futago.realworld.toml`. Run `env down` with the previous app's config before
  switching apps. After any change to `crates/` or `templates/`, Ping CRM keeps held-out `81/81` and RealWorld keeps
  its RealWorld routes at `56/56`.
- Port budget for the whole plan: `$40` of `futago port` LLM spend (decided by the user, 2026-12-10). Every paid run
  still needs the user's explicit yes, with its estimate, before it starts. Each Handoff records the run's spend and
  the plan's running total. Commit before a port run: the generator refuses a dirty tree.
- Stop the session when Claude usage reaches 80% of the credit, at a clean point, after writing the Handoff.

## Step 1: Environment and port preflight
- Goal: `env` and `futago port` run without the workarounds Plan 3 needed.
- Work: `env up` starts the Rust server detached (`setsid`), refuses a port that already answers before start and
  checks it answers after; `env down` kills the server's process group; `env up` starts the compose `postgres`
  service the config needs; `env reset` stops printing `kill: No such process`. `futago port` refuses early, naming
  what is missing, when `cargo` or `FUTAGO_TEST_DATABASE_URL` is absent, reads the test database URL from the app's
  config, and runs `cargo fmt --check` with its other checks.
- Done when: with a process already on the Rust port, `env up` refuses and names the port; `env down` leaves no
  process on the port and no orphan; `futago port` without `cargo` on `PATH`, or without the test database URL,
  stops with the missing name before any LLM call; a non-`rustfmt`-clean generated file fails the port checks (unit
  test); Ping CRM `81/81`, RealWorld routes `56/56`. Spend `$0`.
- Handoff: done 2026-12-10, spend `$0` (plan total `$0` of `$40`). All "Done when" checks met live; details in
  `FINDINGS.md` "Plan 4, Step 1". Files: `crates/futago-cli/src/{environment,port,app}.rs`, `futago.realworld.toml`
  (`test_database = "realworld_test"`), `README.md`. Decisions: the port's fmt check covers only the files the port
  changed, because 5 `apps/realworld-next` scaffold files are not `rustfmt`-clean (to fix in Step 3); `[app]
  test_database` (a name on the compose PostgreSQL) replaces the required `FUTAGO_TEST_DATABASE_URL`, which still
  overrides it. Ping CRM `81/81`, RealWorld routes `56/56`, 175 workspace tests. Env is up on RealWorld. Next: Step 2,
  starting with the `createdAt`/`updatedAt` tolerance in the comparison.

## Step 2: Comparison, score and corpus for JSON APIs
- Goal: the numbers mean the same on a JSON API as on an Inertia app.
- Work: a seconds tolerance on `createdAt`/`updatedAt` (and the config's timestamp keys) set to "now" in write
  responses, as for JWT claims; `futago score` derives JSON API behaviours from the PHP code (route middleware,
  FormRequest, `authorize`, `firstOrFail`) instead of Ping CRM's aliases; `futago assess` or `score` proposes
  `keep_legacy` for framework routes such as `GET /sanctum/csrf-cookie`; the corpus repeats each idempotent write
  (follow, favourite) once so a duplicate row shows in the row diff.
- Done when: RealWorld coverage is computed from derived behaviours (new number recorded, no longer probe-count
  `19/19`); `GET /sanctum/csrf-cookie` is kept on PHP and RealWorld held-out reaches `56/56`; reverting the Plan 3
  Step 4 follow fix in a scratch branch makes a held-out record mismatch (then discarded); Ping CRM `81/81` with
  coverage `122/139` or a recorded, explained change. Spend `$0`.
- Handoff: done 2026-12-10, spend `$0` (plan total `$0` of `$40`). Details in `FINDINGS.md` "Plan 4, Step 2". RealWorld
  coverage from the PHP code `77/79` (was probe-count `19/19`); `GET /sanctum/csrf-cookie` kept on PHP (proposed by
  `score`); held-out `58/58` (56 + 2 repeated-write records). The follow-revert check could not be met as written:
  `author_follower` has a unique index, so Plan 3 Step 4's fix was not needed and reverting it changes nothing; a
  plain non-idempotent insert on a scratch branch made the repeated follow mismatch (`200` vs `500`), then was
  discarded. Also fixed: pivot duplicates were invisible in the row diff; corpus key order depended on serde_json
  features (`preserve_order` pinned in `futago-cli`). Ping CRM `81/81`, coverage `122/139`, corpus identical. 180
  workspace tests. Files: `crates/futago-diff/src/{config,json}.rs`, `crates/futago-cli/src/{corpus,score,rows}.rs`,
  `crates/futago-cli/Cargo.toml`, `futago.realworld.toml`, `README.md`. Env is up on Ping CRM. Next: Step 3, starting
  with the `apps/realworld-next` helper copies (`json_date`, `model_not_found`) and the 5 non-`rustfmt` scaffold files.

## Step 3: Shared Laravel layer and template
- Goal: a third app starts with what RealWorld copied by hand.
- Work: move into `futago-laravel` Laravel's JSON date format (`json_date`), the `ModelNotFoundException` `404` body
  (`model_not_found`), PHP casts and sizes (`php_int`, `php_size`), the FormRequest root-key reader
  (`wrapped_input`) and Laravel's `url` validation rule; add a bearer-guard trait an app implements for its own token
  format. Template: `src/http/resources/` and `src/http/requests/` modules, an `src/app.rs` that passes
  `cargo fmt --check`. Switch `apps/realworld-next` to the shared code (no behaviour change); teach the generator's
  context (bento or the port prompt) where the shared code lives.
- Done when: no copy of these helpers is left in `apps/realworld-next` (`grep` count recorded); `futago scaffold
  tmpapp` then `cargo fmt --check` passes in it (app removed afterwards); RealWorld routes `56/56` and Ping CRM
  `81/81` on fresh `env up`s. Spend `$0`.
- Handoff: done 2026-12-11, spend `$0` (plan total `$0` of `$40`). Details in `FINDINGS.md` "Plan 4, Step 3". New
  `futago-laravel` modules `json_api`, `cast`, `form_request`, `bearer` (`BearerGuard` trait); helper copies left in
  `apps/realworld-next`: `0` (grep in FINDINGS); `JwtGuard` now implements `BearerGuard`. Template adds
  `src/http/{requests,resources}/mod.rs`; `futago scaffold tmpapp` passes `cargo fmt --check` and builds (removed).
  Port prompt (JSON API) points at the shared code. RealWorld `58/58` (routes `58/58`), coverage `77/79`; Ping CRM
  `81/81`, `122/139`, both on fresh `env up`s. 187 workspace tests, 94 app tests. Files: `crates/futago-laravel/`,
  `apps/realworld-next/src/`, `templates/laravel-rust-app/src/http/`, `crates/futago-cli/src/{scaffold,port}.rs`,
  `Cargo.lock`, `apps/{next,realworld-next}/Cargo.lock`. Env is down. Next: Step 4, ask the user to choose the third
  app.

## Step 4: Choose the third app
- Goal: a third app that tests what the first two did not.
- Work: shortlist 2–3 open-source Laravel apps (preferably 20–40 routes, a mix of HTML and JSON, sessions, writes,
  a Laravel version phpgraph and the env support), each with its phpgraph route count, `futago assess` portability
  and packages kept on PHP, licence and setup cost. The user picks one; write its `futago.<app>.toml`, `env up`,
  `futago corpus`, baseline `futago score`.
- Done when: the user's choice is recorded in `FINDINGS.md`; the app's PHP side answers its corpus under `env up`;
  baseline held-out and coverage recorded with the estimate of port spend against the remaining budget. Spend `$0`.
- Handoff: done 2026-12-11, spend `$0` (plan total `$0` of `$40`). Details in `FINDINGS.md` "Plan 4, Step 4". User chose
  Chirper (`nikfedorov/chirper-tdd`, Laravel 12, Blade + Breeze, no licence: local use only). `scripts/setup-chirper.sh`,
  `patches/chirper-futago-identity.patch`, `futago.chirper.toml` (`FUTAGO_CONFIG=futago.chirper.toml`), scaffolded
  `apps/chirper-next`. Baseline: held-out `4/73`, Chirper routes `3/72`, coverage `30/31` (probe-based), PHP answers all
  74 held-out requests. Estimate about `$37` for 25 routes at RealWorld's rate, possibly more for Blade views. Tool gaps
  to fix first (`$0`): phpgraph's `->only()` phantoms, closure routes blocked, `[app] inertia` has no Blade mode,
  `env up` leaves a failed Rust start running. Env is up on Chirper. Next: Step 5, start with those gaps, then
  `futago port` on the 11 Breeze auth routes as one group, after the user's yes on its estimate.

## Step 5: Port the third app
- Goal: every portable route of the third app served by Rust at held-out parity, with as little hand work as
  possible.
- Work: `futago scaffold`, then `futago port` route group by route group (one group per session if it does not fit);
  every hand fix is recorded in `FINDINGS.md` with its cause (generator, tool, corpus or app quirk).
- Done when: all portable routes ported; held-out parity at least `95 %` with `--allow-writes`; spend recorded
  within the `$40` budget (stop and ask the user before going past it).
- Handoff (session 1, 2026-12-11, spend `$0`, plan total `$0` of `$40`): the four tool gaps are closed, details in
  `FINDINGS.md` "Plan 4, Step 5 (session 1)". phpgraph fix on `../phpgraph` branch `fix/laravel-resource-only-except`
  (local build installed, not released: pushing it or opening its PR is the user's call). `[app] frontend` replaces
  `inertia`. Chirper baseline now held-out `4/68`, coverage `70/79`, 25 portable routes. Env is down. Not started:
  any `futago port`. Next: `env up` on Chirper, then `futago port` route by route on the Breeze auth group (`GET|POST
  /login`, `POST /logout`, `GET|POST /register`, `GET|POST /forgot-password`, `GET /reset-password/{token}`, `POST
  /reset-password`, `GET|POST /confirm-password`), after the user's yes on its estimate (about `$16` at RealWorld's
  `$1.47` per route, up to about `$25` with the Blade views; the first route, `GET /login`, sets the layout and is the
  one to measure first). **The user said yes to this estimate on 2026-12-11 (`$16`–`$25` for the auth group)**: report
  the spend after `GET /login` before the rest, and stop and ask if the group goes past `$25`. phpgraph stays local
  until the user pushes it later.
- Handoff (session 2, 2026-12-11, spend `$1.96`, plan total `$1.96` of `$40`): `GET /login` attempt 1 blocked
  (`$1.96`): views, layout and components translated, no `guest` redirect and no PHP session. Cause was a tool gap,
  fixed at `$0`: `futago_laravel::identity` + `FutagoServiceProvider`, scaffold wires them and `legacy_cookies`,
  `env up` passes the app's own PHP session paths, `setup-chirper.sh` creates `chirper_test`. Ping CRM `81/81`,
  RealWorld `58/58` unchanged. Details in `FINDINGS.md` "Plan 4, Step 5 (session 2)". Env is down. Next: `env up` on
  Chirper, then retry `futago port 'GET /login'` (about `$1`–`2`, starts from the committed attempt-1 output), report
  its spend, then the rest of the auth group within the user's `$25` cap for the group (`$1.96` already spent on it).

- Handoff (session 3, 2026-12-11, spend `$0.93`, plan total `$2.89` of `$40`, auth group `$2.89` of `$25`): `GET /login`
  retry ready in 1 attempt (`$0.93`), committed without hand edits; signed-in probe matches, guest probe differs only by
  the Vite tags. `setup-chirper.sh` now copies PHP's `APP_NAME` and links PHP's Vite build into chirper-next. Details in
  `FINDINGS.md` "Plan 4, Step 5 (session 3)". Env is down. Next (`$0`, tool): a Laravel-PHP-format `vite` template
  function in `futago_laravel::FutagoServiceProvider` (preload/modulepreload, absolute URLs from the request root),
  re-check Chirper guest `GET /login`, then Ping CRM `81/81` and RealWorld `58/58`; then, with the user's go, port the
  rest of the auth group (`POST /login` next) within the `$25` cap.

- Handoff (session 4, 2026-12-11, spend `$0`, plan total `$2.89` of `$40`, auth group `$2.89` of `$25`): `vite` in
  Laravel PHP's format added to `futago_laravel` (`src/vite.rs`, registered by `FutagoServiceProvider`); Chirper guest
  `GET /login` Vite tags now identical to PHP. Ping CRM `81/81`, RealWorld `58/58` unchanged. Guest `GET /login` still
  differs on boolean attributes (`required="required"` in PHP, `required` in laravel-rust's `attributes()`), a
  framework difference on every Blade component. Details in `FINDINGS.md` "Plan 4, Step 5 (session 4)". Env is down.
  **The user chose (2026-12-11) an `attributes()` override in `futago_laravel`** (Blade's `ComponentAttributeBag`
  output, registered by `FutagoServiceProvider` like `vite`), not a port convention. Next: build it at `$0`, re-check guest `GET /login` on held-out; then, with the user's go, `futago port 'POST
  /login'` within the `$25` cap.

- Handoff (session 5, 2026-12-11, spend `$0`, plan total `$2.89` of `$40`, auth group `$2.89` of `$25`): `attributes()`
  with Blade's boolean attributes added to `futago_laravel` (`src/attributes.rs`, wraps laravel-rust's own, registered
  by `FutagoServiceProvider`); Chirper held-out guest and signed-in `GET /login` both match. Ping CRM `81/81`,
  RealWorld `58/58` unchanged. Details in `FINDINGS.md` "Plan 4, Step 5 (session 5)". Env is down. Next: with the
  user's go, `env up` on Chirper and `futago port 'POST /login'` (about `$1`–`2`), then the rest of the auth group
  within the `$25` cap.

- Handoff (session 6, 2026-12-11, paused by the user): `env up` on Chirper, then `futago port 'POST /login'` started
  and was stopped by the user during attempt 1/3. No port report was written, so this attempt's spend is unknown;
  check the Claude usage page before the retry. The attempt left uncommitted edits (406 lines) in
  `apps/chirper-next/src/http/handlers/authenticated_session.rs`, `src/routes/web.rs` and
  `tests/authenticated_session.rs`; the generator refuses a dirty tree. The port's Kekkai scope is still declared
  (widened to `PLAN.md` for this note): run `kekkai scope clear` first. Env is down. Next: the user decides whether to
  drop these edits (`git checkout -- apps/chirper-next`) or commit them as "attempt 1, interrupted", then `env up` and
  retry `futago port 'POST /login'`.

- Handoff (session 6 continued, 2026-12-14, spend `$2.56` plus the interrupted run, plan total `$5.45` of `$40`, auth
  group `$5.45` of `$25`): `POST /login` ported (1 attempt, blocked only by a convention-check false positive, fixed at
  `$0`) and a session-cookie collision in `setup-chirper.sh` fixed at `$0`. Chirper held-out `9/68`, `POST /login`
  `3/3`, `GET /login` `2/2`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 6)". Env is down. Open, by the user's
  choice (2026-12-14): Rust's `GET /login` keeps its form state in the Rust session, not PHP's (a visitor with a PHP
  session cookie may get `419`); recorded, not fixed for now. Next: with the user's go, `env up` on Chirper and `futago port 'POST /logout'`, then the
  rest of the auth group within the `$25` cap.

- Handoff (session 6, `POST /logout`, 2026-12-14, spend `$1.16`, plan total `$6.61` of `$40`, auth group `$6.61` of
  `$25`, both without the interrupted run): `POST /logout` ported, blocked by one real convention hit (inline JSON
  body), fixed by hand at `$0` with `abort!(401)`. Chirper held-out `11/68`; `POST /logout` `2/2`, login routes still
  match. Details in `FINDINGS.md` "Plan 4, Step 5 (session 6, `POST /logout`)". Env is down. Tool gap noted, not
  fixed: a convention failure ends the port after 1 attempt instead of retrying with the violation. Next: with the
  user's go, `futago port 'GET /register'`, then `POST /register`, the password-reset and confirm-password routes,
  within the `$25` cap.
- Handoff (session 6, `GET /register`, 2026-12-14, spend `$0.58`, plan total `$7.19` of `$40`, auth group `$7.19` of
  `$25`, both without the interrupted run): `GET /register` ready in 1 attempt, no hand edit; `2/2` held-out, guest
  HTML identical to PHP's by hand comparison. Chirper held-out `13/68`. Details in `FINDINGS.md`. Env is down. Next:
  with the user's go, `futago port 'POST /register'`, then the password-reset and confirm-password routes, within the
  `$25` cap.
- Handoff (session 6, `POST /register`, 2026-12-14, spend `$2.14`, plan total `$9.33` of `$40`, auth group `$9.33` of
  `$25`, both without the interrupted run): `POST /register` blocked by the generator on the verification email
  (output committed unedited); replay matches `4/4` held-out with row diff. Chirper held-out `17/68`. Details in
  `FINDINGS.md`. Env is down. **The user chose (2026-12-14) the helper in `futago_laravel`**: a PHP-compatible
  signed URL (`URL::temporarySignedRoute`: `expires` plus HMAC-SHA256 of the full URL with `APP_KEY`, `sha1` of the
  email as `{hash}`, PHP's `auth.verification.expire` default 60 min) and `VerifyEmail`'s notification sent through the
  app's mailer, registered by `FutagoServiceProvider`; then wire it into `registered_user::store` ($0, by hand or a
  port retry), re-check the Chirper replay, Ping CRM `81/81`, RealWorld `58/58`. Then the password-reset and
  confirm-password routes, within the `$25` cap. First action: read PHP's `URL::temporarySignedRoute`/`hasValidSignature`
  and `VerifyEmail::verificationUrl` in `apps/chirper-legacy/vendor`, and bento for laravel-rust's mail API.

- Handoff (session 7, verification email, 2026-12-14, spend `$0`, plan total `$9.33` of `$40`, auth group `$9.33` of
  `$25`, both without the interrupted run): `futago_laravel::verify_email` (PHP-signed link, PHP's mail) is built, and
  Chirper's `POST /register` sends it. PHP's `URL::hasValidSignature` accepts the Rust link. Chirper held-out `17/68`,
  `POST /register` `4/4`; Ping CRM `81/81`, RealWorld `58/58`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 7,
  verification email)". Env is down. Next: with the user's go, `env up` on Chirper and `futago port 'GET
  /forgot-password'`, then `POST /forgot-password`, `GET /reset-password/{token}`, `POST /reset-password` and
  `GET|POST /confirm-password`, within the `$25` cap. The generator noted that the session, CSRF and back-with-errors
  code repeats in `authenticated_session.rs` and `registered_user.rs`: it should be shared before the password routes.
- Handoff (session 8, 2026-12-14, spend `$0.62`, plan total `$9.95` of `$40`, auth group `$9.95` of `$25`, both
  without the interrupted run): by the user's choice, the duplicated session, CSRF and back-with-errors code is now
  `futago_laravel::legacy_form` (`verify_csrf`, `respond`, `previous_url`, `back_with_errors`, `unauthenticated`), used by
  Chirper's login and register handlers and named in the Blade port prompt ($0; Ping CRM `81/81`, RealWorld `58/58`).
  Then `GET /forgot-password` ported in 1 attempt (`$0.62`), no hand edit, `2/2` held-out. Chirper held-out `19/68`.
  Details in `FINDINGS.md` "Plan 4, Step 5 (session 8, ...)". Env is down. Next: with the user's go, `env up` on
  Chirper and `futago port 'POST /forgot-password'` (sends PHP's reset-link mail: check whether `futago_laravel` needs
  a `ResetPassword` notification like `verify_email`), then `GET /reset-password/{token}`, `POST /reset-password`,
  `GET|POST /confirm-password`, within the `$25` cap. Restart the env after each port before replaying.
- Handoff (session 9, 2026-12-14, spend `$1.13`, plan total `$11.08` of `$40`, auth group `$11.08` of `$25`, both
  without the interrupted run): by the user's choice, `futago_laravel::reset_password` (PHP's `Password::sendResetLink`:
  token row, throttle, `ResetPassword` mail) built first at `$0`; then `POST /forgot-password` ported in 1 attempt
  (`$1.13`) using it, with a one-line hand fix (`Redirect::back()` for a guest in a Rust session). `4/4` held-out, auth
  group `19/19`; Chirper held-out `23/68`. PHP's `POST /reset-password` accepts the token Rust mails. Ping CRM `81/81`,
  RealWorld `58/58`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 9, ...)". Env is down. Next: with the user's go,
  `env up` on Chirper and `futago port 'GET /reset-password/{token}'`, then `POST /reset-password` (it must check the
  bcrypt token row and its 60 min expiry, as PHP's broker does) and `GET|POST /confirm-password`, within the `$25`
  cap. The port's own `is_signed_in` may want to move to `legacy_auth` first if the next ports repeat it.
- Handoff (session 10, 2026-12-14, spend `$1.14`, plan total `$12.22` of `$40`, auth group `$12.22` of `$25`, both
  without the interrupted run): `GET /reset-password/{token}` ported in 1 attempt, no hand edit, `3/3` held-out; guest
  page identical to PHP's by hand. Chirper held-out `26/68`, coverage `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5
  (session 10, ...)". Env is down. Run `chirper-next` tests with `DATABASE_URL` and `FUTAGO_TEST_DATABASE_URL` set to
  `postgres://pingcrm:pingcrm@127.0.0.1:5432/chirper_test`. Next: with the user's go, `env up` on Chirper and
  `futago port 'POST /reset-password'` (about `$1`–`2`; it must check the bcrypt token row and its 60 min expiry, as
  PHP's broker does: a `futago_laravel::reset_password` reset function may be wanted first, like `send_reset_link`),
  then `GET|POST /confirm-password`, within the `$25` cap. Restart the env after each port before replaying.
- Handoff (session 11, 2026-12-15, spend `$1.41`, plan total `$13.63` of `$40`, auth group `$13.63` of `$25`, both
  without the interrupted run): by the user's choice, `futago_laravel::reset_password::reset` (PHP's `Password::reset`
  with Breeze's callback) built first at `$0`; then `POST /reset-password` ported in 2 attempts (`$1.41`; attempt 1 only
  a convention false positive on a flashed `json!`), no hand edit to the port. One `$0` tool fix in the helper:
  `updated_at` touched only when `users` has it (Chirper's has not; Rust answered `500` on a valid token, missed by the
  port's tests, which build their own `users` table). `4/4` held-out; valid, wrong and expired token identical to PHP by
  hand. Chirper held-out `30/68`, coverage `70/79`; Ping CRM `81/81`, RealWorld `58/58`. Details in `FINDINGS.md`
  "Plan 4, Step 5 (session 11, ...)". Env is down. Next: with the user's go, `env up` on Chirper and `futago port 'GET
  /confirm-password'`, then `POST /confirm-password` (about `$1`–`2` each), within the `$25` cap; that ends the auth
  group. Restart the env after each port before replaying.
- Handoff (session 12, 2026-12-15, spend `$2.62`, plan total `$16.25` of `$40`, auth group `$16.25` of `$25`, both
  without the interrupted run): `GET /confirm-password` (`$1.42`) and `POST /confirm-password` (`$1.20`) ported in 1
  attempt each, no hand edit, `2/2` held-out each; correct and wrong password identical to PHP by hand. **Auth group
  done.** Chirper held-out `34/68`, coverage `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 12, ...)". Env
  is down. Left: 13 routes (chirps 5, profile 4, verify-email 3, `GET /` and `GET /dashboard`) plus `GET
  /storage/{path}`; at about `$1.3` per route they need about `$18`, and `$23.75` of the `$40` plan budget is left.
  Next: the user decides (1) whether to build `futago_laravel::legacy_auth::current_user` first at `$0` (the signed-in
  user lookup now exists in three forms, and every route left is `auth`), and (2) the next group and its cap (the `$25`
  yes covered the auth group only); then `env up` on Chirper and port it.
- Handoff (session 13, 2026-12-15, spend `$0`, plan total `$16.25` of `$40`): **the user chose (2026-12-15)** (1) to
  build `futago_laravel::legacy_auth::current_user` first and (2) the chirps group next, **with a `$10` cap** (5
  routes, about `$7` at `$1.3` per route; stop and ask past `$10`). (1) is done at `$0`: `current_user` (signed
  identity, PHP session user, remember cookie; app passes `find` and a `remember_token` accessor) replaces the five
  Chirper copies and is named in the Blade port prompt. Chirper held-out `34/68` unchanged (auth routes all match),
  Ping CRM `81/81`, RealWorld `58/58`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 13, ...)". Env is down.
  Next: `env up` on Chirper and `futago port 'GET /chirps'` (the user's yes covers the chirps group up to `$10`), then
  `POST /chirps`, `GET /chirps/{chirp}/edit`, `PUT|PATCH /chirps/{chirp}`, `DELETE /chirps/{chirp}`; report the spend
  after `GET /chirps`. Restart the env after each port before replaying.

- Handoff (session 14, 2026-12-15, spend `$1.89`, plan total `$18.14` of `$40`, chirps group `$1.89` of `$10`):
  `GET /chirps` ported in 1 attempt, no hand edit (it set the signed-in layout and navigation), `2/2` held-out. Chirper
  held-out `36/68`, coverage `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 14, ...)". Env is down. Next:
  `env up` on Chirper and `futago port 'POST /chirps'`, then `GET /chirps/{chirp}/edit`, `PUT|PATCH /chirps/{chirp}`,
  `DELETE /chirps/{chirp}` (about `$1.3` each, within the `$10` cap). Restart the env after each port before replaying.

- Handoff (session 15, 2026-12-15, spend `$1.91`, plan total `$20.05` of `$40`, chirps group `$3.80` of `$10`):
  `POST /chirps` ported in 1 attempt, no hand edit (with the `ChirpCreated` mail to the other users), `4/4` held-out.
  Chirper held-out `40/68`, coverage `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 15, ...)". Env is down.
  Next: `env up` on Chirper and `futago port 'GET /chirps/{chirp}/edit'`, then `PUT|PATCH /chirps/{chirp}`,
  `DELETE /chirps/{chirp}` (about `$1.3`–`1.9` each, within the `$10` cap). Restart the env after each port before
  replaying.

- Handoff (session 16, 2026-12-15, spend `$1.15`, plan total `$21.20` of `$40`, chirps group `$4.95` of `$10`):
  `GET /chirps/{chirp}/edit` ported in 1 attempt, no hand edit, `3/3` held-out. Chirper held-out `42/68`, coverage
  `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 16, ...)". Env is down. Next: `env up` on Chirper and
  `futago port 'PUT|PATCH /chirps/{chirp}'`, then `DELETE /chirps/{chirp}` (about `$1.2`–`1.9` each, within the `$10`
  cap). Restart the env after each port before replaying.

- Handoff (session 17, 2026-12-15, spend `$0.98`, plan total `$22.18` of `$40`, chirps group `$5.93` of `$10`):
  `PUT|PATCH /chirps/{chirp}` ported in 1 attempt, no hand edit, `5/5` held-out. Chirper held-out `45/68`, coverage
  `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 17, ...)". Env is down. Next: `env up` on Chirper and
  `futago port 'DELETE /chirps/{chirp}'` (about `$1`–`1.9`, within the `$10` cap; that ends the chirps group), then
  restart the env before replaying.

- Handoff (session 18, 2026-12-15, spend `$0.73`, plan total `$22.91` of `$40`, chirps group `$6.66` of `$10`):
  `DELETE /chirps/{chirp}` ported in 1 attempt, no hand edit, `3/3` held-out. **Chirps group done** (5 routes, all at
  full held-out parity). Chirper held-out `48/68` (`70.6 %`), coverage `70/79`. Details in `FINDINGS.md` "Plan 4, Step
  5 (session 18, ...)". Env is down. Left: 9 routes (profile 4, verify-email 3, `GET /`, `GET /dashboard`) plus `GET
  /storage/{path}`; at about `$1.3` per route they need about `$12`, and `$17.09` of the `$40` plan budget is left.
  Next: the user picks the next group and its cap (the `$10` yes covered the chirps group only); then `env up` on
  Chirper and port it, restarting the env after each port before replaying.

- Handoff (session 19, 2026-12-15, spend `$1.80`, plan total `$24.71` of `$40`, profile group `$1.80` of `$7`): **the
  user chose (2026-12-15) the profile group next, with a `$7` cap** (`GET|PATCH|DELETE /profile`, `PUT /password`;
  stop and ask past `$7`). `GET /profile` ported in 1 attempt, no hand edit (it added the layout's optional `header`
  slot and the profile partials), `2/2` held-out. Chirper held-out `50/68` (`73.5 %`), coverage `70/79`. Details in
  `FINDINGS.md` "Plan 4, Step 5 (session 19, ...)". Env is down. Next: `env up` on Chirper and `futago port 'PATCH
  /profile'`, then `PUT /password`, `DELETE /profile` (about `$1.3`–`1.8` each, within the `$7` cap). Restart the env
  after each port before replaying. `cargo` is not on this shell's `PATH`: prefix `PATH=$HOME/.cargo/bin:$PATH`.

- Handoff (session 20, 2026-12-15, spend `$1.14`, plan total `$25.85` of `$40`, profile group `$2.94` of `$7`):
  `PATCH /profile` ported in 1 attempt, no hand edit, `4/4` held-out. Chirper held-out `54/68` (`79.4 %`), coverage
  `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 20, ...)". Env is down. Next: `env up` on Chirper and
  `futago port 'PUT /password'`, then `DELETE /profile` (about `$1.1`–`1.8` each, within the `$7` cap). Restart the env
  after each port before replaying. The binary is `target/debug/futago` (package `futago-cli`); app tests need
  `DATABASE_URL` and `FUTAGO_TEST_DATABASE_URL` set to the compose `chirper_test`. `futago port` replaces the
  session's kekkai scope: widen it back to `PLAN.md` and `FINDINGS.md` before writing the handoff.

- Handoff (session 21, 2026-12-16, spend `$1.50`, plan total `$27.35` of `$40`, profile group `$4.44` of `$7`):
  `PUT /password` ported in 1 attempt, no hand edit, `2/2` held-out. Chirper held-out `56/68` (`82.4 %`), coverage
  `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 21, ...)". Env is down. Next: `env up` on Chirper and
  `futago port 'DELETE /profile'` (about `$1.1`–`1.8`, within the `$7` cap: `$2.56` left; it ends the profile group),
  then restart the env before replaying. Test DB URL: `postgres://pingcrm:pingcrm@127.0.0.1:5432/chirper_test`.

- Handoff (session 22, 2026-12-16, spend `$1.51`, plan total `$28.86` of `$40`, profile group `$5.95` of `$7`):
  `DELETE /profile` ported in 1 attempt, no hand edit, `2/2` held-out. **Profile group done** (4 routes, all at full
  held-out parity). Chirper held-out `58/68` (`85.3 %`), coverage `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5
  (session 22, ...)". Env is down. Left: 5 routes (verify-email group: `GET /verify-email`, `GET
  /verify-email/{id}/{hash}`, `POST /email/verification-notification`; plus `GET /`, `GET /dashboard`) and `GET
  /storage/{path}`; at about `$1.5` per route about `$7.5`, with `$11.14` of the plan budget left. Reaching `95 %`
  needs most of them (10 misses on 68). Next: the user picks the next group and its cap (the `$7` yes covered the
  profile group only); then `env up` on Chirper and port it, restarting the env after each port before replaying.

- Handoff (session 23, 2026-12-16, spend `$0.93`, plan total `$29.79` of `$40`, last-routes group `$0.93` of `$9`):
  **the user chose (2026-12-16) the last five routes with a `$9` cap** (`GET /verify-email`, `GET
  /verify-email/{id}/{hash}`, `POST /email/verification-notification`, `GET /`, `GET /dashboard`; stop and ask past
  `$9`). `GET /verify-email` ported in 1 attempt, no hand edit, `2/2` held-out. Chirper held-out `60/68` (`88.2 %`),
  coverage `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 23, ...)". Env is down. Next: `env up` on
  Chirper and `futago port 'GET /verify-email/{id}/{hash}'`, then `POST /email/verification-notification`, `GET /`,
  `GET /dashboard` (about `$1`–`1.8` each, within the `$9` cap). Restart the env after each port before replaying;
  the totals come from `futago score`.

- Handoff (session 24, 2026-12-16, spend `$2.09`, plan total `$31.88` of `$40`, last-routes group `$3.02` of `$9`):
  `GET /verify-email/{id}/{hash}` ported in 2 attempts (attempt 1 failed only the handler-name convention check), no
  hand edit, `3/3` held-out. Chirper held-out `63/68` (`92.6 %`), coverage `70/79`. Details in `FINDINGS.md` "Plan 4,
  Step 5 (session 24, ...)". Env is down. Next: `env up` on Chirper and `futago port 'POST
  /email/verification-notification'`, then `GET /`, `GET /dashboard` (about `$1`–`2.1` each, `$5.98` left in the `$9`
  cap); `95 %` needs 2 more of the 5 missing records. Restart the env after each port before replaying.

- Handoff (session 25, 2026-12-16, spend `$1.03`, plan total `$32.91` of `$40`, last-routes group `$4.05` of `$9`):
  `POST /email/verification-notification` ported in 1 attempt, no hand edit, `2/2` held-out. Chirper held-out `65/68`
  (`95.6 %`, past the `95 %` target), coverage `70/79`. The port copied `verify_email.rs`'s private rate-limit helpers
  (a `futago_laravel` gap, noted in `FINDINGS.md` "Plan 4, Step 5 (session 25, ...)"). Env is down. Step 5 is not done
  until all portable routes are ported. Next: `env up` on Chirper and `futago port 'GET /dashboard'`, then `GET /`
  (about `$1`–`2` each, `$4.95` left in the `$9` cap). Restart the env after each port before replaying.

- Handoff (session 26, 2026-12-16, spend `$0.90`, plan total `$33.81` of `$40`, last-routes group `$4.95` of `$9`):
  `GET /dashboard` ported in 1 attempt, no hand edit, `1/1` held-out. Chirper held-out `66/68` (`97.1 %`), coverage
  `70/79`. Details in `FINDINGS.md` "Plan 4, Step 5 (session 26, ...)". Env is down. Next: ask the user's yes, then
  `env up` on Chirper and `futago port 'GET /'` (about `$1`–`2`, `$4.05` left in the `$9` cap), the last portable
  route; restart the env after the port before replaying. App tests need `DATABASE_URL` and
  `FUTAGO_TEST_DATABASE_URL` on `chirper_test`.

- Handoff (session 27, 2026-12-16, spend `$1.62`, plan total `$35.43` of `$40`, last-routes group `$6.57` of `$9`):
  `futago port` now names the site root's handler `home` (tool gap, `$0`, `crates/futago-cli/src/port.rs`). `GET /`
  ported in 1 attempt with one hand edit (dark SVG `<path>` tags end with `/>` in PHP; generator cause). **Step 5
  done**: every portable Chirper route ported, held-out `68/68` (`100 %`), coverage `70/79`; Ping CRM `81/81` and
  RealWorld `58/58` still hold. Details in `FINDINGS.md` "Plan 4, Step 5 (session 27, ...)". Env is down. Next: Step
  6, starting with a fresh `env up` on Chirper, replay and score, then the comparison with RealWorld in `FINDINGS.md`
  (`$0`, no port run). Never pipe `replay --allow-writes` into `head`: write it to a file.

## Step 6: Result
- Goal: measure and record the third app and compare it with RealWorld.
- Done when: fresh `env up`, held-out replay with `--allow-writes` and `futago score` give the third app at least
  `95 %`; Ping CRM `81/81` and RealWorld routes `56/56` still hold; `FINDINGS.md` records parity, coverage, spend per
  route against RealWorld's `$1.47`, the number and kind of hand fixes against RealWorld's, active time, and what is
  left for a fourth app.
- Handoff (session 28, 2026-12-16, spend `$0`, plan total `$35.43` of `$40`): **Step 6 done, Plan 4 done.** Fresh
  `env up` and held-out `replay --allow-writes` + `score`: Chirper `68/68` (`100 %`), Chirper routes `67/67`, coverage
  `70/79`; Ping CRM `81/81`, coverage `122/139`; RealWorld `58/58`, coverage `77/79`. Chirper cost `$1.42` per route
  (RealWorld `$1.47`), 21 of 25 routes unedited, 4 small hand edits. `FINDINGS.md` "Plan 4, Step 6" has the comparison
  table, active time (not timed; about 26 h by commit spans) and the list left for a fourth app. Checks pass (205
  workspace tests). Env is down.
- Decision (the user, 2026-12-16): go on with a fourth app to prove the pipeline runs unattended. Next session: archive
  Plan 4 to `docs/plans/04-third-app.md` and write Plan 5: first close the gaps listed in `FINDINGS.md` "Plan 4, Step
  6" (`$0`), then a fourth app (larger, 50+ routes, with features the first three lacked: uploads, queued jobs,
  Livewire or API resources) ported with the tool frozen, measuring routes at parity and hand work. The fourth app's
  port budget is still to be set by the user (about `$70` for 50 routes at `$1.4`).
