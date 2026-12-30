# Research: AI Spend Tracking and Caps (012, breakdown id 004)

Phase 0 of `/speckit-plan`. The Technical Context had no open clarification items: the stack is
fixed by the constitution and `mise.toml`, and the spec's two clarification sessions fix every
numeric value. The items below settle *how* the spec maps onto the existing code
(`crates/actrader`). Each item: Decision / Rationale / Alternatives considered.

## R1. Where cost is computed and stored

- **Decision**: Keep `gateway/usage.rs` `ModelUsage::new` as the single place a cost is computed
  (once, at write time, from `PriceTable` in force for the cycle). Extend nothing in the cost
  formula; realign doc comments "USD" → "quote asset". The `PriceTable` given to the gateway
  becomes per-cycle (taken from the settings snapshot at cycle start, as tiers already are in
  011), not fixed at start.
- **Rationale**: FR-002 says "computed once, when written, stored with the prices used". The code
  already stores `unit_prices` (`Known{…}` or `"unknown"`) and `cost` (decimal string or
  `"unknown"`) per attempt, and already yields cost `0` for a priced tier with no response. A
  per-cycle table gives "new price from the next cycle" (US1-4) for free.
- **Alternatives**: Recompute cost at read time from a price history — rejected: violates "stored
  costs never change" and makes totals depend on a second store.

## R2. Prices as settings (FR-001, FR-009 pattern)

- **Decision**: Add `SettingKey::Price(ModelTier, PriceKind)` (4 keys: `price.standard.input`,
  `price.standard.output`, `price.advanced.input`, `price.advanced.output`) and
  `SettingKey::DailySpendCap` to `config/settings.rs`, handled by the 011 `SettingsBook` in the
  control desk: validate, classify, record Operator Action before apply, pending until promotion.
  Classification: a **price change is never a loosening** (it changes measurement, not a bound);
  setting a price where none existed is "tighten" (it enables enforcement); clearing a price is
  not offered (FR-001: prices are non-negative decimals; "unknown" is only the never-set state).
  Cap: raise = loosen (needs confirmation), lower = tighten.
- **Rationale**: Reuses the 011 mechanism exactly as FR-009 requires; one change path, one audit
  shape.
- **Alternatives**: Treat a price decrease as loosening (lower price ⇒ more requests before the
  cap). Rejected: the Operator states a fact about their bill, and a confirmation would push
  them to leave wrong prices in place; the cap itself remains the bound. Recorded in plan
  Summary as an assumption.

## R3. Daily cap configuration key and CLI option

- **Decision**: Config key `ai.daily_spend_cap` (string or integer decimal, ≤ 2 fractional
  digits, > 0, ≤ allocation), CLI `--ai-daily-cap <DECIMAL>` on `start` (`StartArgs` in `src/cli.rs`), resolved through
  the existing 001 layers with source labels; absent ⇒ proposal with source
  `proposed from interval`. No key exists for the 2 %/5 % thresholds; `ai.spend_warning` etc.
  fall to the existing unknown-key refusal.
- **Rationale**: matches the `[ai]` table already parsed in `config/ai.rs`; FR-008, FR-010.
- **Alternatives**: put it under `[limits]` — rejected: `[limits]` is the RP-9 set; the cap has
  no RP-9 bounds and is AI-specific.

## R4. Expected spend and proposal (FR-007)

- **Decision**: New pure module `spend/estimate.rs`:
  `worst_case_cycle(prices_in_use) = 6 × (65_536 × max_in + 16_000 × max_out) / 1_000_000`;
  `measured_cycle(history)` = mean cost of the last 20 **full** cycles with the current
  (roles → tiers) configuration when ≥ 5 exist and all have known cost; `cycles_per_day =
  86_400 / interval_secs`; `proposal = min(ceil2(1.5 × daily), ceil2(0.05 × allocation / 30))`.
  `ceil2` = `Decimal::round_dp_with_strategy(2, AwayFromZero)` for positive values. History is
  read from the Instance's own trail (previous runs of this Instance id), filtered by
  `cycle_mode = full` and the tier fingerprint.
- **Rationale**: exact decimals, no I/O in the computation (tests feed history); matches both
  worked examples (4.36608; 3.60; 1.67).
- **Alternatives**: average over all cycles regardless of tiers — rejected by spec ("current
  agent and tier configuration").

## R5. Spend ledger: in-memory figures, recomputed from the trail

- **Decision**: New `spend/ledger.rs` `SpendLedger` owned by the cycle runner: an ordered list of
  `(timestamp, Option<cost>, role, cycle_id, trade_id?)` built at start by replaying the
  Instance's trail usage entries (all runs), appended on every usage write. Queries: `today(now)`,
  `rolling_30d(now)` (`now − 720 h < t ≤ now`), `since_start`, `per_role`, `per_trade`, each
  returning `SpendFigure { known_sum, requests, unknown }`. Pure, clock passed in.
- **Rationale**: NFR-5.2/SC-009: recomputation from stored records; volume is tiny
  (≤ 6 records × 288 cycles/day × 30 days ≈ 52 k entries worst case at 5 m), so a Vec with
  binary search on time is sufficient.
- **Alternatives**: a separate spend sidecar file (like `risk_state_file.rs`) — rejected for
  figures (duplicate truth); a sidecar *is* used for the latched halt state for fast start, but
  the trail remains authoritative (R7).

## R6. Gating point: before each invocation, in the orchestrator

- **Decision**: Add a `SpendGuard` (trait-free struct holding `Arc<Mutex<SpendLedger>>`, cap in
  force, enforcement mode) passed into `agents/protocol.rs::run_bounded_under`. Before every
  `run_agent` call the orchestrator asks `guard.may_invoke(path)` where `path ∈ {Entry,
  MinimumSet}`; after every usage write the ledger updates. `MinimumSet` always passes.
  When `Entry` is refused mid-cycle: stop remaining entry invocations, drop any proposal
  (`dropped: daily AI spend cap reached`), and if a position is open and undecided invoke the
  Strategist once in position-management mode; outcome `ended_by_spend_cap`.
- **Rationale**: FR-011/012/026: the check sits before the Model Gateway call, inside the
  orchestration step; Policy Engine, Approval Gate, Executor, Position Monitor untouched. The
  analysts' `tokio::join!` (protocol.rs:621) means both start after one check ⇒ overshoot ≤ 2
  invocations, matching the spec.
- **Alternatives**: gate inside `ModelGateway` — rejected: the gateway cannot know entry vs
  position path, and would make cancellation look like a provider error.

## R7. Spend halts as risk-state halts

- **Decision**: Extend `policy/risk_state.rs` `HaltRule` with `AiSpendDailyCap`
  (`ResumeCondition::DailyReset`) and `AiSpend30Day` (`ResumeCondition::Operator`, latched), and
  add an `ai_spend_30d_armed: bool` edge-trigger flag (false after a resume while above; true
  once the figure is ≤ 5 %). The spend module computes the figures and calls
  `risk.assess_spend(now, figures)` which trips/clears; the existing entry gate ("no active
  halts") then blocks entries and cancels pending entries/Approval Requests exactly like
  drawdown (RP-5.5). Risk-state sidecar format bumps 2 → 3 (reads v1/v2).
- **Rationale**: FR-016/018 want independent reasons and the existing banner/status/halt
  plumbing; the Policy Engine reads halts as an input it is given (no Model Gateway dependency).
- **Alternatives**: a separate spend-halt store and banner — rejected: duplicates 005/010 halt
  display and cancellation paths.

## R8. Resume with acknowledgement

- **Decision**: New `ControlAction::ResumeAiSpend { acknowledged: bool, shown: ShownFigures }`
  and `ActionType::ResumeAiSpend` through the 010 control desk, preview → act, CSRF + freshness
  (`guard.rs`), mirroring `ResumeDrawdown`. Preview returns the dialog text with the 30-day
  spend, threshold, allocation, above/below, and re-trip rule; act records the shown text and
  figures. Serialised by the desk actor ⇒ second concurrent resume finds no halt.
- **Rationale**: FR-017, edge case "two screens".
- **Alternatives**: CLI resume — out of scope by spec.

## R9. Reduced cycles

- **Decision**: New pure `spend/precheck.rs` computing `PrecheckResult` from the last 15 closed
  candles (current + 14 prior), the previous cycle's summary (outcome, mode, evaluated close,
  time), news fetch status, position/pending flags, consecutive-reduced counter, and
  `first_after_start_or_resume`. The orchestrator gains `run_reduced`: Market Analyst only;
  `View::Neutral` ⇒ `no action`/mode `reduced`; otherwise continue `decide` with the Market
  Analyst's answer reused (no second invocation), mode `reduced_escalated`.
- **Rationale**: FR-019/020; deterministic inputs only (Constitution I).
- **Alternatives**: let the analyst decide whether to skip — rejected (agent authority).

## R10. Decision Record and trail format v9

- **Decision**: `RECORD_FORMAT_VERSION` 8 → 9. Decision Record body gains `ai_spend` block:
  `{cycle_cost, cycle_unknown, invocations, cycle_mode, day_spend, day_unknown, cap,
  rolling_30d, rolling_30d_pct, precheck?, dropped_proposal?}`. New trail entry kinds:
  `ai_spend_event` (cap reached, warning raised/cleared, halt tripped, enforcement mode changed,
  proposed cap put in force) and `ai_spend_skip` (cycle skipped by cap, zero cost). Operator
  Action types added: `ResumeAiSpend`, `AiPriceChange`, `AiDailyCapChange`. Migration-on-read:
  v1–v8 records read with `ai_spend` absent; costs from old usage entries reused; missing cost ⇒
  unknown. Committed v8→v9 fixture via `mise run fixtures-audit`.
- **Rationale**: Constitution VIII (schema change ships with migration), FR-027.

## R11. Costs page and status

- **Decision**: New `dashboard/costs_page.rs`: `GET /costs` (HTML, server-rendered like
  `settings_page.rs`) and `GET /api/costs` (JSON); resume via existing `/api/control/
  resume_ai_spend/{preview,}`. Fees from stored fills (`audit/trades.rs`). `status` gains
  `ai_spend` in human and `--json` forms. Reopened stopped Instance uses the existing
  read-only source (`dashboard/source.rs`).
- **Rationale**: FR-022/023/024; no JS framework, assets embedded (Constitution V).

## R12. Unwritable usage record

- **Decision**: If the trail append of a usage entry fails (after the existing ≤ 3 attempts),
  the ledger marks `entry_invocations_blocked`; the guard refuses `Entry` until restart, keeps
  `MinimumSet`, raises the existing "trail unwritable" banner with spend-specific text.
- **Rationale**: FR-028, 010 precedent (`control_trail_unwritable.rs`).

## R13. Dependencies

- **Decision**: No new crate. `rust_decimal` for all money, `time` for UTC day boundaries,
  existing `axum`, `serde`, `tokio`. `cargo deny` unchanged.
