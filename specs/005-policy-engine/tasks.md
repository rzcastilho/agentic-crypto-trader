---

description: "Task list for 005 — Deterministic Policy Engine and Instance Halts"
---

# Tasks: Deterministic Policy Engine and Instance Halts

**Input**: Design documents from `/specs/005-policy-engine/`

**Prerequisites**: plan.md, spec.md, research.md (P1–P18), data-model.md, contracts/ (`cli.md`, `policy-evaluation.md`, `trail-entries-v3.md`), quickstart.md

**Tests**: INCLUDED. Constitution VI is test-first and FR-037 / SC-004 require just-inside, just-beyond, and missing-input coverage for every rule. Write each test task first and see it fail before the implementation task that follows it.

**Organization**: Tasks are grouped by user story (spec.md priorities: US1, US2, US3, US5 = P1; US4 = P2; US6 = P3). Phase order follows priority, not story number.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US6 from spec.md
- All paths are relative to the repository root. Source is `crates/actrader/src/`, tests are `crates/actrader/tests/`.
- Field constraints live in `specs/005-policy-engine/data-model.md`. Tasks cite them as `data-model.md Entity.field` instead of repeating them. Decimal money everywhere (Constitution IV); inclusive bounds on the allowed side; no rounding before comparison.

## Path Conventions

Single Cargo package `actrader` (lib + one bin) in `crates/actrader/`. New pure module `src/policy/`; orchestration in existing `src/audit/cycle.rs`, `src/instance.rs`, `src/store.rs`, `src/cli.rs`, `src/output.rs`.

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Module skeleton and test scaffolding. No new crates (research P18).

- [X] T001 Create the `src/policy/` module skeleton in `crates/actrader/src/policy/` (`mod.rs`, `input.rs`, `rules.rs`, `figures.rs`, `approval.rs`, `risk_state.rs`, `explain.rs`), each with a module doc comment and `//!` purity note, and add `pub mod policy;` to `crates/actrader/src/lib.rs` (keep `#![forbid(unsafe_code)]`)
- [X] T002 [P] Add the shared policy test builder `crates/actrader/tests/common/policy.rs` (an `EvaluationInput` builder whose defaults sit inside every limit, with setters for each input; a fixed `ManualClock` time; helper to build a `ProposalFigures` consistent with the builder) and register it with `pub mod policy;` in `crates/actrader/tests/common/mod.rs` — finished in the Phase 3 session (the builder `PolicyInput` in `tests/common/policy.rs`), because the Phase 3 tests need it.

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Shared types, the fixed rule table, limits plumbing, and the purity guard. No user story can start before this phase is complete.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete

- [X] T003 [P] Write the purity/dependency source-scan test `crates/actrader/tests/policy_boundaries.rs` modelled on `tests/agent_boundaries.rs`: fails if any file under `src/policy/` mentions `gateway`, `agents`, `audit`, `SizedTradeProposal`, `EntryMethod`, `Confidence`, `Evidence`, `exchange::binance`, `std::fs`, `tokio`, `reqwest`, `Clock`, `now_utc`, `SystemTime`, `Instant`, `rand`, or `Uuid::now_v7`; fails if any `crate::` path used under `src/policy/` is outside the allowlist `policy`, `sizing`, `config::limits`, `domain`; and fails if any non-comment line of an allowlisted module's sources (`src/sizing.rs`, `src/config/limits.rs`, `src/domain/`) mentions `gateway`, `agents`, or `audit`, so an indirect dependency on the Model Gateway is caught (research P1; FR-002, Constitution I/III)
- [X] T004 [P] Write the `PolicyLimits` tests `crates/actrader/tests/policy_limits.rs` (must fail before T007): `PolicyLimits::from_resolved` yields the eight defaults (data-model.md `PolicyLimits.risk_per_trade`, `PolicyLimits.position_value_cap`, `PolicyLimits.min_reward_to_risk`, `PolicyLimits.liquidity_fraction`, `PolicyLimits.entries_per_day`, `PolicyLimits.instance_daily_loss`, `PolicyLimits.instance_drawdown`, `PolicyLimits.spread_limit`), non-default configured values flow through unchanged with percent stored as the percent number, and `limits_map()` renders every key once, as strings, in a stable order, byte-identical across calls
- [X] T005 [P] Write the explainer tests `crates/actrader/tests/policy_explain.rs` (must fail before T011): the helper builds pass/fail/unavailable `RuleResult`s whose explanation names the rule id, measured value, and bound (data-model.md `RuleResult.explanation`, `RuleResult.limit`, `RuleResult.note`); a `None` input yields `fail` for `Entry` and `pass` for `Reducing`, both with `unavailable = "input unavailable: <what>"` and empty `measured` (FR-005, FR-011)
- [X] T006 Define the input types in `crates/actrader/src/policy/input.rs`: `Action` and `ActionClass` (data-model.md `Action.type`, `Action.method`, `Action.reference_price`, `Action.stop_price`, `Action.target_price`, `Action.tolerance`, `Action.quantity`, `Action.proposal_figures`; `unknown(String)` evaluates as `Entry`), `ProposalFigures` (data-model.md `ProposalFigures.per_unit_risk`, `ProposalFigures.max_loss`, `ProposalFigures.order_value`, `ProposalFigures.reward_to_risk`, `ProposalFigures.quantity`; plain `Decimal`s, no `SizedTradeProposal` or agent type), `EvaluationInput` (data-model.md `EvaluationInput.cycle_id`, `EvaluationInput.phase`, `EvaluationInput.evaluated_at`, `EvaluationInput.action`, `EvaluationInput.limits`, `EvaluationInput.rules`, `EvaluationInput.health`, `EvaluationInput.risk`, `EvaluationInput.interval`), and `HealthInputs` (every field `Option`, per data-model.md `HealthInputs`). Serde with `deny_unknown_fields`; money as `Decimal` serialized as strings
- [X] T007 [P] Define `PolicyLimits` in `crates/actrader/src/policy/input.rs` per data-model.md `PolicyLimits` (eight configurable keys, percent stored as the percent number) with `PolicyLimits::from_resolved(&ResolvedConfig)` reading the eight keys from `crates/actrader/src/config/resolve.rs` / `crates/actrader/src/config/limits.rs` (no change to 001 parsing, bounds, or display; research P15), plus a `limits_map()` that renders the "limits in force" string map for evaluations (makes T004 pass)
- [X] T008 Define the fixed constants (stop band, fee viability, book age, clock offset, AI streak, volatility, price-move cap, slippage allowances, exit gap, cooldown) and the `RuleId` enum with the fixed rule order, kebab-case serde ids, and an `entry_rules()` / `reducing_rules()` split in `crates/actrader/src/policy/rules.rs` per data-model.md §7 table and `RuleResult.rule` (23 entry-class + 6 reducing-class ids, ids are stable record values)
- [X] T009 Define `PolicyEvaluation`, `RuleResult`, verdict/result enums and the validation (data-model.md `PolicyEvaluation.evaluation_id`, `PolicyEvaluation.cycle_id`, `PolicyEvaluation.action`, `PolicyEvaluation.phase`, `PolicyEvaluation.action_class`, `PolicyEvaluation.verdict`, `PolicyEvaluation.results`, `PolicyEvaluation.limits`, `PolicyEvaluation.action_digest`, `PolicyEvaluation.evaluated_at`, `PolicyEvaluation.note`, `RuleResult.result`, `RuleResult.measured`, `RuleResult.limit`, `RuleResult.unavailable`, `RuleResult.note`, `RuleResult.explanation`; verdict ⇔ all pass; reducing evaluations never hold entry-only ids) in `crates/actrader/src/policy/mod.rs`; ordered `Vec` only, no hash-map iteration, so serialization is byte-identical (research P2, SC-005)
- [X] T010 Define the risk-state data types only (no transitions yet) in `crates/actrader/src/policy/risk_state.rs`: `InstanceRiskState` (data-model.md `InstanceRiskState.format`, `.capital`, `.set_aside_gains`, `.day`, `.capital_day_start`, `.unrealized_at_reset`, `.realized_today`, `.peak_equity`, `.equity_at_resume`, `.entries_today`, `.consecutive_losses`, `.third_loss_closed_at`, `.cooldown_until`, `.last_exit_fill_at`, `.ai_failure_streak`, `.position`, `.pending_entry`, `.active_halts`, `.last_mark`), `Halt` (data-model.md `Halt.rule`, `Halt.measured`, `Halt.limit`, `Halt.since`, `Halt.resume`), `OpenPosition` (data-model.md `OpenPosition.quantity`, `OpenPosition.cost_basis`, `OpenPosition.stop_price`), `PeakChoice`, `RiskEvent`, `RiskStateSummary`, and a `fresh(capital, now)` constructor (peak = capital, day start = capital)
- [X] T011 [P] Add `RuleExplainer` plumbing in `crates/actrader/src/policy/explain.rs`: a helper that builds a `RuleResult` (pass/fail/unavailable) with a plain-language explanation naming rule, measured value, and bound (FR-011), and the entry-vs-reducing missing-input mapping (`None` ⇒ fail for entries, pass for reducing, both with `"input unavailable: <what>"`; FR-005, research P5; data-model.md `RuleResult.explanation`, `RuleResult.limit`, `RuleResult.note`; makes T005 pass)

**Checkpoint**: Foundation ready — user story implementation can now begin.

---

## Phase 3: User Story 1 - Every outcome is checked rule by rule before anything can act on it (Priority: P1) 🎯 MVP

**Goal**: A pure `evaluate` runs every applicable entry rule on system-computed figures, one failing rule rejects, results are stored rule by rule in a v3 Decision Record, and an approval bound to (cycle, action digest) exists only after that record is durably appended.

**Independent Test**: Stop at 0.3× ATR14 → rejected naming `stop-distance`, measured `0.3`, bound `0.5–4`; a proposal inside every limit → all listed rules pass and an approval bound to that action and cycle exists; two failures → both listed; re-evaluation is byte-identical; `record show` prints the rule-by-rule block.

### Tests for User Story 1 ⚠️ (write first, must fail)

- [X] T012 [P] [US1] Rule tests in `crates/actrader/tests/policy_rules.rs` for `action-type-known`, `stop-present`, `figures-consistent` (mismatch on each of `per_unit_risk`, `max_loss`, `order_value`, `reward_to_risk`, `quantity`), and `stop-distance` (0.5 inclusive pass, just below fail, 4 inclusive pass, 4.2 fail, `atr14` missing ⇒ fail "input unavailable", fewer than 15 candles); assert agent-stated figures never feed any rule other than the consistency check (US1-4)
- [X] T013 [P] [US1] Engine-level tests in `crates/actrader/src/policy/mod.rs` (`#[cfg(test)]`) plus proptests `policy::proptests`: verdict is `approved` ⇔ every result passes; two simultaneous failures are both listed (no short-circuit); evaluating twice yields byte-identical JSON (SC-005); entry results follow the fixed order of `RuleId`
- [X] T014 [P] [US1] Approval tests in `crates/actrader/tests/policy_approval.rs`: digest is stable for the canonical form in contracts/policy-evaluation.md; `accepts` fails with `"approval not bound to this action"` for a different action, a different cycle, or after the cycle; no approval is produced for a rejected evaluation; no approval exists when the Decision Record append fails (injected append failure) (FR-009, US1-5)
- [X] T015 [P] [US1] Record v3 tests in `crates/actrader/tests/trail_v3.rs` plus the committed fixture `crates/actrader/tests/fixtures/audit/trail-v1-v2-v3/` (`trail.jsonl`, `checkpoint.json`, built from `trail-v1-v2` with one appended v3 decision): v1/v2/v3 mixed trail verifies and reads; v1/v2 read as v3 with empty `policy_evaluations` and null `policy_note` / `risk_state`; validation rejects `entry_proposed` with empty evaluations (contracts/trail-entries-v3.md; FR-036)
- [X] T016 [P] [US1] Cycle integration test in `crates/actrader/tests/audit_cycle.rs` (extend) or new `crates/actrader/tests/policy_cycle.rs`: with `ScriptedProvider` + `FakeExchange`, an entry proposal inside all limits ends with one v3 decision holding an approved evaluation; a stop at 0.3× ATR14 is rejected with the stop-distance explanation; `no_action`/`abandoned`/`skipped`/`hold` outcomes carry `policy_note = "no policy evaluation: nothing to act on"` (FR-001)
- [X] T017 [P] [US1] CLI test in `crates/actrader/tests/record_show.rs` (extend): `record show` human output has the "Policy evaluation" block (verdict, `PASS`/`FAIL`, rule id, measured, bound, explanation) and `--json` adds `policy_evaluations`, `policy_note`, `risk_state` (SC-006, US1-8)
- [X] T018 [P] [US1] Health-input tests in `crates/actrader/tests/policy_inputs.rs` (must fail before T025): pure helpers `atr14_prior` and `avg_traded_value_20` against known-value candle fixtures, with the 14/15 and 19/20 candle boundaries (`None` below, `Some` at); collector source mapping with `FakeExchange` + `ManualClock`, one assertion per field (data-model.md `HealthInputs.best_bid`, `HealthInputs.best_ask`, `HealthInputs.spread`, `HealthInputs.book_age`, `HealthInputs.candle_missed`, `HealthInputs.clock_offset_ms`, `HealthInputs.pair_trading`, `HealthInputs.atr14`, `HealthInputs.latest_true_range`, `HealthInputs.atr14_prior`, `HealthInputs.avg_traded_value_20`, `HealthInputs.records_writable`), and each field `None` when its source is absent

### Implementation for User Story 1

- [X] T019 [P] [US1] Implement `recompute` in `crates/actrader/src/policy/figures.rs`: recompute per-unit risk, max loss, order value, reward-to-risk, and quantity through `crate::sizing::with_quantity` using quantity in force, configured `risk_per_trade` (data-model.md `PolicyLimits.risk_per_trade`), taker fee, and slippage 0.1 %; compare against `Action.proposal_figures` (data-model.md `ProposalFigures`; reward-to-risk at 004's four-decimal rounding, the rest exactly) (research P3; FR-004)
- [X] T020 [US1] Implement the checks `action-type-known`, `stop-present`, `figures-consistent`, and `stop-distance` in `crates/actrader/src/policy/rules.rs` (stop-distance measured `(ref − stop) ÷ atr14` from data-model.md `HealthInputs.atr14`, band from the fixed constants; entries with `None` inputs fail "input unavailable"); explanations via T009 helper (depends on T008, T009, T019)
- [X] T021 [US1] Implement `evaluate(&EvaluationInput) -> PolicyEvaluation` in `crates/actrader/src/policy/mod.rs`: class selection, run every applicable rule in fixed order with no short-circuit, copy `limits_map()` into the evaluation, `evaluation_id = <cycle_id>:<n>` from data-model.md `EvaluationInput.cycle_id`, `evaluated_at` copied to data-model.md `PolicyEvaluation.evaluated_at`, verdict derivation; rules not yet implemented by later stories are registered in the table but added in their story phases (depends on T020)
- [X] T022 [P] [US1] Implement `action_digest` (data-model.md `PolicyEvaluation.action_digest`) and `Approval` (data-model.md `Approval.cycle_id`, `Approval.action_digest`, `Approval.evaluation_id`; `issue` only from an `AppendReceipt`, `accepts`, `NotBound`) in `crates/actrader/src/policy/approval.rs` per contracts/policy-evaluation.md (canonical line-oriented form, `normalize()` decimals, `-` for absent); construct `AppendReceipt` only from a successful `TrailWriter::append` in `crates/actrader/src/audit/trail.rs` (research P7)
- [X] T023 [P] [US1] Add `EntryKind::RiskEvent` to `crates/actrader/src/audit/envelope.rs` and the `RiskEvent` entry (v1, `deny_unknown_fields`) plus `DecisionRecordV3` (data-model.md `DecisionRecordV3.policy_evaluations`, `.policy_note`, `.risk_state`, `.pending_policy`) in `crates/actrader/src/audit/record.rs`, with the decision-v3 validation from contracts/trail-entries-v3.md
- [X] T024 [US1] Add the v3 decoder and v1/v2 → v3 read-time upgrade in `crates/actrader/src/audit/formats.rs`, and accept v1/v2/v3 decisions plus `risk_event` entries in `crates/actrader/src/audit/verify.rs` (hash rule unchanged); update the `crates/actrader/src/audit/summary.rs` and any `record show` readers to consume the v3 view (depends on T023; makes T015 pass)
- [X] T025 [US1] Build the `HealthInputs` collector in a new `crates/actrader/src/audit/policy_inputs.rs` (impure; keeps `policy/` pure — research P4): `BookTop` bid/ask/spread/age, `market::health` stale reasons and `candle_missed`, `ClockCheck` offset, pair trading status, `atr14` via `market::indicators`, latest true range with the prior-14 ATR, `avg_traded_value_20`, audit writer health; add the pure helpers `atr14_prior` and `avg_traded_value_20` (fewer than 15 / 20 candles ⇒ `None`) to `crates/actrader/src/policy/figures.rs`; field sources per data-model.md `HealthInputs.best_bid`, `HealthInputs.best_ask`, `HealthInputs.spread`, `HealthInputs.atr14`, `HealthInputs.latest_true_range`, `HealthInputs.atr14_prior`, `HealthInputs.avg_traded_value_20`, `HealthInputs.records_writable` (makes T018 pass)
- [X] T026 [US1] Orchestrate in `crates/actrader/src/audit/cycle.rs`: after the agents' outcome, if it is `entry_proposed` build the `Action` from the system-derived proposal figures, converting 004's `SizedTradeProposal` into `ProposalFigures` here (outside `policy/`; `reward_to_risk` `"not_applicable"` ⇒ `None`), assemble `EvaluationInput` (injected `evaluated_at` from the cycle clock, `PolicyLimits`, trading rules, `HealthInputs`, risk state), call `policy::evaluate`, write the v3 decision (`pending_policy = false`; `policy_note` for non-evaluated outcomes), and only after the append returns `Ok` issue the in-memory `Approval` for the current cycle; drop it at the next candle close (FR-001, FR-009, research P7/P8; depends on T021, T022, T024, T025)
- [X] T027 [US1] Render the "Policy evaluation" block and JSON fields for `record show` in `crates/actrader/src/output.rs` (`render_policy_evaluation`; `no policy evaluation: nothing to act on` for non-evaluated outcomes) and wire it in `crates/actrader/src/main.rs` (depends on T024)

**Checkpoint**: US1 is fully functional and testable independently (MVP).

---

## Phase 4: User Story 2 - Exposure-reducing actions are never blocked; missing data fails entries but passes exits (Priority: P1)

**Goal**: Exits and stop tightening pass through unhealthy markets, halts, and record-write problems; only exchange constraints the order itself breaches (and a loosening stop) reject.

**Independent Test**: With stale data, a full exit passes (note "entry-only conditions do not apply"); the same stale data fails an entry; a loosening stop is rejected, a tightening one passes, an equal one passes with "unchanged"; an exit below minimum size is rejected solely for that rule.

### Tests for User Story 2 ⚠️

- [X] T028 [P] [US2] Rule tests in `crates/actrader/tests/policy_exits.rs` for `exit-within-held`, `exit-min-quantity`, `exit-min-value`, `exit-quantity-increment` (just-inside / just-beyond / missing input ⇒ pass with "input unavailable"), `stop-tightens-only` (loosen fail, tighten pass, equal pass with note `"unchanged"`), `stop-below-bid` (new stop at the bid fails, below passes); dust remainder after a partial exit does not block (FR-006, FR-007)
- [X] T029 [P] [US2] Add proptests in `crates/actrader/src/policy/mod.rs` `policy::proptests`: reducing actions never contain or fail entry-only rule ids, and a reducing action with every health input unavailable or unhealthy and an active halt is approved whenever the exchange-order rules pass (FR-024, SC-002)
- [X] T030 [P] [US2] Cycle test in `crates/actrader/tests/policy_exits.rs` (second test group) driving `CycleRunner` with a position action while data is stale, the spread is wide, the clock is skewed, records are unwritable, and an injected halt is active: exits approved, a `hold` outcome records no rule failure (US2-1, 2, 5)

### Implementation for User Story 2

- [X] T031 [US2] Implement the six reducing-class checks in `crates/actrader/src/policy/rules.rs` using `TradingRules` min quantity, quantity increment, min order value and the held quantity from `OpenPosition` and the current stop; `stop-below-bid` uses `HealthInputs.best_bid`; missing inputs pass with "input unavailable"; `stop-tightens-only` sets data-model.md `RuleResult.note` `"unchanged"` (data-model.md §7 reducing-class list; FR-006, FR-007; depends on T020)
- [X] T032 [US2] In `crates/actrader/src/policy/mod.rs` add the reducing branch of `evaluate`: only reducing rules run, data-model.md `PolicyEvaluation.note` = `"entry-only conditions do not apply"` is set, and `full_exit` quantity defaults to the held quantity (data-model.md `Action.quantity`; depends on T031)
- [X] T033 [US2] Extend `crates/actrader/src/audit/cycle.rs` to route `position_action` outcomes (partial/full exit, stop adjust) through `evaluate` with the held position and current stop taken from the risk state, record the evaluation in the v3 decision, and issue an approval only after the append (FR-001; depends on T026, T032)

**Checkpoint**: US1 and US2 both work independently.

---

## Phase 5: User Story 3 - Activity and loss limits stop entries, and the Operator sees the halt (Priority: P1)

**Goal**: Activity rules, the Instance Risk State with daily reset, loss halts (daily 3 % until 00:00 UTC, drawdown 8 % until Operator resume), Halted ⇄ Running transitions, cancel-pending-entry on halt, `resume` command, and halts in `status`.

**Independent Test**: Four entries today → fifth rejected; daily loss 3 % → Halted with rule/value/limit/resume condition and pending entry cancelled while the stop stays; clock across 00:00 UTC clears the daily halt; drawdown 8 % stays Halted across the boundary until `resume --acknowledge (--reset-peak|--keep-peak)`.

### Tests for User Story 3 ⚠️

- [X] T034 [P] [US3] Rule tests in `crates/actrader/tests/policy_activity.rs` for `no-active-halt`, `one-position` (open position and pending entry), `entries-per-day` (4 entries ⇒ fifth fails, measured 4 limit 4; configured limit variants), `exit-gap` (exactly one interval passes), `loss-cooldown` (earliest allowed time stated; `now == cooldown_until` passes), each with missing-input behaviour (data-model.md `InstanceRiskState.cooldown_until`, `InstanceRiskState.entries_today`)
- [X] T035 [P] [US3] Pure risk-state tests in `crates/actrader/src/policy/risk_state.rs` (`#[cfg(test)]`, plus proptests): `assess` daily-loss trip at exactly `≥` limit and not below; drawdown trip at `≥` limit with peak tracking; daily reset clears only daily-loss halts and resets `entries_today`, `capital_day_start`, `unrealized_at_reset`; both halts on one evaluation; clock moving backward causes no reset; `apply_resume` reset-peak vs keep-peak (re-trips only when equity < `equity_at_resume` and drawdown still ≥ limit; a new peak after a keep-peak resume clears `equity_at_resume`, so resume at 900 / peak 1000 → equity 1100 → 1000 trips the drawdown halt at 9.1 %), `ResumeError` with no drawdown halt; capital zero/`None` ⇒ percentage rules unavailable; `after_cycle` AI-streak updates (data-model.md §6 State transitions)
- [X] T036 [P] [US3] Sidecar tests in `crates/actrader/tests/policy_halts.rs` (first group) and unit tests in `crates/actrader/src/audit/risk_state_file.rs`: atomic replace, mode 0600 via `audit::perms`, round trip, unknown `format` rejected (data-model.md `InstanceRiskState.format`)
- [X] T037 [P] [US3] Cycle test `crates/actrader/tests/policy_halts.rs` (second group) with `ManualClock` across 00:00 UTC, `ScriptedProvider`, `FakeExchange`: daily-loss halt at candle close ⇒ `risk_event halt_tripped`, `pending_entry_cancelled`, state `Halted`, position stop unchanged; crossing midnight ⇒ `halt_cleared` + `daily_reset` + Running; drawdown halt survives midnight; `Halted` with a position runs cycles and the entry fails `no-active-halt`; `Halted` without a position runs no cycle and writes no decision; the 003 audit-write halt is never cleared by reset or resume (SC-003, SC-007, SC-008, FR-029, FR-038, FR-039)
- [X] T038 [P] [US3] CLI test `crates/actrader/tests/policy_cli.rs` (first group), spawned binary: `resume` exit codes and stderr from contracts/cli.md (missing `--acknowledge` ⇒ 2, no peak flag ⇒ 2, both ⇒ 2, unknown Instance ⇒ 3, not running ⇒ 1, no drawdown halt ⇒ 1 with `fix:`), `resume.request` content, and `status` / `status --json` listing active halts with rule, measured, limit, resume condition (US3-8)
- [X] T039 [P] [US3] Update the existing state-machine test `halted_is_reached_only_from_running_and_never_resumes` in `crates/actrader/src/domain/state.rs` to the new rule (Halted → Running allowed; Halted → other states unchanged), and extend `crates/actrader/tests/lifecycle.rs` expectations that assumed Halted is final
- [X] T040 [P] [US3] Resume-application cycle test `crates/actrader/tests/policy_halts.rs` (third group; must fail before T048 and T049) with `ManualClock`, `ScriptedProvider`, `FakeExchange`, running Instance in `Halted` on a drawdown halt: a `resume.request` written through the `store.rs` helper (keep and reset variants) is picked up with the stop-file poll, applied at the next risk evaluation (not before), appends `risk_event operator_resume` with `operator_action.origin = "command_line"`, `acknowledged = true` and the chosen `peak`, removes the request file, and moves `Halted → Running` with the reason recorded by `persist_transition`; with no drawdown halt active at application it appends `resume_refused` and changes nothing; with a daily-loss halt still active or the 003 audit-write halt active the state stays `Halted` (contracts/cli.md `resume`, contracts/trail-entries-v3.md; FR-030, FR-035, FR-038)
- [X] T041 [P] [US3] Unrecordable-halt cycle test `crates/actrader/tests/policy_halts.rs` (fourth group; must fail before T048) with an injected trail append failure at the candle close that trips the daily-loss halt: the halt is effective in memory (state `Halted`, the next entry evaluation fails `no-active-halt`, no approval is issued), the failure to record is surfaced to the Operator as an `error/done/fix` message, and the position's stop is untouched (spec.md Edge Cases "Records cannot be written when a halt trips"; EC-0, FR-029)
- [X] T042 [P] [US3] Agent-authority test `crates/actrader/tests/policy_agent_authority.rs` (FR-033): (a) source scan fails if any file under `src/agents/` or `src/gateway/` names (as a whole word) `InstanceRiskState`, `PolicyLimits`, `Halt`, `risk_state_file`, `apply_resume`, `assess`, `resume.request`, `persist_transition`, or `can_transition_to`; (b) cycle test with `ScriptedProvider` whose agent outputs request a limit change, a halt clear, or a resume (in rationale text and as extra JSON fields) while a halt is active: the outputs are rejected by `deny_unknown_fields` or ignored, and `limits_map()`, `active_halts`, `risk_state.json`, and the Instance lifecycle state are byte-identical before and after the cycle

### Implementation for User Story 3

- [X] T043 [US3] Implement the activity rule checks `no-active-halt`, `one-position`, `entries-per-day`, `exit-gap`, `loss-cooldown` in `crates/actrader/src/policy/rules.rs` (data-model.md §7 rows 2, 11–14; limits from data-model.md `PolicyLimits.entries_per_day`; `exit-gap` reads data-model.md `InstanceRiskState.last_exit_fill_at` and `EvaluationInput.interval`; all risk inputs from data-model.md `EvaluationInput.risk`) and register them in `evaluate` (depends on T020)
- [X] T044 [US3] Implement the pure transitions in `crates/actrader/src/policy/risk_state.rs`: `assess` (daily reset, derived `unrealized` / `result_today` / `daily_loss_pct` / `equity` / `drawdown_pct`, halt tripping with `Halt` fields and the resume texts), `apply_resume`, `after_cycle`, cooldown computation `third_loss_closed_at + max(12 × interval, 24 h)`, and `RiskStateSummary` projection; every change returns a `RiskEvent` (research P11, P12; data-model.md §6; daily loss uses data-model.md `InstanceRiskState.realized_today`, `InstanceRiskState.unrealized_at_reset`, `InstanceRiskState.capital_day_start` against `PolicyLimits.instance_daily_loss`; drawdown uses `InstanceRiskState.peak_equity`, `InstanceRiskState.equity_at_resume` against `PolicyLimits.instance_drawdown`, clearing `equity_at_resume` when equity sets a new peak; cooldown sets `InstanceRiskState.third_loss_closed_at` and `InstanceRiskState.cooldown_until`; `InstanceRiskState.set_aside_gains` stays 0)
- [X] T045 [P] [US3] Implement the `risk_state.json` sidecar in a new `crates/actrader/src/audit/risk_state_file.rs` (load-or-fresh at start, atomic write-then-rename, 0600, same helper as 004 `warnings.rs`; research P10) and export it from `crates/actrader/src/audit/mod.rs`
- [X] T046 [P] [US3] Add `resume.request` write/read/clear to `crates/actrader/src/store.rs`, mirroring `stop_requested` / `clear_stop_request` (JSON `{"format":1,"peak":"reset"|"keep","acknowledged":true,"requested_at":…}`, owner-only, atomic; contracts/cli.md)
- [X] T047 [P] [US3] Add the `Halted → Running` transition to `can_transition_to` in `crates/actrader/src/domain/state.rs` (FR-038)
- [X] T048 [US3] Implement the `risk_event` append path and orchestration in `crates/actrader/src/audit/cycle.rs`: assess risk at every candle close before the outcome is evaluated and again immediately before each entry evaluation, persist the sidecar after each assessment, append `risk_event` entries (`halt_tripped`, `halt_cleared`, `daily_reset`, `pending_entry_cancelled`, `operator_resume`, `resume_refused`; fields per contracts/trail-entries-v3.md), distinguish `audit_halted` (never cleared) from policy halts, skip cycles when Halted with no position, and keep the failure-to-record path (halt effective in memory, error surfaced; EC-0). Fill `risk_state` in the v3 decision (depends on T026, T044, T045; makes T041 pass)
- [X] T049 [US3] Wire lifecycle in `crates/actrader/src/instance.rs`: poll `resume.request` with the existing stop-file poll, apply it at the next risk evaluation, and drive `Running → Halted` on the first halt and `Halted → Running` only when `active_halts` is empty and the audit-write halt is inactive via `persist_transition(state, reason)` with the reason recorded, and append `operator_resume` (origin `command_line`) or `resume_refused` through the T048 append path (FR-030, FR-035, FR-038, research P13/P14; depends on T046, T047, T048; makes T040 pass)
- [X] T050 [P] [US3] Add the `resume` subcommand to `crates/actrader/src/cli.rs` (clap `--acknowledge`, exclusive `--reset-peak` / `--keep-peak`, custom errors naming the missing flag) and dispatch in `crates/actrader/src/main.rs`: validate a drawdown halt exists in the sidecar, write the request, print `resume requested for …; applied at the next risk evaluation`, exit codes per contracts/cli.md (depends on T046)
- [X] T051 [US3] Add the halts lines to `status` human and `--json` output in `crates/actrader/src/output.rs` (`active_halts` per Instance; existing fields unchanged; audit-write halt presentation untouched) (contracts/cli.md `status`)

**Checkpoint**: US1, US2, US3 all work independently.

---

## Phase 6: User Story 5 - Sizing, exposure, and stop rules cap the worst case of every trade (Priority: P1)

**Goal**: Risk per trade, position value, reward-to-risk, fee viability, and liquidity rules, plus configured limits driving 004 sizing.

**Independent Test**: For each rule a proposal just inside passes and just beyond fails with the measured value; a time-exit-only entry fails both target rules; an entry with an open position or pending entry is rejected; out-of-bounds limits are rejected at start.

### Tests for User Story 5 ⚠️

- [X] T052 [P] [US5] Rule tests in `crates/actrader/tests/policy_sizing_rules.rs` for `risk-per-trade`, `position-value`, `reward-to-risk` (no target ⇒ fail "input unavailable: no profit target"), `fee-viability` (`≥ 3` boundary; no target ⇒ unavailable), `liquidity` (fewer than 20 candles ⇒ unavailable), each at the inclusive boundary, just beyond, missing capital (zero or `None` ⇒ unavailable), and with non-default configured limits; plus `stop-distance` upper bound 4.2× rejected naming the bound (US5-1…6)
- [X] T053 [P] [US5] Test in `crates/actrader/tests/agent_sizing.rs` (extend) pinning that 004's sizing `risk_fraction` equals the configured `risk_per_trade` and that out-of-bounds `--limit` values are rejected at `start` leaving the defaults in force (FR-032, US5-8)

### Implementation for User Story 5

- [X] T054 [US5] Implement `risk-per-trade`, `position-value`, `reward-to-risk`, `fee-viability`, `liquidity` in `crates/actrader/src/policy/rules.rs` (data-model.md §7 rows 5–9; `liquidity` reads data-model.md `HealthInputs.avg_traded_value_20`; limits from data-model.md `PolicyLimits.risk_per_trade`, `PolicyLimits.position_value_cap`, `PolicyLimits.min_reward_to_risk`, `PolicyLimits.liquidity_fraction`; exact decimals; capital `None`/0 ⇒ unavailable) and register them in `evaluate` (depends on T020, T025)
- [X] T055 [US5] Make 004 sizing use the configured limit: confirm `crates/actrader/src/config/resolve.rs` fills the snapshot `risk_fraction` from the configured `risk_per_trade` (percent ÷ 100) and fix any constant 1 % in `crates/actrader/src/agents/snapshot.rs` or `crates/actrader/src/sizing.rs` call sites (FR-032; makes T053 pass)

**Checkpoint**: All P1 stories independently functional.

---

## Phase 7: User Story 4 - Entries wait for healthy market and system conditions (Priority: P2)

**Goal**: Stale data, wide spread, clock skew, AI-failure streak, abnormal volatility, price drift, pair status, unwritable records, and market-type entries block entries only.

**Independent Test**: For each condition, just inside passes and just beyond is rejected with the condition named; exits unaffected in every case.

### Tests for User Story 4 ⚠️

- [X] T056 [P] [US4] Rule tests in `crates/actrader/tests/policy_health.rs` for `market-entry-slippage` (market ⇒ fail with "input unavailable: visible book depth — a limit entry is required"; limit ⇒ not subject), `data-fresh` (10 s inclusive, missed candle), `spread` (0.2 % pass, 0.21 % fail; configured `spread_limit`), `clock-offset` (1000 ms pass, 1001 ms fail), `ai-healthy` (streak 2 pass, 3 fail), `volatility` (4× pass, above fail, fewer than 15 candles unavailable), `price-move` (cap `min(tolerance, 0.5 %)`, tolerance 1 % evaluated at 0.5 %), `pair-trading`, `records-writable`; every rule also with its input `None` (entry fails) (US4-1…9, SC-004)
- [X] T057 [P] [US4] Cycle test in `crates/actrader/tests/policy_cycle.rs` for the AI-failure streak across cycles: three preceding `abandoned` (provider failure / deadline) cycles reject the next entry; `skipped` neither counts nor resets; a normal outcome resets after its own evaluation; an unwritable record store rejects the entry and issues no approval (research P12; US4-4, US4-8)
- [X] T058 [P] [US4] Extend `crates/actrader/tests/policy_inputs.rs` (must fail before T061): `records_writable` is `false` when the audit writer is halted (`CycleRunner::is_halted`) or the last append failed and `true` after a successful append (data-model.md `HealthInputs.records_writable`); `pair_trading` is `false` for any non-trading listing status (data-model.md `HealthInputs.pair_trading`); a source scan asserts `HealthInputs` holds no exchange-specific types (Constitution IV)

### Implementation for User Story 4

- [X] T059 [US4] Implement the nine health/market rules in `crates/actrader/src/policy/rules.rs` (data-model.md §7 rows 15–23; data-model.md `HealthInputs.book_age`, `HealthInputs.candle_missed`, `HealthInputs.clock_offset_ms`, `HealthInputs.latest_true_range`, `HealthInputs.atr14_prior`, `HealthInputs.pair_trading`, `HealthInputs.records_writable`, `HealthInputs.spread`, `HealthInputs.best_ask`; `spread` limit from data-model.md `PolicyLimits.spread_limit`) and register them in `evaluate` (depends on T020)
- [X] T060 [US4] Apply `after_cycle` to update `ai_failure_streak` after each cycle's own evaluation and persist it, and feed the pre-cycle streak to `ai-healthy`, in `crates/actrader/src/audit/cycle.rs` and `crates/actrader/src/policy/risk_state.rs` (research P12; depends on T044, T048)
- [X] T061 [US4] Complete `crates/actrader/src/audit/policy_inputs.rs` so it supplies `records_writable` from the audit writer health (`CycleRunner::is_halted` plus last append result) and `pair_trading` from the exchange listing without leaking exchange-specific types (Constitution IV; extends T025; makes T058 pass)

**Checkpoint**: US4 complete; all entry rules (23) and reducing rules (6) exist.

---

## Phase 8: User Story 6 - The risk panel states plainly what the guardrails do not cover (Priority: P3)

**Goal**: `actrader risk <instance> [--json]` with limits, risk state, halts, latest evaluation, and the three "not covered" statements verbatim.

**Independent Test**: Risk view shows the three statements verbatim in human and JSON output; limits and counters match the injected state; a never-run Instance prints defaults with "no risk evaluation yet".

### Tests for User Story 6 ⚠️

- [X] T062 [P] [US6] CLI tests in `crates/actrader/tests/policy_cli.rs` (second group), spawned binary: human output section order and content from contracts/cli.md, `--json` is one document with `limits`, `risk_state`, `active_halts`, `latest_evaluation`, `not_covered` (three verbatim sentences), unknown Instance ⇒ exit 3, never-ran Instance ⇒ `risk_state: null` and exit 0, halted Instance shows each halt (US6-1…3, FR-034)

### Implementation for User Story 6

- [X] T063 [P] [US6] Add the three fixed "not covered" constants and the plain-language resume texts in `crates/actrader/src/policy/explain.rs` (sentences exactly as in contracts/cli.md)
- [X] T064 [US6] Implement `render_risk_human` and `render_risk_json` in `crates/actrader/src/output.rs` (reads sidecar, lifecycle file, and the latest decision with an evaluation; tail read only, under 1 s) (depends on T044, T045, T063)
- [X] T065 [US6] Add the `risk` subcommand to `crates/actrader/src/cli.rs` and dispatch it in `crates/actrader/src/main.rs` (`<instance>`, `--json`; exit codes per contracts/cli.md) (depends on T064)

**Checkpoint**: All six user stories independently functional.

---

## Phase 9: Polish & Cross-Cutting Concerns

**Purpose**: Whole-feature validation and gates.

- [X] T066 [P] Per-rule coverage audit: add a test in `crates/actrader/tests/policy_rules.rs` that iterates every `RuleId` and fails if any id lacks a pass case, a fail case, or a missing-input case registered in the shared test table (FR-037, Constitution III)
- [X] T067 [P] End-to-end test in `crates/actrader/tests/agent_e2e.rs` (extend) covering the four SC-003 scenarios: stop at 0.3× rejected, full exit passes with stale data, fifth same-day entry rejected, 3 % daily loss halts showing rule, value, limit, and resume condition (SC-003, SC-009: loopback stubs only)
- [X] T068 [P] Structured `tracing` `warn`/`error` lines for halts, resumes, and unrecordable halts in `crates/actrader/src/audit/cycle.rs` and `crates/actrader/src/audit/oplog.rs`, using the three-part `error/done/fix` shape for Operator errors (Constitution VIII, NFR-7.4)
- [X] T069 [P] Performance checks (assert in a test or benchmark note): one `evaluate` over ≤ 30 rules and 100 candles under 1 ms; `actrader risk` under 1 s (plan Performance Goals)
- [X] T070 Run `quickstart.md` sections 1–7 end to end: `mise run fmt && mise run lint && mise run test && mise run build && mise run deny`; fix any `clippy -D warnings`, add any missing `#![forbid(unsafe_code)]` regressions, and confirm `Cargo.lock` is unchanged and `actrader verify <instance>` passes on the mixed v1/v2/v3 fixture

---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (Phase 1)**: none
- **Foundational (Phase 2)**: after Setup — BLOCKS all user stories
- **User Stories (Phases 3–8)**: all after Phase 2. Priority order US1 → US2 → US3 → US5 → US4 → US6, but see the shared-file notes below
- **Polish (Phase 9)**: after the desired stories

### User Story Dependencies

- **US1 (P1)**: after Phase 2; owns `evaluate`, approval, v3 record, `HealthInputs` collector, and cycle orchestration used by all later stories
- **US2 (P1)**: after Phase 2; T033 extends US1's T026 orchestration, the rule/engine part (T031, T032) is independent
- **US3 (P1)**: after Phase 2; T048 extends T026; the rule/risk-state/sidecar/CLI parts are independent of US2
- **US5 (P1)**: after Phase 2; rules only, plus T054 needs the `avg_traded_value_20` helper from T025
- **US4 (P2)**: after Phase 2; T060 needs T044 and T048 from US3
- **US6 (P3)**: after US3 (needs risk state and sidecar); T064 needs T044, T045, T063

### Within Each User Story

- Tests first and failing, then rules/types, then orchestration, then CLI/output
- Single-file hot spots: `policy/rules.rs` (T020, T031, T043, T054, T059), `audit/cycle.rs` (T026, T033, T048, T060), `output.rs` (T027, T051, T064), `cli.rs`/`main.rs` (T050, T065) — tasks touching the same file are sequential even across stories, hence not marked [P]

### Parallel Opportunities

- Phase 2: T003, T004, T005 in parallel (distinct test files), then T007, T011; T006 → T008/T009/T010 share `input.rs`/`rules.rs`/`mod.rs`/`risk_state.rs` individually
- US1 tests T012–T018 all [P]; implementation T019, T022, T023 in parallel
- US3 tests T034–T042 all [P]; T045, T046, T047, T050 in parallel once T044 types exist
- US2 and US5 rule work can proceed in parallel with US3 by different developers (shared `rules.rs` merges are the only contention)

---

## Parallel Example: User Story 1

```bash
# Tests together (distinct files):
Task: "Rule tests in crates/actrader/tests/policy_rules.rs"
Task: "Approval tests in crates/actrader/tests/policy_approval.rs"
Task: "Record v3 tests in crates/actrader/tests/trail_v3.rs + fixtures/audit/trail-v1-v2-v3/"
Task: "record show test in crates/actrader/tests/record_show.rs"

# Independent implementation pieces together:
Task: "recompute in crates/actrader/src/policy/figures.rs"
Task: "Approval + action_digest in crates/actrader/src/policy/approval.rs"
Task: "EntryKind::RiskEvent + DecisionRecordV3 in crates/actrader/src/audit/{envelope,record}.rs"
```

## Parallel Example: User Story 3

```bash
Task: "Activity rule tests in crates/actrader/tests/policy_activity.rs"
Task: "Pure risk-state tests in crates/actrader/src/policy/risk_state.rs"
Task: "Sidecar in crates/actrader/src/audit/risk_state_file.rs"
Task: "resume.request in crates/actrader/src/store.rs"
Task: "Halted → Running in crates/actrader/src/domain/state.rs"
```

---

## Implementation Strategy

### MVP First (User Story 1 Only)

1. Phase 1 Setup, Phase 2 Foundational
2. Phase 3 US1: engine core, approval, v3 record, `record show`
3. **STOP and VALIDATE**: quickstart §2–§3 and §7 (rule coverage for US1 rules, determinism, purity, trail compatibility)

### Incremental Delivery

1. Setup + Foundational → foundation ready
2. US1 → MVP (a rejected entry is explained rule by rule; approvals bound and record-first)
3. US2 → exits never blocked (safety asymmetry)
4. US3 → loss halts, daily reset, resume, status
5. US5 → remaining sizing/exposure rules (the entry rule set is complete for sizing)
6. US4 → health conditions (all 23 entry rules)
7. US6 → risk panel and "not covered" statements
8. Polish → coverage audit, e2e, gates

Note: until US5 and US4 land, `evaluate` lists only the rules registered so far; an entry cannot be approved for execution by any later stage until Phase 9's coverage audit (T066) confirms all 23 + 6 rules exist. Nothing consumes approvals until 006, so partial rule sets are not reachable by production paths.

### Notes

- [P] tasks = different files, no dependencies on incomplete tasks
- [Story] label maps each task to its user story for traceability
- Verify tests fail before implementing (Constitution VI)
- Commit after each task or logical group
- Deviations from plan.md structure (additive only): `src/audit/policy_inputs.rs` (impure `HealthInputs` collector, keeps `policy/` pure) and per-story rule test files (`policy_sizing_rules.rs`, `policy_activity.rs`, `policy_health.rs`) so rule tests can be written in parallel
