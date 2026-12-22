# Feature Specification: Paper Execution and Position Management

**Feature Branch**: `feature/006-paper-execution`

**Created**: 2026-12-21

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/001-mvp/006-paper-execution.md (id 006, paper-execution)": a paper Instance trades end to end against a simulated account funded with the chosen allocation. Passed proposals become simulated orders, fills open and close positions, every position is protected by a stop, and results are recorded — all on live market data and without any order reaching the exchange's real trading system.

**Source requirements**: FR-6.1, FR-6.2, FR-6.4–FR-6.13, FR-6.16, FR-6.17 (order execution and position management), FR-4.11 (price-triggered event cycle), FR-11.4 (fill model), FR-12.1, FR-12.2, FR-12.4 (paper trading), RP-1.3, RP-3.1, RP-3.4, RP-3.5, RP-10.3, EC-3.1, EC-3.2, EC-3.4–EC-3.8, EC-3.12, EC-3.13, AR-10 (Position Monitor), AG §6 (position management cycles), DM-8, DM-11, DM-12, DM-13, J-5. Constitution principles I, II, III, IV, VI, VIII, IX apply.

**Prerequisites**: 005-policy-engine (bound approvals, Instance Risk State, halts), 004-agent-decision-cycle (Trade Proposal, Position Action, Decision Record), 003-audit-trail (append-only records), 002-exchange-market-data (live prices, candles, trading rules, fee schedule), 001-cli-walking-skeleton (Instance lifecycle, status output).

## Clarifications

### Session 2026-12-21 (specify)

No item below needed an Operator answer; each is derived from a cited source or is a recorded, testable default.

- Q: What does "price trades through the limit" mean for a resting limit order? → A: **Default** — strictly beyond the limit: a buy limit fills only when the observed price goes below the limit price; a sell limit only when it goes above. Touching the limit exactly does not fill. Rationale: conservative (FR-11.4); a paper result must not be better than a real one would plausibly be.
- Q: At what price does a limit order fill, and does slippage apply? → A: **Default** — at its limit price (never better or worse), charged at the exchange's maker rate. The configured slippage fraction does **not** apply to limit fills. Slippage is still *recorded* for every fill against its reference price (FR-6.12), so an entry limit above the reference shows the tolerance actually used.
- Q: How does a limit order partly fill when only candles and best bid/ask are known? → A: **Default** — in each observation window a resting limit order can take at most 10 % of that candle's traded volume (base asset) while price is through the limit. A small order fills fully; a large one fills in parts across windows until the entry window ends. The share is fixed in this version. Rationale: no order-book depth exists (002), so volume is the only available liquidity proxy; it makes partial fills (EC-3.1) reachable on real data. *(Observation and chunk rules refined in the clarify session below.)*
- Q: At what price do stops and market-type exits fill? → A: **Default** — a stop triggers when the best bid, or a closed candle's low, reaches or goes below the stop price. If the market is already beyond the stop when first observed (a candle opens below it, or the first live quote is below it), the order fills at that open or quote, with no further slippage, and the shortfall against the stop price is recorded as gap risk (EC-3.4). Otherwise it fills at the stop price less the configured slippage fraction. Market-type exits (agent exit, time exit, forced exit) fill at the best bid less the slippage fraction. All of these are charged at the taker rate (RP-10.3: fastest order type regardless of slippage limits).
- Q: What is the reference price for each fill's slippage? → A: **Default** — entry: the Trade Proposal's system-derived reference price. Protective stop: the stop price. Target: the target price. Market-type exit: the best bid when the order was created. Slippage is stored as signed quote-currency amount and as a fraction of the reference price, positive when worse for the Instance.
- Q: Which asset are fees charged in? → A: **Default** — the pair's quote asset on both sides, so a position's quantity always equals the sum of its filled entry quantities less exits (FR-6.8). The fee asset is still stored on each fill, and conversion to quote for reporting is the identity (FR-6.16, EC-3.13); a different fee asset arrives with live mode.
- Q: How is the entry limit price chosen? → A: **Default** — the lesser of the current best ask and `reference price × (1 + entry tolerance)`, rounded **down** to the price increment, so it never exceeds the tolerance bound (Constitution IV, NFR-5.3). Quantity is the approved quantity rounded down to the quantity increment. If rounding makes the order violate the pair's minimum size or value, the rules are refreshed and the order re-conformed once; if it still fails, the entry is abandoned and recorded (EC-3.8). *(This is the `limit` entry method; `market` is refined in the clarify session below.)*
- Q: What is the "entry window"? → A: **Default** (FR-6.5) — from order creation until the close of the next candle of the Instance interval. At that close any unfilled remainder is cancelled; filled parts are kept. Fills observed in the closing candle count before the cancel.
- Q: Do the protective stop and target need their own Policy Engine pass? → A: **Derived** (FR-6.1, RP-1.3) — no. The stop and target are part of the approved entry plan; orders placed, replaced, or resized to carry out that plan, and exits triggered by the stop, target, or a time-based exit, are exposure-reducing system-rule actions recorded with initiator "system rule" and a reference to the approved entry. Every other order (the entry, an agent stop adjustment, an agent partial or full exit) requires a bound approval for that action and the current cycle.
- Q: How do the stop and target coexist on the simulated account? → A: **Default** (FR-6.9, EC-3.5) — both rest at once as a one-cancels-other pair covering the position quantity; the first to fill cancels the other. Both are resized together after every fill or partial exit. A position with no target has the stop only.
- Q: How does the 3 % event cycle measure the move and what may it do? → A: **Default** (FR-4.11) — while a position is open, the Position Monitor compares the best bid with the price recorded at the start of the most recent cycle (scheduled or event). A move up or down of more than the configured percentage (default 3 %) starts one event cycle; the comparison price then resets to the current price, so one move triggers once. An event cycle runs the same team but only Position Actions are valid outcomes; an entry proposal, or any outcome other than a Position Action or no action, is discarded and recorded as "entries not permitted in an event cycle". With no open position no event cycle runs. The high-severity-news trigger of FR-4.11 is not in this feature (no news source yet).
- Q: What happens to a Position Action that does not match the position? → A: **Default** (004 FR-021, EC-2.5) — an exit larger than the held quantity, a stop adjustment that does not tighten, or any action when no position exists is discarded without an order and recorded with the reason and the held quantity; the cycle's outcome becomes "no action". It is never silently clipped to the held quantity.
- Q: What happens to the position when the Instance is stopped or halted? → A: **Default** — a halt (005 or the protection-failure halt below) stops new entries only; the position, its stop, and its target stay live and monitored (RP-5.5). Stopping the Instance with `actrader stop` while a position is open leaves the position, stop, and target recorded as they are, the stop message states that the simulated position remains open and is no longer monitored, and the position is shown that way in later views. No flatten-on-stop exists in this version (kill switches arrive later).
- Q: What does the Operator see and can the Operator control positions here? → A: **Default** — read-only. `actrader status` gains the simulated account and position summary; a new `actrader trades <instance> [--json]` lists positions with their orders and fills. Manual close, cancel, and stop tightening by the Operator are out of scope (scope boundary). Human output readable without colour; JSON is one document, decimals as strings, times as UTC RFC 3339 (Constitution V).

### Session 2026-12-21 (clarify)

Reviewed against the constitution, the 006 breakdown, the macro-spec (FR-1.11, FR-1.12, FR-4.11, FR-6, FR-11.4, FR-12), and the 001–005 specs. No item needed an Operator answer; every resolution below is derived or a recorded default and is written into the requirements.

- Q: 004 allows entry method `market` or `limit`; the breakdown says "entries use a limit price". How does each become an order? → A: **Derived + default** (FR-6.5 "limit price by default, bounded by tolerance"; 004 FR-017 `ref` = best ask for `market`, stated limit price for `limit`). Both are created as a limit buy with bound `B = ref × (1 + tolerance)` rounded down to the price increment. **`limit`**: limit price `L = min(best ask at creation, B)` rounded down; it rests and fills only by the resting rule (maker rate). **`market`**: `L = B`; it is marketable — if the best ask at creation is `≤ L`, it fills at once, for the full quantity, at `min(best ask × (1 + slippage fraction), L)`, at the taker rate; if the ask is already above `L`, it rests under the resting rule until the entry window ends. No entry ever fills above `B`. Testable: ref 100, tolerance 0.5 %, ask 100.2, slippage 0.1 % → market entry fills at 100.3002 rounded per increment and ≤ 100.5; with ask 100.6 it rests.
- Q: What exactly is "observed price" and "observation window" for resting limit orders (entry, target), given live data has bid/ask and the forming candle but no order-book depth? → A: **Default** (002 provides best bid/ask and the forming and closed candles with volume). A resting order is evaluated on every best bid/ask update, every forming-candle update, and every closed candle of the Instance interval. A buy limit is through when the best ask, or a closed candle's low, is strictly below `L`; a sell limit (target) when the best bid, or a closed candle's high, is strictly above it. Each evaluation may fill at most 10 % of the base volume traded in the current Instance-interval candle **since that order's previous evaluation** (the increase of the candle's cumulative volume), so total fills against one candle never exceed 10 % of its volume. Multiple evaluations per window make multi-part fills (US2-3) and partial fills (US2-1) reachable.
- Q: Can a partial fill be smaller than the pair's minimum order size, leaving a position that can be neither protected nor sold? → A: **Default** (convention: never create an unprotectable position; RP-3.1). The simulator applies a fill chunk only if it is at least the pair's minimum quantity and minimum value, rounded down to the quantity increment; a smaller available amount waits for more volume. If the remainder after a chunk would itself be below the minimum, the chunk takes the whole remainder when volume allows, otherwise it is reduced so a conforming remainder is left. An entry window that ends with nothing applied leaves no position (US2-2). So every filled entry quantity can carry a stop.
- Q: When is a time-based exit (004: `time_exit_candles`, 1–200 Instance candles) due? → A: **Default** — exit time = close time of the candle whose cycle approved the entry + `N` × interval. At that candle close the Position Monitor closes the position at market **before** that close's scheduled cycle reads the position; the cycle then sees no position. If the exit time has already passed at the first fill, the position is closed at the first monitoring step after the fill (edge case below).
- Q: Do cycles run for an open position while the Instance is Halted? (004 says cycles for new entries do not run while Halted.) → A: **Default** (RP-5.5: a halt never blocks an exit; J-5). While Halted with an open position, scheduled and event cycles still run, limited to Position Actions exactly like an event cycle; any entry is discarded and recorded "entries not permitted while halted". With no open position a Halted Instance runs no cycles, as in 004/005.
- Q: What if a 3 % move is observed while a cycle is already running? → A: **Default** (004 US6: one cycle at a time). No event cycle starts while any cycle runs; the trigger is not queued. When the running cycle ends, the comparison price is the one recorded at that cycle's start, so a move that still exceeds the threshold starts one event cycle then. A scheduled candle close that arrives during an event cycle is skipped "previous cycle still running" per 004.
- Q: Should restarting the program resume the previous paper account and position (FR-1.12)? → A: **Derived** (001 Clarifications and FR-017: every start creates a new Instance; resume is a later feature). Not in this feature; the existing edge case stands. `actrader stop` follows FR-1.11 (position and stop left in place, reported as remaining open).
- Q: How are the cash reservation and fee for a `market` entry computed? → A: **Default** — reservation = quantity × `L` × (1 + taker rate) for a `market` entry and quantity × `L` × (1 + maker rate) for a `limit` entry; reservation is released as fills consume it or at cancellation. Fee on any buy is charged in quote on top of the cost; fee on any sell is deducted from proceeds.
- Q: What happens when the pre-order append fails on the protection path (stop placement/resize, target, time exit, forced-exit sale), where record-before-act and "every position has a stop, else sell and halt" both apply? → A: **Default** (Constitution II and VIII; 003 halt on append failure). Record-before-act wins: the append is retried at once at most twice more; if it still fails no order is created, the Instance halts (`trail unwritable — position unprotected`), already-recorded stop and target stay in force, and `status` shows the position unprotected with an action-required message. Rationale: in paper mode no real funds are at risk, while an unrecorded simulated order would break the tamper-evident trail that is the feature's output; live mode must revisit this rule. Recorded as a deviation in plan.md Complexity Tracking. Testable: scripted trail-writer failure during stop placement → no stop order in the venue, Instance Halted with that reason, no `order_request` gap in the chain.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - An approved entry becomes a protected paper position (Priority: P1)

An Operator has a running paper Instance. The agent team proposes an entry and the Policy Engine approves it for this cycle. The Executor — the only component allowed to place orders — turns the approved action into a simulated limit buy bounded by the proposal's tolerance. When live prices trade through the limit, the order fills (fully or in parts) against the simulated account, a position opens, and immediately after the fill a protective stop covers exactly the filled quantity, with the target resting beside it. The Operator can read the order, the fill with fee and slippage, and the open position with its stop and target.

**Why this priority**: This is the product's core loop. Without an order, a fill, and a protected position nothing downstream (monitoring, exits, results) can exist.

**Independent Test**: With a fake exchange feed, an injected clock, and a scripted approved entry proposal, confirm one entry order is created with a unique client identifier and a limit price not above the tolerance bound; script a candle that trades through the limit and confirm a fill with fee, fee asset, and slippage, an open position, a stop whose quantity equals the filled quantity, and a target. Confirm no request of any kind reached the exchange's trading interface.

**Acceptance Scenarios**:

1. **Given** an entry approved for the current cycle and enough simulated cash, **When** the Executor runs, **Then** one entry order is recorded as pending submission before it is placed and as open after, with a unique client identifier, the approved quantity rounded down to the quantity increment, and a limit price not above `reference × (1 + tolerance)`.
2. **Given** an open entry order, **When** the live price trades strictly through its limit, **Then** a fill is recorded at the limit price with fee at the maker rate, fee asset, fee in quote, slippage against the reference price, and the exchange-observed time; a position opens with that quantity and average entry price.
3. **Given** the first fill of an entry, **When** the fill is recorded, **Then** a protective stop covering the full filled quantity exists before any further processing, and the target (if the proposal has one) rests beside it.
4. **Given** an entry whose price only touches its limit exactly, **When** observed, **Then** it does not fill.
5. **Given** an action without a Policy Engine approval, with an approval bound to a different action or a previous cycle, or with an unknown action type, **When** presented to the Executor, **Then** no order is created, the refusal is recorded with its reason, and the Instance continues.
6. **Given** any fill, **When** the Operator shows the trades, **Then** price, quantity, fee, fee asset, slippage, order identifiers, and the Decision Record link are visible, in readable and machine-readable form.
7. **Given** the whole run, **When** the test suite inspects every outbound call, **Then** none is an order placement, amendment, or cancellation to the exchange.
8. **Given** an approved `market` entry with reference 100, tolerance 0.5 %, slippage 0.1 %, **When** the best ask is 100.2 at creation, **Then** it fills at once for the full quantity at 100.3002 (rounded down to the price increment) at the taker rate; **When** the best ask is 100.6, **Then** it rests at limit 100.5 and is cancelled at the window end if not filled.
9. **Given** a resting entry whose limit is through and only enough new candle volume for a chunk below the pair's minimum quantity, **When** evaluated, **Then** nothing is filled until more volume trades.

---

### User Story 2 - Partial fills, unfilled entries, and the protective stop stay consistent (Priority: P1)

An entry may fill in parts and may not fill at all. When the entry window ends, anything unfilled is cancelled and the position keeps what was filled. The stop always covers exactly the position quantity — after each fill, each partial exit, and each adjustment — and if protection cannot be established the position is sold at market and the Instance halts.

**Why this priority**: Money protection is Constitution II. A stop that is missing or the wrong size is the failure this feature exists to prevent.

**Independent Test**: Script an entry whose candle volume lets only 40 % of the quantity fill, advance to the next candle close, and confirm the remainder is cancelled, the position holds exactly the 40 %, and the stop quantity equals it. Script a stop placement rejection and confirm a market sale and a halt.

**Acceptance Scenarios**:

1. **Given** an entry of which 40 % has filled when the entry window ends, **When** the window closes, **Then** the remaining order is cancelled, the position holds exactly the filled 40 %, and the stop covers exactly that quantity.
2. **Given** an entry that has not filled at all when the window ends, **When** the window closes, **Then** the order is cancelled, no position or stop exists, the cycle's record shows "entry not filled", and the simulated cash reserved for it is released.
3. **Given** an entry filled in two parts, **When** the second part fills, **Then** the stop is resized to the new total in the same step and the target likewise.
4. **Given** a partial exit fills, **When** the position shrinks, **Then** the stop and target are resized to the remaining quantity before any further processing.
5. **Given** the simulator rejects the stop placement, **When** one corrected retry also fails, **Then** the filled quantity is sold at market, the Instance becomes Halted with the reason recorded, and the Operator is shown the halt in status.
6. **Given** a position whose remainder after an exit is below the pair's minimum order size, **When** the exit fills, **Then** the remainder is recorded as residual dust, excluded from position logic, its stop is released, the position closes, and status reports the dust quantity.
7. **Given** the stop is missing or its quantity differs from the position when the Position Monitor checks, **When** detected, **Then** it is replaced or resized immediately and the correction is recorded.

---

### User Story 3 - Between cycles the Position Monitor enforces stops, targets, and time exits without agents (Priority: P1)

With a position open, the Position Monitor tracks price continuously between cycles. It fills the stop when price falls to it — at the stop price, or at the open or quote when the market has gapped through it, with the extra loss attributed to gap risk — fills the target when price trades through it, and closes the position at its stated time if it is still open. No agent is invoked for any of these.

**Why this priority**: Agents run once per candle; protection must act between them (AR-10, FR-6.9, FR-6.10).

**Independent Test**: With a fake feed, open a position with stop, target, and a time exit; replay (a) a candle that opens below the stop, (b) a candle that trades down to the stop without gapping, (c) a candle that trades through the target, (d) the passing of the exit time, each on a fresh position, and confirm the fill price, fee, slippage, gap-risk attribution, resulting realized result, and that no agent call occurred.

**Acceptance Scenarios**:

1. **Given** a position with a stop, **When** a candle opens below the stop, **Then** the stop fills at that open, the loss beyond the planned loss at the stop price is recorded as gap risk, and the position closes.
2. **Given** a stop that price reaches without gapping, **When** observed, **Then** it fills at the stop price less the configured slippage fraction, with the taker fee.
3. **Given** a target above the entry, **When** price trades strictly through it, **Then** the target fills at its price, the stop is cancelled, and the position closes with a realized result net of fees.
4. **Given** a time-based exit in the proposal, **When** its time arrives with the position still open, **Then** the position is closed at market and the exit type is "time".
5. **Given** a candle that trades through both the stop and the target, **When** observed, **Then** the stop is taken first (the pessimistic assumption) and the target is cancelled.
6. **Given** any closing, **When** it completes, **Then** a result gross and net of fees is stored, the exit type is stored (stop, target, agent exit, time, forced), and the shared risk state (open position, trade results, entries today, consecutive losses, exit gap, equity) is updated for the Policy Engine.
7. **Given** the Instance was running when any of these happened, **When** the audit trail is verified, **Then** every order, cancellation, and fill appears in it, in order, with the chain intact.

---

### User Story 4 - With a position open, the Strategist may only hold, tighten, or exit (Priority: P2)

At each candle close with a position open, the team reassesses it. The Strategist can hold, tighten the stop, exit part of the position, or exit all of it. These actions go straight to the Policy Engine; once approved the Executor carries them out. An entry or add is not allowed. If the Strategist asks to sell more than is held, the action is discarded and recorded.

**Why this priority**: It completes the loop of J-5 but only matters once positions exist.

**Independent Test**: Open a position of 1.0, script a Strategist output for each action, and confirm hold causes no order, a tighter stop replaces the resting stop (quantity unchanged), a partial exit of 0.4 sells exactly 0.4 and resizes the stop to 0.6, a full exit sells all and cancels stop and target; script an exit of 1.5 and confirm no order, a discard record, and outcome "no action".

**Acceptance Scenarios**:

1. **Given** an open position, **When** the Strategist holds, **Then** no order is created and the Decision Record shows "hold".
2. **Given** an open position, **When** the Strategist tightens the stop to a higher price below the best bid and the Policy Engine approves, **Then** the resting stop is replaced at the new price for the same quantity.
3. **Given** an approved partial exit, **When** executed, **Then** a market-type sell for exactly that quantity (rounded down to the quantity increment) is filled, the position quantity falls by it, and the stop and target resize to the remainder.
4. **Given** an approved full exit, **When** executed, **Then** the whole position is sold, stop and target are cancelled, and the position closes with exit type "agent exit".
5. **Given** the Strategist proposes selling more than is held, **When** validated, **Then** the action is discarded without any order, recorded with the requested and held quantities, and the cycle's outcome is "no action".
6. **Given** an open position, **When** the Strategist proposes an entry, **Then** it is discarded as invalid and recorded (no add to a position in version 1).
7. **Given** a stop adjustment that would loosen the stop, **When** validated, **Then** it is discarded and recorded; the stop is unchanged (RP-3.4).

---

### User Story 5 - A 3 % move triggers an out-of-schedule cycle that can only manage the position (Priority: P2)

While a position is open, a price move of more than 3 % since the last cycle starts an event cycle without waiting for the next candle close. That cycle can hold, tighten, or exit; it can never open a position.

**Why this priority**: Fast markets are where a held position is most at risk, but protection already exists via the stop, so this is an improvement of management, not of safety.

**Independent Test**: With an open position and a last-cycle price of 100, move the bid to 103.5 and confirm one event cycle runs limited to position actions; have it propose an entry and confirm it is discarded and recorded; move to 102 only and confirm none runs; with no position and a 5 % move confirm none runs.

**Acceptance Scenarios**:

1. **Given** an open position and a 3.5 % rise since the last cycle, **When** the Position Monitor observes it, **Then** one event cycle runs whose valid outcomes are position actions or no action.
2. **Given** an event cycle, **When** the Strategist proposes an entry, **Then** the proposal is discarded, recorded as "entries not permitted in an event cycle", and no order is created.
3. **Given** a 3.5 % move and an event cycle has just run, **When** price stays at the new level, **Then** no further event cycle runs for that same move.
4. **Given** a 2.9 % move, **When** observed, **Then** no event cycle runs.
5. **Given** no open position, **When** price moves 5 %, **Then** no event cycle runs.
6. **Given** a 3.5 % fall, **When** observed with an open position, **Then** an event cycle runs as for a rise.

---

### User Story 6 - Results and costs are recorded exactly and feed the risk state (Priority: P2)

Every order, cancellation, and fill is recorded with price, quantity, fee, fee asset, slippage against its reference price, and a unique client identifier. The simulated account keeps exact balances, and closed trades update the shared risk state so the Policy Engine's daily-loss, drawdown, consecutive-loss, exit-gap, and entries-per-day rules operate on real results.

**Why this priority**: The earlier stories produce the numbers; this one guarantees they are exact, auditable, and consumed by the guardrails.

**Independent Test**: Run a scripted entry and exit with known prices and fees and confirm cash, holdings, gross and net result, and fees to the last decimal; script three consecutive losing trades and confirm the Policy Engine's consecutive-loss cooldown now applies from real results.

**Acceptance Scenarios**:

1. **Given** a completed trade, **When** the Operator shows it, **Then** gross result, fees in quote, net result, entry and exit prices, exit type, and the gap-risk portion (if any) are shown exactly as computed from the fills.
2. **Given** an entry limit order, **When** it is created, **Then** the cash it could consume (quantity × limit price × (1 + maker rate), or taker rate for a `market` entry) is reserved; an entry for which cash is insufficient is abandoned and recorded without an order.
3. **Given** a sale, **When** created, **Then** its quantity never exceeds the held quantity not already committed to another resting sell order, and cash is never driven below zero.
4. **Given** three losing trades in a row, **When** the third closes, **Then** the Policy Engine's cooldown applies to the next entry based on the recorded results.
5. **Given** an entry fill, **When** it is the first for its position, **Then** "entries today" increases by one; the same fill never counts twice.
6. **Given** every order request, **When** it is made, **Then** its record is durably appended before the request takes effect and its outcome appended afterwards; if the first append fails nothing is placed and the Instance halts per 003.
7. **Given** an order request with an unknown outcome in the simulator, **When** the Executor next acts, **Then** it first looks the order up by its client identifier and never sends a duplicate.

### Edge Cases

- **Entry fills at a price worse than the reference** (up to the tolerance): the position is kept and protected, slippage is recorded as a positive amount, and no warning halt applies in this version (EC-3.2; repeated-excess-slippage halting, RP-10.2, is deferred).
- **Stop and target cannot both rest**: the stop rests and the target is supervised by the Position Monitor (EC-3.5); the observable behaviour (target fills when price trades through it, stop cancelled) is identical.
- **Stop triggers while a partial exit is pending** (EC-3.6): the stop fill is processed first; any pending sell that would exceed what is now held is cancelled, never executed. Total sold never exceeds total bought.
- **Order rejected for increment or minimum rules** (EC-3.8): trading rules are refreshed, the order conformed and retried once; then abandoned and recorded.
- **Exchange trading rules change while orders rest** (EC-3.14): resting orders that no longer conform are cancelled and replaced; the stop is replaced immediately.
- **Pair suspended while a position is open** (EC-3.15): the Instance halts with an action-required alert; the stop and target stay; exits are attempted when trading resumes.
- **Market data goes stale with a position open**: no new entry can start (005), and exposure-reducing actions are still allowed. Resting orders are not evaluated on stale quotes; evaluation resumes from the next closed candle's full range, so a gap during an outage is still seen as a gap.
- **A candle's range goes through the stop and the target**: stop first (US3-5).
- **Two paper Instances on the same pair**: each has its own simulated account, position, orders, and stop; neither sees the other's holdings (FR-6.18 in paper form).
- **Instance has an open position at the time of the 00:00 UTC daily reset**: the position continues; only results and counters reset as 005 defines.
- **Entry approved but the Instance is Halted before the order is created**: the Executor re-reads state and refuses an entry while a halt is active; recorded.
- **Process restarts and the Instance is started again**: a new Instance holds a new simulated account; positions of a stopped Instance are not carried over (001 start creates a new Instance).
- **Instance Halted with an open position**: cycles still run limited to Position Actions so the team can tighten or exit; entries are discarded "entries not permitted while halted".
- **Time-based exit due at a candle close**: the position closes at market before that close's cycle runs, so the cycle sees no position.
- **Time-based exit time already passed when the position opens**: closed at market at the first monitoring step after the fill.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: Each paper Instance MUST hold a simulated account funded at start with the Instance's capital allocation in the quote asset and no base asset. No order, amendment, or cancellation MUST ever be sent to the exchange's trading interface in this version. (FR-12.1)
- **FR-002**: Only the Executor MUST create, amend, or cancel simulated orders, and only for (a) an action carrying a Policy Engine approval bound to that exact action and the current cycle, or (b) an exposure-reducing system-rule action derived from an approved entry plan (stop, target, time exit, forced exit, protective resize). Any other request MUST be refused, recorded with its reason, and leave all balances and orders unchanged. (FR-6.1, Constitution I)
- **FR-003**: The Executor, Position Monitor, and simulated account MUST NOT depend on the model gateway or any AI-provider client, and MUST NOT call an agent on any path between "action allowed" and "order created". (Constitution I)
- **FR-004**: Trading MUST be long-only spot: the account buys the base asset with the quote asset and later sells base for quote. A sell MUST NOT exceed the held base quantity not already committed to another resting sell; a buy MUST NOT consume more quote than the account's free cash. (FR-6.2)
- **FR-005**: At most one position MUST exist per Instance. A position has one entry, possibly filled in parts, and afterwards is only reduced or closed; an entry or add proposed while a position or pending entry exists MUST be discarded and recorded. (FR-6.4)
- **FR-006**: Every entry MUST be created as a limit buy with bound `B = reference × (1 + tolerance)` rounded down to the price increment. For entry method `limit` the limit price is the lesser of the current best ask and `B`, rounded down, and the order rests. For entry method `market` the limit price is `B`; if the best ask at creation is `≤ B` the order fills at once for its full quantity at `min(best ask × (1 + slippage fraction), B)` at the taker rate, otherwise it rests until the entry window ends. No entry MUST ever fill above `B`. Quantity is the approved quantity rounded down to the quantity increment. No rounding MUST increase a price or quantity beyond the bound. The order MUST conform to the pair's minimum size, minimum value, and increments, otherwise FR-025 applies. (FR-6.5, NFR-5.3)
- **FR-007**: The cash an open entry order could consume (quantity × limit price × (1 + fee rate), using the maker rate for a `limit` entry and the taker rate for a `market` entry) MUST be reserved when it is created and released as it fills or is cancelled; an entry for which free cash is insufficient MUST be abandoned and recorded without creating an order.
- **FR-008**: The fill simulator MUST fill a resting limit order only when the observed price trades strictly through its limit, at the limit price, at the maker rate, and for at most 10 % of the traded volume of the observation window. A resting order MUST be evaluated on every best bid/ask update, forming-candle update, and closed candle of the Instance interval; a buy is through when the best ask or a closed candle's low is strictly below the limit, a sell when the best bid or a closed candle's high is strictly above it; each evaluation MUST fill at most 10 % of the base volume traded in the current candle since that order's previous evaluation, so fills against one candle never exceed 10 % of its volume. A fill chunk MUST be at least the pair's minimum quantity and value (rounded down to the quantity increment) and MUST NOT leave a non-zero remainder below the minimum; a smaller available amount waits for more volume. (FR-11.4, FR-12.2)
- **FR-009**: The fill simulator MUST fill a protective or agent-initiated stop as follows: triggered when the best bid or a closed candle's low reaches or goes below the stop price; filled at the observed open or quote when the market is already beyond the stop, otherwise at the stop price less the configured slippage fraction; always at the taker rate. The shortfall of a gap fill against the stop price multiplied by the quantity MUST be recorded as gap risk. (FR-11.4, EC-3.4)
- **FR-010**: Market-type orders (agent partial or full exit, time exit, forced exit) MUST fill at the best bid at the time of the fill less the configured slippage fraction, at the taker rate, regardless of slippage limits. (RP-10.3)
- **FR-011**: The slippage fraction MUST be configurable at Instance start, default 0.1 %, validated as a non-negative exact decimal below 5 %, with a rejected value failing start and naming the parameter. The exchange's fee schedule (maker and taker rates from the trading rules) MUST supply all fees.
- **FR-012**: Every fill MUST record the order, price, quantity, fee amount, fee asset, fee converted to quote, observed time in UTC, the reference price used, and slippage (signed amount and fraction of the reference price; positive when worse for the Instance). (FR-6.11, FR-6.12, FR-6.16, DM-12)
- **FR-013**: Every order MUST carry a unique client-generated identifier derived so that a repeated request for the same action in the same cycle yields the same identifier and is detected as a duplicate rather than placed twice. Orders MUST record purpose (entry, protective stop, profit target, exit, forced exit), side, type, prices, quantity, status (pending submission, open, partially filled, filled, cancelled, rejected, unknown), a timestamp for each status change, the originating Decision Record or system rule, and `simulated = yes`. (FR-6.11, FR-6.13, DM-11)
- **FR-014**: The record of every order request MUST be durably appended to the audit trail before the request takes effect on the simulated account, and its outcome appended after; if the first append fails no order MUST be created and the Instance MUST halt as 003 defines. An order with an unknown outcome MUST be looked up by client identifier before any further action on it and never re-sent. On the protection path (protective stop placement or resize, target, time exit, forced exit sale), a failed first append MUST be retried immediately, at most twice more; if it still fails, no order MUST be created (record-before-act is never waived), the Instance MUST halt as 003 defines with the reason `trail unwritable — position unprotected`, stop and target orders already recorded MUST stay in force and keep being evaluated by the Position Monitor (their fills follow the unknown-outcome rule above), and `status` MUST show the position as unprotected with an action-required message. The forced-exit sale of FR-017 is not attempted without its record. (Constitution II, FR-6.13, NFR-4.2, NFR-4.7)
- **FR-015**: An entry not completely filled by the close of the next candle of the Instance interval MUST have its remainder cancelled at that close; any filled part MUST be kept as the position. Fills observed in the closing candle MUST be applied before the cancellation. (FR-6.5, EC-3.1)
- **FR-016**: Immediately after any entry fill, including a partial one, and before any further processing, a protective stop for the position's full quantity MUST exist at the stop price of the approved proposal, and the target (if any) beside it. After every fill, partial exit, or adjustment the stop quantity MUST equal the position quantity. (FR-6.6, FR-6.8, RP-3.1)
- **FR-017**: If the protective stop cannot be placed, it MUST be retried once with corrected parameters; if it still cannot, the full filled quantity MUST be sold at market, the Instance MUST become Halted with the reason recorded, and the Operator MUST see it in status. (FR-6.7, RP-3.5, EC-3.3)
- **FR-018**: The Position Monitor MUST run between cycles without involving any agent, and MUST: apply fills to resting orders from live prices and closed candles, verify at least once per minute that the stop exists and equals the position quantity (replacing or resizing it and recording the correction when not), fill the target when price trades strictly through it, close the position at its time-based exit when that time arrives (exit time = close time of the candle whose cycle approved the entry + the proposal's time-exit candles × interval; the close happens before that candle close's scheduled cycle reads the position), and when a single candle's range passes both stop and target take the stop. (AR-10, FR-6.6, FR-6.9, FR-6.10, EC-3.11)
- **FR-019**: A target MUST be honoured as a one-cancels-other partner of the stop, or supervised by the Position Monitor where the simulator cannot rest both; either way a target fill cancels the stop and a stop fill cancels the target, and neither can fill for more than the position. (FR-6.9, EC-3.5, EC-3.6)
- **FR-020**: When a position is open, the Strategist's valid outcomes MUST be exactly hold, tighten stop, partial exit, or full exit. Each approved action MUST be sent from the Strategist to the Policy Engine directly (not to the Risk Manager as a challenge) and then, if approved, to the Executor; a tighter stop MUST replace the resting stop for the same quantity; a partial exit MUST sell exactly the stated quantity rounded down to the quantity increment; a full exit MUST sell the whole position and cancel stop and target. (FR-6.1, FR-6.8, AG §6, DM-8)
- **FR-021**: A Position Action that does not match the position — an exit exceeding the held quantity, a stop that would loosen or does not exist, any action when no position exists, or an entry while a position exists — MUST be discarded without creating an order, recorded with the reason and the held quantity, and the cycle's outcome MUST be "no action". It MUST NOT be clipped to the held quantity. (004 FR-021, RP-3.4, FR-6.2)
- **FR-022**: The market snapshot given to agents MUST show the real position (quantity, average entry, current stop, current target, unrealized result) and free cash, from the simulated account, replacing 004's "none". (004 FR-008)
- **FR-023**: While a position is open and the best bid has moved by more than the configured percentage (default 3 %, configurable at Instance start, bounded 1 %–10 %) since the price recorded at the start of the last cycle, the Position Monitor MUST start one out-of-schedule event cycle; the comparison price MUST then reset to the current price. An event cycle MUST accept only position actions or no action; any entry or add MUST be discarded and recorded "entries not permitted in an event cycle". No event cycle MUST run while no position is open. No event cycle MUST start while another cycle is running and triggers MUST NOT be queued; after the running cycle ends, the threshold is re-checked against the price recorded at that cycle's start. (FR-4.11, EC-5.5)
- **FR-024**: When a position closes, the system MUST store realized result gross and net of fees, total fees in quote, exit type (stop, target, agent exit, time, forced), the gap-risk amount if any, opened and closed times in UTC, and the Decision Record references. A remainder below the pair's minimum order size MUST be recorded as residual dust, excluded from position logic, and reported in status; the position then closes. (FR-6.17, EC-3.12, DM-13)
- **FR-025**: An order that violates the pair's increments or minimums MUST cause the trading rules to be refreshed and the order conformed and retried once; if it still violates them, the action MUST be abandoned and recorded. Resting orders that stop conforming after a rule change MUST be cancelled and replaced, the stop first. (EC-3.8, EC-3.14)
- **FR-026**: Entries, stop and target placement, and exits MUST apply the same limits, halts, approvals, and records as live mode will; the Executor MUST refuse an entry while any halt is active even when the approval was granted earlier in the same cycle. Halts MUST NOT cancel or release a position's stop or target. While the Instance is Halted with an open position, scheduled and event cycles MUST still run limited to Position Actions, and any entry MUST be discarded and recorded "entries not permitted while halted"; with no open position a Halted Instance runs no cycles. (FR-12.4, RP-5.5, RP-1.3)
- **FR-027**: Positions, trade results, equity, entries-today, consecutive losses, last exit time, and open pending entries MUST be written to the Instance Risk State as they change, so every position-dependent Policy Engine rule operates on real results instead of injected test values. (005 Assumptions)
- **FR-028**: `actrader status` MUST additionally show the simulated cash, held quantity, average entry, current stop and target, unrealized result, open orders, residual dust, and the last event-cycle time; `actrader trades <instance> [--json]` MUST list positions with their orders and fills, human-readable without colour or as one JSON document. Errors MUST go to stderr with a non-zero exit code. (NFR-8.4, Constitution V)
- **FR-029**: Tests MUST drive all of the above with an in-process fake exchange feed, injected clock, and scripted agent outputs, with no real exchange or AI-provider call. Rules and arithmetic in the fill simulator, stop sizing, and one-position/sell-never-exceeds-held invariants MUST be covered, the latter two by property-based tests. (Constitution III, VI)

### Key Entities

- **Simulated Account**: The Instance's paper wallet: free cash and reserved cash in the quote asset, held and committed base quantity, residual dust. Starts with the allocation. Exact decimals throughout.
- **Order**: One simulated order (DM-11): identifiers (internal, client-generated), purpose, side, type, prices, quantity, status history, originating decision or system rule, simulated flag.
- **Fill**: One execution of part or all of an Order (DM-12): price, quantity, fee, fee asset, fee in quote, time, reference price, slippage, gap-risk portion.
- **Position**: The holding from first entry fill to final exit (DM-13): status (open, closed, residual dust), quantity, average entry, current stop and target, opened and closed times, results gross and net, exit type.
- **Position Action**: Hold, tighten stop, partial exit, or full exit (DM-8), with initiator (agent team or system rule); includes discarded actions with the reason.
- **Entry Window**: The span from entry order creation to the next candle close in which the entry may fill.
- **Event Cycle**: An out-of-schedule cycle triggered by a price move while a position is open, limited to position actions.
- **Position Monitor**: The agent-free component that applies fills, verifies and restores the stop, supervises targets and time exits, and triggers event cycles.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: Across all test runs, 0 orders, amendments, or cancellations reach the exchange's trading interface, and 0 orders are created without a bound approval or an approved entry plan.
- **SC-002**: In 100% of tests, after every fill, partial exit, and adjustment, the stop quantity equals the position quantity, and cumulative quantity sold never exceeds cumulative quantity bought.
- **SC-003**: The four acceptance scenarios (40 % entry fill with the rest cancelled and the stop covering exactly 40 %; a candle opening below the stop fills at the open with the excess loss attributed to gap risk; a 3.5 % rise triggers an event cycle that cannot open a position; a sell larger than held is discarded and recorded) pass as automated tests.
- **SC-004**: For a scripted trade with known prices and fees, simulated cash, holdings, fees, and gross and net result match hand-computed values exactly, to the last decimal.
- **SC-005**: With a position open and an agent team that is unavailable for a full day, 100% of stop, target, and time exits still execute at the expected prices.
- **SC-006**: An Operator can read, from one command, every order, cancellation, and fill of a trade with price, quantity, fee, fee asset, and slippage, and the audit trail verifies with the chain intact after the run.
- **SC-007**: After three scripted consecutive losing trades the Policy Engine rejects the next entry for the cooldown, using only results recorded by this feature.
- **SC-008**: A repeated order request with the same action and cycle never produces a second order in 100% of tests.

## Assumptions

- **Simulator only.** FR-12.3 (routing paper orders to the exchange's test environment) is not provided; the internal simulator is the only paper route and status states it.
- **Backtesting is not delivered here.** The fill model above is written so a later backtest wave can reuse it with replayed candles; nothing in this feature replays history.
- **Open-position handling on stop** follows the Clarifications: position left as recorded, not monitored. A flatten option arrives with kill switches.
- **No reconciliation, no Operator position controls.** Reconciliation against a real account (FR-6.14, FR-6.18), manual close, pending-entry cancel, and stop tightening by the Operator (FR-6.15), and repeated-excess-slippage entry halts (RP-10.2) are later waves. Per-Instance simulated accounts make cross-Instance balance checks unnecessary in paper mode.
- **Market data is live and public.** Quotes, closed candles, trading rules, and the fee schedule come from 002; the fee schedule is the exchange's published standard-tier maker and taker rates.
- **Risk state wiring.** The Instance Risk State store defined in 005 is the single place position-dependent rules read; this feature becomes its only writer for positions and results.
- **Event-cycle trigger** is price-only in this version (no news source exists yet), and shares the cycle deadline, cost accounting, and record format of scheduled cycles.
- **Agent contract is unchanged.** The agents' structured outputs already allow position actions (004); the Risk Manager's optional exit recommendation is handled only if the cycle already produces it, and is then treated as a position action in its own right.
- **Out of scope**: live and backtest modes, real exchange orders, real-account reconciliation, Operator manual position controls, approval requests, account-level budgets and kill switches, fee assets other than the quote asset, and the dashboard (007).
