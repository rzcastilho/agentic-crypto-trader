# Implementation Plan: Paper Execution and Position Management

**Branch**: `feature/006-paper-execution` | **Date**: 2026-12-21 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/006-paper-execution/spec.md`

## Summary

A paper Instance now trades end to end against an in-process simulated account funded with its
allocation. Entries approved by the 005 Policy Engine for the current cycle become simulated
limit buys bounded by `reference × (1 + tolerance)` (floored to the price increment); a fill
model driven by live best bid/ask and Instance-interval candles fills resting orders strictly
through their limit, at most 10 % of new candle volume per evaluation, in conforming chunks;
stops fill at the stop less slippage or at the gapped open/quote with gap risk recorded;
market-type exits fill at bid less slippage at the taker rate. Immediately after every entry
fill a stop (and target, as an OCO pair) covers exactly the position quantity; if protection
cannot be placed after one corrected retry the position is sold at market and the Instance
halts. An agent-free Position Monitor applies fills between cycles, verifies the stop every
minute, enforces target and time exits, and starts a position-actions-only event cycle on a
> 3 % move. Every order request is appended to the hash-chained trail before it takes effect
and its outcome after; results feed the 005 Instance Risk State so daily-loss, drawdown,
cooldown, exit-gap, and entries-per-day rules use real results. `status` gains a paper-account
block and a new `actrader trades <instance> [--json]` lists positions, orders, and fills.

Technical approach (details in [research.md](./research.md)): new module tree
`crates/actrader/src/execution/` with a pure core (fill model, account, orders, position,
executor decisions, monitor decisions) and one async owner task (`ExecutionTask`) that
receives market ticks, candle closes, approved actions, and a 60 s supervision tick on ordered
channels; candle closes pass through the task before reaching the cycle runner, which makes
"fills before window cancel" and "time exit before the cycle reads the position" message-order
facts. New trail entry kind `execution` (v1) and Decision Record v4 (`trigger`,
`allowed_outcomes`, pre-policy `discard`), with read-time upgrade of v1–v3. No new crates, no
exchange trading endpoint (the adapter trait gains no order method).

Assumptions recorded (spec ambiguities resolved without a human):

- **Execution placement**: module inside the existing crate with a source-scan boundary test
  (E1, E2). Rejected: a separate workspace crate — more structure for the same guarantee.
- **Single owner task** for account, venue, and monitor (E3). Rejected: shared
  `Arc<Mutex<…>>` — implicit ordering, lock-order risk around stop-first processing (EC-3.6).
- **Decision Record carries only pre-policy discards** (E7): the record is appended before the
  approval exists (005 record-before-approval), so order creation, Executor refusals, and
  "entry not filled" are `execution` entries joined by `cycle_id`. Rejected: editing or
  re-writing the record after execution (violates append-only, VIII).
- **Slippage and event-move are start settings, not RP-9 limits** (E10): new keys `slippage`
  (default 0.1 %, 0 ≤ x < 5 %) and `event_move` (default 3 %, 1–10 %) through the 001 layered
  config. Rejected: `--limit slippage=…` — would change 005's 13-key `risk` contract.
- **Client order id** = `act-` + 32 hex of SHA-256(instance, cycle-or-`sys`, action digest,
  purpose, seq), 36 chars to match Binance's future live limit (E6). Rejected: UUID per
  request (a retry would create a second order).
- **Trail is the source of truth; `paper_account.json` is a derived cache** for fast `status`
  (E8). Rejected: SQLite (new native-ish dependency) or sidecar-only (not tamper-evident).
- **Protection-failure fault injection** uses a `FaultPlan` value passed to `PaperVenue::new`
  (empty in production) instead of a mockable venue trait (E12, Constitution IX).
- **Fees are not rounded** (exact `Decimal`), all prices floored to the increment, sell-side
  prices floored too (conservative) (E5).

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing only — `rust_decimal` (all money), `time` (UTC), `sha2`
(client ids, reuse of 005 action digest), `serde`/`serde_json` (trail bodies, sidecars, JSON
output), `uuid` v7 (order/fill/position ids, drawn only from the injected `crate::ids::IdGenerator` held by
`execution/task.rs` and passed into pure code as values — never `Uuid::now_v7()` inside
`execution/`; Constitution VI), `tokio` (only `execution/task.rs`, channels and
supervision interval), `clap` 4 (`trades`, new start options), `tracing`, `thiserror`;
`reqwest`/`tokio-tungstenite` with rustls unchanged and never imported by `execution/`. Dev:
`proptest`, `tempfile`, `assert_cmd`, `predicates`, tokio `test-util`. No new crate; no OpenSSL
or other native library.

**Storage**: Local owner-only files (003 layout). `records/<id>/trail.jsonl` gains `execution`
entries and Decision Record v4; `records/<id>/risk_state.json` (005) sidecar format 1 → 2
(optional fields with defaults) and now written by execution; new derived sidecar
`records/<id>/paper_account.json` (atomic replace, 0600). Committed fixture
`tests/fixtures/audit/trail-v1-v2-v3-v4/`.

**Testing**: `cargo nextest` via `mise run test`, hermetic: table-driven unit tests for the fill
model (every Clarification example), `proptest` invariants (one position; Σ sold ≤ Σ bought;
stop qty == position qty after every step; cash ≥ 0; no entry fill above bound; ≤ 10 % of a
candle's volume), integration tests per user story driving `ExecutionTask` + `CycleRunner`
with `FakeExchange`, `ScriptedProvider`, manual clock, paused tokio time; spawned-binary CLI
tests for `status`/`trades`/`stop`/`start` refusals; source-scan boundary test; HTTP-stub
request log proving no trading endpoint is called.

**Target Platform**: Linux (x86_64, aarch64) and macOS (aarch64, x86_64), single static binary.

**Project Type**: Single-binary CLI with embedded loopback dashboard (Cargo workspace,
package `actrader`, lib + one bin).

**Performance Goals**: a tick evaluation (all resting orders of one Instance, ≤ 3) < 1 ms;
record-before-act append + venue apply + sidecar write < 20 ms per order operation; stop
reaction from the triggering tick to the recorded fill < 100 ms in-process; `actrader status`
< 1 s (sidecar read); `actrader trades` < 2 s for a day of 5m trading (fold of trail).

**Constraints**: zero orders/amendments/cancels to the exchange's trading interface (SC-001);
no AI on the path from approval to order or inside the monitor (Constitution I); record before
act, idempotent client ids (II); exact decimals, floor rounding never exceeding a bound (IV);
stop quantity always equals position quantity (SC-002); monitor keeps working with the AI
provider down (SC-005); older trails stay readable and verifiable (VIII).

**Scale/Scope**: one Instance per process, one pair, ≤ 1 position, ≤ 4 live orders (entry,
stop, target, one exit); ~10 new source files in `src/execution/` (~4–5 k lines incl. tests);
1 new CLI action (`trades`), 3 extended (`start`, `status`, `stop`, plus `record show`
fields); one new trail entry kind; record format v3 → v4.

All technical unknowns are resolved in research.md E1–E15; none remain open.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

Pre-research gate: PASS. Post-design re-check (after data-model and contracts): PASS with two
recorded deviations (system-rule orders without a per-order Policy pass under I; record-before-act
over protection when the trail is unwritable under II), both justified in Complexity Tracking.

- [x] **I. Reasoning separated from authority (NON-NEGOTIABLE)** — Executor and Position
  Monitor live in `src/execution/`, which may not import `gateway`, `agents`, `news`, or any
  HTTP/WS client (`tests/execution_boundaries.rs` source scan with import allowlist); agent
  `PositionActionInput` is converted to `policy::input::Action` outside the module; the
  Executor accepts only `Approved` actions whose 005 `Approval::accepts(action, cycle)` holds,
  or system-rule actions derived from an approved entry plan (FR-002); agents get only a
  read-only position snapshot. **Deviation (recorded in Complexity Tracking)**: system-rule
  orders (stop, target, resize, time exit, forced exit, conform-after-rule-change) carry no
  Policy pass bound to their own action and cycle; each is bound instead to the originating
  approval through `Order.origin = SystemRule { rule, entry_order_id }`, whose entry order
  carries the approval's `Decision { cycle_id, … }` origin (data-model.md `Order.origin`), may only reduce or
  protect exposure, and is refused without an open position derived from that approval.
- [x] **II. Safety survives the process (NON-NEGOTIABLE)** — Stop for the full quantity
  exists before any further processing after every entry fill, one corrected retry, else
  market sell + halt (FR-016/017); `order_request` appended before the venue call and outcome
  after, failure halts per 003 (FR-014); deterministic client ids with idempotent
  `PaperVenue::place` and lookup-before-retry for `unknown` (FR-013, SC-008); stale data blocks
  entries and never exits; halts never cancel stop/target. **Deviation (recorded in
  Complexity Tracking)**: if the pre-order append fails on the protection path, the append is
  retried at most twice more, then no order is created and the Instance halts with the position
  shown unprotected (spec FR-014) — record-before-act is never waived. "Stop resting on the exchange"
  applies in paper form (simulated venue) — live placement arrives with live mode; no
  withdrawal/transfer code exists.
- [x] **III. Operator-owned hard limits, proven by tests** — Policy Engine unchanged and still
  the only approver; execution feeds it real results via the Instance Risk State (FR-027) and a
  test proves the consecutive-loss cooldown from recorded trades (SC-007); slippage and
  event-move are Operator start settings with bounds; no agent path writes risk state.
- [x] **IV. Exact money and exchange neutrality** — All prices, quantities, fees, balances,
  results are `Decimal`; every rounding floors to the increment so nothing exceeds a bound
  (FR-006); `execution/` consumes neutral `exchange::types` (`TradingRules`, `BookTop`,
  `Candle`, `FeeSchedule`), never `exchange::binance`; client-id length fits Binance only as a
  constraint, not a type; all times UTC.
- [x] **V. Single static Rust binary** — Same single bin target; no new crate; rustls
  unchanged; `#![forbid(unsafe_code)]` kept in `lib.rs` (workspace `unsafe_code = "forbid"`);
  `trades` and extended `status` follow the CLI contract (no colour, one JSON document,
  stderr errors, non-zero exits) — contracts/cli.md.
- [x] **VI. Test-first, hermetic, deterministic** — Tests per acceptance scenario and per
  fill-model rule are written first in tasks; fakes for exchange/provider, injected clock and
  paused tokio time, no network; proptests for one-position and sell-never-exceeds-held
  (FR-029); every order state transition (data-model §2.1) has a test.
- [x] **VII. Secrets and least privilege** — N/A for credentials: paper execution reads no
  exchange key and signs nothing (test proves no signed request); new `paper_account.json` is
  created owner-only (0600) via `audit::perms`; nothing new on the dashboard (007).
- [x] **VIII. Append-only audit and observability** — Every order request, update, fill,
  position change, refusal, and discard is an `execution` trail entry in the hash chain; every
  order traces to a Decision Record or a system rule referencing the approved entry; analytics
  (`trades`) rebuilt from the trail; Decision Record v4 with read-time upgrade of v1–v3 and a
  committed mixed fixture; structured `tracing` for monitor actions; Operator errors use the
  three-part shape.
- [x] **IX. Simplicity and version-1 scope** — Spot, long-only, one position per Instance,
  paper simulator only; no order method added to `ExchangeAdapter`, no venue trait (fault
  plan value instead), no reconciliation, manual controls, flatten-on-stop, news trigger, or
  backtest replay (spec Assumptions).
- [x] **Toolchain (mise)** — No new tools; `fmt`, `lint` (clippy `-D warnings`), `test`
  (nextest `--locked`), `build --release --locked`, `deny` run via `mise run`; `Cargo.lock`
  unchanged.
- [x] **Workflow gates** — Touches the Executor, Position Monitor, and record storage: tests
  prove no-AI boundary, approval binding, record-before-act, idempotency, stop-equals-position,
  and trail verify/readability of older formats.

## Project Structure

### Documentation (this feature)

```text
specs/006-paper-execution/
├── plan.md              # This file
├── research.md          # Phase 0 (E1–E15)
├── data-model.md        # Phase 1: PaperAccount, Order (+ state machine), Fill, Position,
│                        #          ExecutableAction, MonitorState, config, risk-state, sidecar
├── quickstart.md        # Phase 1 validation guide
├── contracts/
│   ├── cli.md                 # start options, status paper block, `trades`, stop message, record show
│   ├── execution.md           # execution module API, fill-model normative examples, boundary
│   └── trail-entries-v4.md    # Decision Record v4, `execution` v1 entries, verify
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 (/speckit-tasks — not created here)
```

### Source Code (repository root)

```text
crates/actrader/
├── src/
│   ├── lib.rs                    # + pub mod execution
│   ├── execution/                # NEW — no AI, no exchange trading calls
│   │   ├── mod.rs                # re-exports, Costs, ExecutionConfig
│   │   ├── account.rs            # PaperAccount: cash free/reserved, base held/committed, dust
│   │   ├── order.rs              # Order, OrderStatus machine, Fill, OrderPurpose, Origin
│   │   ├── client_id.rs          # deterministic ClientOrderId (sha2)
│   │   ├── fill_model.rs         # pure fill rules (entry bound/limit, resting, stop, market, chunks)
│   │   ├── position.rs           # Position, results, dust, ExitType
│   │   ├── paper.rs              # PaperVenue (idempotent place/cancel/lookup, FaultPlan)
│   │   ├── executor.rs           # ExecutableAction validation → effects (pure)
│   │   ├── monitor.rs            # Position Monitor step functions (pure)
│   │   └── task.rs               # ExecutionTask: ordered channels, record-before-act, sidecars
│   ├── market/driver.rs          # + ticks channel (Book/Forming/Closed/Stale/Fresh); closes → execution task
│   ├── audit/
│   │   ├── envelope.rs           # + EntryKind::Execution
│   │   ├── record.rs             # + DecisionRecordV4, ExecutionEntry bodies
│   │   ├── formats.rs            # + v4 decoder; v1–v3 → v4 upgrade
│   │   ├── verify.rs             # + execution v1 and decision v4 rules
│   │   ├── cycle.rs              # CycleTrigger (scheduled|event), position-actions-only gating,
│   │   │                         #   pre-policy discard, hand approved action to ExecutionHandle
│   │   ├── risk_state_file.rs    # sidecar format 2
│   │   └── paper_account_file.rs # NEW: paper_account.json (atomic, 0600)
│   ├── policy/risk_state.rs      # OpenPosition + average_entry/target_price/opened_at; trade-close update fn
│   ├── agents/snapshot.rs        # real position block instead of "none" (FR-022)
│   ├── config/resolve.rs         # + slippage, event_move settings with source
│   ├── instance.rs               # spawn ExecutionTask; wire driver → task → cycle runner; stop message
│   ├── cli.rs                    # + `trades`, start `--slippage` / `--event-move`
│   ├── output.rs                 # + paper block in status, trades view (human/JSON), record show v4
│   └── main.rs                   # dispatch `trades`
└── tests/
    ├── execution_boundaries.rs        # source scan (Constitution I) + no trading endpoint (SC-001)
    ├── execution_entry.rs             # US1
    ├── execution_partial.rs           # US2
    ├── execution_monitor.rs           # US3, SC-005
    ├── execution_position_actions.rs  # US4
    ├── execution_event_cycle.rs       # US5
    ├── execution_results.rs           # US6, SC-004, SC-007, SC-008
    ├── execution_invariants.rs        # proptest SC-002
    ├── execution_cli.rs               # status/trades/stop/start refusals
    ├── trail_v4.rs                    # mixed v1–v4 read + verify
    ├── common/execution.rs            # NEW helpers: scripted ticks, approved-action builders
    └── fixtures/audit/trail-v1-v2-v3-v4/
```

**Structure Decision**: Keep the existing single Cargo workspace with one package
`crates/actrader` (lib + one bin). New code goes in the new directory
`crates/actrader/src/execution/` alongside the existing `src/policy/`, `src/audit/`,
`src/market/`, `src/agents/`; tests go in the existing `crates/actrader/tests/` (with shared
helpers in `crates/actrader/tests/common/`) and fixtures in
`crates/actrader/tests/fixtures/audit/`. No new crate or top-level directory.

## Phase Summary

- **Phase 0** — [research.md](./research.md): E1 placement, E2 boundary proof, E3 single-owner
  task, E4 tick fan-out, E5 fill arithmetic, E6 client ids, E7 trail/record v4, E8 sidecars,
  E9 event cycle, E10 settings, E11 supervision clock, E12 protection failure, E13 dust/rule
  change/suspension, E14 tests, E15 dependencies.
- **Phase 1** — [data-model.md](./data-model.md), [contracts/](./contracts/),
  [quickstart.md](./quickstart.md). Constitution re-check: PASS.
- **Phase 2** — `/speckit-tasks` (not part of this command). Suggested order: fill model and
  account (pure, test-first) → venue + client ids → executor → trail v4/execution entries →
  task + driver wiring → monitor + time exits → cycle runner gating/event cycles → risk-state
  writer → CLI (`status`, `trades`, `stop`, `start`) → fixtures and boundary tests.

## Complexity Tracking

Two recorded deviations (Constitution IX requires them here). Other design choices with a rejected
simpler/alternative option are recorded in Summary → Assumptions and research.md.

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| I: system-rule orders (stop, target, protective resize, time exit, forced exit, conform-after-rule-change; FR-002(b), T034/T042/T043/T046/T051) are placed without a Policy Engine pass bound to that exact order and cycle; time exits run in a cycle later than the approval. | Constitution II requires the stop immediately after every entry fill and exits that are never blocked (RP-1.4, RP-5.5); the Position Monitor acts between cycles with no cycle in progress, and a halt must never block an exit. Mitigation: every system-rule order is bound to the originating approval (`Order.origin = SystemRule { rule, entry_order_id }`, the entry order carrying the approval's `Decision` origin), may only protect or reduce the position derived from it, is refused otherwise (FR-002), and is recorded before it takes effect. | Routing each system-rule order through a fresh Policy pass in the current cycle: no cycle exists between closes, Policy rules (stale data, daily loss, halts) would reject exits that must pass, and a reject would leave a position unprotected — a worse breach of Constitution II. |
| II: on the protection path, when the pre-order append fails after two immediate retries, no stop/target/forced-exit order is created and the Instance halts with the position shown unprotected (spec FR-014, Clarification). | Record-before-act and "every position has a stop, else sell and halt" cannot both hold when the trail cannot be written; paper mode has no real funds at risk, while an unrecorded simulated order breaks the tamper-evident trail (VIII) that is this feature's output. Already-recorded stop/target stay in force. | Placing the stop or forced-exit sale without its record: violates "persisted before every order request" and leaves orders the trail cannot explain. Live mode must revisit this rule. |
