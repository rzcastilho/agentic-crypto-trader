# Research: Paper Execution and Position Management (006)

Phase 0 output. Every unknown from the Technical Context is resolved below as
Decision / Rationale / Alternatives considered. Decisions reference spec requirements (FR-0xx,
US-n) and existing code from 001–005.

## E1 — Where execution code lives

**Decision**: New module tree `crates/actrader/src/execution/` inside the existing `actrader`
crate: `account.rs`, `order.rs`, `fill_model.rs`, `position.rs`, `executor.rs`, `monitor.rs`,
`client_id.rs`, `paper.rs` (the in-process simulated venue), `task.rs` (the async owner). The
pure parts (`account`, `order`, `fill_model`, `position`, `client_id`, the decision logic of
`executor` and `monitor`) do no I/O and read no clock; time and market observations are passed
in. Only `task.rs` touches tokio channels, the trail writer, and the sidecar.

**Rationale**: Same pattern as 005's `policy/` (module + source-scan boundary test), keeps one
crate and one binary (Constitution V, IX). A pure core makes the fill model reusable by a later
backtest wave with replayed candles (spec Assumption) and lets proptests run without a runtime.

**Alternatives considered**: separate workspace crate `actrader-execution` (stronger compile-time
isolation, but more structure for the same guarantee the scan test already gives — rejected as
in 005 P1); putting execution inside `audit/cycle.rs` (cycle runner already ~1 k lines; would
couple agent orchestration and order handling — violates the spirit of Constitution I).

## E2 — Proving "no AI on the path" and "nothing reaches the exchange trading interface"

**Decision**: (a) `tests/execution_boundaries.rs` scans every file under `src/execution/` and
fails on any `crate::gateway`, `crate::agents`, `crate::news`, `reqwest`, `tokio_tungstenite`,
or `anthropic` reference; `crate::` imports are limited to an allowlist (`policy::approval`,
`policy::input`, `policy::risk_state`, `exchange::types`, `domain`, `sizing`, `clock`, `audit`
for `task.rs` only). Agent `PositionActionInput` is converted to `policy::input::Action` outside
`execution/` (as 005 did for proposals). (b) `ExchangeAdapter` has no order method at all, and
this feature adds none; the paper venue is an in-process struct. (c) The HTTP stub in
`tests/common/fake_binance.rs` records every request path; a test asserts none matches
`/api/v3/order*`, `/api/v3/orderList*`, `/sapi/*`, or carries a signature (SC-001, US1-7).

**Rationale**: Constitution I names the Executor and Position Monitor explicitly. A source scan
is cheap, deterministic, and already accepted in 005. Not adding trading methods to the adapter
trait makes (FR-001) structurally true for this version.

**Alternatives considered**: adding `place_order` to `ExchangeAdapter` with a paper
implementation (speculative seam for live mode — Constitution IX forbids until live mode needs
it); runtime-only call tracing (would miss unexercised paths).

## E3 — Concurrency model: who owns the account

**Decision**: One tokio task, `ExecutionTask`, exclusively owns the `PaperAccount` (account +
order book + position) and the `PositionMonitor`. It receives, in order on one channel:
market ticks (`Book`, forming `Candle`, closed `Candle`) from the market driver, approved
actions from the cycle runner (with a oneshot reply), and a 60 s supervision tick. The market
driver sends the candle close to `ExecutionTask` first; the task applies fills in the closing
candle, cancels an expired entry remainder (FR-015), runs due time exits (FR-018), writes risk
state, and only then forwards the `CandleClose` to the cycle runner. Event-cycle triggers are
sent from the task to the cycle runner through the same close channel as a distinct
`CycleTrigger::Event` message.

**Rationale**: A single owner removes locks and makes the ordering requirements (fills before
cancel, time exit before the cycle reads the position, stop fill before a pending partial exit —
EC-3.6) a property of message order rather than of locking discipline. The cycle runner
already runs one cycle at a time (004 US6); the trigger is dropped, not queued, if a cycle is
running (FR-023).

**Alternatives considered**: `Arc<Mutex<PaperAccount>>` shared by monitor and executor (lock
ordering bugs; ordering guarantees implicit); running execution inside the cycle runner task
(monitor would stall during a 60–120 s agent cycle — violates AR-10 "between cycles").

## E4 — Market data fan-out to the monitor

**Decision**: Extend `market::driver::DriverConfig` with
`ticks: Option<mpsc::Sender<MarketTick>>` where `MarketTick` is `Book(BookTop)`,
`Forming(Candle)`, `Closed(Candle)`, `Stale { since }`, `Fresh`. The driver already consumes
`MarketEvent`s; it forwards those of the Instance pair/interval after its own state update. The
existing `closes` channel is re-pointed at `ExecutionTask`, which forwards to the cycle runner.

**Rationale**: 002's driver is the single subscriber to the live feed; a second subscription
would double weight/rate use. Stale/Fresh markers implement the edge case "resting orders are not
evaluated on stale quotes; evaluation resumes from the next closed candle's full range".

**Alternatives considered**: monitor polling `book_top` REST every second (rate cost, misses
intra-second gaps); a broadcast channel (lossy under lag — a dropped closed candle could hide a
stop trigger).

## E5 — Fill model arithmetic (FR-006, FR-008, FR-009, FR-010)

**Decision**: Implemented as pure functions over `rust_decimal::Decimal`:

- Entry bound `B = floor_to(ref × (1 + tol), price_increment)`; `limit` method
  `L = floor_to(min(ask, B), price_increment)`; `market` method `L = B`, immediate fill price
  `floor_to(min(ask × (1 + slip), B), price_increment)` when `ask ≤ B`.
- Resting buy through ⇔ `ask < L` or closed-candle `low < L`; resting sell (target) through ⇔
  `bid > T` or closed-candle `high > T`. Fill at `L`/`T`, maker rate.
- Volume budget per evaluation = `0.10 × (cum_volume_now − cum_volume_at_prev_eval)` of the
  current Instance-interval candle; per-order `last_seen_volume` reset when a new candle opens.
- Chunk = `floor_to(min(budget, remaining), qty_increment)`; apply only if chunk ≥ min size and
  chunk × price ≥ min value; if `remaining − chunk` is non-zero and below the minimums, take the
  whole remainder when budget allows, else reduce chunk so a conforming remainder is left;
  else wait. Unused budget is not carried forward.
- Stop trigger ⇔ `bid ≤ S` or closed-candle `low ≤ S`. Gap case (first observation already
  beyond: `candle.open < S` on the first candle observed after placement/last evaluation, or
  first live `bid < S`) fills at that open/bid with no slippage, gap risk
  `= (S − fill) × qty`. Otherwise fill `floor_to(S × (1 − slip), price_increment)`. Taker rate.
- Market-type exit fills at `floor_to(bid × (1 − slip), price_increment)`, taker rate, full
  quantity (no volume cap — RP-10.3 "regardless of slippage limits").
- Stop-before-target when a single closed candle crosses both (US3-5).
- Fees in quote: buy fee = `qty × price × rate` added to cost; sell fee deducted from proceeds.
  Fee amounts are not rounded (exact decimal; `rust_decimal` scale ≤ 28 suffices for
  products of three values with ≤ 8 dp each).

**Rationale**: Every rule above is a verbatim encoding of a Clarification; all rounding is
floor so no price/quantity ever exceeds its bound (NFR-5.3). Prices on the sell side are floored
too, which is conservative (worse for the Instance).

**Alternatives considered**: rounding fees to the quote asset precision (exchange-dependent, not
in the neutral `TradingRules`; would break SC-004 hand computation); carrying unused volume
budget across evaluations (lets a long-resting order take > 10 % of a candle — forbidden by
FR-008).

## E6 — Client order identifier and idempotency (FR-013, SC-008)

**Decision**: `client_id = "act-" + lowercase_hex(sha256(instance_id ‖ cycle_id-or-"sys" ‖
action_digest ‖ purpose ‖ seq))[..32]` (exactly 36 chars, Binance's limit for `newClientOrderId`, so
the same scheme survives live mode). `seq` is 0 for agent actions; for system-rule orders it is
the position's monotonically increasing protective-order generation (stop replacement n,
target replacement n, time exit, forced exit). `PaperVenue::place` is idempotent on client id:
a second request returns the existing order and records `duplicate_detected`.

**Rationale**: Deterministic from (action, cycle) ⇒ a retried request maps to the same id
(FR-013); sha2 is already a dependency (005 action digest).

**Alternatives considered**: UUID v7 per request (not deterministic — a retry after a crash would
create a second order); a counter alone (collides across Instances in a later shared-account
live mode).

## E7 — Record-before-act and audit format (FR-014, Constitution II/VIII)

**Decision**: New trail entry kind `execution` (envelope `kind = "execution"`, body `v = 1`)
with an `event` discriminator: `order_request`, `order_update`, `fill`, `position_opened`,
`position_changed`, `position_closed`, `protection_corrected`, `action_refused`,
`action_discarded`, `account_opened`. For each order operation the task appends
`order_request` (status `pending_submission`) **before** calling the venue, then
`order_update` with the outcome. If the first append fails nothing is placed and the existing
003 halt path runs; if the second fails the order is marked `unknown` in memory and the next
action on it first looks it up by client id (FR-014, US6-7). The Decision Record moves to format
**v4**: adds `trigger` (`scheduled` | `event`), `event_reference_price`, and
`allowed_outcomes`, and `discard` (pre-policy discards with reason/requested/held), with
read-time upgrade of v1–v3 (`trigger = scheduled`, `discard` absent). Order creation, Executor
refusals and "entry not filled" happen after the record (record-before-approval, 005) and are
`execution` entries carrying the record's `cycle_id`.
`verify` learns the new kind and v4.

**Rationale**: One envelope kind keeps `verify` and readers simple; the event discriminator is
the same approach 005 used for `risk_event`. Decision Record changes are needed because the
outcome "no action" with a discard reason and the event-cycle trigger are properties of the
cycle (US4-5, US5-2). Mirrors 004 (v2) and 005 (v3) migration practice (NFR-10.5).

**Alternatives considered**: one envelope kind per event (ten new kinds in `verify`; noisy);
keeping Decision Record at v3 and recording the trigger only in the operational log (not
tamper-evident; violates VIII).

## E8 — Persistence of account state for `status` / `trades`

**Decision**: The trail is the source of truth (`trades` rebuilds positions, orders, fills by
folding `execution` entries — reproducibility, VIII). A derived owner-only sidecar
`records/<id>/paper_account.json` (atomic replace, 0600, via `audit::perms`) is rewritten after
every state change so `status` stays < 1 s without folding the trail. `risk_state.json` (005) is
updated in the same step: `position`, `pending_entry`, `realized_today`, `entries_today`,
`consecutive_losses`, `third_loss_closed_at`, `cooldown_until`, `last_exit_fill_at`,
`peak_equity`, `last_mark` (FR-027). `OpenPosition` gains optional `target_price`,
`average_entry`, `opened_at` (serde default, sidecar format bumped 1 → 2 with default read).

**Rationale**: Mirrors 005's sidecar approach; status speed requirement; analytics reproducible
from records. A test asserts `fold(trail) == paper_account.json` at the end of every
integration scenario.

**Alternatives considered**: SQLite (new native-ish dependency, against V/IX); sidecar as the
only record (not tamper-evident).

## E9 — Event cycle (FR-023, US5)

**Decision**: `PositionMonitor` holds `cycle_reference_price` (best bid recorded by the cycle
runner at each cycle start, sent to the task via `CycleStarted { bid }`) and `cycle_running`.
On each `Book` tick with an open position and no running cycle: if
`|bid − ref| / ref > event_move` → send `CycleTrigger::Event { bid, ref }` and set
`ref = bid`. On `CycleEnded` the task re-checks against the reference recorded at that cycle's
start. The cycle runner, for an event trigger (and for any cycle while Halted with a position),
runs the same team with `allowed = PositionActionsOnly`; an entry outcome is discarded with
reason `entries_not_permitted_in_event_cycle` / `entries_not_permitted_while_halted`.

**Rationale**: Strictly greater-than gives "2.9 % → none, 3.5 % → one"; reset gives "same move
triggers once" (US5-3).

**Alternatives considered**: comparing against last closed candle close (spec says the price at
the start of the last cycle); queueing triggers (FR-023 forbids).

## E10 — Configuration of slippage and event-move threshold (FR-011, FR-023)

**Decision**: Two new start settings resolved through the existing 001 layered config
(CLI flag > env > profile > `config.toml` > default), shown in `status` with their source:
`--slippage <PCT>` (key `slippage`, default `0.1%`, `0 ≤ x < 5%`) and `--event-move <PCT>`
(key `event_move`, default `3%`, `1% ≤ x ≤ 10%`). Parsed with the existing exact-decimal
percentage parser used by `config::limits` (floats refused); error names the parameter.

**Rationale**: They are execution parameters, not RP-9 risk limits, so they do not join
`LimitKey` (keeps 005's 13-key contract intact).

**Alternatives considered**: `--limit slippage=…` (would mix non-risk params into the limits
table and 005's `risk` view).

## E11 — Supervision cadence and the clock (FR-018 "at least once per minute")

**Decision**: `ExecutionTask` uses `tokio::time::interval(60 s)` on the runtime clock for the
supervision tick; wall times recorded come from the injected `Clock`. Tests use
`tokio::time::pause()` (already enabled via `tokio` `test-util` dev feature) plus the manual
clock.

**Rationale**: Existing pattern in 002/004 tests; no new dependency.

**Alternatives considered**: supervision only on market ticks (no tick during an outage would
skip verification).

## E12 — Protection failure path (FR-017, US2-5)

**Decision**: `PaperVenue` can reject a stop only for rule violations (increment/min) or a test
fault injection (`#[cfg(test)]`-free: a `FaultPlan` value passed at construction, default
empty, set only by tests via the public constructor). On rejection: refresh rules via
`ExchangeAdapter::trading_rules`, conform, retry once; on second failure: market sell of the
full quantity (`forced_exit`, system rule), then `Halt { reason: protection_failed }` through
005's halt mechanism (`risk_event` + lifecycle Halted).

**Rationale**: Exercises the real code path without a mock framework.

**Alternatives considered**: a trait for the venue to mock rejections (abstraction with one
production impl — IX).

## E13 — Dust, rule changes, pair suspension (FR-024, FR-025, EC-3.14/3.15)

**Decision**: After any exit fill, if `0 < remaining < min_order_size` or
`remaining × bid < min_order_value`, the remainder moves to `account.dust`, the stop/target are
cancelled, the position closes with its exit type, and status shows dust. On a trading-rules
refresh (002 refreshes every 24 h and on rejections) the task re-checks resting orders; any
that no longer conform is cancelled and replaced (stop first). A `pair_trading == false`
observation halts the Instance (`pair_suspended`, action required) and keeps stop/target; exit
attempts resume when trading resumes.

**Rationale**: Direct encodings of the spec edge cases.

**Alternatives considered**: keeping dust in the position (would block stop placement and FR-005
"one position" logic).

## E14 — Testing strategy (FR-029, Constitution III/VI)

**Decision**:

- Unit tables in `fill_model.rs` for every clarification example (ref 100 / tol 0.5 % / ask
  100.2 / slip 0.1 % → 100.3002 floored; ask 100.6 → rests at 100.5; exact touch no fill;
  chunk below minimum waits; gap open; both-crossed → stop).
- `proptest` (existing dev-dep): random sequences of ticks and actions ⇒ invariants: at most
  one position; Σ sold ≤ Σ bought; stop qty == position qty after every step; cash ≥ 0;
  no fill above `B`; total fills per candle ≤ 10 % volume.
- Integration tests (`tests/execution_*.rs`) drive `ExecutionTask` + `CycleRunner` with
  `FakeExchange`, `ScriptedProvider`, manual clock; one test per acceptance scenario US1–US6
  and SC-003/SC-005/SC-007.
- Spawned-binary CLI tests for `trades` and extended `status` (no colour, JSON one document,
  stderr errors).
- Committed trail fixture `trail-v1-v2-v3-v4` proving older formats still read and verify.

**Rationale**: Hermetic and deterministic; matches existing test layout.

**Alternatives considered**: snapshot-testing whole outputs only (weak on arithmetic).

## E15 — Dependencies

**Decision**: No new crates. `rust_decimal`, `sha2`, `serde`, `time`, `tokio`, `uuid`,
`proptest` already present. `cargo deny check` unchanged.

**Rationale**: Constitution V (rustls only, no native libs) and IX.

**Alternatives considered**: `data-encoding` for base32 client ids (truncated lowercase hex
from `sha2` output is enough at 128 bits; no new crate).
