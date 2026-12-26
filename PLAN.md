# Plan 5: close the Chirper gaps, then a fourth app with the tool frozen

Plan 4 (`docs/plans/04-third-app.md`, Steps 1–6) ported Chirper (Laravel 12, Blade, Breeze auth): 25/25 routes served
by Rust, held-out `68/68` (`100 %`), coverage `70/79`, `$35.43` of port spend (`$1.42` per route), hand edits on 4
routes; Ping CRM `81/81` (coverage `122/139`) and RealWorld `58/58` (coverage `77/79`) still hold. The user decided
(2026-12-16) to go on with a fourth app to prove the pipeline runs unattended. This plan first closes the gaps
`FINDINGS.md` "Plan 4, Step 6" lists (`$0`), then ports a larger fourth app with `crates/` and `templates/` frozen,
and measures how many routes reach parity with no hand edit.

## How to run this plan

- One step per session: take the first step whose "Done when" fails, do only that step, write its Handoff, stop.
- Start each session from this file, `README.md`, `docs/development.md` (the former README) and `FINDINGS.md` only.
- Before editing, ask the user to run `kekkai scope clear`, then declare the step's scope with kekkai.
- Every step ends with `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --all --check`, `cargo test --workspace` (plus `cargo test` in each touched app under `apps/`) and a run
  in the real apps, not only unit tests.
- App configs: `futago.toml` (Ping CRM), `FUTAGO_CONFIG=futago.realworld.toml`, `FUTAGO_CONFIG=futago.chirper.toml`.
  Run `env down` with the previous app's config before switching apps. After any change to `crates/` or
  `templates/`, Ping CRM keeps held-out `81/81`, RealWorld `58/58` and Chirper `68/68`.
- Never pipe `replay --allow-writes` into `head`: write it to a file.
- Port budget: Steps 1–3 spend `$0`. The fourth app's budget is set by the user in Step 3, once its route count is
  known (about `$1.4` per route so far). Every paid run still needs the user's explicit yes, with its estimate,
  before it starts. Each Handoff records the run's spend and the plan's running total. Commit before a port run: the
  generator refuses a dirty tree.
- Tool freeze: from the end of Step 3 until Step 5 is done, nothing under `crates/`, `templates/`, `scripts/` or the
  phpgraph checkout changes. A tool gap found during the port is recorded in `FINDINGS.md` (route, cause, the fix it
  would need) and worked around in the app only, as a counted hand edit.
- Stop the session when Claude usage reaches 80% of the credit, at a clean point, after writing the Handoff.

## Step 1: Coverage gaps
- Goal: `futago score` and `futago corpus` count and probe what Chirper's score left out.
- Work: `route_facts` reads `$this->authorizeResource(Model::class, 'param')` in a controller constructor (the
  resource methods it maps), `Gate::authorize`, `$this->authorize` and the `can:` middleware as `authorize`; the
  corpus sends each `guest` route an anonymous probe (its page or redirect is compared, no longer checked by hand)
  next to the signed-in one; a route with the `signed` middleware gets a probe carrying a valid signature for the
  app's `APP_KEY` and a fixed expiry.
- Done when: Chirper's score counts the `ChirpController` edit, update and destroy as authorizing (owner `2xx` and
  `403` in the denominator); the 7 `guest` routes' anonymous `2xx` and the signed-in `2xx` of `GET
  /verify-email/{id}/{hash}` are covered; new Chirper coverage and held-out recorded (target: held-out at least `95
  %`, any mismatch explained); Ping CRM `81/81` and RealWorld `58/58` with their coverage unchanged or the change
  recorded and explained. Spend `$0`.
- Handoff (2026-12-17): done, spend `$0` (plan total `$0`). Chirper held-out `75/76` (`98.7 %`), coverage `84/85`
  (was `70/79`), 3 routes authorizing; the mismatch is a Chirper whitespace gap the new owner probe exposed (Blade trims
  `$slot`, the Rust `dropdown_link` macro does not trim `caller()`), not fixed. Ping CRM `82/82`, coverage `123/139`;
  RealWorld `58/58`, `77/79`; both explained in `FINDINGS.md` "Plan 5, Step 1". Decision taken: a write counts as
  allowed on `2xx` or `3xx`. Pending for the user: fix the Chirper `caller()` trim now (a counted hand edit) or leave
  it. Files: `crates/futago-cli/{Cargo.toml,src/corpus.rs,src/score.rs}`, `Cargo.lock`, `futago.chirper.toml`,
  `README.md`, `FINDINGS.md`. Step 2's done-when keeps "Chirper held-out as Step 1 recorded" (`75/76`). Next: Step 2,
  first action `grep -rn 'fn sha1_hex\|fn too_many_attempts\|fn add_limit_headers' apps/chirper-next/src`; export
  `PATH="$HOME/.cargo/bin:$PATH"` first in this shell.

## Step 2: Shared layer, generator tests and setup
- Goal: the generator's own tests catch what replay caught in Chirper, and the setup stops failing silently.
- Work: move `sha1_hex`, `too_many_attempts` and `add_limit_headers` from `apps/chirper-next`
  (`verify_email.rs`, `email_verification_notification.rs`) into `futago_laravel` next to `RateLimiter`, and switch
  the app to them; `futago port` stores the PHP answer of each route's corpus probes and the generated test compares
  the page's exact bytes with it; generated tests build their tables from the app's test database schema (the one
  `setup-<app>.sh` loads, such as `chirper_test`) instead of their own `CREATE TABLE`; `cargo test` in an app finds
  `DATABASE_URL` and `FUTAGO_TEST_DATABASE_URL` without `futago port` (the app's `.env.testing` or the scaffold
  writes them from the config); every script and `env` command that needs `cargo` fails with its name when it is
  missing, even in a background shell.
- Done when: `grep` finds none of the three helpers defined in `apps/chirper-next` (count recorded); a unit test shows
  a generated test failing on a one-byte page difference (the `GET /` `/>` case) and on a column its table lacks
  (the `updated_at` case); `cargo test` in `apps/chirper-next` passes from a plain shell; a shell without `cargo` on
  `PATH` gets an error naming `cargo`; Ping CRM `81/81`, RealWorld `58/58`, Chirper held-out as Step 1 recorded.
  Spend `$0`.
- Handoff (2026-12-17): done, spend `$0` (plan total `$0`). Helpers in `futago_laravel::legacy_rate_limiter`
  (Chirper count `6` → `0`); `futago env testing` writes `.env.testing` and `tests/php/schema.sql`, plain `cargo
  test` in `chirper-next` passes (206); `futago port` stores the PHP answers of the route's train reads under
  `tests/php/<route>/` and has `--dry-run` ($0: preflight, answers, prompt); `php_page::assert_same` compares as
  replay does (decision: not raw bytes, Blade indentation would fail it; the `/>` case is still caught, shown on the
  real `GET /`); `tests/legacy_schema.rs` shows the `updated_at` case; missing `cargo` is named by `env up` and
  `port`. Ping CRM `82/82`, RealWorld `58/58`, Chirper `75/76`, coverage unchanged. Details in `FINDINGS.md` "Plan 5,
  Step 2". Still pending for the user: fix the Chirper `caller()` trim (a counted hand edit) or leave it. Files:
  `crates/futago-{laravel,cli,diff}`, `templates/laravel-rust-app/{src/lib.rs,src/testing.rs,tests/php/schema.sql}`,
  `apps/chirper-next/{src,tests}`, the apps' `Cargo.lock`, `.gitignore`, `README.md`, `FINDINGS.md`. Next: Step 3,
  first action: shortlist the candidate apps (it needs the user's choice and budget); `futago port <route>
  --dry-run` is the $0 check of a route before a paid run.

## Step 3: Choose the fourth app and freeze the tool
- Goal: a larger app with features the first three lacked, and a tool that will not change while it is ported.
- Work: shortlist 2–3 open-source Laravel apps with 50+ routes and at least two of: file uploads, queued jobs,
  Livewire, API resources (`JsonResource`); each with its phpgraph route count, `futago assess` portability and
  packages kept on PHP, licence, Laravel version and setup cost. The user picks one and sets its port budget. Write
  its `futago.<app>.toml` and `scripts/setup-<app>.sh`, `env up`, `futago corpus`, baseline `futago score`, `futago
  scaffold`. Fix only what keeps the app from running under `env` or being measured (no generator change). Then tag
  the frozen tool (`git tag plan5-freeze`).
- Done when: the user's choice and budget are recorded in `FINDINGS.md`; the PHP side answers its corpus under `env
  up`; baseline held-out and coverage recorded with the port estimate against the budget; the `plan5-freeze` tag
  exists and `git diff plan5-freeze -- crates templates scripts` is empty. Spend `$0`.
- Handoff (2026-12-17): done, spend `$0` (plan total `$0`). Fourth app **koel** (MIT, Laravel 13, Vue SPA over a
  JSON API, Sanctum), user's choice after solidtime was dropped (UUID users; the tool keys users by `u64`); **budget
  `$290`**; Chirper `caller()` gap left open (baseline `75/76`). Before the freeze: `seeded_column` ranks rows of
  UUID/ULID tables, `routes sync` leaves out the 51 Subsonic `/rest/x{format?}` routes (PHP serves them). Setup:
  `scripts/setup-koel.sh` (`:8014`, image `futago-koel`, seed patch with one Sanctum token per user),
  `futago.koel.toml` (38 packages `port`), `apps/koel-next` scaffolded. Env commands need
  `FUTAGO_CONFIG=futago.koel.toml FUTAGO_ENV_LEGACY_IMAGE=futago-koel`, and `FUTAGO_ENV_REFRESH_TEMPLATE=1` after any
  reseed (the corpus binds the seeded UUIDs). Assess `114/207` portable (92 blocked by `DB::raw` in koel's builders,
  `GET /` unresolved); estimate `114 × $1.42 ≈ $162`. Baseline held-out `32/664` (`4.8 %`), coverage `590/784`
  (`75.3 %`); 15 requests fail on both upstreams (to explain in Step 4). Ping CRM `82/82`, RealWorld `58/58`, Chirper
  `75/76` held. Details in `FINDINGS.md` "Plan 5, Step 3". Tagged `plan5-freeze`. Next: Step 4, first action: `futago
  plan` on koel to order the 114 portable routes into groups, then `futago port <route> --dry-run` on the first group
  and ask the user's yes on its estimate. Open for the user in Step 4: `keep_legacy` for the `/log-viewer/*` routes
  `score` proposes, and whether the 92 raw-SQL routes stay blocked.

## Step 4: Port the fourth app, unattended
- Goal: measure how far the frozen pipeline gets with no help.
- Work: `futago port` route group by route group (one group per session if it does not fit), within the budget,
  after the user's yes on each group's estimate. For each route record in `FINDINGS.md`: runs, spend, whether
  generated code passed its checks and held-out replay unedited, and every hand edit (lines, cause: generator, tool,
  corpus or app quirk). Tool gaps are recorded, not fixed (see "Tool freeze").
- Done when: every portable route has been ported or recorded as failed with its cause; `git diff plan5-freeze --
  crates templates scripts` is empty; held-out replay with `--allow-writes` and score recorded; spend recorded within
  the budget (stop and ask the user before going past it).

- Handoff (2026-12-18, group 1 of the 114 portable routes): spend `$22.78` (plan total `$22.78` of `$290`). 16/16
  routes ready, one commit each; 4/16 at held-out parity with no hand edit; held-out `45/645` (`7.0 %`), coverage
  `590/784`. Decisions: `/log-viewer/*` `keep_legacy`, raw-SQL routes stay blocked. Tool gap 1 (bearer auth: the
  prompt sends the agent to the identity header, so signed-user probes get `401`) costs 11 of the 16 and will cost
  every authenticated route; details in `FINDINGS.md` "Plan 5, Step 4". Pending for the user: whether to add the
  app-only Sanctum guard (`apps/koel-next`, counted hand edits on 11 routes, plus an `AGENTS.md` rule) before group
  2. Runner: `futago port` per route, commit if ready, reset otherwise, stop on `blocked` or a spend cap (portable
  order in `futago plan` restricted to `PORTABLE` routes of `futago assess apps/koel-legacy`). Next action: the
  user's answer on the guard, then group 2 (routes 17–37 of that order, the remaining reads, about `$30`) with
  `--dry-run` first and the user's yes.
- Handoff (2026-12-18, guard): spend `$0` (plan total `$22.78` of `$290`). User chose the app-only Sanctum guard:
  `apps/koel-next/src/http/guards.rs`, swapped into the 6 handler files of the 11 routes, tests on
  `Bearer 1|futago-1`, rule in `apps/koel-next/AGENTS.md`. Held-out `65/645` (`10.1 %`), coverage `590/784`; group 1
  15/16 at parity (4 unedited, 11 with the guard hand edit; `/auth/google/redirect` still one header off). Details in
  `FINDINGS.md` "Plan 5, Step 4". Next action: group 2 (routes 17–37 of the portable order, the remaining reads,
  about `$30`): `futago port <route> --dry-run` on it, then the user's yes on the estimate.
- Handoff (2026-12-18, group 2 paused by the user, resume next week): spend `$20.42` logged (plan total about
  `$43.2` of `$290`; `/api/search` was killed mid-attempt, its part unlogged). Group 2: 12 ready and committed
  unedited (last commit `1430c4b`, `GET /api/users`), 2 failed (`/api/me/passkey-login-options` blocked on
  `cargo fmt`, `/api/one-time-token` attempt cap on the plain-string convention check), tool gaps 4 and 5 recorded
  in `FINDINGS.md` "Plan 5, Step 4". Working tree clean; `git diff plan5-freeze -- crates templates scripts` empty.
  Left in group 2: `GET /api/search`, `/api/playlists`, `/api/browse/folders`, `/demo/new-session`,
  `/auth/google/callback`, `/auth/oidc/callback` (about `$10` at group 2's `$1.70` per route). Runner (rewrite it,
  the scratchpad copy is temporary): per route `FUTAGO_CONFIG=futago.koel.toml FUTAGO_ENV_LEGACY_IMAGE=futago-koel
  cargo run -q -p futago-cli -- port "<route>"`; exit 0 → `git add -A` and commit "Plan 5 Step 4: port koel <route>
  (generated, unedited)"; otherwise save `git diff`, `git checkout -- .`, `git clean -fd apps/koel-next`; stop on
  `blocked`, a usage-limit message or the spend cap. Next action: `env up` for koel, the user's yes on the remaining
  6 routes, run them, then held-out replay with `--allow-writes` and `futago score` for groups 1–2, then group 3
  (the writes) with `--dry-run` and an estimate first.

- Handoff (2026-12-18, group 2 resumed and stopped at the spend cap): 5 of the 6 remaining routes became ready and
  were committed generated and unedited; `/auth/oidc/callback` did not become ready. Group 2 now has 17 ready routes
  and 3 failed routes (the two earlier tool gaps and the OIDC route stopped by the cap); `/demo/new-session` is ready
  but has a held-out mismatch. The resumed batch spent `$10.206650`, `$0.006650` over its approved `$10.20` cap; the
  known Plan 5 total is `$53.406650` plus the unlogged fragment of the earlier `/api/search` attempt. The held-out
  replay for groups 1–2: 664 requests, 87 matched, 577 mismatched, 30 upstream failures, 434 writes; `futago score`
  `85/645` (`13.2 %`), Koel `85/642`, coverage `590/784` (`75.3 %`). Route outcomes and the cap/usage notes are in
  `FINDINGS.md` "Plan 5, Step 4"; no changes under `crates/`, `templates/` or `scripts/`. Next action: group 3 (the
  writes), run `futago port <route> --dry-run` first, give the estimate and wait for the user's yes before any paid
  run. Do not start group 3 in this session.

- Handoff (2026-12-22, group 3 batch 1, killed on low memory): batch spend `$12.13` plus `$0.40` of cap-shim tests
  (plan total about `$65.94` of `$290`). Of the first 20 group 3 routes (user cap `$34`): 15 ready and committed
  unedited (last commit `bb78c8c`), `POST /api/broadcasting/auth` failed (tool gaps 4, 5 and new gap 6), and Claude
  Code killed the run on low system memory during route 17 (`PUT|PATCH /api/playlists/{playlist}/songs/{song}`,
  reset). 76 of the 77 group 3 routes have no stored PHP answers (writes get none, by design). Details in
  `FINDINGS.md` "Plan 5, Step 4". Tree clean; no change under `crates/`, `templates/`, `scripts/`. Not in any group
  yet: `GET /lastfm/callback` (position <= 37, never ported or recorded). Runner: as in group 2, plus a `claude` shim
  first on `PATH` (set `LC_ALL=C`; it sums `total_cost_usd` into a ledger and passes the remaining cap as
  `--max-budget-usd`). Next action: the user's yes to rerun the batch's last 5 routes (route 17 and the 4 not run,
  about `$4` left in the batch's approved `$34`) with memory checked first, then held-out replay with
  `--allow-writes` and `futago score`, then batch 2 with an estimate.

- Handoff (2026-12-22, group 3 batch 1 done): the last 5 routes of batch 1 ran on the user's yes, all ready and
  committed unedited (last commit `93efc66`). Batch 1: 20 of 21 runs ready, `POST /api/broadcasting/auth` failed
  (tool gaps 4, 5, 6). Spend `$18.93` plus `$0.40` of shim tests, plan total about `$72.74` of `$290`. Details in
  `FINDINGS.md` "Plan 5, Step 4". Tree clean; freeze held. The runner now uses the release binary (build
  `cargo build --release -p futago-cli` once, call `./target/release/futago port`), with the `LC_ALL=C` cap shim.
  Group 3 left: 57 routes (from `POST /api/forgot-password`, position 22 of the 77), plus `GET /lastfm/callback`.
  Next action (new session): held-out replay with `--allow-writes` and `futago score` for groups 1–3 so far ($0),
  then batch 2 with an estimate and the user's yes.

- Handoff (2026-12-22, groups 1–3 replay, batch 2 dry-run): spend `$0` (plan total about `$72.74` of `$290`). Fresh
  `env up`, held-out replay with `--allow-writes`: `futago score` **`141/645` (`21.9 %`)**, coverage `590/784`; batch 1
  19 of 20 ready routes at full parity, `DELETE /api/playlists/{playlist}` `2/3`. Batch 2 dry-runs: 20 writes pass;
  `GET /lastfm/callback` recorded failed (tool gap 7: literal `$state` in its probe URL). Details in `FINDINGS.md`
  "Plan 5, Step 4". Freeze held, tree clean. Batch 2 = the 20 group 3 routes from `POST /api/forgot-password`
  (portable order minus committed and recorded routes, positions 6–25), estimate about `$18` (batch 1: `$0.90` per
  route), proposed cap `$20`. Left after it: 36 group 3 routes. Next action: the user's yes on batch 2 and its cap,
  then run it (release binary, `LC_ALL=C` cap shim), replay and score.

- Handoff (2026-12-22, group 3 batch 2): spend `$20.25` (cap `$20`, `$0.25` overrun; plan total about `$92.99` of
  `$290`). 10 of the batch's 20 routes run: 6 ready and committed unedited (last commit `458df4a`), 4 failed (gaps 5,
  6, 8, the flaky `tests/user.rs`, one cut by the cap), 10 not run. Counted hand edit on `GET /api/invitations`
  (3-line clippy fix, `6030b2d`). New tool gap 8 (`blocked` read from the agent's prose). Held-out `158/645`
  (`24.5 %`), coverage `590/784`. Details in `FINDINGS.md` "Plan 5, Step 4". Freeze held, tree clean. Runner change
  (scratchpad): continue past `blocked`; `CARGO_BUILD_JOBS=4`. Cost per route rose to `$2.02` (batch 1 `$0.90`):
  the 46 group 3 routes left (the 10 not run, from `POST /api/me/two-factor`, then the 36 after) would cost about
  `$90`, plus optional retries of the 4 failed routes. Next action: the user's choice of the next batch's size and
  cap (and whether to retry the 4), then run it, replay (about 50 minutes) and score.

- Handoff (2026-12-22, group 3 batch 3): spend `$14.98` (cap `$22`; plan total about `$107.97` of `$290`). The 10
  routes batch 2 never ran (from `POST /api/me/two-factor`) are all ready in 1 run each and committed unedited (last
  commit `7ee1055`), `$1.50` per route. No retry of batch 2's 4 failed routes (user's choice). Details in `FINDINGS.md`
  "Plan 5, Step 4". Freeze held, tree clean. Runner as in batch 2 (scratchpad copy, cap shim with `LC_ALL=C`). Group 3
  left: 36 routes (after `POST /api/playlists/{playlist}/collaborators/invite` in the portable order), about `$54` at
  this batch's rate. Held-out replay after it (fresh `env up`, `--allow-writes`): `futago score` **`186/645`
  (`28.8 %`)**, coverage `590/784`, 7 of the 10 new routes at full parity, no earlier route lost parity. Next action:
  the user's choice of the next batch's size and cap (whether to retry batch 2's 4 failed routes), then run it,
  replay and score.

- Handoff (2026-12-23, group 3 batch 4): spend `$38.27` (cap `$56`; plan total about `$146.24` of `$290`). Of the 36
  routes: 15 ready in 1 run each and committed unedited (`PUT|PATCH /api/playlist-folders/{playlist_folder}` to `PATCH
  /api/me/preferences`, last commit `bfc1d7c`), `POST /api/me` `blocked` (`$1.11`), then the other 20 ended `blocked` at
  `$0`: most likely the Claude usage limit (the session hit it right after), which the runner's grep did not catch.
  Logs in the session scratchpad (lost on reboot). Freeze held, tree clean. Not done: held-out replay and score.
  Next action: rerun the 21 routes from `POST /api/me` (about `$32`, the user's yes first) with a runner that also
  stops on a `blocked` result at `$0`; then fresh `env up`, replay with `--allow-writes`, `futago score`.

- Handoff (2026-12-23, group 3 batch 4 rerun, replay): on the user's choice, the rerun stayed within the `$17.73`
  left of the batch cap: 8 routes run, 6 ready and committed unedited (`POST /api/me` to `POST /api/invitations/accept`,
  last commit `96148f5`), `PUT /api/me/password` `blocked` (`$2.65`, agent reported done: tool gap 8 likely),
  `POST /api/me/two-factor-challenge` cut by the cap (`$0.43`). Batch 4: 21 of 36 ready, spend `$56.23` (cap `$56`,
  `$0.23` overrun); plan total about `$164.20` of `$290`. Held-out replay (fresh `env up`, `--allow-writes`): `futago
  score` **`255/645` (`39.5 %`)**, coverage `590/784`, 30 upstream failures. Freeze held, tree clean. Runner now stops
  on a `blocked` result at `$0`; remember `LC_ALL=C` for any ledger sum. Group 3 left: 13 routes never run (from `POST
  /api/me/passkeys/registration-options`) plus the cap-cut `POST /api/me/two-factor-challenge`, about `$35` at
  `$2.50` per route. Next action: the user's yes and cap for those 14 (and whether to retry `PUT /api/me/password`),
  then run, replay and score.

- Handoff (2026-12-24, group 3 batch 5, Step 4 done): spend `$37.21` (cap `$38`; plan total about `$201.41` of
  `$290`). The 14 routes: 9 ready and committed unedited (last commit `4519f33`), 5 failed: `PUT /api/settings/branding`,
  `POST /api/themes`, `PUT /api/me` (new tool gap 9: no image or sanitizer crate allowed), `POST /api/ai/prompt` (scope
  too large for one handler), `GET /api/embeds/{embed}/{options}` (new tool gap 10: the dry-run leaves files, the port
  refuses the dirty tree). The Claude 5-hour limit cut 2 routes; the `$0` `blocked` stop caught it, they reran within
  the cap. Held-out (fresh `env up`, `--allow-writes`): `futago score` **`286/645` (`44.3 %`)**, coverage `590/784`,
  8 of the 9 new routes at full parity, none lost. Step 4 end state: 114 portable routes run, 99 ready, 15 failed with
  a cause; freeze held; full check list passes (koel-next 586 tests). Details in `FINDINGS.md` "Plan 5, Step 4". Next
  action (Step 5, new session): check Ping CRM `81/81`, RealWorld `58/58`, Chirper `68/68` (`env down` between apps),
  then write the Plan 5 result in `FINDINGS.md`: parity, routes at parity with no hand edit, hand edits per route,
  spend per route, tool gaps 1–10 ranked by the routes they cost. `$0`.

## Step 5: Result
- Goal: say how unattended the pipeline is, and what Plan 6 should fix.
- Done when: fresh `env up`, held-out replay with `--allow-writes` and `futago score` on the fourth app; Ping CRM
  `81/81`, RealWorld `58/58` and Chirper still hold; `FINDINGS.md` records held-out parity, coverage, routes at parity
  with no hand edit (count and `%` of portable routes), hand edits per route against Chirper's 4 of 25, spend per
  route against `$1.42`, and the tool gaps found during the freeze, ordered by the routes they cost.
- Handoff (2026-12-24, Step 5 done, Plan 5 done): spend `$0` (plan total about `$201.41` of `$290`). Earlier apps
  hold (release binary, fresh `env up`, held-out `--allow-writes`): Ping CRM `82/82`, RealWorld `58/58`, Chirper
  `75/76` (the known Step 1 miss); koel `286/645`, coverage `590/784` from Step 4's last replay. koel: 72 of 114
  portable routes at parity with no hand edit (`63.2 %`), hand edits on 12 (Chirper 4 of 25), `$2.03` per ready route
  (Chirper `$1.42`). Gap ranking in `FINDINGS.md` "Plan 5, Step 5": gap 1 (11 routes), 8 (5), 5, 9, 4 (3 each), 6 (2),
  7, 10 (1), 3 and 2 (0). Files touched: `FINDINGS.md`, `PLAN.md`, `README.md`. Pending decision: Plan 6's step order
  (recommendation: Step 3 before Step 2) and where gaps 9 and 10 go. Next action: Plan 6 Step 1, the user's release
  decision (new session).

# Plan 6: fix the tool gaps, then release futago

Starts once Plan 5 Steps 4 and 5 are done: Step 5's ranking of the tool gaps by the routes they cost sets the order of
Steps 3–6 below (Step 1 put the dependencies first, then gaps 1 and 2, and gaps 9 and 10 in Step 5). The tool
freeze (tag `plan5-freeze`) ends with Plan 5. Same rules as "How to run this plan" above:
one step per session, kekkai scope first, the full check list at the end of each step, and Ping CRM `81/81`, RealWorld
`58/58`, Chirper `68/68` held after any change to `crates/` or `templates/`. Paid runs still need the user's yes with
an estimate.

## Step 1: Define the release
- Goal: decide what "release" means: an internal tool for the user, a crates.io package, or a public repository with
  docs; its version number (`0.1.0` today) and which crates ship.
- Done when: a "Release target" paragraph under this heading records the user's decision, and Steps 7–9 are adjusted
  to it. `$0`.
- Release target (decided 2026-12-24): a public GitHub repository with user docs, installed from source (`cargo
  install --git`), not published on crates.io. First version `0.1.0`, tag `v0.1.0`. All five crates ship in the
  repository; only `futago-cli` (the `futago` binary) is the installed product, the others stay internal path crates
  (`publish = false`). Step order: gaps 1 and 2 (11 routes) before gaps 3, 4 and 8, so the old Steps 2 and 3 are
  swapped; gaps 9 and 10 join the convention-checks step. Then, at the user's request, the dependencies step moves to
  Step 2: phpgraph released and every dependency on its latest version before any tool fix.
- Handoff (2026-12-24, Step 1 done): spend `$0`. Release target recorded above; Plan 6 reordered: Step 2
  dependencies (phpgraph release, all dependencies latest), Step 3 prompt and bearer auth, Step 4 outcome
  classification, Step 5 convention checks with gaps 9 and 10; Steps 8–9 adjusted to a public source release. phpgraph:
  `v2.6.0` is out on `origin`, the resource fix `b7f0ae2` is only on its branch. Files touched: `PLAN.md`. Next
  action: Step 2, open the phpgraph PR for `fix/laravel-resource-only-except` (user's yes first), in a new session.

## Step 2: Dependencies first
- Goal: run Plan 6 on released, latest versions before any tool fix: merge phpgraph's `fix/laravel-resource-only-except`
  (`b7f0ae2`, not in `v2.6.0`) upstream and release it; laravel-rust and the bento kit on their latest matching versions
  (bento still declares `0.1.4` against `0.2.0`); Kekkai pinned to its latest release; every Cargo dependency of the
  workspace and of the four Rust apps on its latest release (`cargo update`, then the manifests' version
  requirements); every dependency resolves from a public source (no local `path` outside the workspace), so `cargo
  install --git` works on a fresh machine. The phpgraph PR, its merge and its release tag are outward-facing: the
  user's yes at that time.
- Done when: the phpgraph release is tagged on `origin`; `README.md`'s version table names only released, latest
  versions; `cargo metadata` shows no path dependency outside the workspace; the check list passes and the four apps
  still hold (Ping CRM, RealWorld, Chirper, koel `286/645`). `$0`.
- Decision (2026-12-24): laravel-rust's latest is `0.5.0` (2026-12-22), bento's latest kit `v0.3.0` targets `0.3.0`; the
  user chose to bring bento up to `0.5.0` first, in its own repository, then move futago to `0.5` with a matching kit.
- Handoff (2026-12-24, in progress): spend `$0`. phpgraph: `fix/laravel-resource-only-except` rebased on `v2.6.0`
  (`16795d6`) plus a `2.6.1` commit (`a20de75`: CHANGELOG entry, `server.json`), `composer check` green (470
  tests); on koel the graph drops 14 routes Laravel does not serve (221 → 207) and loses none it serves (against
  `artisan route:list`). PR https://github.com/alpine-ronin/phpgraph/pull/48 open, waiting for the user's merge;
  then tag `v2.6.1` on `origin`, install it in place of `~/.local/bin/phpgraph` (`2.5.0-1-gb7f0ae2` today) and fix
  `README.md`'s phpgraph row. Survey: `cargo metadata` shows no path or git dependency outside the workspace; the
  four apps resolve laravel-rust `0.2.0` (`version = "0.2"`); bento-mcp installed `0.2.0`, bento `origin/main` is
  `v0.3.0`; Kekkai installed `0.1.0`, latest `v0.2.0` (local clone 1 commit behind). Not done: the bento `0.5.0`
  update, the laravel-rust and Kekkai bumps, `cargo update` and manifest bumps, the check list and the four app
  scores. Files touched: `PLAN.md` (phpgraph repository: the branch above).
  - Later the same day: PR #48 merged (`6e17dd4`), tag `v2.6.1` pushed; its macOS arm64 build was cancelled (no
    hosted runner acquired), so the release was published again from Actions (run 51628527085): all 12 assets there
    now; that run's `mcp-registry` job fails on the duplicate 2.6.1 already published, expected. `phpgraph 2.6.1`
    installed from the republished binary (sha256 checked; the old build kept as
    `~/.local/bin/phpgraph-2.5.0-1-gb7f0ae2`), koel graph 207 routes as with the branch; `README.md` row updated.
    bento Step 17 (retarget to 0.5.0) planned in bento's `PLAN.md`, 17.1 done and pushed (`39d851f`, CI green): kit
    pinned to 0.5.0, `one_of` and `JobId` fixed.
  - bento 17.2 done and pushed (`f16cd14`, CI green): 288 citations re-anchored to 0.5.0, no claim changed, no new
    traps (user decision).
  - bento 17.3 done (`6e33dfc`): docs, installers and `bento-mcp` on 0.5.0; `eval/base` synced with the skeleton's
    `v0.5.0` (skills, `AGENTS.md`, sessions migration; user decision); bento checks and `eval/validate.sh` green.
    Tag `v0.5.0` pushed (user decision); release run 51647192773 green, 10 assets (5 binaries); CI green.
  - Next action: install `bento-mcp` 0.5.0 from the release in place of `0.2.0`; then laravel-rust `0.5` in the four
    apps and the templates (laravel-rust's `docs/upgrade.md`, as in bento 17.1: `one_of([..])`, `Option<JobId>`),
    Kekkai `v0.2.0`, `cargo update` and manifest bumps, the check list and the four app scores; in a new session.
  - Done (2026-12-24, Step 2 done): spend `$0`. Installed from their releases (sha256 checked; old binaries kept
    as `~/.local/bin/bento-mcp-0.2.0` and `kekkai-0.1.0`): `bento-mcp 0.5.0`, Kekkai `0.2.0`. laravel-rust `0.5` in
    the four apps, `templates/laravel-rust-app` and `futago-laravel`; fixes the upgrade needed: `db::AssertSqlSafe`
    and `Transaction` (0.3), `RequestGuard::user(&mut Request)` (RealWorld handlers call
    `BearerGuard::user_for_request`), `InputValue` accessors, `Field::request` now private (Ping CRM's organization
    rule reads the user from a hidden `laravel::context` value set by the handler: a `rules` hook would skip the rule
    when another field fails to decode). Parity fixes: `FutagoServiceProvider` maps `TokenMismatch` back to PHP's
    `419` and drops `X-CSRF-Error`; koel's equalizer preset id uppercased (`Ulid` displays lowercase since 0.4).
    Workspace on latest majors: `base64 0.23`, `reqwest 0.13` (`rustls`), `toml 1`, `sqlx 0.9` (`runtime-tokio`;
    `ensure_column` wraps `AssertSqlSafe`, names `&'static str`), `rand 0.10`; Ping CRM `mimalloc 3`; every lock
    updated (only transitive `generic-array`, `matchit` stay behind). `cargo metadata`: no path or git dependency
    outside the workspace. Check list green: workspace clippy, fmt, 215 tests; apps fmt, clippy and tests (Ping CRM
    114, RealWorld 94, Chirper 206, koel 586). Held-out (release binary, fresh `env up`, `--allow-writes`): Ping CRM
    `82/82`, RealWorld `58/58`, Chirper `75/76` (known `caller()` miss), koel `286/645`, coverage `590/784`. The disk
    filled twice (app `target/` up to 71 GB): stale app build output cleaned. Pending decision: Rust `1.101.0` is out,
    `rust-toolchain.toml` pins `1.100.0` (not a Cargo dependency, left as is). Kekkai scope widened for
    `apps/*/database/**` and `crates/futago-proxy/src/store.rs`. Files touched: see the Step 2 commit. Next action:
    Step 3, prompt and bearer auth, in a new session.

## Step 3: Prompt and bearer auth (gaps 1, 2)
- Goal: the port prompt gives the right identity and probe guidance for `auth = "bearer"` (gap 1) and drops the stale
  "`crates/futago-cli/` is temporarily included" line (gap 2).
- Done when: a prompt snapshot test for a bearer app and a session app; `futago port <koel route> --dry-run` shows the
  new text. `$0`.
- Handoff (2026-12-24, Step 3 done): spend `$0`. `agent_prompt` (`crates/futago-cli/src/port.rs`): for `auth =
  "bearer"` the stored answers' `user_id` is "signed in with the `<token_header>` header", and the identity rule
  names the header, the PHP `token_command` that makes `{token}`, "no identity header", the app's own bearer guard
  (`{next}/src`, `AGENTS.md`) or `futago_laravel::bearer::BearerGuard` when there is none, never `identity` or
  `legacy_auth`, and tests that sign in with the token and keep PHP's missing or invalid token answer. Identity apps
  keep "Preserve signed identity behavior." The "temporarily included" clause is gone (gap 2). Snapshot tests
  `bearer_prompt_signs_in_with_the_token_header` and `session_prompt_signs_in_through_the_identity_header` compare
  with `crates/futago-cli/src/snapshots/*.txt` (`FUTAGO_UPDATE_SNAPSHOTS=1` rewrites them; no new dependency). Check
  list green: build, clippy `-D warnings`, fmt, 217 tests. Real run: release `futago port 'GET /api/users' --dry-run`
  on koel prints the new text. Its answers rewrite changed only `host` (`127.0.0.1:8001` → `8014`, the env's port
  today) in 3 committed files, reverted; that's gap 10, Step 5. Not run: the held-out replays of the four apps,
  since the change only touches prompt text that replay never reads (no app or `templates/` change). Gap 1's other
  half (a test helper that signs with a token) isn't done: koel has `app::testing::seed_sanctum_token`, and the
  prompt points to the app's guard. Files touched: `port.rs`, `snapshots/`, `PLAN.md`. Next action: Step 4,
  outcome classification (gaps 3, 4, 8), in a new session.

## Step 4: Port outcome classification (gaps 3, 4, 8)
- Goal: an attempt is `blocked` only on the `FUTAGO_PORT_BLOCKED` marker or the CLI's own scope or permission error,
  never on the agent's prose (gap 8); a Claude usage-limit answer is named and stops the batch (gap 3); a ready attempt
  that fails only `cargo fmt --check` runs `cargo fmt` or gets another attempt (gap 4).
- Done when: unit tests in `crates/futago-cli` cover each case, including the batch 2 and batch 4 replies (`POST
  /api/embed-options`, `PUT /api/me/password`); `cargo test --workspace` passes. `$0`.
- Handoff (2026-12-24, Step 4 done): spend `$0`. `crates/futago-cli/src/port.rs`: `agent_outcome` classifies each
  agent call from its final marker line and Claude Code's own JSON fields only (`AgentOutcome`: `ready`,
  `needs_iteration`, `blocked`, `usage_limit`, `agent_error`); `is_blocked` and its phrase list are gone. `blocked` =
  final line `FUTAGO_PORT_BLOCKED` or a non-empty `permission_denials` (new `ClaudeResponse` field, serde default;
  the refused tool names are appended to the attempt's response as "Claude Code refused: …"). A ready reply that then
  fails validation is retried, whatever its prose (gap 8). `usage_limit`: first line names "hit your … limit" or
  "usage limit reached" and the call errored or the reply is that one line; the attempt and the report get status
  `usage_limit`, the diff and report are saved, and `futago port` exits with "Claude usage limit reached porting
  <route>: <answer>; stop the batch …" (gap 3). Gap 4: `verify_candidate` runs `rustfmt --edition <package edition>`
  on the port's changed files that `cargo fmt --check` lists (`format_changed_files`), checks again, and the response
  notes "futago ran rustfmt on the port's files: …"; untouched scaffold files stay as they are. Report JSON format
  unchanged apart from the new status values. Tests: the batch 2 and batch 4 replies (`POST /api/embed-options`, `PUT
  /api/me/password`) are `ready`, not `blocked`; marker and refusals block; prose that mentions rate, usage limits or
  scope stays `needs_iteration`; the koel `5-hour` answer and the older `usage limit reached|…` form are
  `usage_limit`; a scratch crate's unformatted changed file is formatted and the scaffold file is not. Check that
  the installed Claude Code 2.1.358 emits `permission_denials` and the "hit your … limit" texts: done (strings in its
  binary). Check list: build, clippy `-D warnings`, fmt, 220 tests; release binary rebuilt. Not run: a real `futago
  port` attempt (paid; the changed paths only run after an agent call) and the four apps' held-out replays (no app or
  `templates/` change, replay never reads this code). Files touched: `port.rs`, `PLAN.md`. Next action: Step 5,
  convention checks, corpus probes, allowed crates and dry-run (gaps 5, 6, 7, 9, 10), in a new session.

## Step 5: Convention checks, corpus probes, allowed crates and dry-run (gaps 5, 6, 7, 9, 10)
- Goal: `laravel-rust-conventions` accepts a plain-string or inline response when PHP sends one (gap 5) and a closure
  route's handler name (gap 6); the corpus fills or drops unfilled placeholders such as `$state` (gap 7); a port may
  use a reviewed list of allowed crates (an image crate, an HTML/SVG sanitizer) from the shared layer (gap 9);
  `futago port --dry-run` leaves no files in the tree (gap 10).
- Done when: tests for each case; dry-runs of `POST /api/broadcasting/auth`, `POST /api/one-time-token`, `GET
  /lastfm/callback` and `GET /api/embeds/{embed}/{options}` pass with `git status` clean after them; the allowed-crate
  list is recorded here. `$0`.
- Handoff (2026-12-24, Step 5 done): spend `$0`. Gap 5: `scripts/check-next-conventions.py` applies the action-name
  and response rules only to the public async functions a route module uses (any identifier in a `routes/` file);
  the two refusals that cost routes were helpers (`pub fn cache_key(..) -> String`, `Ok("1".to_owned())` in a
  private fn), now accepted; new `futago_laravel::php_response::{PhpJson, PhpText, json_encode}` (PHP's
  `json_encode` escaping of `/` and non-ASCII, `text/html; charset=UTF-8` for a string), named in the checker's
  messages and the JSON prompt. Gap 6: an unwired public helper (`ensure_embeds_enabled`) keeps its name; a route with
  no controller action gets `handler_name`: file `src/http/handlers/<static segments joined>.rs`, action from the HTTP
  method (GET `show`, POST `store`, PUT/PATCH `update`, DELETE `destroy`), named in the prompt (`POST
  /api/broadcasting/auth` → `store` in `api_broadcasting_auth.rs`). Gap 7: `php_http_calls` drops a double-quoted
  target that interpolates a variable, `store_php_answers` skips one in an older corpus with a warning; the real
  "builder error" was a target without a leading `/` (`lastfm/callback?…`), fixed in `join_url` (koel has 26 train
  and 15 held-out such probes, none in the three earlier apps). Gap 9, allowed crates (user's choice), re-exported by
  `futago_laravel` and named in the prompt: `image` 0.25 (`avif`, `gif`, `jpeg`, `png`, `webp`) and `ammonia` 4
  (HTML; SVG with an allowlist); no SVG helper written. Gap 10: `--dry-run` writes `.env.testing`, `schema.sql` and
  the answers under `.futago/dry-run/` (cleared each run). Real dry-runs (release binary, koel): `POST
  /api/broadcasting/auth` 0 answers, `GET /api/one-time-token` 2 (the route is GET, not POST), `GET /lastfm/callback`
  3 (the `$state` probe skipped), `GET /api/embeds/{embed}/{options}` 2; `git status` on `apps/` clean after each.
  Check list: build, clippy `-D warnings`, fmt, 226 tests, checker self-test 15 cases, checker passes on the four
  apps. Not run: the three earlier apps' held-out replays (replay reads only `join_url` of this change, and their
  corpora have no target without `/`, so their requests are unchanged); koel's replay, whose 15 formerly unbuildable
  probes now get sent (Step 7). Files touched: `scripts/check-next-conventions.py`, `port.rs`, `corpus.rs`,
  `environment.rs`, prompt snapshots, `futago-laravel` (`Cargo.toml`, `lib.rs`, `php_response.rs`,
  `tests/allowed_crates.rs`), `Cargo.lock`, `README.md`, `FINDINGS.md`, `PLAN.md`. Next action: Step 6, the decision on
  PHP answers for write routes, in a new session.

## Step 6: PHP answers for write routes
- Goal: decide, then (if chosen) let `store_php_answers` record PHP answers for write probes on fresh database copies,
  as replay already does, so a write route's agent no longer works from the PHP code alone.
- Done when: the decision is recorded here; if built, a koel write route's dry-run stores more than 0 answers and the
  three earlier apps still hold. `$0`.
- Handoff (2026-12-24, Step 6 done): spend `$0`. Decision (user): build it, answers plus row changes.
  `store_php_answers` (via `answer_records`) takes the route's train reads, then every write `replay --allow-writes`
  sends (all but the Ignition mutations); before each write `environment::reset_legacy_for_answers` recreates only the
  PHP copy and restarts only PHP, and `<id>.json` adds `rows` (`rows::changes`, now `pub(crate)`, of the template vs
  the PHP copy); the PHP copy is reset after the last write. Write probes need `futago env up` (the port refuses
  otherwise). Prompt: one test per write answer checks the same cells change and no other row (snapshots updated).
  Dry-runs: koel `DELETE /api/lastfm/disconnect` 2 answers (16 changed cells), `POST /api/playlists` 6 (`201`, 31
  cells), `DELETE /api/playlists/{playlist}/collaborators` 3; Chirper `POST /chirps` 6 (valid probe, 5 cells). Earlier
  apps hold: Ping CRM `82/82`, RealWorld `58/58`, Chirper `75/76` (known miss). Check list: build, clippy `-D
  warnings`, fmt, 227 tests, checker self-test 15 cases, kekkai passed. The four apps' `Cargo.lock` files caught up
  with Step 5's `image`/`ammonia` (scope widened for them). Koel has 516 train write probes on 130 routes, so Step 7's
  write ports spend about 1 s per probe in preflight. Files touched: `corpus.rs`, `environment.rs`, `rows.rs`,
  `port.rs`, `commands.rs`, prompt snapshots, `README.md`, `FINDINGS.md`, `PLAN.md`, `apps/*/Cargo.lock`. Envs are
  down; `apps/chirper-next` and `apps/realworld-next` targets cleaned, koel's (78 GB) kept for Step 7; disk 34 GB free.
  Next action: Step 7, the koel re-measure: estimate the paid run first and get the user's yes, in a new session.

## Step 7: Re-measure on koel
- Goal: retry the koel routes that failed or never ran (gap-caused failures from `FINDINGS.md`) with the fixed tool,
  and measure how many reach parity with no hand edit.
- Done when: fresh `env up`, held-out replay with `--allow-writes` and `futago score` recorded in `FINDINGS.md` against
  Plan 5's result; spend per route recorded. Paid: estimate first, the user's yes.
- Handoff: (2026-12-25, batch paused by the Claude 5-hour limit): user's yes on all 15 Plan 5 failed routes, cap `$45`.
  Spend `$36.71` (includes `$2.06` lost when the disk filled on route 1; koel-next `target/` had reached 110 GB, it and
  `target/debug` were removed). 12 ready and committed unedited (`d07c6e6`..`cbbc3b5`): passkey-login-options,
  one-time-token, oidc/callback, lastfm/callback, DELETE+POST listenbrainz/token, embed-options, lastfm/session-key,
  PUT me/password, settings/branding, POST themes, PUT me. Failed: `POST /api/broadcasting/auth` attempt cap
  (`$3.53`). Not finished: `POST /api/ai/prompt` (cut by the usage limit, `$1.29`), `GET /api/embeds/{embed}/{options}`
  never run. Per-route spend in each commit's `.futago/ports/*.json`. Runner (scratchpad, temporary): release binary,
  `LC_ALL=C` claude cap shim, stops on cap, usage limit, `$0` blocked, disk < 25 GB. Not done: `FINDINGS.md` entry,
  fresh `env up`, held-out replay `--allow-writes`, `futago score`. Next action: after the limit resets, the user's yes
  to run the last 2 routes within the `$8.29` left of the cap, then replay, score and FINDINGS.
- Handoff (2026-12-25, Step 7 done): the last 2 routes ran within the cap: `GET /api/embeds/{embed}/{options}` ready
  (`18bfddf`), `POST /api/ai/prompt` genuinely blocked (`ai` feature, 3,400 PHP lines). Total `$43.95` of `$45`. 13 of
  15 ready, 9 at full parity unedited. Held-out (fresh `env up`, `--allow-writes`) `311/645` (`48.2 %`, Plan 5
  `44.3 %`), coverage `597/784`, 0 upstream failures. Details in `FINDINGS.md` "Plan 6, Step 7". Envs are
  down; disk 98 GB free. Next action: Step 8, runners into `scripts/` (the scratchpad runner, cap shim and
  replay script are described above and in `FINDINGS.md`), new session.

## Step 8: Runners in the repository
- Goal: move the batch runner, the `LC_ALL=C` spend-cap shim and the replay script from session scratchpads into
  `scripts/` (or a `futago` subcommand), using the release binary, stopping on a usage limit, a `$0` `blocked` result
  or the cap.
- Done when: `scripts/` holds them, a two-route koel batch runs through them with a `$3` cap on the user's yes, and the
  README documents them.
- Handoff (2026-12-25, Step 8 done): `scripts/port-batch.sh <routes> <cap> [label]` (release binary, one commit
  per ready route, reset otherwise; stops on the cap, a usage limit, a `$0` `blocked`, disk < 25 GB; status and cost
  from the report futago names), `scripts/claude-cap.sh` (the `LC_ALL=C` `--max-budget-usd` shim, put on `PATH` as
  `claude`), `scripts/replay-held-out.sh` (env down/up, held-out `--allow-writes`, score, env down); README
  "Batches and held-out replay". Commits `e1785d5`, `96c0b5a` (cargo off `PATH`: the first start failed at `$0`).
  Two-route koel batch, the user's yes, cap `$3`: `POST /api/ai/prompt` `blocked` (`$2.27`), the batch went on;
  `POST /api/broadcasting/auth` `$0.73` on attempt 1, attempts 2–3 refused by the cap at `$0`. Spend `$3.00`
  (`$0.0008` over). Replay through the script: held-out `311/645`, coverage `597/784`, unchanged. Checks pass
  (227 tests). Envs down. Callers need `~/.local/bin` (claude) on `PATH`. Next action: Step 9, packaging, new
  session.

## Step 9: Packaging
- Goal: a public source release `0.1.0`: `LICENSE` file (MIT is declared in `Cargo.toml`, no file), `CHANGELOG.md`,
  `publish = false` on every crate, a public GitHub repository as remote (account `hbenabdallah`), GitHub Actions CI
  running the check list, user docs (install with `cargo install --git`, config, `plan`/`assess`/`port`/`replay`/
  `score`) separate from the spike log, app setup (`patches/`, `scripts/setup-legacy.sh`) and history free of
  machine-specific paths and secrets, then the tag `v0.1.0`. Creating the public repository and pushing need the
  user's yes at that time.
- Done when: CI passes on the remote, a fresh clone installs with `cargo install --git` and follows the docs to a
  dry-run on one app, and `v0.1.0` is pushed.
- Handoff (2026-12-25, Step 9 in progress): spend `$0`. Decisions (user): release from the existing public
  `alpine-ronin/laravel-futago` (not a new `hbenabdallah` repo); history kept as is, only the 3 tracked files with
  `/home/...` paths fixed (`.mcp.json` now runs `phpgraph` from `PATH` on `apps/legacy`, the graph fixture's `root`,
  `docs/plans/01`); no secrets in history (test values and the AWS docs example key only). Added `publish = false` on
  the 4 crates that lacked it, `CHANGELOG.md`, `.github/workflows/ci.yml` (pinned toolchain, build, Clippy, fmt,
  tests), `docs/usage.md` (install, app setup, commands), README links. CI run 1 failed:
  `derives_the_frontend_scope_from_the_inertia_component` read the git-ignored `apps/legacy`; the test now writes its
  own controller (`00c1dd0`). Fresh clone from GitHub, `cargo install --locked --git … futago-cli` (scratch `--root`),
  `setup-chirper.sh`, `futago corpus`, `futago port 'GET /chirps' --dry-run`: 2 PHP answers, prompt printed, `$0`.
  The first dry-run without a corpus stored 0 answers, so the guide now says to build the corpus first. Main's
  `setup-chirper.sh` rerun afterwards (container mounts the main checkout again; the chirper db was reseeded twice,
  `chirper_template` untouched). Held-out replays not rerun: only a test and manifest flags changed under `crates/`.
  Checks pass (227 tests). Pushed `main` (the user's yes). CI green on `946301d` (run `51833655985`). Then, at the user's request, a short README
  (68 lines, no plan or step references); the old README is now `docs/development.md`, linked from the guide. Tag
  `v0.1.0` on `98ba82f` pushed after CI passed (runs `51842189063`, tag run `51842352481`); `cargo install --locked
  --git … --tag v0.1.0 futago-cli` installs. Step 9 done. Plan 6 is complete.

# Plan 7: any agent for `futago port`

`futago port` runs only Claude Code (`invoke_agent`, `crates/futago-cli/src/port.rs:599`): the `claude` command line
(tool allow-list, `--mcp-config`, `--permission-mode`) and the reading of its JSON answer (`result`, `total_cost_usd`,
`is_error`, `permission_denials`, the usage-limit message). The rest is already agent-neutral: the prompt asks for a
final `FUTAGO_PORT_READY` / `FUTAGO_PORT_BLOCKED` / `FUTAGO_PORT_NEEDS_WORK` line, and futago itself runs Kekkai, the
app's tests, `cargo fmt` and the convention checks after each attempt. Decisions (user, 2026-12-26): an `[agent]`
section in the app config with built-in presets `claude` (default, behaviour unchanged), `codex` and `cursor-agent`,
plus a `command` option for any other CLI (futago passes the prompt, the MCP config path and the database URLs, and
reads the final `FUTAGO_PORT_*` line from its output; cost recorded only when the agent reports it). Paid runs allowed:
one real `futago port` per new preset on one Chirper route, at most 3 attempts each, after a free `--dry-run`, with the
estimate stated first. Same rules as Plan 6: one step per session, kekkai scope first, the full check list at the end
of each step, held-out parity of the four apps held after any change to `crates/`. `codex` and `cursor-agent` are
installed on this machine.

## Step 1: Agent interface, Claude Code preset and `command`
- Goal: an `[agent]` config section (`preset = "claude" | "codex" | "cursor-agent"`, or `command = [...]` with
  `{prompt}` / `{prompt_file}` / `{mcp_config}` placeholders); `invoke_agent` split into one runner per preset behind
  a common result (final text, success, optional cost, refused tools, usage limit). The `claude` preset keeps today's
  flags and JSON reading; with no `[agent]` section nothing changes. The port report records the agent used.
- Done when: an app config without `[agent]` produces the same `claude` command line as before (unit test); a
  `command` agent is run and classified by its final line (unit test with a stub script); checks pass; `futago port
  'GET /chirps' --dry-run` unchanged. `$0`.
- Handoff (2026-12-26, `$0`; plan total `$0`):
  - New `crates/futago-cli/src/agent.rs`: `Agent::load()` reads `[agent]` from the active config (`preset =
    "claude"`, or `command = [...]`; both, an empty `command`, or a `command` without `{prompt}` / `{prompt_file}`
    is refused; unknown keys refused). No `[agent]` = `Agent::Claude`. `Agent::run(&AgentRequest)` returns an
    `AgentResult { text, answered, cost_usd, refused_tools, usage_limit, error_detail }`. The Claude runner keeps
    the exact flags (`claude_command`) and JSON reading (`ClaudeResponse`, `is_usage_limit` moved here). The
    `command` runner fills `{prompt}`, `{prompt_file}` (written to `.futago/ports/<slug>-<run>.prompt.md` only when
    used), `{mcp_config}`; sets `DATABASE_URL`, `FUTAGO_TEST_DATABASE_URL`, `PATH` like Claude; stdout is the answer,
    no cost, stderr kept as `error_detail` on failure (appended to the attempt's feedback only for `agent_error`).
  - `port.rs`: `invoke_agent`, `parse_agent_response`, `refused_tools`, `ClaudeResponse` gone; `agent_outcome(&AgentResult)`
    classifies the same way (`pub(crate)` with `AgentOutcome`, for the agent tests). Port report gains `"agent"`
    (`"claude"` or `"command: <program>"`). `agent.rs` added to `RUNNER_PATHS` (4 entries).
  - Presets `codex` / `cursor-agent` are not accepted yet (`unknown variant`): Step 2 adds the `Preset` variants
    with their runners in `agent.rs`, beside `claude_command`.
  - Tests: `without_agent_section_runs_claude_with_the_previous_flags` (literal argv), `checks_the_agent_section`,
    `fills_the_command_placeholders`, `runs_a_command_agent_with_the_prompt_file_and_database` (stub script:
    ready, blocked, agent error). futago-cli `104` tests pass; build, clippy, fmt, workspace tests pass.
  - Real run: `FUTAGO_CONFIG=futago.chirper.toml futago port 'GET /chirps' --dry-run` output byte-identical between
    the previous release binary and the new one; an `[agent] preset = "codex"` config fails before any work.
  - Not done: no non-dry-run `futago port` with a stub `command` agent (it would redeclare the session's Kekkai
    scope); held-out replays of the four apps not re-run (only the port path changed, no proxy, replay or template
    code) — Step 3 runs them.
  - Next action: Step 2, read `codex --help` / `cursor-agent --help` (record versions), add both presets.

## Step 2: Codex and cursor-agent presets
- Goal: the `codex` and `cursor-agent` presets: their non-interactive flags, how each is given the MCP servers
  (phpgraph, bento, kekkai), how each limits tools and edits, and how its output gives the final text, errors and
  cost. Read each CLI's `--help` and docs on the installed version; record the versions.
- Done when: unit tests build each preset's command line and parse a recorded sample of its output; `docs/usage.md`
  documents `[agent]`; checks pass. `$0`.
- Handoff: (2026-12-26, `$0`; plan total `$0`):
  - Versions: `codex-cli 0.180.0`, `cursor-agent 2026.11.13-eacade1`. Facts from `--help`, the official Codex docs,
    the CLIs' own code (codex binary strings, cursor-agent's JS bundle) and free probes (`codex mcp list -c ...`,
    `cursor-agent mcp list` in a scratch dir); no model was called. Cursor's docs URLs now redirect to docs.grok.com
    and were not read.
  - `agent.rs`: `Agent::Codex` (`preset = "codex"`) runs `codex exec --json --sandbox workspace-write -c
    sandbox_workspace_write.network_access=true --cd <root> [--add-dir <CARGO_HOME>]`, each server of futago's
    `mcp.json` as `-c mcp_servers.<name>.{command,args,env}` plus `default_tools_approval_mode="approve"`, prompt last.
    `codex_result` reads JSONL: last `item.completed` `agent_message` (`type` or `item_type`) is the text;
    `turn.failed` = failure; transient `error` events ignored if the turn finishes. `Agent::Cursor`
    (`preset = "cursor-agent"`) writes `<root>/.cursor/mcp.json` (copy of futago's) and `.cursor/cli.json`
    (`CURSOR_PERMISSIONS`: `Read(**)`, `Write(**)`, `Shell(cargo|kekkai|phpgraph|npm)`, `Mcp(phpgraph|bento|kekkai:*)`),
    refuses if either exists, removes both after the call; runs `cursor-agent --print --output-format json --trust
    --approve-mcps --workspace <root> <prompt>`; `cursor_result` reads the `{"type":"result",...,"result","is_error"}`
    object (shape copied from the bundle). Neither reports USD: `cost_usd = None`; no refused-tool list for either;
    usage limit = `is_usage_limit` on the error text. `/.cursor/` added to `.gitignore` (Kekkai sees untracked files).
  - Tests (5 new, futago-cli `109`): presets parsed; codex argv with MCP overrides; codex events (ready, usage
    limit, not logged in); cursor argv and result (blocked, usage limit, auth error); cursor files written and the
    user's own kept. The samples are built from the CLIs' formats, not recorded from a paid run: Step 3's real runs
    validate them (record a real output then and adjust the parsers if they differ).
  - `docs/usage.md`: "Choose the agent" under "Port a route" (config, preset table, limits). fmt, clippy, workspace
    tests pass; `futago port 'GET /chirps' --dry-run` (chirper) byte-identical for default, `codex`, `cursor-agent`.
  - Open for Step 3: Codex's `workspace-write` sandbox and Cursor's default sandbox may still block `cargo` or
    Postgres; both also load the user's own MCP servers (no strict flag). `port.rs` feedback still says "Claude Code
    refused" (only Claude fills refused tools).
  - Next action: Step 3, pick the Chirper read route, `--dry-run`, state the estimate, get the user's yes, then one
    real `futago port` with `preset = "codex"`.

## Step 3: Real runs and release
- Goal: one real `futago port` per new preset on the same Chirper route (chosen in the step, a read route at parity
  with Claude Code), after a `--dry-run`; estimate stated before each run. Then held-out replay and score.
- Done when: each run's report and outcome are in `FINDINGS.md` "Plan 7, Step 3" (ready or not, attempts, cost when
  known, hand edits); the four apps' held-out parity holds; CHANGELOG entry; the release version is decided with the
  user (`0.2.0` proposed: new config section) and tagged after CI passes.
- Handoff (interim, 2026-12-26, Claude `$0`; Codex and Cursor bill the user's plans, no USD reported):
  - Route: Chirper `GET /dashboard` (Claude Code: 1 attempt, `$0.90`, `1/1` held-out). Commit `cdb3fff` (branch
    `plan7-step3-codex`, from `main` `3ee3af0`) removes Claude's port so an agent can redo it. Temporary configs with
    `[agent]` are kept outside the repo (an untracked config makes `futago port` refuse), in the session scratchpad:
    recreate them as `futago.chirper.toml` plus `[agent] preset = "..."`.
  - cursor-agent: **ready, 1 attempt**, report `.futago/ports/get-dashboard-1798276685727112.json`; output committed
    unedited on branch `plan7-step3-cursor`. Handler, view, route, tests (chirper-next 207 pass, fmt, clippy). It
    also changed shared views: `caller()|trim` in `dropdown_link`, `nav_link`, `responsive_nav_link`, and inlined
    both "Log Out" links in `layouts/navigation.html` (Blade's `ENT_COMPAT` keeps `'` in `onclick`). Chirper
    held-out `76/76`, coverage `84/85` (was `75/76`: it fixed the known slot-whitespace miss, which the user had
    left open). Not merged: `main` keeps Claude's port; the user chooses whether to take the trim fix.
  - Codex: 3 attempts, all `agent_error` "workspace routing discovery failed", diff empty, report
    `.futago/ports/get-dashboard-1798276210019515.json`. Cause is the network, not futago: TLS to `chatgpt.com` is
    reset on this machine (`curl` exit 35, `openssl` `errno=104`, IPv4 and IPv6), while `api.openai.com` and
    `auth.openai.com` answer; a bare `codex exec "Reply OK"` fails the same way (one succeeded once at the start).
  - Tool fixes (commit `fa4883b` on `plan7-step3-codex`, to bring to `main`): the port report's `cost_usd` and
    `total_cost_usd` are `null` when the agent reports none (Claude unchanged), messages say "cost not reported by
    the agent", the usage-limit message names the agent; the cursor-agent preset removes the `.cursor/` it created;
    `scripts/port-batch.sh` reads a null cost as `?`. Workspace 237 tests, clippy, fmt pass.
  - 2026-12-26, second session: `chatgpt.com` still reset. User's decision: no real Codex run; check the preset
    against the codex-cli 0.180.0 source and docs, cover it with tests, then wait for users' issues. Done: all
    flags, config keys and `--json` shapes confirmed; one fix, each MCP server `required = true` (Codex skipped a
    server that failed to start); tests use the source's shapes; README/usage note; FINDINGS "Plan 7, Step 3"; CHANGELOG
    "Unreleased". Held-out after the tool fixes: Ping CRM `82/82`, RealWorld `58/58`, koel `311/645` (unchanged);
    237 tests, clippy, fmt pass. Commit on `plan7-step3-codex`.
  - Decisions (user): version `0.2.0`; take the trim fix. On `main`: `fa4883b` and the step commit cherry-picked
    (`cdb3fff` left out), the four shared views from `plan7-step3-cursor` (Chirper 206 tests, held-out `76/76`),
    version `0.2.0` in `Cargo.toml`, lockfiles (root and apps), `install.sh`, `docs/usage.md`, CHANGELOG heading.
    237 tests, clippy, fmt, Kekkai pass. Branches `plan7-step3-*` are local only and can be deleted.
- Handoff (final, 2026-12-26): **done.** `main` pushed (`b0f1265`), CI passed, tag `v0.2.0` pushed, GitHub release
  published with Linux x86_64/aarch64 and macOS x86_64 binaries; `install.sh 0.2.0` installs and runs on Linux.
  macOS aarch64 is missing: its job was cancelled twice, "not acquired by Runner" (GitHub's macOS arm64 capacity,
  not the build). To add it later: `gh run rerun 51958952142 --failed` (the release job updates the existing
  release). Codex preset has had no real port (chatgpt.com unreachable here): wait for users' issues. Plan 7 is
  finished; local branches `plan7-step3-codex` and `plan7-step3-cursor` can be deleted.
