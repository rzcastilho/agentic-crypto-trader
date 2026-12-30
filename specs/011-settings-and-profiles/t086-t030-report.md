# T086 + T030 report — placement window captured per entry

Status: T086 and T030 done, marked `[X]`.

## Finding: research R6's premise did not match the code

R6 says "today the window is the RP-9 default threaded from `ResolvedConfig`". It was not: nothing
in `crates/actrader/src/execution/` read a placement window. The paper venue confirms a stop in
the same step as the fill, so there was no wait to capture. T030 therefore added the window
as well as capturing it.

## What was built (T030)

- `execution/task.rs`: `ExecutionHandle::cycle_placement_window(Duration)` (new `Command`),
  sent by the cycle runner before an approved action, beside `cycle_strategy`. `Core` keeps the
  latest value (`DEFAULT_PLACEMENT_WINDOW` 60 s until told) and `place_order` copies it into
  `entry_windows` when an entry is accepted by the venue. The first fill of that entry arms
  `protection_deadline = fill time + captured window` only if the stop is not confirmed in the
  same step. `enforce_placement_window` runs on every tick and in supervision: an open position
  still without a stop past its deadline goes through the existing `forced_exit` (market sale,
  Instance halts), the same path as a stop rejected twice. Skipped while the task is halted,
  because a forced exit needs its record first (006 FR-014).
- `audit/cycle.rs`: the runner holds `placement_window`, set from the resolved config at start
  and from the settings snapshot in `take_settings` (never from pending), and sends it.

## Tests (T086, written first)

- `tests/execution_monitor.rs`: a window promoted 30 s → 10 s while an entry rests leaves the
  fill protected and halts nothing; a stop rejected twice still sells at market and halts.
- `execution/task.rs` unit tests (Core level): the entry keeps 30 s and the next entry takes
  10 s; the deadline is fill + 30 s (nothing at 29 s, forced exit and halt at 30 s); a confirmed
  stop leaves no deadline; a halted task does not sell.

Deviation from T086's wording: "the monitor still waits 30 s" cannot be driven through the
public API, since the paper venue never leaves a stop unconfirmed. That part is tested at Core
level in `task.rs`; the integration tests cover what the public API can show.

## Limits

- The deadline is in memory; it is not in the sidecar, so a restart with an unprotected position
  gets no deadline (supervision still retries the stop, as before).
- An entry executed after Operator approval takes the latest window sent, not its original
  cycle's.

## Gates

`cargo fmt --all`; `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
clean; `cargo test -p actrader --all-features --no-fail-fast` — 140 test binaries ok, no failures.
Run offline with a copied `CARGO_HOME`. The workspace-wide `cargo test` was not rerun.
