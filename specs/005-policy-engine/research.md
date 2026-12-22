# Research: Deterministic Policy Engine and Instance Halts (005)

All Technical Context items were resolvable from the spec, its Clarifications, the
constitution, and the existing code (001–004). No open question remains. Each entry:
Decision / Rationale / Alternatives considered.

## P1. Where the engine lives and how purity is enforced

- **Decision**: New module tree `crates/actrader/src/policy/` inside the existing `actrader`
  crate: `mod.rs` (public `evaluate`), `input.rs`, `rules.rs`, `figures.rs`, `approval.rs`,
  `risk_state.rs`, `explain.rs`. The module imports only `rust_decimal`, `time` (types only),
  `serde`, `sha2`, `crate::sizing`, `crate::config::limits`, `crate::domain`. A source-scan
  test (extend `tests/agent_boundaries.rs` pattern into `tests/policy_boundaries.rs`) fails if
  `src/policy/` mentions `gateway`, `agents`, `exchange::binance`, `std::fs`, `tokio`,
  `reqwest`, `Clock`, `now_utc`, `SystemTime`, `Instant`, `rand`, or `uuid::Uuid::now_v7`.
- **Rationale**: Constitution I/III require no AI dependency, no I/O, no clock. A scan test is
  how 004 already proves its boundaries; the crate stays a single binary (Principle V).
- **Alternatives**: Separate workspace crate `actrader-policy` — stronger compile-time
  isolation but adds a second package and duplicated shared types; rejected (IX: simplest
  structure that meets the requirement; the scan test gives equivalent proof).

## P2. Evaluation shape: evaluate-all, pure function

- **Decision**: `policy::evaluate(&EvaluationInput) -> PolicyEvaluation`. The input carries
  the action, the 004 sizing figures as a policy-owned `ProposalFigures` (plain decimals
  converted from `SizedTradeProposal` by the orchestrator; for the consistency check only), the
  market/health snapshot (`HealthInputs`), the `InstanceRiskState`, `PolicyLimits`, trading
  rules, the cycle id, and `evaluated_at: OffsetDateTime`. Every applicable rule runs
  (no short-circuit); verdict = `approved` iff every result is `pass`. Output is a
  plain-data struct with a `BTreeMap`-free, ordered `Vec<RuleResult>` (fixed rule order) so
  serialization is byte-identical across runs (SC-005).
- **Rationale**: FR-002/FR-003/SC-005. Fixed order + exact decimals + no maps with random
  iteration gives deterministic bytes.
- **Alternatives**: Trait-object rule registry — more extensible but adds dynamic dispatch and
  ordering concerns for no current need (IX).

## P3. Recomputed figures and `figures-consistent`

- **Decision**: `figures.rs` recomputes from system inputs by calling the existing pure
  `sizing::with_quantity(&SizingInput, q)` where `q` = quantity in force (the Risk Manager's
  reduced quantity when present, else computed quantity), `risk_fraction` = configured
  `risk_per_trade`, fee `f` = trading-rules taker fee, `s = 0.001`. Reference price = best ask
  at proposal time for `market`, the limit price for `limit` (004 rule). Then compares
  `per_unit_risk`, `max_loss`, `order_value`, `reward_to_risk`, `quantity` against the
  proposal strings parsed as `Decimal`; any mismatch → rule `figures-consistent` fails.
  Reward-to-risk is compared at 004's four-decimal rounding; everything else exactly.
- **Rationale**: FR-004 and Clarification "figures the engine evaluates"; reuse avoids two
  formulas drifting apart (sizing already has proptests).
- **Alternatives**: Trust the proposal's figures — violates RP-1.2. Re-implement formulas in
  `policy` — duplicates logic and invites divergence.

## P4. Inputs that are measured outside the engine

- **Decision**: A new impure collector `policy::collect` is **not** added to `policy/`; instead
  `audit/cycle.rs` (the orchestrator) builds `HealthInputs` from what 002/004 already hold:
  `BookTop` (bid, ask, spread, monotonic age → `book_age`), `market::health::evaluate`
  stale reasons + `candle_missed`, `ClockCheck` offset (ms), pair `trading` status from
  `TradingRules`/listing, closed candles of the Instance interval (for `atr14`,
  previous-14 ATR, 20-candle average traded value), audit writer health (`is_halted` /
  last append error), and the abandoned-cycle streak from the risk state. Indicator math
  (`atr14`) reuses `market::indicators`; the "previous 14" ATR and 20-candle traded-value mean
  are two new pure helpers in `policy/figures.rs` operating on a `&[Candle]` slice.
- **Rationale**: keeps the engine pure (P1) while reusing measured values; Clarifications fix
  the formulas (atr14 Wilder, prior-14 baseline, mean of `volume × close` over 20).
- **Alternatives**: Let the engine read `MarketState` directly — couples it to async state
  and the monotonic clock.

## P5. Missing data asymmetry

- **Decision**: Every measured input is `Option<T>`; each rule maps `None` to
  `RuleResult { result: fail | pass, unavailable: Some(reason) }` depending on
  `ActionClass::{Entry, Reducing}`. Capital `None` or zero → all percentage rules unavailable.
  Unknown action type → evaluated as `Entry` with rule `action-type-known` failing.
- **Rationale**: FR-005, RP-1.4, EC-0, edge case "capital zero".

## P6. Exposure-reducing actions

- **Decision**: For `partial_exit`, `full_exit`, `stop_adjust`, only these rules run:
  `exit-min-quantity`, `exit-min-value`, `exit-quantity-increment`, `exit-within-held`
  (exits) and `stop-tightens-only`, `stop-below-bid` (stop adjustments). Entry-only rules are
  not evaluated; the evaluation carries `note: "entry-only conditions do not apply"`. Missing
  inputs pass with "input unavailable". Stop equal to current → pass, note "unchanged".
  `stop-tightens-only` is a direction rule (FR-007) — it is a rejection reason but not an
  exchange constraint; spec mandates it, so it is the one non-exchange rule for stops.
- **Rationale**: FR-006/FR-007/FR-024, US2.

## P7. Approval binding

- **Decision**: `Approval { cycle_id: RecordId, action_digest: [u8;32] hex, evaluation_seq:
  u64 }`. Digest = SHA-256 over canonical bytes
  `"actrader-action\n" ‖ type ‖ "\n" ‖ method ‖ "\n" ‖ ref ‖ "\n" ‖ stop ‖ "\n" ‖ target|"-" ‖ "\n" ‖ quantity ‖ "\n"`,
  each decimal rendered with `Decimal::normalize().to_string()`. Issued only by
  `CycleRunner` after `TrailWriter::append` of the Decision Record returns `Ok` (record before
  act). `Approval::accepts(action, current_cycle)` compares both; otherwise error text
  "approval not bound to this action". The approval lives in memory for the current cycle only
  and is dropped at the next candle close.
- **Rationale**: FR-009, DM-9, Constitution I/II/VIII. Explicit line-oriented canonical form
  avoids depending on `serde_json` field order across versions (same approach as the 003 hash).
- **Alternatives**: HMAC with a process key — unnecessary: nothing outside the process sees
  approvals in this feature. JSON-canonical (JCS) — needs a new crate.

## P8. Where evaluations are stored: Decision Record format v3

- **Decision**: Bump the decision entry to envelope `v = 3` (`DecisionRecordV3`), adding
  `policy_evaluations: Vec<PolicyEvaluation>` (empty when nothing to act on),
  `policy_note: Option<String>` ("no policy evaluation: nothing to act on"), and
  `risk_state: RiskStateSummary` (state at evaluation). `pending_policy` is kept and becomes
  `false` once evaluated. `audit::formats` upgrades v1 and v2 to the v3 view with empty
  evaluations; `verify` accepts v1/v2/v3. Committed fixture `trail-v1-v2-v3` proves
  readability (FR-036, Constitution VIII "MUST ship with a migration" — read-time upgrade is
  the migration, as in 004).
- **Rationale**: FR-010 says evaluations are stored *in* the Decision Record; one record per
  cycle is preserved so record-before-act is one append.
- **Alternatives**: Separate `policy` entry kind after the decision — two appends per cycle
  and a window where the decision exists without its evaluation; rejected.

## P9. Halts, risk events, and operator actions in the trail

- **Decision**: Add envelope `EntryKind::RiskEvent` (`kind = "risk_event"`, `v = 1`) with
  `event ∈ {halt_tripped, halt_cleared, daily_reset, pending_entry_cancelled,
  operator_resume, resume_refused}`, carrying rule, measured, limit, resume condition, and for
  `operator_resume` the DM-21 fields (`origin: "command_line"`, `acknowledged: true`,
  `peak: reset|keep`). Lifecycle transitions Running ⇄ Halted additionally go through the
  existing `persist_transition(state, reason)` (001 lifecycle file) so `status` sees them.
- **Rationale**: FR-030/FR-035/FR-038; halt events can happen at a candle close independent
  of any action, so they need their own append-only entry. Adding a kind is additive; old
  verifiers never see new trails because the trail belongs to one Instance/version.
- **Alternatives**: Encode halts only in the lifecycle file — not tamper-evident (VIII).

## P10. Instance Risk State persistence and injection

- **Decision**: `policy::risk_state::InstanceRiskState` is pure data with pure transition
  functions (`assess(state, marks, now, limits) -> (state', Vec<RiskEvent>)`,
  `daily_reset`, `apply_resume`). It is persisted as owner-only sidecar
  `records/<id>/risk_state.json` (atomic write-then-rename, 0600 — same helper as 004's
  `warnings.json`), loaded at Instance start (fresh state: capital from config, peak =
  capital, day start = capital) and rewritten after each risk evaluation. Position and trade
  inputs (open position, pending entry, closed trades, last exit fill) come from a
  `PositionBook` value inside the state; in this feature nothing fills it in production (no
  execution until 006), and tests construct it directly or write the sidecar before the run.
- **Rationale**: Spec Assumption "No execution yet"; DM-14. Sidecar mirrors the 004 pattern;
  the trail remains the audit source (every change emits a `risk_event`).
- **Alternatives**: Rebuild state from the trail at start — correct long-term but there are no
  fills to rebuild from yet; deferred to 006 when fills exist.

## P11. Daily reset and time handling

- **Decision**: `day_of(t) = t.date()` in UTC. On each risk assessment, if
  `day_of(now) > state.day` → reset: `entries_today = 0`, `capital_day_start = capital`,
  `unrealized_at_reset = current unrealized`, daily-loss halts cleared (event
  `halt_cleared`, reason `daily_reset`). If `now` precedes stored times (clock backward), no
  reset happens and the rules use `now` as given (edge case). Interval lengths come from
  `domain::interval::Interval::duration()`. Cooldown = `third_loss_close + max(12 × interval,
  24 h)`.
- **Rationale**: FR-019/FR-021/FR-027, Clarifications.

## P12. Abandoned-cycle streak (RP-7.4)

- **Decision**: `InstanceRiskState.ai_failure_streak: u32`. After each cycle's own evaluation:
  `abandoned` with `ProviderFailure | CycleDeadlineReached` → `+1`; `skipped` → unchanged;
  anything else (including `abandoned` with `RequestRefusedSecretInContent`) → `0`. Entry rule
  `ai-healthy` fails when the streak *before* the current cycle is `≥ 3`.
- **Rationale**: Clarification Q on RP-7.4.

## P13. Halted cycles and the Halted → Running transition

- **Decision**: `InstanceState::can_transition_to` gains `(Halted, Running)`. `CycleRunner`
  distinguishes the audit-write halt (`audit_halted: bool`, never cleared) from policy halts
  (`risk_state.active_halts`). Halted with an open position → cycles run, entries rejected by
  rule `no-active-halt`; Halted with no position → cycle skipped (no agents), the decision
  record is not written for skipped-by-halt closes except the risk assessment's events.
  Transition to Running only when `active_halts` is empty and `audit_halted == false`.
- **Rationale**: FR-038/FR-039. The 001 test `halted_is_reached_only_from_running_and_never_resumes`
  is updated in the same PR (behaviour change is spec-mandated).

## P14. Resume request delivery

- **Decision**: `actrader resume <instance> --acknowledge (--reset-peak | --keep-peak)`
  validates flags (clap `ArgGroup` required + exclusive; missing `--acknowledge` is a custom
  error naming it), checks the lifecycle record shows a drawdown halt (else error, exit 1,
  nothing changed), and writes `resume.request` (JSON `{peak: "reset"|"keep", requested_at}`)
  atomically into the Instance directory, mirroring `stop`'s request file. The run loop's
  existing file poll picks it up; it is applied at the next risk evaluation and then removed.
  Exit codes follow 001/003: unknown Instance → 3, usage error → 2, state error → 1.
- **Rationale**: FR-035, Clarification "resume and risk-view command contract".

## P15. Limits configuration

- **Decision**: Reuse the 001/004 config pipeline (`config::limits` table + `resolve.rs`) —
  all 13 keys keep parsing/bounds/display behaviour (no 001 regression). A new
  `policy::PolicyLimits::from_resolved(&ResolvedConfig)` reads the eight engine keys; fixed
  values (stop band 0.5–4, fee viability 3, freshness 10 s, clock 1 s, AI streak 3,
  volatility 4, price-move cap 0.5 %, slippage 0.1 %, cooldown, exit gap) are `const`s in
  `policy/rules.rs`. Each evaluation records the limits in force. 004 sizing already reads
  `risk_per_trade` from the snapshot, which `resolve.rs` fills from the configured limit;
  a test pins that the sizing fraction equals the configured value.
- **Rationale**: FR-032; no runtime limit change path is added.

## P16. Operator output

- **Decision**: `output.rs` gains `render_risk_human/json`, `render_policy_evaluation` (used
  by `record show`), and a halts block in `status`. Human output: one line per rule —
  `FAIL stop-distance  measured 0.3× ATR14  bound 0.5×–4×  stop is too close to the
  entry …`. JSON: one document. Three "not covered" statements are constants in
  `policy/explain.rs` and appear verbatim in both forms.
- **Rationale**: FR-011/FR-034, SC-006, Constitution V.

## P17. Testing strategy

- **Decision**: Unit tests inside `policy/*` for each rule: just-inside, just-beyond, missing
  (entry fails / exit passes) — table-driven (FR-037, SC-004). Proptests: verdict is
  `approved` iff all rules pass; evaluating twice yields byte-identical JSON; reducing
  actions never fail entry-only rules. Integration tests (`tests/policy_*.rs`) drive
  `CycleRunner` with `ScriptedProvider`, `FakeExchange`, `ManualClock` across the UTC day
  boundary (SC-003, SC-007, SC-008). Spawned-binary CLI tests for `risk`, `resume`, `status`.
  All hermetic (SC-009).
- **Rationale**: Constitution III/VI.

## P18. Dependencies

- **Decision**: No new crates. `sha2`, `rust_decimal`, `time`, `serde`, `clap`, `proptest`
  are already in the workspace.
- **Rationale**: Constitution V/IX; `cargo deny` unchanged.
