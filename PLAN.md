# Plan 3: RealWorld to 95 % held-out parity

Plan 2 (`docs/plans/02-reusable-pipeline.md`, Steps 1–7) left Ping CRM at held-out parity `81/81` with coverage
`122/139`, and ran the pipeline end to end on a second app, RealWorld (Conduit JSON API, `futago.realworld.toml`):
held-out `6/32` (`18.8 %`), 4/19 routes ported, port spend `$6.43`. This plan closes the tool gaps that run found,
makes the RealWorld corpus measure writes and JSON API behaviour honestly, then ports the 15 remaining routes with the
generator. `FINDINGS.md` "Plan 2, Step 7 — Second app end to end (result)" is the starting point.

## How to run this plan

- One step per session: take the first step whose "Done when" fails, do only that step, write its Handoff, stop.
- Start each session from this file, `README.md` and `FINDINGS.md` only.
- Before editing, ask the user to run `kekkai scope clear`, then declare the step's scope with kekkai.
- Every step ends with `cargo build --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --all --check`, `cargo test --workspace` (plus `cargo test` in each touched app under `apps/`) and a run
  in the real apps, not only unit tests.
- RealWorld commands use `FUTAGO_CONFIG=futago.realworld.toml`. Ping CRM must keep its Plan 2 score
  (held-out `81/81`) after any change to `crates/`.
- Port budget for the whole plan: `$35` of `futago port` LLM spend (decided by the user, 2026-12-09). Every paid run
  still needs the user's explicit yes, with its estimate, before it starts. Each Handoff records the run's spend and
  the plan's running total. Commit before a port run: the generator refuses a dirty tree.
- Stop the session when Claude usage reaches 80% of the credit, at a clean point, after writing the Handoff.

## Step 1: Close the tool gaps from the RealWorld run
- Goal: the pipeline runs on any configured app without Ping CRM leftovers or environment workarounds.
- Work: `futago score` names the configured app instead of "Ping CRM" (`crates/futago-cli/src/score.rs`); the
  scaffold template's files end with a newline; `env up` finds `cargo` without `~/.cargo/bin` on `PATH`; decide
  where `token_command` runs (setup container or the env's PHP) and document it.
- Done when: `futago score` on RealWorld prints its app name; `futago scaffold tmpapp` then `cargo fmt --check` in
  it passes (app removed afterwards); `env up` succeeds from a shell whose `PATH` lacks `~/.cargo/bin`; Ping CRM and
  RealWorld scores are unchanged (`81/81`, `6/32`).
- Handoff: done 2026-12-09. `[app] name` in score, template final newlines, cargo lookup in `env up`, `token_command`
  in the env PHP container (decision and live proof in `FINDINGS.md` "Plan 3, Step 1"). Scores unchanged: Ping CRM
  `81/81`, RealWorld `6/32`. Spend `$0` (plan total `$0` of `$35`). Files: `crates/futago-cli/src/{app,score,
  environment,corpus}.rs`, `templates/laravel-rust-app/*`, `futago.realworld.toml`, `README.md`. Pending gap: `env up`
  does not stop another app's Rust process (run `env down` with the previous config before switching apps). The env
  is left up on Ping CRM. Next: Step 2, start with `env down` then RealWorld `env up`, and read how `futago corpus`
  builds write bodies.

## Step 2: A corpus that measures a JSON API
- Goal: RealWorld's held-out set probes valid writes on real ids and the behaviours a JSON API has, so parity means
  what it says before any more routes are ported.
- Work: valid request bodies built from each FormRequest's `rules()` (under its root key), on seeded real ids and
  slugs, for every write route; JSON behaviour probes taken from the PHP code: guest on `auth:api` routes (`401`
  JSON), invalid body (`422` with `errors`), missing binding (`404`), and ownership checks where the controller or a
  policy has one (`403`). Same split rule as Ping CRM: train on user/id `1`, held-out on `2`.
- Done when: every RealWorld write route has at least one held-out record with a valid body on a real id; held-out
  replay with `--allow-writes` on the unchanged Rust app keeps the 4 ported routes at full parity; `futago score`
  reports the new held-out size and coverage; Ping CRM's corpus keeps its records (no record moved split).
- Handoff: done 2026-12-09. FormRequest bodies (invalid and valid) on seeded ids for every write, `auth:api` group
  middleware, owner and forbidden probes, nested comment ids, valid login; new `[app]` keys `owner_keys`,
  `parent_keys`, `seeded_login`. RealWorld held-out `6/57` (`10.5 %`, 64 records), ported routes all at parity, every
  write route has a held-out valid or plain probe on a real id answered `2xx` by PHP. Ping CRM corpus identical,
  `81/81`. Spend `$0` (plan total `$0` of `$35`). Files: `crates/futago-cli/src/{corpus,app,environment}.rs`,
  `futago.realworld.toml`, `README.md`. Pending decision: `futago score`'s coverage stays Ping CRM-specific
  (RealWorld `19/19` only counts "handler replayed"); fix before Step 7 or accept. Env left up on Ping CRM. Next:
  Step 3, `env down`, RealWorld `env up`, `corpus`, commit, then ask for the port-run go with its estimate.

## Step 3: Port users and auth
- Goal: `POST /api/users`, `POST /api/users/login`, `GET /api/user`, `PUT /api/user` served by Rust at parity.
- Work: `futago port` each route (estimate about `$1.60` each, about `$6.50` for the step), reusing the JWT guard
  already in `apps/realworld-next`; password hashing and token issuance must stay compatible with PHP.
- Done when: all held-out records of these 4 routes match; a token issued by Rust is accepted by PHP and the reverse.
- Handoff: done 2026-12-10. All 4 routes at held-out parity: register `3/3`, login `4/4`, `GET /api/user` `2/2`,
  `PUT /api/user` `4/4` (generated ready in 1 attempt, no hand fix). RealWorld held-out `19/57` (`33.3 %`). Spend:
  `PUT /api/user` `$2.16`, step `$9.37`; plan total `$9.37` of `$35`. Tokens accepted both ways (scheme `Token`).
  Details and gaps in `FINDINGS.md` "Plan 3, Step 3": `env up` needs `docker compose up -d postgres` after a host
  restart; `cargo fmt --check` in `apps/realworld-next` already failing on untouched files. Files:
  `apps/realworld-next/src/http/handlers/user.rs`, `src/http/requests/*`, `src/routes/api.rs`, `tests/user.rs`. Port needs
  `FUTAGO_TEST_DATABASE_URL` and `DATABASE_URL` on `realworld_test`. Env is up on RealWorld. Next: Step 4,
  `kekkai scope clear` (by the user), then ask for the port-run go for `POST /api/profiles/{username}/follow`.

## Step 4: Port profiles, follows and feed
- Goal: `POST`/`DELETE /api/profiles/{username}/follow` and `GET /api/articles/feed` served by Rust at parity.
- Done when: all held-out records of these 3 routes match; spend recorded (estimate about `$5`).
- Handoff: done 2026-12-10. All 3 routes at held-out parity, each generated ready in 1 attempt: follow `3/3`
  (`$0.69`), unfollow `3/3` (`$0.41`), feed `2/2` (`$0.68`). RealWorld held-out `27/57` (`47.4 %`). Spend: step
  `$1.78`; plan total `$11.15` of `$35`. One hand fix: the generated follow insert used `on conflict do nothing`, but
  `author_follower` has no unique index, so a repeated follow duplicated the row; now `insert … where not exists`.
  Details in `FINDINGS.md` "Plan 3, Step 4". Files: `apps/realworld-next/src/http/handlers/{profile,article}.rs`,
  `src/routes/api.rs`, `tests/{profile,article}.rs`. Commits `71982d4`, `f3dadb0`, `b2b3810`. Env is up on RealWorld.
  Next: Step 5, `kekkai scope clear` (by the user), then ask for the port-run go for `POST /api/articles`.

## Step 5: Port article writes and favourites
- Goal: `POST /api/articles`, `PUT`/`DELETE /api/articles/{slug}`, `POST`/`DELETE /api/articles/{slug}/favorite`
  served by Rust at parity, row diff included.
- Done when: all held-out records of these 5 routes match with `--allow-writes`; spend recorded (estimate about `$8`).
- Handoff: done 2026-12-10. All 5 routes at held-out parity with `--allow-writes` (row diff): create `4/4`, update
  `5/5` (`4/5` in the last run: `updatedAt` one second apart, a timing artefact), delete `4/4`, favourite `3/3`,
  unfavourite `3/3`. RealWorld held-out `45/57` (`78.9 %`). Spend: create `$3.52` (2 attempts), update `$1.36`, delete
  `$0.95`, favourite `$0.87`, unfavourite `$1.02` (2 attempts); step `$7.72`; plan total `$18.87` of `$35`. Decided
  with the user: `env up` writes `APP_DEBUG=false` for PHP (commit `11b6821`), Ping CRM still `81/81`. Gaps for Step 7
  in `FINDINGS.md` "Plan 3, Step 5": an orphaned Rust server survives `env down`, and response timestamps set to "now"
  have no tolerance. Files: `apps/realworld-next/src/http/handlers/{article,favorites}.rs`,
  `src/http/resources/article.rs`, `src/http/requests/new_user.rs`, `src/models/article.rs`, `src/routes/api.rs`,
  `tests/{article,article_create,favorites}.rs`, `crates/futago-cli/src/environment.rs`. Env is up on RealWorld.
  Next: Step 6, `kekkai scope clear` (by the user), then ask for the port-run go for
  `GET /api/articles/{slug}/comments`.

## Step 6: Port comments
- Goal: `GET`/`POST /api/articles/{slug}/comments` and `DELETE /api/articles/{slug}/comments/{id}` served by Rust at
  parity.
- Done when: all held-out records of these 3 routes match; spend recorded (estimate about `$5`).
- Handoff: done 2026-12-10. All 3 routes at held-out parity with `--allow-writes`: list `2/2`, create `4/4`, delete
  `4/4`. RealWorld held-out `56/57` (`98.2 %`; the RealWorld routes themselves `56/56`, the one miss is
  the framework route `GET /sanctum/csrf-cookie`, not marked `keep_legacy`; the L5-Swagger routes are kept on PHP and
  outside parity); coverage `19/19`. Spend: list `$0.77`, create `$1.14`, delete
  `$0.67`, each in 1 attempt; step `$2.58`; plan total `$21.45` of `$35`. Commits `7abd0a1`, `63a42ea`, `de3fb73`.
  Port runs need `PATH="$HOME/.cargo/bin:$PATH"` and
  `FUTAGO_TEST_DATABASE_URL=postgres://pingcrm:pingcrm@127.0.0.1:5432/realworld_test`. New env gap for Step 7 in
  `FINDINGS.md` "Plan 3, Step 6". No `crates/` change, so Ping CRM was not rescored. Files:
  `apps/realworld-next/src/http/handlers/{comments,mod}.rs`, `src/models/{comment,mod}.rs`, `src/routes/api.rs`,
  `tests/comments.rs`. Env is up on RealWorld. Next: Step 7, `kekkai scope clear` (by the user), then a fresh
  `env up`, held-out replay with `--allow-writes`, `futago score`, and Ping CRM's score.

## Step 7: RealWorld result
- Goal: measure and record the finished second app.
- Done when: a fresh `env up`, held-out replay with `--allow-writes` and `futago score` give RealWorld held-out
  parity at least `95 %`; Ping CRM still scores `81/81`; `FINDINGS.md` records parity, coverage, active time, total
  port spend against the `$35` budget, what the generator could not do alone, and what should move into
  `futago-laravel` or the template for a third app.
- Handoff: done 2026-12-10. Fresh RealWorld `env up`, held-out `replay --allow-writes` (62 requests, 59 matched, 0
  upstream failures) and `futago score`: held-out `56/57` (`98.2 %`), RealWorld routes `56/56`, coverage `19/19`; the
  miss is `GET /sanctum/csrf-cookie` (framework route, no `keep_legacy`). Ping CRM after RealWorld `env down`: `81/81`,
  `79/79`, coverage `122/139`. Spend: `$0` this step; plan total `$21.45` of `$35`; whole app `$27.88`. Active time
  not timed beyond Step 1; at most about 10 h by commit times. Generator limits, `futago-laravel` and template
  candidates, and tool gaps for a third app in `FINDINGS.md` "Plan 3, Step 7"; none fixed here. Files: `FINDINGS.md`,
  `README.md`, `PLAN.md`. Env is up on Ping CRM. Plan 3 is complete; next: write Plan 4 with the user (archive
  this plan in `docs/plans/03-realworld-parity.md`).
