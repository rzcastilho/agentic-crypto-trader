# Phase 4 report — User Story 2 (Loosening confirmation states the cost)

Status: complete. T039–T047 are marked `[X]` in tasks.md.

## Done

- `control/consequence.rs`: pure `consequence(key, old, new, &ConsequenceFigures)` for every
  limit; amounts in the quote currency, rounded down to cents; `floor_rule`, `figures_used`,
  `warnings` (loss, drawdown, entries already beyond a tighter limit). No liquidity volume → the
  largest value the position cap permits, with "current figure unavailable". 13 unit tests.
- `ControlEnv::consequence_figures` (implemented in `instance.rs` from the risk state, the limits in
  force and the market view; in the test `FakeEnv`). The desk answers `SettingsRequest::Preview`
  with the cost against the value in force (never the pending one).
- Token flow: `ControlRoutes::issue_setting_token` / `take_setting_token`, bound to
  `(key, value in force, new value, request_id)`, valid `RAISE_TOKEN_VALIDITY` (5 min) on the
  injected clock, single use. A token that is unknown, spent, expired or bound to something else →
  409 `confirmation_required`, nothing recorded. The desk refuses a loosening confirmed against a
  value that is no longer in force → 409 `stale` with `in_force_now`, recorded.
- `POST /api/settings/{key}/preview` returns the confirmation (text, figures, token, expires_at)
  for a loosening and the warnings for a tightening; records nothing. `POST /api/settings/{key}`
  records `confirmation_text`, `confirmation_given: true` and `figures_used`.
- `app.js`/`app.css`: confirmation box with Confirm / Dismiss (dismiss sends nothing); a tightening
  with warnings is shown before it is applied; open confirmations are closed on the SSE `settings`
  event and when the controls lock.
- Tests: `settings_loosen.rs` (7), `settings_stale.rs` (2). `SettingChange` gained
  `confirmed_against` and `figures_used`; the three phase-3 tests that build it were updated.
  `dashboard_boundaries.rs` allow-list gained `fetch('/api/settings/'` (the settings routes are
  guarded writes, like the 009/010 ones).

## Notes

- `ConsequenceFigures` has four more fields than data-model.md §7 lists (`risk_per_trade_pct`,
  `position_value_cap_pct`, `daily_loss_pct`, `drawdown_pct`): the reward-to-risk, entries, spread,
  placement-window and approval-expiry formulas and the floor rule need the limits in force.
- In the real env `allocation` is the risk state's capital (the allocation is not held there); only
  `capital` is used by the formulas.
- Not covered: no browser-level test of the dialog (the JS is covered by the existing static scan
  and the locked-control test only).
- T030 and T086 from phase 3 remain open (see phase-3-report.md); not touched.

## Verification

- `cargo fmt --all --check`: clean. `cargo clippy --workspace --all-targets --all-features --locked
  -- -D warnings`: clean (before the last test-only edit).
- `cargo test --workspace --all-features --locked --no-fail-fast`: all passed except
  `dashboard_boundaries` (fixed, now passes) and the known-flaky
  `execution_monitor::a_stop_reacts_within_a_hundred_milliseconds_in_process` (passes alone).
- Tests were written after the implementation in this session (time budget).
