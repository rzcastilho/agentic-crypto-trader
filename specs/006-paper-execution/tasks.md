---

description: "Task list for 006 Paper Execution and Position Management"
---

# Tasks: Paper Execution and Position Management

**Input**: Design documents from `/specs/006-paper-execution/`

**Prerequisites**: plan.md, spec.md, research.md (E1–E15), data-model.md, contracts/ (`execution.md`, `cli.md`, `trail-entries-v4.md`), quickstart.md

**Tests**: INCLUDED. FR-029, Constitution VI, and the plan require test-first work: every acceptance scenario, every fill-model rule, and every order state transition has a test written before its implementation, all hermetic (`FakeExchange`, `ScriptedProvider`, manual clock, paused tokio time, no network).

**Organization**: Tasks are grouped by user story so each story can be implemented and tested independently once Phase 2 is done.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US6 map to the user stories in spec.md (US1–US3 are P1, US4–US6 are P2)
- Constrained fields cite `data-model.md` and their `Entity.field`; the data model is canonical. Do not copy its rules into code comments — cite it.

## Path Conventions

Single Cargo workspace, package `crates/actrader` (lib + one bin). All source paths below are relative to the repository root. New module: `crates/actrader/src/execution/`. Tests: `crates/actrader/tests/`. Run gates through `mise run fmt|lint|test|build|deny` (see quickstart.md §1).

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Module skeleton and shared test helpers. No new crates (research E15).

- [X] T001 Create the `execution` module skeleton: empty `mod.rs`, `account.rs`, `order.rs`, `client_id.rs`, `fill_model.rs`, `position.rs`, `paper.rs`, `executor.rs`, `monitor.rs`, `task.rs` under `crates/actrader/src/execution/`, and add `pub mod execution;` to `crates/actrader/src/lib.rs` (keep `#![forbid(unsafe_code)]`).
- [X] T002 [P] Create shared test helpers in `crates/actrader/tests/common/execution.rs` (scripted `MarketTick`/`Candle` sequences, approved-action builders using 005 `Approval`, manual-clock + paused-tokio-time harness driving `ExecutionTask` + `CycleRunner` with `FakeExchange` and `ScriptedProvider`) and register it in the `tests/common` module list.
- [X] T003 [P] Write the source-scan boundary test `crates/actrader/tests/execution_boundaries.rs` per contracts/execution.md "Boundary": no file under `src/execution/` references `crate::gateway`, `crate::agents`, `crate::news`, `reqwest`, `tokio_tungstenite`, or AI-provider identifiers; `crate::` imports restricted to the allowlist; pure files (`account.rs`, `order.rs`, `fill_model.rs`, `position.rs`, `client_id.rs`, `executor.rs`, `monitor.rs`, `paper.rs`) reference no `tokio`, `std::fs`, `std::time`, or `Clock::now`; no file under `src/execution/` references `Uuid::now_v7` or `Uuid::new_v4` (ids come from the injected `crate::ids::IdGenerator`, allowlisted for `task.rs` only). Add the HTTP-stub assertion that the request log never contains `/api/v3/order*`, `/api/v3/orderList*`, `/sapi/*`, or a signed request (SC-001, FR-001). It must pass trivially now and keep passing.

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Pure core types, audit formats, config, driver ticks, and the `ExecutionTask` shell that every story builds on.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete.

### Tests first

- [X] T004 [P] Write order state-machine tests inside `crates/actrader/src/execution/order.rs` (`#[cfg(test)]`): every transition of data-model.md §2.1 (`pending_submission→open→partially_filled→filled`, `cancelled`, `rejected`, `unknown→lookup`), illegal transitions refused, one `status_history` entry per change.
- [X] T005 [P] Write client-id tests inside `crates/actrader/src/execution/client_id.rs`: same (instance, cycle-or-`sys`, action digest, purpose, seq) → same id; any input change → different id; length and `act-` prefix per data-model.md `Order.client_id` (research E6).
- [X] T006 [P] Write account invariant tests inside `crates/actrader/src/execution/account.rs`: `reserve`/`release`/`apply_buy_fill`/`apply_sell_fill`/`move_to_dust` keep the invariants listed under data-model.md `PaperAccount.cash_free`, `PaperAccount.cash_reserved`, `PaperAccount.base_held`, `PaperAccount.base_committed`, including conservation of the allocation.
- [X] T007 [P] Write venue tests inside `crates/actrader/src/execution/paper.rs`: `place` is idempotent on `client_id` (second call → `Duplicate(status)`, no state change), `cancel`, `lookup`, rule-violation → `Rejected`, `FaultPlan` forces scripted rejections (research E12).
- [X] T008 [P] Write config tests in `crates/actrader/tests/execution_cli.rs` (new file): `start --slippage 7%` and `--slippage -1%` exit 2 with stderr naming `slippage`; `--event-move 0.5%` / `11%` exit 2 naming `event_move`; defaults, env (`ACTRADER_SLIPPAGE`, `ACTRADER_EVENT_MOVE`), `config.toml` precedence, and `status` listing both with source. Bounds are those of data-model.md §7 (Configuration additions: `slippage`, `event_move`); exact refusal text per contracts/cli.md.
- [X] T009 [P] Write trail-format tests in `crates/actrader/tests/trail_v4.rs` (new file) and commit the fixture `crates/actrader/tests/fixtures/audit/trail-v1-v2-v3-v4/` (one chain containing decision v1, v2, v3, v4 and `execution` entries of every `event`): reading upgrades v1–v3 to v4 with `trigger = "scheduled"`, `event_reference_bid = null`, `allowed_outcomes = "all"`, `discard = null`; `verify` accepts the chain; an unknown `execution.event` is a format error (contracts/trail-entries-v4.md).
- [X] T010 [P] Write risk-state sidecar tests in `crates/actrader/src/audit/risk_state_file.rs` (`#[cfg(test)]`): format-1 files still read (new `OpenPosition` fields default), format 2 round-trips (data-model.md §8).
- [X] T010a [P] Write position result tests inside `crates/actrader/src/execution/position.rs` (`#[cfg(test)]`): volume-weighted `Position.average_entry` over several entry fills, `Position.cost_basis` including buy fees, gross/fees/net for the scripted entry 100 → exit 110 with 0.1 % fees (exact `Decimal`, hand-computed values), `Position.status` `open → closed` per data-model.md §4.1.
- [X] T010b [P] Write sidecar tests inside `crates/actrader/src/audit/paper_account_file.rs` (`#[cfg(test)]`): shape round-trips per data-model.md §9, the file is created with mode 0600 (owner-only, `audit::perms`), replacement is atomic (no partial file on a failed write), and a missing file is rebuilt from the trail with identical content.
- [X] T010c [P] Write driver routing tests inside `crates/actrader/src/market/driver.rs` (`#[cfg(test)]`, paused tokio time): `MarketTick` variants (`Book`, `Forming`, `Closed`, `Stale`, `Fresh`) arrive on the tick channel in feed order, and a candle close reaches the execution-task channel and not the cycle runner directly (research E4).

### Implementation

- [X] T011 [P] Implement `Order`, `OrderPurpose`, `OrderKind`, `OrderStatus` (with transition function), `Fill`, `Origin` in `crates/actrader/src/execution/order.rs` per data-model.md §2–§3 (`Order.purpose`, `Order.side`, `Order.kind`, `Order.simulated`, `Order.reference_price`, `Order.status`, `Order.status_history`, `Order.quantity`, `Order.filled_quantity`, `Order.entry_method`, `Order.limit_price`, `Order.bound_price`, `Order.stop_price`, `Order.oco_group`, `Fill.observed_at`, `Fill.reference_price`, `Fill.trigger`, `Fill.fee_asset`, `Fill.liquidity`, `Fill.fee_quote`, `Fill.slippage_quote`, `Fill.slippage_fraction`, `Fill.gap_risk_quote`); all money `Decimal`, times UTC. Makes T004 pass.
- [X] T012 [P] Implement `ClientOrderId` in `crates/actrader/src/execution/client_id.rs` using `sha2` and the 005 action digest, citing data-model.md `Order.client_id` (research E6). Makes T005 pass.
- [X] T013 [P] Implement `PaperAccount` and its operations in `crates/actrader/src/execution/account.rs` per data-model.md §1 (`PaperAccount.cash_free`, `PaperAccount.cash_reserved`, `PaperAccount.base_held`, `PaperAccount.base_committed`, `PaperAccount.dust`, `PaperAccount.fees_paid_quote`). Makes T006 pass.
- [X] T014 [P] Implement `Position`, `ExitType`, result arithmetic (gross/fees/net, volume-weighted `Position.average_entry`, `Position.cost_basis`, `Position.status`, `Position.stop_price`, `Position.target_price`, `Position.opened_at`) in `crates/actrader/src/execution/position.rs` per data-model.md §4 and §4.1. Makes T010a pass.
- [X] T015 Implement `PaperVenue`, `PlaceOutcome`, `CancelOutcome`, `FaultPlan` in `crates/actrader/src/execution/paper.rs` (contracts/execution.md "Paper venue"). Depends on T011, T012. Makes T007 pass.
- [X] T016 Implement `Costs`, `ExecutionConfig`, and re-exports in `crates/actrader/src/execution/mod.rs`. Depends on T011–T015.
- [X] T017 [P] Add `slippage` and `event_move` settings (value, source, bounds, error naming the parameter) to `crates/actrader/src/config/resolve.rs`, the `--slippage` / `--event-move` options to `crates/actrader/src/cli.rs`, and their display in the `status` settings list in `crates/actrader/src/output.rs`; bounds per data-model.md §7. Makes T008 pass.
- [X] T018 Add `EntryKind::Execution` to `crates/actrader/src/audit/envelope.rs` and the `ExecutionEntry` body types for every event in contracts/trail-entries-v4.md (`account_opened`, `order_request`, `order_update`, `fill`, `position_opened`, `position_changed`, `position_closed`, `protection_corrected`, `action_refused`, `action_discarded`, `monitoring_stopped`) in `crates/actrader/src/audit/record.rs`.
- [X] T019 Add `DecisionRecordV4` (`trigger`, `event_reference_bid`, `allowed_outcomes`, `discard`) to `crates/actrader/src/audit/record.rs`, set `RECORD_FORMAT_VERSION = 4` in `crates/actrader/src/audit/mod.rs`, and add the v4 decoder plus v1–v3 → v4 read-time upgrade in `crates/actrader/src/audit/formats.rs`. Depends on T018.
- [X] T020 Teach `crates/actrader/src/audit/verify.rs` the `execution` v1 and decision v4 rules (ordering guarantee `order_request < order_update(open) < fill* < order_update(final)`, unknown `event` → format error). Depends on T019. Makes T009 pass.
- [X] T021 Extend `OpenPosition` (`average_entry`, `target_price`, `opened_at`, all `#[serde(default)]`) in `crates/actrader/src/policy/risk_state.rs` and bump the sidecar to format 2 in `crates/actrader/src/audit/risk_state_file.rs` per data-model.md §8. Makes T010 pass.
- [X] T022 [P] Implement the derived sidecar `records/<id>/paper_account.json` (atomic replace, owner-only 0600 via `audit::perms`, rebuild-from-trail when missing) in new `crates/actrader/src/audit/paper_account_file.rs`, shape per data-model.md §9; register in `crates/actrader/src/audit/mod.rs`. Makes T010b pass.
- [X] T023 Add the tick channel to `crates/actrader/src/market/driver.rs`: `MarketTick` (`Book`, `Forming`, `Closed`, `Stale`, `Fresh`) on an ordered `mpsc`, and route candle closes to the execution task instead of straight to the cycle runner (research E4). Makes T010c pass.
- [X] T024 Implement the `ExecutionTask` shell, `ExecutionHandle` (`execute`, `cycle_started`, `cycle_ended`, `snapshot`, `stop_monitoring`), `spawn`, and `CycleTrigger` in `crates/actrader/src/execution/task.rs` per contracts/execution.md: single owner of account, venue, and monitor state; ordered channels; 60 s supervision interval; writes `account_opened` at start; generic effect application (append `order_request` → venue → append `order_update`/`fill` → update account/position → write `risk_state.json` and `paper_account.json`); append failure before apply ⇒ no apply and 003 halt (on the protection path: retry the append at most twice more first, halt reason `trail unwritable — position unprotected`, recorded stop/target stay in force, `paper_account.json` `unprotected_reason` set per data-model.md §9 — spec FR-014, contracts/execution.md); order/fill/position ids drawn from the injected `Arc<dyn IdGenerator>` (`*ids.next_id().as_uuid()`), never `Uuid::now_v7()`. Depends on T015, T016, T018, T021, T022, T023.
- [X] T025 Wire the task into `crates/actrader/src/instance.rs`: spawn `ExecutionTask` with the instance writer, risk-state handle, adapter, clock, the Instance's `IdGenerator` (`UuidV7Generator` in production), and driver channels; forward `cycle_out` into the existing cycle runner; keep behaviour unchanged for an Instance that never trades. Depends on T024.

**Checkpoint**: foundation ready — `mise run test` green, boundary test green, old trails still verify; user stories can start.

---

## Phase 3: User Story 1 - An approved entry becomes a protected paper position (Priority: P1) 🎯 MVP

**Goal**: A Policy-approved entry becomes a bounded simulated limit buy, fills through live prices, opens a position, and immediately gets a stop (and target) for exactly the filled quantity; the Operator can read it.

**Independent Test**: Scripted approved entry + fake feed + manual clock → one order with unique client id and limit ≤ bound, a fill with fee/slippage, an open position, stop qty == filled qty, a target, zero trading-interface calls.

### Tests for User Story 1 (write first, confirm failing)

- [X] T026 [P] [US1] Write the fill-model table tests in `crates/actrader/src/execution/fill_model.rs` (`#[cfg(test)]`) for every entry row of the normative table in contracts/execution.md: market entry immediate (100.30, taker), market entry rests (100.50), limit entry (100.20, maker), touch only (no fill), through (≤ 10 % of Δvolume at limit), chunk too small (waits), plus bound never exceeded and `conform_chunk` never leaving a remainder below the minimum (FR-006, FR-008).
- [X] T027 [P] [US1] Write executor decision tests in `crates/actrader/src/execution/executor.rs` (`#[cfg(test)]`) for entries: approval bound to a different action / previous cycle / unknown action type → `Refused(not_bound|unknown_action)` with no state change; entry while halted → `Refused(halted)`; entry with position or pending entry → `Discarded(position_exists)`; insufficient cash → `Discarded(insufficient_cash)`; nonconforming → retry-once rule (FR-002, FR-005, FR-007, FR-025, FR-026).
- [X] T028 [P] [US1] Write `crates/actrader/tests/execution_entry.rs` covering spec US1 acceptance 1–9: record-before-act order (`order_request` before `order_update(open)`), quantity floored, limit ≤ bound, fill at limit at the maker rate with fee/fee asset/slippage/exchange time, position opens, stop equals filled quantity with target beside it before any further processing, touch-only no fill, refusals recorded, and no trading-endpoint request.
- [X] T029 [P] [US1] Add `status` paper-block and `trades` tests to `crates/actrader/tests/execution_cli.rs`: human output without colour, `--json` is exactly one document with decimals as strings, `No trades yet.` when empty, unknown instance → exit 1 with three-part error on stderr, failed-verify trail still prints with a `warning:` line (contracts/cli.md).

### Implementation for User Story 1

- [X] T030 [US1] Implement `entry_bound`, `entry_limit`, `immediate_market_entry`, `evaluate_resting`, `conform_chunk`, and `Observation` in `crates/actrader/src/execution/fill_model.rs`: floor-only rounding, strictly-through rule, ≤ 10 % of candle volume since the order's previous evaluation (`Order.last_seen_volume`), maker/taker choice per research E5; entry prices per data-model.md §2 `Order.entry_method`, `Order.limit_price` (`L`), `Order.bound_price` (`B`), each fill stamped with `Fill.observed_at`, `Fill.trigger`, and `Fill.reference_price` from `Order.reference_price`. Makes T026 pass.
- [X] T031 [US1] Implement `ExecutableAction`, `ExecContext`, `Effect`, `Rejection`, and `decide` for `Approved` entries (validation steps 1–4 and 8 of data-model.md §5, cash reservation per FR-007 citing `Order.reservation`) in `crates/actrader/src/execution/executor.rs`. Makes T027 pass.
- [X] T032 [US1] Implement the Position Monitor entry path in `crates/actrader/src/execution/monitor.rs`: `MonitorState`, `on_tick`/`on_close` evaluating resting entry orders on every `Book`/`Forming`/`Closed` observation, emitting `ApplyFill` effects (data-model.md §6; stop-first ordering is added in US3).
- [X] T033 [US1] In `crates/actrader/src/execution/task.rs` implement `execute(Approved{entry})`: create the entry order with deterministic client id and `Order.window_ends_at`, reserve cash, immediate market-entry fill at the taker rate, apply fills from monitor effects to account/position, open the position (`position_opened`, `Position.time_exit_at` from the proposal's time-exit candles), and refresh trading rules then conform-and-retry once on rule violation (FR-025, via `ExchangeAdapter` rules refresh only).
- [X] T034 [US1] In `crates/actrader/src/execution/executor.rs` and `task.rs` implement `SystemRule::PlaceProtection`: immediately after every entry fill, place the stop for the full position quantity and the target as an OCO partner (`Order.oco_group`) before any further message is processed; client ids use `Position.protection_generation` as `seq`; record `origin = system_rule` referencing the approved entry (FR-016, FR-019).
- [X] T035 [US1] In `crates/actrader/src/audit/cycle.rs`, after Policy approval call `ExecutionHandle::execute(Approved{…})` (action, approval, cycle id, record ref, time-exit candles, approving close) and keep the 005 approval one-cycle semantics; append `execution/action_refused` for refusals. Depends on T033.
- [X] T036 [P] [US1] Implement the trail fold for `trades` in new `crates/actrader/src/audit/trades.rs` (positions → orders → fills, rebuilt from the trail, newest first, joined Decision Record refs) and register it in `crates/actrader/src/audit/mod.rs`.
- [X] T037 [US1] Add the `trades <instance> [--json]` subcommand in `crates/actrader/src/cli.rs`, dispatch it in `crates/actrader/src/main.rs`, and render the human and JSON views in `crates/actrader/src/output.rs` per contracts/cli.md. Depends on T036. Makes the `trades` tests of T029 pass.
- [X] T038 [US1] Render the "Paper account (simulated — internal simulator, no exchange orders)" block (human and `paper` JSON object) in `status` in `crates/actrader/src/output.rs`, reading `paper_account.json`; `position` is `null` when flat; when `unprotected_reason` (data-model.md §9) is set, the `Protection  UNPROTECTED … action required` line and JSON `unprotected_reason` per contracts/cli.md (spec FR-014; asserted by T040b). Makes the `status` tests of T029 pass.

**Checkpoint**: US1 independently testable — `mise exec -- cargo nextest run --locked --test execution_entry` green. This is the MVP.

---

## Phase 4: User Story 2 - Partial fills, unfilled entries, and the protective stop stay consistent (Priority: P1)

**Goal**: Entry windows cancel remainders, the stop always equals the position quantity, protection failure sells at market and halts, dust is handled, and the monitor repairs a wrong stop.

**Independent Test**: 40 % fill then window close → remainder cancelled, position = 40 %, stop = 40 %; scripted stop-placement rejection → market sale + halt.

### Tests for User Story 2 (write first, confirm failing)

- [X] T039 [P] [US2] Write `crates/actrader/tests/execution_partial.rs` covering spec US2 acceptance 1–7 (SC-003a): window close cancels the remainder and keeps the filled part, no-fill releases reserved cash and records "entry not filled", second fill resizes stop and target in the same step, partial exit resizes protection before further processing, protection failure → one corrected retry → market sell + Instance Halted with reason visible in `status`, sub-minimum remainder → dust and closed position, missing/mis-sized stop repaired and `protection_corrected` recorded.
- [X] T040 [P] [US2] Write `crates/actrader/tests/execution_invariants.rs` (proptest, SC-002, FR-029): one position at a time; Σ sold ≤ Σ bought; stop quantity equals position quantity after every step; `PaperAccount.cash_free` never below zero; no entry fill above its bound; fills against one candle ≤ 10 % of its volume. Drive random fill/cancel/resize sequences through `PaperVenue` and `PaperAccount`; extend with partial-exit operations once T057 lands.
- [X] T040a [P] [US2] Write `crates/actrader/tests/execution_rules_suspension.rs` covering EC-3.14 and EC-3.15 (FR-025; research E13): a trading-rules change that makes the resting stop and target non-conforming cancels and replaces both with conforming parameters, the stop replaced before the target and before any other order, stop quantity still equals `Position.quantity`, each replacement recorded `origin = system_rule`; conforming resting orders are left untouched; pair suspension with an open position halts the Instance with an action-required alert visible in `status`, keeps stop and target resting (never cancelled by the halt), attempts no exit while suspended, and attempts the due exit once trading resumes.
- [X] T040b [P] [US2] Write `crates/actrader/tests/execution_protection_trail.rs` covering the protection-path append-failure cases (spec FR-014, Clarification): a scripted trail-writer failure on the stop's `order_request` is retried at most twice more; when all attempts fail no stop order exists in `PaperVenue`, the Instance is Halted with reason `trail unwritable — position unprotected`, `status` shows the position unprotected, no forced-exit sale is made, and the chain still verifies; when a retry succeeds the stop is placed and no halt occurs.

### Implementation for User Story 2

- [X] T041 [US2] Implement entry-window handling in `crates/actrader/src/execution/monitor.rs` (`on_close`): apply fills observed in the closing candle first, then cancel the remainder at the close of the next Instance candle, release the reservation, emit `position_changed(entry_window_closed|entry_not_filled)` (FR-015, EC-3.1).
- [X] T042 [US2] Implement `SystemRule::ResizeProtection` / `ReplaceProtection` in `crates/actrader/src/execution/executor.rs` and `task.rs`: after every entry fill, partial exit, and adjustment, replace stop and target so their open quantity equals `Position.quantity`, stop first (FR-016, SC-002).
- [X] T043 [US2] Implement the protection-failure path in `crates/actrader/src/execution/task.rs` (research E12): on rejection, retry once with corrected parameters, otherwise `ForcedExit` market sell of the filled quantity at bid less slippage at the taker rate, close the position with exit type `forced`, and raise the Instance halt through the 003 halt mechanism with the reason recorded; halts never cancel stop or target (FR-017, FR-026); protection-path append failure follows T024's retry-then-halt rule with no forced sale (FR-014). Makes T040b pass.
- [X] T044 [US2] Implement `on_supervise` in `crates/actrader/src/execution/monitor.rs`: at least once per 60 s verify the stop exists and equals `Position.quantity` (and the target likewise), emit replacement/resize effects, and write `protection_corrected` (`missing`|`size_mismatch`|`nonconforming`) (FR-018, US2-7).
- [X] T045 [US2] Implement dust handling in `crates/actrader/src/execution/position.rs` and `account.rs`: a remainder below the pair minimum moves to `PaperAccount.dust`, its stop/target are released, the position closes with `Position.dust_quantity` set (FR-024, EC-3.12).
- [X] T046 [US2] Implement `SystemRule::ConformAfterRuleChange` in `crates/actrader/src/execution/executor.rs`/`task.rs`: on a trading-rules change cancel and replace non-conforming resting orders, stop first; on pair suspension halt with an action-required alert, keep stop and target, and retry exits when trading resumes (FR-025, EC-3.14, EC-3.15; research E13). Makes T040a pass.

**Checkpoint**: US1 and US2 pass independently; `execution_invariants` green.

---

## Phase 5: User Story 3 - Between cycles the Position Monitor enforces stops, targets, and time exits without agents (Priority: P1)

**Goal**: Stops (with gap risk), targets, and time exits fire from live prices and candles with no agent involved; both-crossed candles take the stop.

**Independent Test**: Four fresh positions replay (a) gap-below-stop candle, (b) non-gapping stop touch, (c) target-through candle, (d) exit time passing; fill price, fee, slippage, gap risk, and result match; zero provider calls.

### Tests for User Story 3 (write first, confirm failing)

- [X] T047 [P] [US3] Add stop/market table tests in `crates/actrader/src/execution/fill_model.rs` (`#[cfg(test)]`): stop gap (S 95, open 93 → fill 93, gap risk (95−93)×qty, no slippage), stop touch (S 95, bid 95 → 94.90 floored, taker), both crossed (S 95, T 110, low 94, high 111 → stop fills), market exit at bid less slippage at the taker rate, sell-side prices floored (research E5).
- [X] T048 [P] [US3] Write `crates/actrader/tests/execution_monitor.rs` covering spec US3 acceptance 1–7 and SC-005: gap-through-stop, plain stop with slippage and taker fee, target through strictly (touch does not fill) with stop cancelled, time exit at market with exit type `time`, both-crossed takes the stop, stop fill precedes cancel of a pending partial exit that would exceed holdings (EC-3.6), stale quotes not evaluated and the next closed candle evaluated by full range, time exit already past at open closes at the first monitoring step, time exit due at a close happens before that close's cycle reads the position, provider unavailable for 24 h of manual clock with 0 provider calls from execution, chain verifies intact.

### Implementation for User Story 3

- [X] T049 [US3] Implement `evaluate_stop` and `market_exit` in `crates/actrader/src/execution/fill_model.rs` (data-model.md §2–§3: trigger on `Order.stop_price`, gap fill at open/quote with `Fill.gap_risk_quote`, otherwise stop less slippage, always taker; market exits at bid less slippage; `Order.filled_quantity` updated per fill). Makes T047 pass.
- [X] T050 [US3] Extend `on_tick`/`on_close` in `crates/actrader/src/execution/monitor.rs` with the pessimistic per-tick order of data-model.md §6: stop → target → pending partial-exit sells (cancel any that now exceed held) → entry; target fills only strictly through its price; a stop fill cancels the target and vice versa and neither can fill for more than the position (FR-009, FR-018, FR-019, EC-3.6).
- [X] T051 [US3] Implement the time exit in `crates/actrader/src/execution/monitor.rs` and `task.rs`: `SystemRule::TimeExit` market-sells the whole position when `Position.time_exit_at` arrives (including already-passed at the first monitoring step); candle closes pass through the task before `cycle_out`, so the exit is applied before that close's cycle reads the position (FR-018; research E3/E11).
- [X] T052 [US3] Implement stale/fresh handling in `crates/actrader/src/execution/monitor.rs`: no evaluation of resting orders on quotes while `MonitorState.stale`, exits still allowed, next closed candle evaluated by its full range so an outage gap is still a gap (spec Edge Cases; research E4).
- [X] T053 [US3] Implement position close accounting in `crates/actrader/src/execution/position.rs` and `task.rs`: on the final exit fill set `Position.exit_type`, `gross_result`, `fees_quote`, `net_result`, `gap_risk_quote`, `closed_at`, `decision_refs`, and append `position_closed` (FR-024). The 005 risk-state assertions of US3 acceptance 6 are verified under T065 (implemented by T067).

**Checkpoint**: US1–US3 independently pass; protection works with the agent team down.

---

## Phase 6: User Story 4 - With a position open, the Strategist may only hold, tighten, or exit (Priority: P2)

**Goal**: Approved hold/tighten/partial/full actions execute exactly; mismatching actions are discarded and recorded, never clipped; agents see the real position.

**Independent Test**: Position of 1.0: hold → no order; tighten → stop replaced same quantity; partial 0.4 → sell 0.4, stop → 0.6; full → sell all, stop and target cancelled; exit 1.5 → no order, discard record, `no_action`.

### Tests for User Story 4 (write first, confirm failing)

- [X] T054 [P] [US4] Write `crates/actrader/tests/execution_position_actions.rs` covering spec US4 acceptance 1–7 (SC-003d): hold, tighten (replaces resting stop, quantity unchanged), partial exit sells exactly the floored quantity and resizes stop/target, full exit sells all and cancels stop/target with exit type `agent_exit`, exit > held discarded with requested and held and outcome `no_action` (Decision Record v4 `discard.reason = exceeds_held`), entry with position discarded `position_exists`, loosening stop discarded `stop_not_tighter`, any action with no position discarded `no_position`; the agent snapshot shows the real position and free cash (FR-022).
- [X] T055 [P] [US4] Add executor unit tests in `crates/actrader/src/execution/executor.rs` (`#[cfg(test)]`) for validation steps 5–7 of data-model.md §5, including the committed-quantity rule (`PaperAccount.base_committed`) so a sell never exceeds `base_held − base_committed`.

### Implementation for User Story 4

- [X] T056 [US4] Implement `decide` for position actions in `crates/actrader/src/execution/executor.rs`: stop adjust (tighter and below bid only) → replace stop for the same quantity; partial exit → market-type sell of exactly the stated quantity floored; full exit → sell all and cancel stop and target; all mismatches → `Discarded` with `requested`/`held`, never clipped (FR-020, FR-021, FR-004, RP-3.4). Makes T055 pass.
- [X] T057 [US4] Apply position-action effects in `crates/actrader/src/execution/task.rs`: market-type exit orders (`OrderPurpose::exit`) fill at bid less slippage, update `PaperAccount.base_held`/`base_committed`, resize protection (T042 path), close with `agent_exit`, and append `execution/action_discarded` for late discards (FR-010, FR-020).
- [X] T058 [US4] In `crates/actrader/src/audit/cycle.rs`, add the pre-policy position-action check (data-model.md §5 checks 3–7) against `ExecutionHandle::snapshot()`: on failure write Decision Record v4 `discard` (reason, requested, held, `original_decision`) with outcome `no_action` and call neither policy nor executor; convert agent `PositionActionInput` to `policy::input::Action` here, outside the execution module, and send position actions directly from the Strategist to the Policy Engine (FR-020, FR-021).
- [X] T059 [P] [US4] Replace the `"none"` position block in `crates/actrader/src/agents/snapshot.rs` with the real `PositionSnapshot` (quantity, average entry, stop, target, unrealized, `cash_free`) from `ExecutionHandle::snapshot()`; agents get a read-only view only (FR-022, Constitution I).

**Checkpoint**: US1–US4 independently pass.

---

## Phase 7: User Story 5 - A 3 % move triggers an out-of-schedule cycle that can only manage the position (Priority: P2)

**Goal**: With a position open, a move beyond the configured threshold starts exactly one position-actions-only event cycle; entries in it are discarded; no cycles without a position.

**Independent Test**: Last-cycle price 100, bid 103.5 → one event cycle (position actions only); entry proposal discarded; 102 → none; no position + 5 % → none.

### Tests for User Story 5 (write first, confirm failing)

- [X] T060 [P] [US5] Write `crates/actrader/tests/execution_event_cycle.rs` covering spec US5 acceptance 1–6 (SC-003c): 3.5 % rise and fall each trigger one event cycle with `allowed_outcomes = position_actions_only` and `trigger = event`; scripted entry discarded `entries_not_permitted_in_event_cycle`; no repeat for the same move (reference resets); 2.9 % no cycle; no position no cycle; no queued triggers while a cycle runs and the threshold re-checked against the price at that cycle's start; threshold from `event_move` (data-model.md §7); Halted-with-position cycles are position-actions-only with `entries_not_permitted_while_halted`; Halted without a position runs no cycles (FR-023, FR-026).

### Implementation for User Story 5

- [X] T061 [US5] Implement event-cycle detection in `crates/actrader/src/execution/monitor.rs`: `MonitorState.cycle_reference_bid`, `MonitorState.event_move` (trigger threshold), `cycle_running`, `on_cycle_started`, `on_cycle_ended` (re-check against the price recorded at that cycle's start), `TriggerEventCycle` effect only while a position is open and no cycle is running, never queued, reference reset on trigger (data-model.md §6; research E9).
- [X] T062 [US5] In `crates/actrader/src/execution/task.rs` emit `CycleTrigger::Event{ bid, reference, at }` on `cycle_out`, record `last_event_cycle_at` in the `paper_account.json` sidecar, and call `cycle_started`/`cycle_ended` around each cycle from the runner.
- [X] T063 [US5] In `crates/actrader/src/audit/cycle.rs` accept `CycleTrigger`, set `trigger`, `event_reference_bid`, and `allowed_outcomes = position_actions_only` for event cycles and Halted-with-position cycles, restrict the agent output schema accordingly, and discard any entry with `entries_not_permitted_in_event_cycle` / `entries_not_permitted_while_halted` as a pre-policy `discard`; skip cycles entirely when Halted with no position.
- [X] T064 [US5] Connect the event path in `crates/actrader/src/instance.rs`: the cycle runner consumes `Scheduled` and `Event` triggers from the task; an event cycle never overlaps a running cycle.

**Checkpoint**: US1–US5 independently pass.

---

## Phase 8: User Story 6 - Results and costs are recorded exactly and feed the risk state (Priority: P2)

**Goal**: Exact balances and results, record-before-act with idempotent ids and unknown-outcome lookup, risk state fed from real trades, and the Operator-facing result views.

**Independent Test**: Scripted entry 100 → exit 110 with 0.1 % fees matches hand-computed values exactly; three losing trades trigger the 005 cooldown; a repeated action yields one order.

### Tests for User Story 6 (write first, confirm failing)

- [X] T065 [P] [US6] Write `crates/actrader/tests/execution_results.rs` covering spec US6 acceptance 1–7: exact cash, holdings, fees, gross and net (SC-004); reservation at the maker/taker rate and abandon-without-order on insufficient cash; sell never exceeds uncommitted held and cash never negative; three consecutive losses make 005 `consecutive-loss-cooldown` reject the next entry using only recorded results (SC-007); `entries_today` +1 on the first fill only, never twice; first-append failure → no order and a 003 halt; unknown outcome → `PaperVenue::lookup` by client id before any further action and no duplicate; the same approved action executed twice yields one order and `Duplicate` (SC-008); `trades --json` and `paper_account.json` agree on cash, position, and orders (quickstart §4); two paper Instances on one pair stay isolated; the 00:00 UTC reset keeps the open position and resets only counters; also the US3 acceptance-6 risk-state assertions after each exit type.
- [X] T066 [P] [US6] Add CLI tests to `crates/actrader/tests/execution_cli.rs`: `stop` with an open position prints `The simulated position (0.00125 BTC, stop 68500.00) remains open and is no longer monitored.` and later `status` shows `Monitoring  not monitored`; `trades` shows gross/net/fees/gap risk/exit type and the "Refused or discarded actions" section; `record show` prints `Trigger`, `Allowed`, `Discarded`, and the joined `Execution` block (contracts/cli.md).

### Implementation for User Story 6

- [X] T067 [US6] Make `ExecutionTask` the writer of the Instance Risk State in `crates/actrader/src/execution/task.rs` using `crates/actrader/src/policy/risk_state.rs`: `position`, `pending_entry`, `realized_today`, `entries_today` (+1 on first entry fill, keyed by position id), `consecutive_losses`, `third_loss_closed_at`, `cooldown_until`, `last_exit_fill_at`, `peak_equity`, `last_mark` (FR-027, data-model.md §8); no agent path writes it.
- [X] T068 [US6] Implement unknown-outcome handling in `crates/actrader/src/execution/task.rs` and `paper.rs`: when the post-apply append fails mark the order `unknown`, begin the next effect on it with `PaperVenue::lookup(client_id)`, never re-send (FR-013, FR-014); ensure every order request is appended before it takes effect.
- [X] T069 [US6] Implement `ExecutionHandle::stop_monitoring` and `execution/monitoring_stopped` in `crates/actrader/src/execution/task.rs`, set `monitored = false` in the sidecar, and print the open-position line from `actrader stop` in `crates/actrader/src/instance.rs`/`crates/actrader/src/output.rs`; `status` shows `not monitored — Instance stopped; the simulated position remains open as recorded`.
- [X] T070 [P] [US6] Extend the `trades` fold in `crates/actrader/src/audit/trades.rs` and views in `crates/actrader/src/output.rs` with result fields (gross, fees, net, gap risk, exit type, Decision Record refs) and the `discarded_actions` list (refused/discarded events with requested and held).
- [X] T071 [P] [US6] Render the v4 fields in `actrader record show` in `crates/actrader/src/output.rs`: trigger and reference bid, allowed outcomes, discard line, and the `Execution` block joined from `execution` entries with the same `cycle_id` (`order created act-…`, `entry not filled`, `refused (reason)`, `discarded at execution (reason)`).

**Checkpoint**: All six stories independently functional.

---

## Phase 9: Polish & Cross-Cutting Concerns

- [X] T072 [P] Add structured `tracing` events (not secrets) for monitor actions, protection corrections, forced exits, and halts in `crates/actrader/src/execution/task.rs`; confirm Operator-facing errors use the three-part shape.
- [X] T073 [P] Add the performance checks from plan.md "Performance Goals" as `#[ignore]`-free lightweight assertions in `crates/actrader/tests/execution_monitor.rs` (tick evaluation of ≤ 3 resting orders, stop reaction in-process) and time `status`/`trades` in `crates/actrader/tests/execution_cli.rs`; relax thresholds only with a recorded reason.
- [X] T074 Re-run and, if needed, tighten `crates/actrader/tests/execution_boundaries.rs` after all code landed (import allowlist, pure-file rules, no trading endpoint), and confirm `ExchangeAdapter` gained no order method.
- [X] T075 Run `mise run fmt`, `mise run lint`, `mise run test`, `mise run build`, `mise run deny` and fix findings; confirm `Cargo.lock` has no new crates versus `main` (quickstart §1).
- [X] T076 Walk the quickstart: run each targeted test group in quickstart §2 and the expected-outcome table; run the optional manual smoke (§3) only if network and an AI credential are available, and report it skipped otherwise.

---

## Dependencies & Execution Order

### Phase dependencies

- **Setup (Phase 1)**: none; T002 and T003 parallel after T001.
- **Foundational (Phase 2)**: after Setup; **blocks all stories**. Inside it: tests T004–T010c first (parallel); T011–T014 parallel; T015 after T011/T012; T016 after T011–T015; T018 → T019 → T020; T021, T022, T017 independent; T023 independent; T024 after T015, T016, T018, T021, T022, T023; T025 after T024.
- **US1 (P1)** after Phase 2 — MVP, no story dependency.
- **US2 (P1)** after US1 (needs entry fills and `PlaceProtection`; T042 builds on T034).
- **US3 (P1)** after US1 (needs protection orders and monitor skeleton); independent of US2 except sharing `monitor.rs`/`task.rs`, so sequence US2 → US3 or coordinate edits.
- **US4 (P2)** after US2 (needs `ResizeProtection`) and US3 (market exit fills, close accounting).
- **US5 (P2)** after US1 and Phase 2 (T024/T025); T063 shares `audit/cycle.rs` with T035 and T058 — sequence the edits.
- **US6 (P2)** after US3 (close accounting) — T067 consumes closed positions; T070/T071 independent of each other.
- **Polish** after all desired stories.

### Within each story

Tests first and failing → pure logic → task wiring → cycle/CLI integration. Tasks touching the same file (`fill_model.rs`, `executor.rs`, `monitor.rs`, `task.rs`, `cycle.rs`, `output.rs`) are never marked [P] against each other.

## Parallel Opportunities

- Phase 2 tests T004–T010c run together; implementation T011–T014, T017, T021, T022, T023 run together.
- US1: T026, T027, T028, T029 together; later T036 in parallel with T033–T035.
- US2: T039, T040, T040a, and T040b together.
- US3: T047 and T048 together.
- US4: T054 and T055 together, T059 alongside T056–T058.
- US6: T065 and T066 together; T070 and T071 together.
- With several developers after Phase 2: one on US1 → US2 → US3 (execution core), one on trail/CLI work (T036–T038, T066, T070, T071), one on cycle-runner work (T058, T063).

### Example: User Story 1 test batch

```text
T026 fill_model.rs entry table tests
T027 executor.rs entry decision tests
T028 tests/execution_entry.rs
T029 tests/execution_cli.rs status/trades
```

## Implementation Strategy

### MVP first (User Story 1)

1. Phase 1 + Phase 2, then US1 (Phase 3).
2. **Stop and validate**: `mise exec -- cargo nextest run --locked --test execution_entry` and `--test execution_boundaries`; check `status` and `trades` on a scripted run.
3. US1 alone is not safe to leave unattended (no window cancel, no stop enforcement) — it is a demonstrable increment, not a releasable one; ship US1–US3 together as the P1 release (protection is Constitution II).

### Incremental delivery

1. Foundation → US1 (protected paper position).
2. US2 → entry windows, resizing, protection failure, dust, supervision.
3. US3 → stops, targets, time exits with gap risk, no AI.
4. US4 → Strategist position actions and real snapshot.
5. US5 → event cycles.
6. US6 → exact results, risk-state feed, operator views.
7. Polish → gates and quickstart.

## Notes

- `[P]` = different files, no dependency on an incomplete task.
- Each task names a file or test; commit after each task or logical group (record-before-act and idempotency tests must be green before moving on).
- Do not add an order method to `ExchangeAdapter`, a venue trait, or any import of gateway/agents/news/HTTP clients in `src/execution/` (plan Constitution Check I, IX).
