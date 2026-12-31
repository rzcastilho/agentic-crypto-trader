# Phase 3 report — User Story 1 (See every setting and change one safely)

Status: complete for the tasks listed under "Done"; T030 and T086 are left open (see below).

## Done (marked `[X]` in tasks.md)

T021–T029, T031–T038, T092, T093.

- Desk (`control/desk.rs`): `apply_setting` judges a change (form number, bounds on both sides,
  approval expiry vs interval, direction), records an `operator_action` body v2 entry before it
  acts (3 attempts, `trail_unwritable` → 503 and nothing pending), then updates the
  `SettingsBook`. A repeated `request_id` returns the first answer. Refusals are recorded.
  A loosening without `confirmed` is refused `confirmation_required` and not recorded (token flow
  is user story 2). Promotion appends one `settings_promoted` entry before the new snapshot is
  published, on the desk's own timer (injected clock) and when the cycle runner asks at cycle
  start. A `settings` broadcast feeds the SSE stream.
- Dashboard (`dashboard/settings_page.rs`, `sse.rs`, `mod.rs`, `assets/app.js|css`): `GET /settings`,
  `GET /api/settings` (paged history, 50 newest first), `POST /api/settings/{key}/preview` and
  `POST /api/settings/{key}`; account-level and unknown keys → 404; stopped Instance → `controls:false`
  and 409 `read_only`; controls lock when the stream is stale or disconnected.
- Approval expiry: `expires_at(created_at, interval, expiry)` with the in-force expiry from the
  cycle snapshot (`RequestDraft.expiry`, `ParkInput.expiry`).
- Decision Record: `config` map carries all fifteen settings, with source, from the cycle snapshot.

## Not done

- **T030, T086 (placement window captured per entry).** The premise in R6 ("today the window is
  the RP-9 default threaded from `ResolvedConfig`") does not hold in this tree: nothing under
  `crates/actrader/src/execution/` reads `LimitKey::PlacementWindow`; the paper executor places the
  protective stop immediately and the only entry window is one candle interval. There is no
  consumer to capture the value for, so a capture would be dead data and T086's "market sell when
  the stop is not confirmed within the window" cannot be tested against existing behaviour. This
  needs a decision (implement the window in 006's executor first, or drop the task).
- Loosening confirmation (token, consequence text) is user story 2 (T027's gate stays in place).
- Strategy-profile and tier changes through the route answer 501 until user stories 4 and 5.

## Notes on tasks marked done

- T028: the `CycleStarting` message of the task text is the runner's existing `promote_due()` call
  at the start of each cycle (`audit/cycle.rs`, `begin_cycle_settings`), plus the desk timer.
- T031: no extra code. The halt checks run at the start of a cycle under the snapshot taken after
  `promote_due`, and the desk's `ControlEnv` reads the published snapshot, never pending values;
  `settings_promotion.rs` checks the published limits move only at promotion. The daily-loss
  "halt at first evaluation after promotion" end-to-end case is not tested here.
- US1-AS9 "never_took_effect" is built into `/api/settings` for stopped Instances from the
  lifecycle snapshot; the desk-level test checks the snapshot keeps the pending value, but no test
  reads it back through a reopened dashboard.

## Verification

Run with the environment's `cargo` directly (mise tried to reinstall the pinned toolchain into the
read-only `/opt/mise`, and `/opt/cargo` is read-only for the session user, so `CARGO_HOME` was a copy
of the registry under `/tmp`; nothing was installed).

- `cargo fmt --all --check`: clean.
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: clean.
- `cargo test --workspace --all-features --locked --no-fail-fast`: 131 test binaries, 1994 passed,
  0 failed (the known `market_start` failure did not occur in this run).
- New test files: `settings_page`, `settings_bounds`, `settings_pending`, `settings_promotion`,
  `settings_idempotent`, `settings_trail_unwritable`, `settings_sse`; additions to
  `dashboard_states`, `approval::request` unit tests and `tests/common/settings.rs`.
- Tests were written after the implementation in this session, not before it (time budget).
