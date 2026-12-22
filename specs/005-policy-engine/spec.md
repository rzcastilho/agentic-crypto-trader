# Feature Specification: Deterministic Policy Engine and Instance Halts

**Feature Branch**: `feature/005-policy-engine`

**Created**: 2026-12-21

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/001-mvp/005-policy-engine.md (id 005, policy-engine)": every agent outcome passes a deterministic Policy Engine with no AI model inside, so a confused agent's worst case is a trade inside every hard limit. One failing rule rejects the action, there are no per-action overrides, and the Operator sees why rule by rule. Instance loss halts stop new entries while an open position keeps its stop. The risk panel states plainly what the guardrails do not cover.

**Source requirements**: RP-1 (principles), RP-2.1, RP-2.2, RP-2.4–RP-2.8 (sizing and exposure, per-Instance rules), RP-3.2–RP-3.4 (protective stop), RP-4.1–RP-4.3 (activity limits), RP-5.1, RP-5.2, RP-5.5, RP-5.7, RP-5.8 (Instance loss halts), RP-7.1–RP-7.9 (market and health conditions), RP-9 (bounds), RP-10.1 (market-entry slippage), RP-12 (what guardrails do not cover), FR-4.6, FR-7.1, FR-7.3, FR-7.4, FR-7.6, DM-9 (Policy Evaluation), DM-14 (Instance Risk State), EC-0. Constitution principles I, III, IV, VI, VIII, IX apply.

**Prerequisites**: 004-agent-decision-cycle (outcomes, computed Trade Proposal figures, Decision Record), 003-audit-trail (append-only records, record-store health), 002-exchange-market-data (freshness, spread, volume, candle range, pair status, clock offset), 001-cli-walking-skeleton (Instance states including Halted, status output).

## Clarifications

### Session 2026-12-21 (clarify reviewer)

No material ambiguity remained; every item below is derived from a cited source or is a recorded, testable default.

- Q: What exactly is the "recent average candle range" used by the stop band (RP-3.3) and abnormal volatility (RP-7.5)? → A: **Default** — the Wilder average true range over 14 closed candles of the Instance interval (`atr14`), the same value 004's snapshot already computes and shows to the agents (`market/indicators.rs`). Stop band: `(ref − stop) ÷ atr14` must lie in `[0.5, 4]`. Abnormal volatility: the latest closed candle's true range divided by the `atr14` computed over the 14 closed candles *before* it (so the spike does not dilute its own baseline) must be `≤ 4`. Fewer than 15 closed candles → input unavailable. Rationale: reuses an existing, recorded indicator; excluding the latest candle is the conventional way to test a value against its own baseline.
- Q: What is "the pair's recent average traded value per interval" (RP-2.7)? → A: **Default** — mean over the last 20 closed candles of the Instance interval of `volume × close` (candle volume is in base asset, 002 `Candle.volume`), in quote currency. Fewer than 20 closed candles → input unavailable. Rationale: same 20-candle window 004 uses for `avg_volume_20`.
- Q: Which value is "the measured value" for each entry rule, and are bounds inclusive? → A: **Default** — every bound is inclusive on the allowed side; a value exactly at a limit passes. Measured values: risk = maximum loss ÷ Instance capital (`≤` limit); position value = order value ÷ Instance capital (`≤` limit); reward-to-risk (004 FR-017 formula, `≥` limit); fee viability = `(target − ref) × q ÷ (ref·q·f + target·q·f)` (`≥ 3`); liquidity = order value ÷ average traded value (`≤` limit); spread = 002 `BookTop.spread` (`≤` limit); clock offset = `|offset|` (`≤ 1 s`); bid/ask age (`≤ 10 s`); price move = `|current best ask − ref| ÷ ref` (`≤ min(proposal tolerance, 0.5 %)`); daily loss and drawdown trip at `≥` the limit ("reaches", "falls … below"). All compared in exact decimals, no rounding before comparison.
- Q: Which figures does the engine evaluate — the ones on the Trade Proposal or freshly computed ones? → A: Derived (RP-1.2, 004 FR-017) — the engine recomputes per-unit risk, maximum loss, order value, reward-to-risk, and fee figures itself from the system-derived reference price, stop, target, the quantity in force (computed, or the Risk Manager's lower reduced quantity), the trading-rules taker fee `f`, and the slippage allowance `s = 0.1 %`. Figures stated by an agent are never inputs. A mismatch between the engine's recomputation and the proposal's attached figures fails the entry (rule `figures-consistent`) — it can only mean a defect.
- Q: A proposal with only a time-based exit has no target — can it pass reward-to-risk (RP-2.4) and fee viability (RP-2.8)? → A: Derived (RP-1.4, Constitution II) — no. Both rules need a target; with none the input is unavailable and the entry fails, naming both rules and "input unavailable: no profit target". 004 may still propose time-exit-only entries; they are recorded and rejected here.
- Q: The adapter provides only top of book (002 `BookTop`: bid, ask, no sizes). How are RP-10.1 market-entry slippage and the depth half of RP-7.2 handled? → A: Derived (RP-1.4, RP-10.1, breakdown prompt, 006 breakdown) — visible-book depth is not available in this feature. A `market`-method entry therefore fails RP-10.1 with "input unavailable: visible book depth — a limit entry is required"; a `limit`-method entry is not subject to RP-10.1. The depth half of RP-7.2 is not implemented in this feature (the breakdown prompt lists only the spread limit); only the spread limit applies. 006 executes every entry as a limit order bounded by the tolerance, so this is consistent downstream; adding depth later turns RP-10.1 on without changing records.
- Q: Which outcomes are evaluated? → A: **Default** — entries, partial exits, full exits, and stop adjustments are evaluated and recorded. "No action", "abandoned", "skipped", and "hold" are not evaluated: nothing would act on them; the Decision Record notes "no policy evaluation: nothing to act on". An unknown action type is evaluated as an entry and rejected (rule `action-type-known`, EC-0).
- Q: Which exchange constraints may block an exposure-reducing action (RP-1.3 exception)? → A: **Default** — only constraints the order itself would breach: quantity below the pair's minimum order size, value below the minimum order value, quantity not a multiple of the quantity increment after rounding down, quantity above the held quantity, and a stop adjustment whose new stop is at or above the current best bid (a sell stop that would trigger immediately). A stop adjustment equal to the current stop passes with the note "unchanged". Leaving a remainder below the minimum (dust) does not block a partial exit.
- Q: What does "bound to one action and one cycle" mean concretely? → A: **Default** — an approval carries the cycle identifier and a SHA-256 digest of the canonical serialization of the evaluated action (type, method, prices, quantity). It is accepted only when both match the action presented and the cycle is the current one; any other combination is rejected with "approval not bound to this action". An approval is issued only after its evaluation is durably appended to the audit trail (record before act, Constitution II/VIII); if the append fails no approval exists. Evaluations in this feature have phase `initial` only (`re-check on approval` arrives with the Approval Gate).
- Q: How is the AI-failure condition (RP-7.4) counted, given the evaluated cycle itself completed normally? → A: **Default** — the count is of consecutive cycles immediately *preceding* the current one whose outcome was "abandoned" with reason provider failure or cycle deadline (004 FR-006, US4-4). "Skipped" cycles neither count nor reset; any other completed outcome resets the count to 0 after its own evaluation. So with 3 abandoned cycles in a row, the next cycle's entry is rejected, and the count resets after that cycle.
- Q: How is "realized plus unrealized loss today" measured, and what is "capital at start of day" for a day the Instance started mid-way? → A: **Default** — result today = realized results net of fees for trades closed since the last daily reset + (open position quantity × latest closed candle's close − its cost basis − estimated exit fee at the taker rate) − the unrealized value carried at the reset. Capital at start of day = Instance capital at the last daily reset, or at Instance start if the Instance started after the last reset. Equity = Instance capital + unrealized result of the open position; peak equity starts at Instance capital at start.
- Q: When is the risk state evaluated and the daily reset processed? → A: **Default** — at each candle close before that cycle's outcome is evaluated, and again immediately before each entry evaluation. The daily reset is processed at the first evaluation at or after 00:00 UTC (every supported interval closes a candle at 00:00 UTC). In this feature positions and trade results come from the injected Instance Risk State (see Assumptions).
- Q: After a drawdown resume *without* resetting the peak, when does the halt re-trip? → A: Derived (RP-5.8 "re-trips on the next loss") — the halt re-trips at the first risk evaluation where equity is below the equity at resume time while drawdown from the (unchanged) peak is still `≥` the limit. With the peak reset, peak = equity at resume and the normal rule applies.
- Q: How does a Halted Instance leave Halted, and which halts can the Operator clear? → A: **Default** — this feature adds the transition Halted → Running (001's state machine currently has none). It occurs only when every active halt is cleared: a daily-loss halt clears automatically at the daily reset; a drawdown halt clears only by Operator resume. The 003 audit-write halt is not a policy halt and is never cleared by resume or reset (its existing "stop and start a new Instance" guidance stands); while it is active the Instance stays Halted. Each transition is recorded with its reason.
- Q: What is the resume and risk-view command contract? → A: **Default** — `actrader resume <instance> --acknowledge (--reset-peak | --keep-peak)`; exactly one of the peak flags is required and `--acknowledge` is mandatory, otherwise the command fails without change (non-zero exit, error on stderr naming the missing flag). The request reaches the running foreground Instance the same way `actrader stop` does (a request file in the Instance directory, 001), is applied at the next risk evaluation, and is recorded as an Operator action (DM-21) with origin "command line". Resuming an Instance with no drawdown halt is an error that changes nothing. Risk view: `actrader risk <instance> [--json]`; `actrader status` additionally lists active halts. Human output readable without colour; JSON is one document (Constitution V).
- Q: Can limits be changed while an Instance runs? → A: **Default** — not in this feature. Limits are fixed at Instance start through 001's configuration (`--limit`, config file), validated against RP-9; runtime limit changes and the loosen-confirmation step (FR-7.5) arrive with settings (002-operator-control/003). Configurable here: `risk_per_trade`, `position_value_cap`, `min_reward_to_risk`, `liquidity_fraction`, `entries_per_day`, `instance_daily_loss`, `instance_drawdown`, `spread_limit`. All other values in this spec are fixed. 004's sizing MUST use the configured `risk_per_trade` (its `risk_fraction` input), not a constant 1 %, so sizing and the risk rule agree.
- Q: What counts toward "entries today", one position, and the exit gap? → A: **Default** — "entries today" counts entries that opened a position (first entry fill) since the last daily reset; an approval alone does not count, so re-evaluating the same action never double-counts. One position: an entry fails while the risk state shows an open position or a pending entry order. Exit gap: elapsed time from the last exit fill to the evaluation time must be `≥` one interval length. Cooldown: from the closing time of the third consecutive losing trade, `cooldown until = max(12 × interval, 24 h)` later; a winning or break-even trade resets the consecutive-loss count.
- Q: Do cycles run while Halted? → A: **Default** — refining 004's "cycles for new entries do not run": while Halted, cycles run only if the risk state shows an open position (so it keeps being managed, RP-5.5); their entries are rejected by the halt rule. With no position, no cycles run.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Every outcome is checked rule by rule before anything can act on it (Priority: P1)

An Operator has a paper Instance whose agent team has just ended a cycle with an entry proposal. Before anything may act on it, a Policy Engine evaluates the proposal against every applicable entry rule using values computed from exchange data (never numbers the agent stated). Each rule yields pass or fail, and the Decision Record lists every rule with the values measured, the limit in force, and the result. If any one rule fails, the action is rejected; there is no way to override a single action. The Operator can read exactly which rule failed, the measured value, and the bound.

**Why this priority**: This is the product's primary safety property (zero guardrail breaches). Without it a confused or manipulated agent could cause an unlimited loss.

**Independent Test**: With scripted proposals, fake market data, and an injected clock, submit a proposal whose stop sits at 0.3× the recent average candle range and confirm it is rejected, naming the stop-distance rule, the measured 0.3×, and the lower bound 0.5×; submit a proposal inside every limit and confirm every rule is listed as passed and the action is approved for the next stage.

**Acceptance Scenarios**:

1. **Given** an entry proposal inside every limit, **When** the Policy Engine evaluates it, **Then** the result is "approved", every applicable rule is recorded as passed with its measured inputs and limit, and the approval is bound to that one action and that one cycle.
2. **Given** a proposal whose stop lies at 0.3× the recent average candle range, **When** it is evaluated, **Then** it is rejected and the evaluation names the rule, the measured value (0.3×), and the bound (0.5× to 4×).
3. **Given** a proposal that fails two rules at once, **When** it is evaluated, **Then** all rules are still evaluated and both failures are listed; the action is rejected.
4. **Given** the agent states a quantity, price, or range that differs from what the system computed, **When** rules are evaluated, **Then** only system-computed values are used.
5. **Given** an approval produced for one action in one cycle, **When** it is presented for a different action or a different cycle, **Then** it is not accepted and the action is rejected.
6. **Given** a proposal without a stop price, **When** it is evaluated, **Then** it is rejected under the mandatory-stop rule.
7. **Given** the same proposal, the same computed inputs, and the same time, **When** evaluated again, **Then** the result and every recorded value are identical (the engine reads no clock, performs no input/output, and uses no randomness).
8. **Given** an evaluation completes, **When** the Operator shows the Decision Record, **Then** the rule-by-rule results appear in readable form and in the machine-readable form.

---

### User Story 2 - Exposure-reducing actions are never blocked, and missing data fails entries but passes exits (Priority: P1)

When the Strategist proposes to close or reduce a position, or to tighten a stop, the Policy Engine lets it through even if the market is unhealthy: stale data, a wide spread, a skewed clock, a record-write problem, or an active halt must never trap the Operator in a position. Entries are the opposite: whenever a rule cannot be evaluated because data is missing, the entry fails. A stop may only ever be tightened.

**Why this priority**: The cost of a blocked exit is an uncapped loss, so this asymmetry is as important as the entry limits.

**Independent Test**: With data marked stale, submit a full exit and confirm it passes; submit an entry with the same stale data and confirm it fails; submit a stop move that loosens the stop and confirm it is rejected; submit one that tightens it and confirm it passes.

**Acceptance Scenarios**:

1. **Given** data is stale and the Strategist proposes a full exit, **When** it is evaluated, **Then** the exit passes and the record notes that entry-only conditions did not apply.
2. **Given** an active halt, a wide spread, or a skewed clock, **When** a partial or full exit is proposed, **Then** it passes.
3. **Given** a required input (for example the recent average candle range) is unavailable, **When** an entry is evaluated, **Then** the rule is recorded as failed with "input unavailable"; **When** an exit is evaluated, **Then** the rule is recorded as passed with "input unavailable".
4. **Given** an open position with a stop, **When** a stop adjustment would move the stop further from the current price, **Then** it is rejected; **When** it moves closer, **Then** it passes.
5. **Given** a hold or a no-action outcome, **When** it is processed, **Then** nothing is rejected and no rule failure is recorded against it.
6. **Given** an exit the exchange itself would refuse (for example below the minimum order size), **When** it is evaluated, **Then** it is rejected solely for that exchange rule and the reason says so.

---

### User Story 3 - Activity and loss limits stop entries, and the Operator sees the halt (Priority: P1)

The Policy Engine limits how often an Instance may enter (at most 4 entries per day, a pause of at least one interval after an exit, a cooldown after 3 consecutive losses) and watches the Instance's results. When the day's loss reaches 3% of the capital at start of day, the Instance becomes Halted and no entries are allowed until the daily reset at the start of the day in universal time. When equity falls 8% below its peak, the Instance becomes Halted until the Operator explicitly resumes it. A halt cancels any pending entry; an open position keeps its protective stop. The Halted Instance shows the tripped rule, the measured value, the limit, and what resumes it.

**Why this priority**: Loss halts bound the damage of a strategy that loses steadily inside per-trade limits.

**Independent Test**: Inject Instance risk state: four entries already today and propose a fifth — it is rejected; set the day's loss to 3% — the Instance becomes Halted and status shows rule, measured value, limit, and resume condition; advance the injected clock across the universal-time day boundary and confirm entries are allowed again; set drawdown to 8% and confirm the Instance stays Halted across the day boundary until the Operator resumes it.

**Acceptance Scenarios**:

1. **Given** four entries have already been made today, **When** a fifth entry is proposed, **Then** it is rejected naming the daily-entries rule, 4 entries, and the limit 4.
2. **Given** an exit occurred less than one interval ago, **When** an entry is proposed, **Then** it is rejected naming the minimum-gap rule.
3. **Given** three consecutive losing trades, **When** an entry is proposed before the longer of 12 intervals or 24 hours has passed since the third loss, **Then** it is rejected and the earliest allowed time is stated; after that time (and with a later win or the cooldown ended) entries are allowed again.
4. **Given** the Instance's realized plus unrealized loss today reaches 3% of Instance capital at the start of the day, **When** the risk state is evaluated at a candle close, **Then** the Instance becomes Halted, a pending entry is cancelled, and the Instance shows the tripped rule, the measured value, the limit, and the resume condition ("automatic at the daily reset, 00:00 universal time").
5. **Given** an Instance halted for the daily loss, **When** the daily reset time passes, **Then** the Instance returns to Running automatically with the reason recorded, and the new day's start-of-day capital is the basis for the next daily-loss measure.
6. **Given** equity is 8% or more below its peak, **When** the risk state is evaluated, **Then** the Instance becomes Halted and stays Halted across daily resets until the Operator resumes it with an explicit acknowledgement; on resume the Operator chooses whether the peak is reset to current equity (otherwise the halt can re-trip on the next loss).
7. **Given** a Halted Instance with an open position, **When** the halt takes effect, **Then** the position keeps its protective stop, continues to be managed, and exit-reducing actions remain allowed; no entry passes.
8. **Given** more than one halt is active, **When** status is shown, **Then** each is listed with its own rule, measured value, limit, and resume condition, and the Instance leaves Halted only when every active halt is cleared.

---

### User Story 4 - Entries wait for healthy market and system conditions (Priority: P2)

Entries are blocked while the surrounding conditions are unsafe: data is stale, the spread exceeds 0.2%, the clock is more than 1 second off the exchange, 3 consecutive cycles were abandoned for AI failures, the latest candle's range exceeds 4× the recent average, the price has moved beyond the entry tolerance since the proposal (capped at 0.5%), the exchange reports the pair as not trading normally, or records cannot be written. The Operator sees which condition blocked the entry and its measured value.

**Why this priority**: These conditions catch situations where an otherwise valid proposal would be dangerous to act on; they refine the P1 mechanism.

**Independent Test**: For each condition, set the fake market or system state just inside and just beyond its limit and confirm the entry passes just inside and is rejected just beyond, with the condition named; confirm exits are unaffected in every case.

**Acceptance Scenarios**:

1. **Given** bid/ask data older than 10 seconds or a missed candle, **When** an entry is evaluated, **Then** it is rejected under the data-freshness rule.
2. **Given** a spread above the configured limit (default 0.2%, e.g. 0.21%), **When** an entry is evaluated, **Then** it is rejected; at exactly the limit it passes.
3. **Given** a clock offset above 1 second, **When** an entry is evaluated, **Then** it is rejected.
4. **Given** the last 3 cycles were abandoned for AI failures, **When** an entry is evaluated, **Then** it is rejected; a cycle that ended normally resets the count.
5. **Given** the latest candle's range exceeds 4× the recent average, **When** an entry is evaluated, **Then** it is rejected under the abnormal-volatility rule.
6. **Given** the price moved beyond the proposal's entry tolerance (never more than 0.5%), **When** the entry is evaluated, **Then** it is rejected; a proposal tolerance above 0.5% is evaluated at 0.5%.
7. **Given** the exchange reports the pair as not trading normally, **When** an entry is evaluated, **Then** it is rejected.
8. **Given** the record store cannot be written, **When** an entry is evaluated, **Then** it is rejected and no approval is issued.
9. **Given** a market-type entry, **When** it is evaluated, **Then** it is rejected under RP-10.1 with "input unavailable: visible book depth — a limit entry is required" (no depth data exists in this feature; see Clarifications); a limit-type entry is not subject to this rule.

---

### User Story 5 - Sizing, exposure, and stop rules cap the worst case of every trade (Priority: P1)

The per-trade rules ensure the size and shape of an entry cannot exceed the Operator's limits: the amount at risk is at most 1% of Instance capital after expected fees and a slippage allowance; the position value is at most 100% of Instance capital; reward-to-risk after fees is at least 1.5; the planned gain is at least 3× round-trip fees; order value is at most 1% of the pair's recent average traded value per interval; a stop is mandatory and lies between 0.5× and 4× the recent average candle range; there is one position per Instance and no adding to it.

**Why this priority**: These rules determine the worst-case loss of each trade, the core of "a confused agent's worst case is a trade inside every hard limit".

**Independent Test**: For each rule, submit a proposal just inside and just beyond its bound using computed figures and confirm pass/fail with the measured value; submit an entry while a position is open and confirm rejection.

**Acceptance Scenarios**:

1. **Given** a proposal whose maximum loss (after fees and slippage allowance) exceeds 1% of Instance capital, **When** it is evaluated, **Then** it is rejected naming the risk rule, the measured percentage, and the limit.
2. **Given** a proposal whose position value exceeds 100% of Instance capital, **When** it is evaluated, **Then** it is rejected naming the position-value rule.
3. **Given** a reward-to-risk after fees below 1.5, **When** it is evaluated, **Then** it is rejected; **Given** only a time-based exit (no target), **Then** the rule that needs a target treats the reward as unavailable and the entry fails (missing data fails entries).
4. **Given** a planned gain below 3× round-trip fees, **When** it is evaluated, **Then** it is rejected naming the fee-viability rule.
5. **Given** an order value above 1% of the pair's recent average traded value per interval, **When** it is evaluated, **Then** it is rejected naming the liquidity rule.
6. **Given** a stop at 4.2× the recent average candle range, **When** it is evaluated, **Then** it is rejected naming the stop rule and the upper bound 4×.
7. **Given** an open position (or a pending entry) exists for the Instance, **When** another entry is proposed, **Then** it is rejected (one position per Instance, no adding).
8. **Given** Operator-configured limits, **When** any limit lies outside the bounds in RP-9, **Then** it is rejected at configuration time and the defaults or previous valid value remain in force.

---

### User Story 6 - The risk panel states plainly what the guardrails do not cover (Priority: P3)

The Operator can view an Instance's risk state: the limits in force, today's entries, results today, drawdown, consecutive losses, any cooldown, any active halts, and the latest policy evaluations. The view states plainly what guardrails do not cover — a stop does not guarantee the exit price (gaps through a stop can cause a larger loss), a strategy can lose steadily inside every limit until a drawdown halt, and the exchange itself is a risk the product cannot limit.

**Why this priority**: Prevents over-trust; lower priority because it informs rather than enforces.

**Independent Test**: Show the risk view for an Instance and confirm the three statements are present verbatim in human-readable and machine-readable output, and that limits and counters match the injected risk state.

**Acceptance Scenarios**:

1. **Given** an Instance exists, **When** the Operator shows its risk view, **Then** the limits in force, the risk state figures, active halts, and the latest evaluation summary are displayed, along with the three "not covered" statements.
2. **Given** the machine-readable option, **When** the risk view is requested, **Then** one valid JSON document is emitted containing the same information.
3. **Given** a Halted Instance, **When** status is shown, **Then** it displays each tripped rule, measured value, limit, and resume condition.

---

### Edge Cases

- **Daily-loss and drawdown trip on the same evaluation.** Both halts are recorded; resume requires the Operator (the stricter condition).
- **Daily reset occurs while a drawdown halt is active.** The daily halt, if any, clears; the drawdown halt remains.
- **Operator resume while the drawdown condition still holds.** Resume is accepted only with acknowledgement; if the peak is not reset, the halt re-trips at the next evaluation and says so.
- **Instance capital is zero or unknown.** All percentage rules cannot be evaluated; entries fail with "input unavailable", exits pass.
- **Unknown or unsupported action type reaches the engine.** Treated as an entry-class action and rejected (EC-0: when unsure, place nothing).
- **Candle revised or evaluation repeated for the same cycle.** The evaluation is idempotent; a second evaluation of the same action in the same cycle returns the identical result and does not double-count entries.
- **Approval is older than its cycle.** An approval does not survive past its cycle; a later cycle needs a new evaluation.
- **Entries-today counter across the day boundary.** The count resets at the start of the universal-time day.
- **Halt trips while an entry is pending.** The pending entry is cancelled and the cancellation recorded; a fill that already happened is not undone.
- **Clock moves backward or evaluation time precedes record time.** Rule uses the injected time; the clock-offset rule applies to the exchange offset only.
- **A limit change is attempted while running.** Not offered in this feature; limits are fixed at Instance start (FR-032).
- **Records cannot be written when a halt trips.** The halt still takes effect in memory and entries stay blocked; the failure to record is surfaced to the Operator (EC-0).

## Requirements *(mandatory)*

### Functional Requirements

**Evaluation model**

- **FR-001**: Every cycle outcome that proposes an entry or a Position Action (partial or full exit, stop adjustment) MUST pass the Policy Engine before any later stage may act on it. "No action", "abandoned", "skipped", and "hold" MUST NOT be evaluated and the Decision Record MUST note "no policy evaluation: nothing to act on"; an unknown action type MUST be evaluated as an entry and rejected. (FR-4.6, FR-7.1, EC-0; Clarifications)
- **FR-002**: The Policy Engine MUST contain no AI model, perform no input/output, read no clock, and use no randomness; every input, including the current time, MUST be passed in so results are reproducible. (Constitution I, III, VI)
- **FR-003**: The Policy Engine MUST evaluate every applicable rule for the action on every evaluation (not stopping at the first failure); one failing rule MUST reject the action, and no per-action override MUST exist. (RP-1.1)
- **FR-004**: Rules MUST be evaluated only on values the system computes from exchange data and its own records; values stated by an agent MUST NOT be used as rule inputs. The engine MUST recompute per-unit risk, maximum loss, order value, reward-to-risk, and fees from the system-derived reference price, stop, target, quantity in force, taker fee `f`, and slippage allowance `s = 0.1%` (004 FR-017); a mismatch with the proposal's attached figures MUST fail the entry (rule `figures-consistent`). (RP-1.2; Clarifications)
- **FR-005**: A rule that cannot be evaluated because an input is missing MUST be recorded as failed for entries and as passed for exposure-reducing actions, with the reason "input unavailable". (RP-1.4)
- **FR-006**: Actions that only reduce exposure (partial or full exit, stop tightening) MUST NOT be blocked by any rule, except an exchange constraint the order itself would breach: quantity below minimum order size, value below minimum order value, quantity not on the quantity increment after rounding down, quantity above the held quantity, or a new stop at or above the current best bid. A stop equal to the current stop passes with note "unchanged"; a dust remainder does not block a partial exit. (RP-1.3; Clarifications)
- **FR-007**: A stop adjustment that moves the stop further from the current price MUST be rejected; only tightening is allowed. (RP-3.4)
- **FR-008**: An entry whose stop price is missing MUST be rejected. (RP-3.2)
- **FR-009**: An approval MUST carry the cycle identifier and a SHA-256 digest of the canonical serialization of the evaluated action (type, method, prices, quantity); presenting it for any other action or cycle, or after its cycle, MUST be rejected with "approval not bound to this action". An approval MUST be issued only after its evaluation is durably appended to the audit trail; if the append fails no approval exists. Phase is `initial` in this feature. (DM-9, EC-0, Constitution II, VIII; Clarifications)
- **FR-010**: Each evaluation MUST record, for every rule evaluated: the rule identifier, the inputs measured, the limit value in force, the result (pass, fail), the evaluation time, and the phase; and MUST be stored in the Decision Record. (FR-7.3, DM-9)
- **FR-011**: A failure MUST name the rule, the measured value, and the bound in plain language so the Operator can understand it without reading the code. (FR-7.6)

**Entry rules (defaults)**

- **FR-012**: Risk per trade — the maximum loss at the stop, after expected fees and the slippage allowance, MUST be at most 1% of Instance capital (measured: maximum loss ÷ Instance capital). Bounds throughout FR-012–FR-023 are inclusive on the allowed side: a value exactly at a limit passes. (RP-2.1; Clarifications)
- **FR-013**: Position value — the position value after the entry MUST be at most 100% of Instance capital. (RP-2.2)
- **FR-014**: Reward-to-risk after fees MUST be at least 1.5. With no profit target (time-based exit only) the input is unavailable and the entry MUST fail. (RP-2.4, RP-1.4; Clarifications)
- **FR-015**: Fee viability — the planned gain to target `(target − ref) × q` MUST be at least 3× the round-trip fees `q·ref·f + q·target·f`. With no target the entry MUST fail as input unavailable. (RP-2.8, RP-1.4; Clarifications)
- **FR-016**: Liquidity — the order value MUST be at most 1% of the pair's recent average traded value per interval, defined as the mean of `volume × close` over the last 20 closed candles of the Instance interval (fewer than 20 → input unavailable). (RP-2.7; Clarifications)
- **FR-017**: Stop distance from entry `(ref − stop) ÷ atr14` MUST lie between 0.5 and 4 inclusive, where `atr14` is the 14-period Wilder average true range of the Instance interval's closed candles, the same value as 004's snapshot (fewer than 15 closed candles → input unavailable). (RP-3.3; Clarifications)
- **FR-018**: At most one position per Instance and no adding to it; an entry MUST be rejected while a position or pending entry exists. (RP-2.5, RP-2.6)
- **FR-019**: At most 4 entries per Instance per universal-time day, counting entries that opened a position (first entry fill) since the last daily reset; approvals alone do not count. (RP-4.1; Clarifications)
- **FR-020**: The time from the last exit fill to the evaluation time MUST be at least one interval length. (RP-4.2)
- **FR-021**: After 3 consecutive losing trades no entries MUST be allowed until `cooldown until` = closing time of the third loss + max(12 × interval, 24 h); a winning or break-even trade resets the consecutive-loss count. (RP-4.3; Clarifications)
- **FR-022**: A market-type entry MUST be rejected when its slippage estimated from the visible book exceeds 0.1%. Because the adapter provides only top of book in this feature, every market-type entry MUST fail this rule as "input unavailable: visible book depth — a limit entry is required"; limit-type entries are not subject to it. (RP-10.1, RP-1.4; Clarifications)

**Market and health conditions (entries only)**

- **FR-023**: Entries MUST be blocked while: bid/ask data is older than 10 seconds or a candle was missed; spread (002 `BookTop.spread`) exceeds 0.2%; the absolute clock offset from the exchange exceeds 1 second; the 3 cycles immediately preceding the current one were each abandoned for provider failure or cycle deadline (skipped cycles neither count nor reset; any other completed outcome resets the count after its own evaluation); the latest closed candle's true range exceeds 4× the `atr14` computed over the 14 closed candles before it; `|current best ask − ref| ÷ ref` exceeds min(proposal tolerance, 0.5%); the exchange does not report the pair as trading normally; records cannot be written. The depth half of RP-7.2 is not implemented in this feature. (RP-7.1–RP-7.6, RP-7.8, RP-7.9; Clarifications)
- **FR-024**: Exits MUST be unaffected by the conditions in FR-023. (RP-7 preamble)
- **FR-025**: Reconciliation-based conditions (RP-7.7), account-wide rules, spend caps, and approval thresholds MUST NOT be implemented in this feature.

**Instance risk state and loss halts**

- **FR-026**: The system MUST maintain the Instance Risk State: Instance capital, set-aside gains, Instance equity, peak equity, current drawdown, result today, entries today, consecutive losses, cooldown until, and active halts with since-when. (DM-14)
- **FR-027**: When the Instance's realized plus unrealized loss today reaches (`≥`) 3% of Instance capital at the start of the day, the Instance MUST become Halted for entries until the daily reset at 00:00 UTC, when the halt MUST clear automatically. Result today = realized results net of fees since the last reset + open position marked at the latest closed candle's close less cost basis and estimated taker exit fee, minus the unrealized value carried at the reset. Capital at start of day = Instance capital at the last reset, or at Instance start if later. The risk state MUST be evaluated at each candle close before that cycle's outcome is evaluated and immediately before each entry evaluation; the reset is processed at the first evaluation at or after 00:00 UTC. (RP-5.1, RP-5.7; Clarifications)
- **FR-028**: When Instance equity (Instance capital + unrealized result) falls 8% or more below its peak (peak starts at Instance capital at start), the Instance MUST become Halted until the Operator resumes it with an explicit acknowledgement and an explicit choice to reset the peak to current equity or keep it. If the peak is kept, the halt MUST re-trip at the first risk evaluation where equity is below the equity at resume while drawdown is still at or above the limit. (RP-5.2, RP-5.8; Clarifications)
- **FR-029**: On any loss halt: no new entry MUST pass; pending entries MUST be cancelled; an open position MUST keep its protective stop and continue to be managed; exposure-reducing actions MUST remain allowed. (RP-5.5)
- **FR-030**: A Halted Instance MUST show, for each active halt, the tripped rule, the measured value, the limit, and the condition for resuming; every halt and every resume MUST be recorded with its reason as a state transition. (FR-7.6, FR-1.6)
- **FR-031**: Closing positions automatically on a halt MUST NOT be offered in this feature. (RP-5.6 is off by default and deferred)

**Limits, bounds, and agents' view**

- **FR-032**: Limits MUST carry the defaults above and MUST be Operator-configurable only at Instance start through 001's configuration (`--limit`, config file) and only within the bounds in RP-9; values outside the bounds MUST be rejected. Configurable here: `risk_per_trade`, `position_value_cap`, `min_reward_to_risk`, `liquidity_fraction`, `entries_per_day`, `instance_daily_loss`, `instance_drawdown`, `spread_limit`; every other value is fixed. Runtime limit changes are not offered in this feature (they arrive with settings in a later wave, FR-7.5). The limits in force MUST be recorded with each evaluation. 004's sizing MUST use the configured `risk_per_trade` as its risk fraction. (RP-9, FR-7.5; Clarifications)
- **FR-033**: Agents MAY be shown the limits and the current risk state, but no agent action, output, or message MUST be able to modify a limit, a halt, or the Instance state. (FR-7.4)
- **FR-034**: The Operator MUST be able to view the Instance's risk state, limits in force, active halts, and latest evaluation from the command line with `actrader risk <instance> [--json]`, in readable form and as one JSON document, and `actrader status` MUST list active halts; the view MUST state that: a stop does not guarantee the exit price and a gap can cause a larger loss than planned; limits do not make a losing strategy profitable and a strategy can lose steadily inside every limit until a drawdown halt; and the exchange itself is a risk the product cannot limit. (RP-12, NFR-8.4)
- **FR-035**: The Operator MUST be able to resume a drawdown-halted Instance with `actrader resume <instance> --acknowledge (--reset-peak | --keep-peak)`; missing `--acknowledge` or not exactly one peak flag MUST fail with no change (non-zero exit, error on stderr naming the missing flag). The request MUST reach the running Instance the same way `actrader stop` does (request file, 001), be applied at the next risk evaluation, and be recorded as an Operator action (DM-21, origin "command line"). Resume MUST clear only drawdown halts: not a daily-loss halt, and never the 003 audit-write halt. Resuming an Instance with no drawdown halt MUST be an error that changes nothing. (RP-5.8; Clarifications)
- **FR-036**: Policy Engine records MUST be append-only and tamper-evident under the audit trail rules; they MUST remain readable by later versions. (Constitution VIII)
- **FR-037**: Every rule MUST have automated coverage of just-inside and just-beyond cases and of the missing-data case. (Constitution VI)
- **FR-038**: The Instance state machine MUST gain the transition Halted → Running, taken only when every active halt has cleared (daily reset or Operator resume) and no 003 audit-write halt is active; each halt and clear MUST be recorded with its reason. (FR-1.6; Clarifications)
- **FR-039**: While Halted, cycles MUST run only if the risk state shows an open position (so it continues to be managed); their entries MUST be rejected by the halt rule. With no open position, no cycles run. (RP-5.5, 004 edge cases; Clarifications)

### Key Entities *(include if feature involves data)*

- **Policy Evaluation**: The result of checking one action in one cycle: the action reference, the phase, every rule result, the overall verdict (approved or rejected), and the time. An approval is valid only for that action and cycle.
- **Rule Result**: One rule's rule identifier, inputs measured, limit in force, pass or fail, and a plain-language explanation.
- **Policy Limits**: The values in force with their defaults and the allowed bounds; changes are recorded with previous and new values.
- **Instance Risk State**: Capital, set-aside gains, equity, peak equity, drawdown, result today, entries today, consecutive losses, cooldown until, active halts.
- **Halt**: A rule identifier, the measured value and limit at the time of tripping, the since-time, and the resume condition (automatic at the daily reset, or Operator with acknowledgement).
- **Evaluation Input**: The snapshot of computed values passed into an evaluation: the action, the Trade Proposal's computed figures, market and system health values, risk state, limits, and the current time.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: In 100% of tests, an action that violates any single rule is rejected, and the rejection names that rule, the measured value, and the bound.
- **SC-002**: In 100% of tests, no entry passes while any entry-blocking condition or active halt holds, and no exit is blocked by any of them.
- **SC-003**: The four acceptance scenarios (stop at 0.3× range rejected; full exit passes with stale data; fifth same-day entry rejected; 3% daily loss halts the Instance showing rule, value, limit, and resume condition) pass as automated tests.
- **SC-004**: For every rule, a proposal just inside the bound passes and one just beyond it fails, and a missing input fails for entries and passes for exits.
- **SC-005**: Re-evaluating the same inputs yields byte-identical results in 100% of repeated runs, with no dependence on wall-clock time or randomness.
- **SC-006**: An Operator can find which rule rejected an action, with its measured value and bound, from the Decision Record in under 1 minute without reading code.
- **SC-007**: A daily-loss halt clears at the start of the next universal-time day, and a drawdown halt never clears without an explicit Operator resume, in 100% of tests across the day boundary.
- **SC-008**: In 100% of tests, a halt leaves the open position's protective stop in place and cancels pending entries.
- **SC-009**: The default test suite passes with no real exchange, AI provider, or network access.

## Assumptions

- **No execution yet.** Order placement and fills arrive with 006-paper-execution. Until then, positions, trade results, and equity used by position-dependent rules (one position, exit gap, consecutive losses, daily loss, drawdown) come from the Instance Risk State store, populated by tests with injected values; the engine consumes them the same way once execution records them.
- **Approvals feed later stages.** In this feature an approved action is recorded as approved and is not executed; the next feature consumes the bound approval.
- **Entry tolerance, fees, and slippage.** The fee rate and slippage allowance used in the risk and reward-to-risk checks are the ones the decision cycle already computed and recorded (taker fee from the trading rules, a 0.1% slippage allowance); the engine re-derives risk from recomputed exchange-based values, not from agent statements.
- **"Recent average"** values: candle range = `atr14` (14-period Wilder ATR, as in the 004 snapshot); traded value per interval = mean of `volume × close` over the last 20 closed candles (see Clarifications).
- **Daily reset** is at 00:00 universal time for all Instances, and "capital at start of day" is the Instance capital at that moment.
- **Resume for drawdown** is `actrader resume <instance> --acknowledge (--reset-peak | --keep-peak)`; no dashboard resume exists yet (the dashboard arrives in 007).
- **Operator-configurable limits** follow the bounds in RP-9; the configuration surface reuses the Instance configuration of 001 at start only, and only the eight per-Instance limits listed in FR-032 are configurable here.
- **Halted state** already exists in the Instance state set from 001 and is reached by 003's audit-write halt; this feature adds policy halts and the Halted → Running transition (FR-038).
- **Out of scope**: Account Risk Budget, pair exposure across Instances, account loss halts, spend caps, approval thresholds and requests, reconciliation conditions (RP-7.7), staged rollout, and the kill switches (all later waves).
