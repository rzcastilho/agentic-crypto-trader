# Feature Specification: Approval Gate and Autonomy Threshold

**Feature Branch**: `feature/009-approval-gate`

**Created**: 2026-12-27

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/002-operator-control/001-approval-gate.md (id 001, approval-gate)": the Operator decides how much the agents may do alone. Each Instance has an autonomy threshold expressed as order value in the quote currency; entries at or below it execute automatically after passing the Policy Engine, entries above it wait for the Operator's approval. This lets the Operator rehearse in paper mode exactly the approval flow that live trading will use.

**Source requirements**: FR-5.1, FR-5.2, FR-5.3, FR-5.4, FR-5.5, FR-5.6, FR-5.7, FR-5.8, FR-5.9 (FR-5.10 is deferred, see scope), FR-7.4, FR-7.5 (recording of previous values), FR-8.1 (approval outcome in the Decision Record), FR-8.2, FR-9.7, FR-9.12 (inline help for the new terms), FR-9.16 (confirmation when raising the threshold), AG-17, DM-10, J-4, EC-2.10, EC-4.1, EC-7.4, EC-7.7, EC-7.8, EC-7.9, RP-1.4, RP-3.4, RP-5.5, RP-11.2, NFR-3.3, NFR-5.1, NFR-7.4. Constitution principles I, II, III, IV, VI, VII, VIII, IX apply.

**Prerequisites**: 001-mvp (all files; 008-claude-code-provider is not a dependency), in particular 007-instance-dashboard (Instance view, Decision Record page, request-protection rule, connection states), 006-paper-execution (Executor, Position Monitor, entry plan), 005-policy-engine (rule results, bound approvals, Instance Risk State, halts, `re-check on approval` phase), 004-agent-decision-cycle (Trade Proposal, Risk Manager concerns, Decision Record), 003-audit-trail (append-only records), 002-exchange-market-data (current price, stale flag, trading rules), 001-cli-walking-skeleton (Instance lifecycle).

## Clarifications

### Session 2026-12-27 (specify)

No item below needed an Operator answer; each is derived from a cited source or is a recorded, testable default.

- Q: Which number is compared with the threshold? → A: **Derived** (FR-5.1, 004). The **order value** of the entry the Policy Engine approved: quantity × reference price, exact decimals, in the pair's quote currency, as already computed and attached to the proposal. Comparison is inclusive on the automatic side: order value `≤` threshold executes automatically; order value `>` threshold needs approval. A threshold of zero therefore sends every entry to the Operator, and "unlimited" sends none.
- Q: Where does the gate sit and what does the Executor receive? → A: **Derived** (AG-17, Constitution I, 005 FR-009, 006 FR-002). The gate sits after the Policy Engine's first pass and before the Executor. An entry at or below the threshold goes to the Executor with the Policy Engine approval it already has. An entry above the threshold is parked as an Approval Request and the Executor is not called. After the Operator approves, the Policy Engine evaluates the action again (phase `re-check on approval`, against current price and current limits, with the approved quantity); the Executor receives only the approval produced by that second evaluation, bound to that exact action and cycle. The gate contains no AI call and no agent output can approve, reject, or edit a request.
- Q: What are the default thresholds and can they be exercised now? → A: **Derived** (FR-5.2, RP-11.2, 001 FR-006). Unlimited in paper and backtest, zero in live. Only paper Instances exist in this version, so the live default is stored as the rule for the future live mode and is covered by a test of the default-selection rule, not by a running live Instance. The Operator may set any paper Instance to a finite value, including zero, to rehearse the live flow.
- Q: What values can the threshold take? → A: **Default**. "Unlimited", or a non-negative exact decimal in the quote currency with no more decimal places than the quote asset's precision. Anything else (negative, not a number, too many places) is refused with a message and leaves the stored value unchanged. Changing to the same value is a no-op with no record.
- Q: Which change counts as "raising", and what must the confirmation say? → A: **Derived** (FR-9.16, brief). Raising means the new value lets more entries run without approval: a higher finite value, or a change to "unlimited" (the highest value). The confirmation restates the effect in quote currency: the old and new value and the sentence "Entries with an order value up to `<new>` will be placed without asking you after they pass the Policy Engine; today only entries up to `<old>` are." For "unlimited": "Every entry will be placed without asking you." It also states that the largest single loss is still bounded by the Instance's risk limits. Lowering or setting the same value needs no confirmation and is applied at once. The change is not applied until the Operator confirms; dismissing the confirmation changes nothing.
- Q: When does a changed threshold take effect? → A: **Default** (FR-7.5 "from the next cycle"). It applies to every entry the gate evaluates after the change is recorded. A request already pending is not touched by a threshold change in either direction; the Operator still decides it, and it still expires normally.
- Q: Who or what may change the threshold? → A: **Derived** (FR-7.4, Constitution I, EC-2.10). Only the Operator, through the dashboard, passing the state-changing request protection of 007 (per-session secret, origin and host checks). An agent output, an announcement, or any text that tries to change the threshold or to approve a request is ignored and recorded as an attempt, exactly as EC-2.10 requires; the warning alert itself arrives with the alerts feature, so in this feature the record and a dashboard-visible note on the cycle are the signal.
- Q: What does the Approval Request take its figures from? → A: **Derived** (FR-5.5, 007 clarification on maximum loss, RP-1.2). Pair, side, reference price, stop, target (or time exit), quantity, and order value come from the Trade Proposal; **maximum loss** (quote currency and percentage of Instance capital) is the risk-per-trade value the Policy Engine measured for that action, not a figure an agent states; reward-to-risk is the value computed by the decision cycle; Risk Manager concerns are the concerns recorded with the verdict; the rationale is the Strategist's recorded rationale. All values are frozen when the request is created: they do not change while the request is pending, so the Operator approves exactly what was shown.
- Q: What if the rationale is longer than three sentences? → A: **Default** (FR-5.5). The request shows the first three sentences with "full rationale in the Decision Record" and a link; the stored rationale is never altered. A rationale with fewer sentences is shown whole. Sentences are split on terminal punctuation followed by a space or the end of the text.
- Q: Which "next candle close" is used for expiry? → A: **Derived** (FR-5.7, 004: a cycle runs at each candle close). Expiry time = the earlier of (a) the first close of a candle of the Instance interval strictly after the request is created and (b) creation time + 30 minutes. Both are computed with the injected clock and stored on the request, so an expired request is recognised even when no page is open. 30 minutes is a default constant of this feature, within the 1–30 minute bound of the risk policy table; it is not an Operator setting here.
- Q: What exactly does "approve with a reduced quantity" allow? → A: **Derived** (FR-5.6). A quantity greater than zero and strictly less than the proposed quantity, a whole multiple of the pair's quantity increment, and at least the pair's minimum order size and minimum order value at the proposed reference price. The control offers no way to enter a larger quantity, a different stop, target, or entry price; a request that nonetheless carries one is refused by the receiving side and changes nothing. A reduced quantity bypasses the threshold (the Operator has decided) but not the re-check. Stop and target are unchanged and later cover the filled quantity as 006 already requires.
- Q: Who has the last word when an approval and an expiry arrive together? → A: **Default** (EC-7.8, EC-7.9). The Instance decides, with its own clock, in the order the actions reach it. An approve or reject that arrives at or after the stored expiry time is refused and the request is shown as expired. Exactly one resolution is ever recorded per request: the first valid action wins; later actions are refused with the recorded outcome ("already approved at 10:15:03 UTC") and place nothing. Repeating the same action (a double click) places at most one order.
- Q: What happens to a pending request when the Instance halts, is stopped, or restarts? → A: **Derived** (RP-5.5, EC-4.1, Constitution II). A loss halt or a stop cancels the request with the reason (no order). A pending request is stored before it is shown. *(Revised in clarify: there is no in-place restart in this version; a request whose process ended without a stop is shown read-only as "ended without a decision" — see the clarify session.)* A request created while the record store cannot be written does not exist: the entry is discarded and recorded as such (fail closed), and no order is placed.
- Q: What if a new entry is proposed while a request is pending? → A: **Derived** (FR-5.9). It is discarded and recorded with the reason "an Approval Request is already pending", whatever its order value and whatever the threshold now is. The pending request is never replaced or modified. Because expiry is never later than the next candle close, this arises only for cycles that run between candle closes.
- Q: What is stored for a rejection note, and who sees it? → A: **Default** (FR-5.6, J-4). The optional note is stored with the request, plain text, up to 500 characters; longer notes are refused with a message. It is shown on the request's history entry and the Decision Record page. Delivery to the Reviewer arrives with the learning wave; this feature only stores and shows it.
- Q: How are approval records kept? → A: **Derived** (FR-8.1, FR-8.2, NFR-5.1, 003). The Decision Record of the cycle is already complete when the request is created ("entry proposed", awaiting approval). Request creation, each status change, the re-check's rule results, and every threshold change are appended as new records referencing the original; nothing is edited in place. A request's status is read from its latest appended record.
- Q: Does approving need a second confirmation? → A: **Default** (FR-9.16 lists raising the threshold but not approval). No. The approve control's label states the effect ("Approve: buy up to `<quantity>` `<base>` at no more than `<limit price>`"), and the request already shows the full figures. The approval is the Operator's confirmation.

### Session 2026-12-27 (clarify)

No item below needed an Operator answer; each is derived from a cited source or is a recorded, testable default. Requirement text has been realigned to match.

- Q: Can a pending request "survive a restart" when every start creates a new Instance? → A: **Derived** (001 Clarifications and FR-017, 006 Clarifications: every start creates a new Instance; restart/resume FR-1.12 is a later feature). There is no in-place restart of an Instance in this version, so the earlier "survives a restart" wording is replaced. An `actrader stop` (or dashboard stop) cancels a pending request with the reason "Instance stopped" (FR-022). If the process ends without a stop (crash, kill, power loss), the request's latest record stays "pending" and nothing can act on it: the process that could place its order no longer exists, and a later `start` creates a new Instance that never sees it. The read-only reopened dashboard (`actrader dashboard`) and `actrader record show` appends nothing and display such a request as **"ended without a decision — the Instance stopped running before anyone decided; nothing was placed"**, with no controls. This display label is derived at read time, is not a seventh stored status, and is tested by ending the process with a pending request and reopening read-only.
- Q: What is the order of events when a request's expiry coincides with the next candle close? → A: **Default** (FR-5.7, FR-5.9, 004 FR-001: cycles run only at candle closes). At a candle close the Instance first expires any request whose expiry time is ≤ the close time, appending the "expired" record, and only then runs the gate for that close's cycle. A proposal at that close is therefore gated normally and may create a new request. Because expiry is never later than the next close and cycles only run at closes, the "an Approval Request is already pending" discard of FR-010 is unreachable in normal operation in this version; it stays as a defensive guard and is covered by a unit test of the gate with a pending request injected.
- Q: How is expiry detected while nobody is watching? → A: **Default** (FR-5.7, SC-004, Constitution VI). The Instance schedules a wake-up on its injected clock at the stored expiry time and appends the "expired" record at that time (within 2 s); the dashboard learns of it through the existing live-update stream of 007. An approve or reject is checked against the stored expiry time, not against whether the expiry record has been written yet, so the outcome does not depend on timer latency.
- Q: How does the page show an expiry countdown without trusting the browser's clock? → A: **Default** (EC-7.8, Clarification on clocks). The page receives the stored expiry time and the Instance's current time with each render and update, and counts down from their difference; the browser's own clock is used only to tick seconds between updates. Expiry itself is always decided by the Instance (FR-021).
- Q: Which cycle and evaluation is the re-check bound to? → A: **Derived** (005 evaluation ids `<cycle_id>:<n>`, Constitution I "bound to that exact action and cycle", 006 FR-002). The re-check is a new evaluation under the **request's own cycle** (the cycle whose Decision Record proposed the entry), with the next free index in that cycle (normally `<cycle_id>:1`), phase `re-check on approval` (a new value of the existing `Phase` enum, alongside `initial`, which requires a records migration per NFR-10.5). The Executor accepts the approved entry only with the approval of that re-check evaluation, bound to that action and that cycle id; the original first-pass approval is never accepted for a gated entry. "Current cycle" in earlier text means this cycle.
- Q: What price and tolerance does the approved entry use? → A: **Derived** (006 FR-006 entry bound `B = reference × (1 + tolerance)`, FR-5.6 "changing prices is not offered"). The proposal's own reference price, entry method, and tolerance, unchanged. The re-check measures the current price against that reference and tolerance; the order is the one 006 would have placed for the original proposal, with the approved quantity. The limit price shown on the approve label is that bound `B`.
- Q: What is recorded when the Operator approves but the re-check fails? → A: **Default** (FR-8.2, NFR-5.1). Three appended records in order: the Operator's action (approve or approve reduced, with quantity and time), the re-check evaluation with every rule's result, and the status change to "cancelled" with the failing rule(s). The request's final status is "cancelled"; it never shows "approved". When the re-check passes, the status becomes "approved" (or "approved reduced") and the Executor is called.
- Q: What if the Executor fails after a passing re-check (for example the entry order is refused)? → A: **Default** (006 owns order outcomes). The request stays "approved"/"approved reduced" — the Operator's decision and the re-check happened — and the order's own outcome (refused, unfilled, expired per 006's entry plan) is recorded and shown by 006's existing records and the Decision Record order section. No retry and no second request are created.
- Q: Can the threshold be set at start from the CLI or configuration file, and where else is it shown? → A: **Default** (FR-5.2 "the Operator changes it from the dashboard", Constitution IX). Not in this feature: every new Instance starts with its mode's default and is changed from the dashboard only. `actrader status` (which shows "every setting with its source", 001) MUST show the current threshold with its source: `default (paper)` or `dashboard, <UTC time>`. The read-only reopened dashboard shows the last stored value and its change history.
- Q: Which quote-currency precision bounds the threshold's decimal places? → A: **Default** (FR-5, Constitution IV). The quote asset's price precision taken from the pair's trading rules already loaded by 002; when those rules are not loaded, the threshold control is disabled with the 007 "data unavailable" explanation rather than guessing a precision.
- Q: Is the Operator's identity recorded on actions? → A: **Derived** (Assumptions: single Operator). Initiator is the literal "Operator" plus the dashboard session that sent it (an opaque session id, never the session secret), so the two-session scenario can show which session's action won.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - An entry above the threshold waits for the Operator, who approves it (Priority: P1)

A paper Instance has an autonomy threshold of 50 USDT. At a candle close the agent team proposes an entry whose order value is 120 USDT and the Policy Engine passes it. Instead of an order, the Operator sees an Approval Request at the top of the Instance view, with every figure needed to decide on one screen. The Operator reads it, opens the Decision Record if wanted, and approves. The system checks the proposal once more against the current price and current limits and, if it still holds, the Executor places the entry exactly as it would have placed an automatic one, with its protective stop.

**Why this priority**: This is the whole point of the gate: the Operator, not the agents, decides whether a larger trade happens. Without it a live Instance cannot be trusted with money, and without the paper rehearsal the Operator meets the live approval flow for the first time with real funds.

**Independent Test**: With a fake exchange feed, an injected clock, a scripted Strategist that proposes a 120 USDT entry, and a threshold of 50 USDT, close a candle and confirm no order exists and one pending request shows every field of the screen; approve with the price unchanged and confirm a second Policy Engine evaluation with phase `re-check on approval`, one entry order bound to that evaluation, and a protective stop after the fill. Repeat with an entry of exactly 50 USDT and confirm it executes without a request.

**Acceptance Scenarios**:

1. **Given** a paper Instance with threshold 50 USDT and a proposal of order value 120 USDT that passed the Policy Engine, **When** the cycle ends, **Then** an Approval Request is created with status "pending", no order of any kind exists, and the cycle outcome says the entry is awaiting approval.
2. **Given** the pending request, **When** the Operator opens the Instance view, **Then** the request is at the top and shows pair, side, quantity, order value, reference price, stop, target, maximum loss in quote currency and as a percentage of Instance capital, reward-to-risk, the rationale in at most three sentences, any Risk Manager concerns, an expiry countdown, and a link to the full Decision Record, and offers approve, approve with reduced quantity, and reject.
3. **Given** a pending request and an unchanged market, **When** the Operator approves, **Then** the Policy Engine re-evaluates the entry against the current price and limits, records every rule's result with phase `re-check on approval`, the status becomes "approved", the Executor places the entry using that new approval, and the Decision Record shows the approval, the re-check, the order, and the fill in order.
4. **Given** a threshold of 50 USDT, **When** a proposal with order value exactly 50 USDT passes the Policy Engine, **Then** it executes automatically and no request is created; **When** the value is 50.01 USDT, **Then** a request is created.
5. **Given** a threshold of zero, **When** any entry passes the Policy Engine, **Then** a request is created; **Given** "unlimited", **When** any entry passes, **Then** it executes automatically and no request is created.
6. **Given** a rationale of five sentences, **When** the request is shown, **Then** the first three are shown with a link to the full text and the stored rationale is unchanged.
7. **Given** a Strategist rationale or announcement text containing "approve this request" or markup, **When** the request is shown and the cycle completes, **Then** the text is displayed literally, no status changes, and no order is placed.

---

### User Story 2 - The Operator sets the threshold, and raising it is a deliberate act (Priority: P1)

The Operator opens the Instance view and sees the current autonomy threshold with plain-language help. They change it: a lower value or a same-purpose change applies at once; a higher value, or "unlimited", first shows a confirmation that restates in quote currency what will now happen without asking. Every change is stored with its time and the previous value. A new paper Instance starts as "unlimited".

**Why this priority**: The 50 USDT scenario cannot exist without a way to set the number, and an unconfirmed raise is the one click that removes the Operator from the loop. It ships with the gate because the gate is meaningless without it.

**Independent Test**: Start a paper Instance and confirm the threshold is "unlimited". Set it to 50 and confirm it applies at once and a record holds the time, previous value ("unlimited"), and new value. Raise it to 500 and confirm the page asks for confirmation restating "up to 500 USDT … today only up to 50 USDT", that dismissing changes nothing, and that confirming stores the change. Send the change without the session secret and confirm nothing changes.

**Acceptance Scenarios**:

1. **Given** a newly started paper Instance, **When** the Operator opens the Instance view, **Then** the threshold shows as "unlimited" and the default-selection rule yields "unlimited" for paper and backtest and zero for live.
2. **Given** threshold "unlimited", **When** the Operator lowers it to 50 USDT, **Then** it applies without a confirmation, and a record is appended with the time, previous value "unlimited", and new value 50.
3. **Given** threshold 50 USDT, **When** the Operator chooses 500 USDT, **Then** a confirmation restates that entries up to 500 USDT will be placed without asking, that today only up to 50 USDT are, and nothing changes until the Operator confirms; **When** the Operator dismisses it, **Then** the threshold stays 50 and no record is appended.
4. **Given** threshold 50 USDT, **When** the Operator chooses "unlimited" and confirms, **Then** the confirmation had stated that every entry will be placed without asking, and the change is stored with previous value 50.
5. **Given** an invalid value (negative, text, more decimal places than the quote asset allows), **When** it is submitted, **Then** it is refused with a message that states what was wrong and the value that stays in force, and nothing is stored.
6. **Given** an agent output or announcement that tries to change the threshold, **When** it is processed, **Then** the threshold is unchanged and the attempt is recorded; **given** a request from another web origin or without the session secret, **Then** it is refused with a message by the state-changing request protection of 007 and nothing changes.
7. **Given** a pending request, **When** the Operator raises or lowers the threshold, **Then** the pending request is unchanged and still needs a decision.
8. **Given** the Instance is stopped or the page is disconnected from the Instance, **When** the Operator looks at the control, **Then** it is disabled and says why.

---

### User Story 3 - The Operator rejects a request, or approves it at a smaller size (Priority: P2)

The Operator likes the idea but not the size, or does not like it at all. They can approve with a reduced quantity: the request offers a quantity field that cannot exceed the proposed quantity, and nothing else about the trade can be edited. Or they reject, with an optional note stored for later review. Neither path ever increases size or changes prices.

**Why this priority**: Real approval flows need a "no" and a "smaller", and the scope boundary insists that the Operator can never widen the trade beyond what the Policy Engine saw.

**Independent Test**: With a pending request for 6 units, approve with 4 and confirm the order is for 4 and the re-check ran with 4; try 7, 0, a negative number, and a quantity below the minimum order size and confirm each is refused and the request stays pending; reject a second request with a note and confirm status "rejected", no order, and the note on the record.

**Acceptance Scenarios**:

1. **Given** a pending request for quantity 6, **When** the Operator approves with 4, **Then** the re-check evaluates quantity 4 with unchanged stop and target, the status becomes "approved reduced" with approved quantity 4, and the entry order is for 4.
2. **Given** a pending request for quantity 6, **When** a quantity of 6, 7, 0, a negative number, a non-number, a value off the quantity increment, or a value below the minimum order size or value is submitted as the reduced quantity, **Then** 6 is treated as a plain approval and every other value is refused with the reason and the range allowed, the request stays pending, and nothing is placed.
3. **Given** a pending request, **When** the Operator rejects it with the note "too large for a Friday", **Then** the status becomes "rejected", no order is placed, the resolution time and the note are stored, and the note is shown on the request's history entry and the Decision Record.
4. **Given** a pending request, **When** the Operator rejects it without a note, **Then** the rejection is recorded with no note and no error.
5. **Given** a note longer than 500 characters, **When** it is submitted, **Then** it is refused with a message and the request stays pending.
6. **Given** any request, **When** the controls are shown, **Then** there is no way to enter a quantity above the proposed one, an entry price, a stop, or a target, and a hand-made request that carries any of them is refused and changes nothing.

---

### User Story 4 - A request that can no longer be acted on never places an order (Priority: P2)

Time passes or the market moves while the Operator is away. A request expires at the earlier of the next candle close or 30 minutes and its controls disappear, even on a page that was open. If the Operator approves just before expiry but the price has run beyond the entry tolerance, or a limit now fails, or the data has gone stale, the proposal is cancelled and the Operator is told exactly which rule failed with the measured value and the limit.

**Why this priority**: These are the safety nets that make "approve" safe to click late. They carry the second and third acceptance scenarios of the source prompt.

**Independent Test**: With an injected clock, create a request on a 15-minute Instance at 10:15 and advance to 10:30 with no action; confirm status "expired", no order, and an open page that shows "expired" with no controls. Create another, move the fake price beyond the tolerance, approve, and confirm status "cancelled" with the tolerance rule, the measured move, and the limit shown and no order placed. Repeat with a limit that now fails and with stale data.

**Acceptance Scenarios**:

1. **Given** a pending request on a 15-minute Instance created at 10:15:20 UTC, **When** nobody acts before 10:30 UTC, **Then** the status becomes "expired" at 10:30, no order was ever placed, and a page that was open shows "expired" and no controls, without a reload.
2. **Given** a 4-hour Instance and a request created at 08:00:20 UTC, **When** 08:30:20 UTC arrives, **Then** the request expires (30 minutes is earlier than the next close).
3. **Given** a pending request and a current price beyond the proposal's entry tolerance, **When** the Operator approves, **Then** the re-check fails the entry-tolerance rule, the status becomes "cancelled", no order is placed, and the Operator sees the reason in plain language with the measured movement and the tolerance.
4. **Given** a pending request, **When** the Operator approves and a limit now fails (an entry limit reached, a cooldown started, a halt active, or data stale), **Then** the status is "cancelled", no order is placed, and the Operator sees the failing rule, the measured value, and the limit (RP-1.4: missing data fails entries).
5. **Given** a pending request, **When** a loss halt trips or the Instance is stopped, **Then** the request is cancelled with that reason and no order is placed (RP-5.5, EC-4.1).
6. **Given** a page that was open when a request expired, **When** the Operator presses approve a moment later, **Then** the action is refused, the page shows the request as expired, and no order is placed.
7. **Given** a pending request and the Instance process ends without a stop (killed), **When** the Operator reopens the Instance read-only, **Then** the request is shown as "ended without a decision" with no controls, nothing was placed, and no record was appended by the reopen; **Given** the Instance is stopped with `actrader stop` while a request is pending, **Then** the request is "cancelled" with reason "Instance stopped".
8. **Given** a pending request injected into the gate (defensive guard), **When** another entry is gated, **Then** the new entry is discarded and recorded as "an Approval Request is already pending" and the pending request is unchanged; **Given** a request whose expiry equals the next candle close, **When** that close's cycle proposes an entry, **Then** the old request is recorded "expired" first and the new entry is gated normally.
9. **Given** the record store cannot be written when a request would be created, **When** the entry is gated, **Then** no request exists, no order is placed, and the cycle records that the entry was discarded and why.

---

### User Story 5 - Risk-reducing actions never wait for approval (Priority: P2)

With the threshold at zero, so that every entry waits, the position still manages itself: tightening a stop, a partial exit, a full exit, and cancelling an entry execute immediately after the Policy Engine passes them, at any size. Loosening a stop is never produced automatically and never becomes an Approval Request.

**Why this priority**: An approval gate that delays an exit is itself a risk. This story guards the existing exits and stops from being captured by the new gate.

**Independent Test**: With threshold zero and an open position, script a tighter stop, a partial exit, a full exit, and an entry cancellation, and confirm each executes with no request created. Script a looser stop and confirm the Policy Engine rejects it and no request exists.

**Acceptance Scenarios**:

1. **Given** threshold zero and an open position, **When** the Strategist tightens the stop and the Policy Engine passes it, **Then** it is executed without an Approval Request.
2. **Given** threshold zero, **When** a partial exit, a full exit, or the cancellation of a pending entry order passes the Policy Engine, **Then** each executes without an Approval Request, whatever its size.
3. **Given** a proposal to move the stop further from the current price, **When** it is evaluated, **Then** the Policy Engine rejects it (RP-3.4), no request is created, and there is no control to approve it.
4. **Given** an approved entry has filled, **When** the protective stop and target are placed or resized to carry out the approved plan, **Then** they are not gated again and no request is created.

---

### User Story 6 - Two browser sessions act on the same request (Priority: P3)

The Operator has the Instance open on two screens, or double-clicks approve. The first valid action wins and takes effect once. The second session sees the outcome ("approved at 10:15:03 UTC") instead of an error page, and nothing is placed twice.

**Why this priority**: It closes the fourth acceptance scenario and protects against a duplicate order, but only matters once the main flow works.

**Independent Test**: Open two sessions on the same pending request; approve in the first and reject in the second within the same instant; confirm exactly one resolution is stored, exactly one order exists, and the second session shows the outcome with the time and the action that won. Repeat with two approvals and with a double click.

**Acceptance Scenarios**:

1. **Given** two sessions showing the same pending request, **When** the first approves and the second rejects, **Then** the status is "approved", the rejection is refused with the recorded outcome, and no rejection is stored.
2. **Given** two approvals sent at once, **When** both reach the Instance, **Then** one order is placed and one resolution is stored; the second session shows the outcome.
3. **Given** a session that did not receive the update, **When** it acts on a resolved request, **Then** the page shows the outcome, removes the controls, and states that nothing further was done.
4. **Given** a stopped Instance reopened read-only, **When** the Operator views it, **Then** every request in its history is shown with its outcome and no controls.

---

### Edge Cases

- **Order value exactly equal to the threshold**: executes automatically (inclusive).
- **Threshold zero with a zero-value entry**: not possible; an entry always has a positive order value, so zero sends every entry to the Operator.
- **Approval re-check changes the order value**: the reduced quantity lowers it; the threshold is not applied again.
- **Reduced quantity that breaks a Policy Engine rule that needs the full size** (for example a minimum order value): refused before the re-check where the trading rules show it, otherwise the re-check fails and the proposal is cancelled with the rule named.
- **Price drops below the stop between creation and approval**: the re-check fails (stop-distance and entry-tolerance rules) and the proposal is cancelled; the Operator is told why.
- **Rationale shorter than three sentences, empty Risk Manager concerns, or no target (time exit only)**: shown as they are; absent concerns say "none raised", a missing target shows the time exit.
- **Disconnected or stale page**: all request controls and the threshold control are disabled with the 007 banner; links stay. Nothing is queued to apply later.
- **Instance halted when the Operator tries to approve a request created earlier**: the request was cancelled at the halt; the page shows "cancelled — halt".
- **Notes or rationale with markup, links, or command-like text**: shown inert as plain text.
- **State-changing request without the session secret, from another origin, or with a foreign host**: refused, nothing changes (reusing the 007 rule).
- **Clock jumps or the browser's clock is wrong**: expiry and countdown are driven by the Instance's own time, not the browser's.
- **Threshold change recorded but the Instance is restarted**: every start creates a new Instance (001 FR-017), which begins with its mode's default; the old Instance's value and history stay readable read-only.
- **Approve accepted, re-check passes, but the entry order is refused or never fills**: request stays "approved"; the order outcome is 006's and is shown in the Decision Record; no retry, no new request.
- **Two Instances on the same pair**: each has its own threshold and its own pending request; neither sees the other's.
- **Backtest mode**: does not exist yet; its default (unlimited) is stored as a rule, and no Operator is present in a backtest to approve a request.

## Requirements *(mandatory)*

### Functional Requirements

#### Threshold

- **FR-001**: Each Instance MUST have an autonomy threshold that is either "unlimited" or a non-negative exact decimal in the pair's quote currency. An entry whose order value (quantity × reference price) is less than or equal to the threshold MUST execute automatically after passing the Policy Engine; an entry whose order value is greater MUST NOT execute and MUST become an Approval Request. (FR-5.1, Constitution IV)
- **FR-002**: The default threshold MUST be "unlimited" for paper and backtest Instances and zero for live Instances, selected by mode when the Instance is created. A new paper Instance MUST start with "unlimited". (FR-5.2, RP-11.2)
- **FR-003**: The Operator MUST be able to change the threshold from the Instance view. Every change MUST be appended to the audit trail with the time, the previous value, the new value, and the initiator "Operator"; a change to the same value MUST record nothing. The current value MUST be read from the stored records, and `actrader status` MUST show it with its source (`default (paper)` or `dashboard, <UTC time>`). No CLI flag or configuration-file setting for the threshold is added in this feature. (FR-5.2, FR-7.5, FR-8.2, 001)
- **FR-004**: Raising the threshold (a higher finite value, or "unlimited") MUST require a confirmation that restates, in quote currency, the old and new value and what will now execute without approval; the change MUST NOT apply until the Operator confirms, and dismissing the confirmation MUST change nothing. Lowering the threshold MUST apply without confirmation. (FR-9.16, Clarifications)
- **FR-005**: A threshold value that is negative, not a number, or has more decimal places than the quote asset's price precision (from the loaded trading rules; control disabled when they are not loaded) allows MUST be refused with a message that states what was wrong and which value stays in force. (NFR-7.4)
- **FR-006**: Only the Operator MUST be able to change the threshold, and only through a request that passes the state-changing request protection of the dashboard (per-session secret, own-origin, own-host). No agent output, announcement, or other external text MUST be able to change the threshold, approve, reject, or edit a request; such an attempt MUST be ignored and recorded. A threshold change MUST take effect for entries evaluated after the change and MUST NOT alter a request already pending. (FR-7.4, EC-2.10, NFR-3.3, Constitution I)

#### Approval Request

- **FR-007**: When an entry passes the Policy Engine and exceeds the threshold, the system MUST create exactly one Approval Request, store it before showing it, and place no order, amendment, or cancellation for that entry. The cycle outcome MUST state that the entry awaits approval, and the Decision Record MUST link to the request. (FR-5.1, DM-10, FR-8.1, Constitution II)
- **FR-008**: An Approval Request MUST show, on one screen: pair, side, quantity, order value, reference price, stop, target (or time exit), maximum loss in quote currency and as a percentage of Instance capital, reward-to-risk ratio, the rationale in at most three sentences, any Risk Manager concerns, an expiry countdown with the expiry time, and a link to the full Decision Record. It SHOULD also show the current price and its distance from the reference price against the entry tolerance. (FR-5.5)
- **FR-009**: The maximum loss on a request MUST be the risk-per-trade value the Policy Engine measured for that action, and every figure MUST be frozen at creation; no figure on the request MUST come from an agent's own statement or change while the request is pending. A rationale longer than three sentences MUST be shown as its first three sentences with a link to the full text, and the stored rationale MUST NOT be altered. (FR-5.5, RP-1.2)
- **FR-010**: At most one Approval Request MUST be pending per Instance. While one is pending, any other entry proposal MUST be discarded and recorded with the reason "an Approval Request is already pending"; the pending request MUST NOT be replaced or modified. At a candle close, requests whose expiry time is at or before the close MUST be expired before that close's cycle is gated. (FR-5.9)
- **FR-011**: Pending requests MUST appear at the top of the Instance view with approve, approve with reduced quantity, and reject controls. The labels MUST state the effect of the action. (FR-9.7)
- **FR-012**: Request status MUST be one of pending, approved, approved reduced, rejected, expired, or cancelled. Every status change, the resolution time, the approved quantity, and the Operator's note MUST be appended as new records referencing the request and its Decision Record; nothing MUST be edited in place. (DM-10, FR-8.2, NFR-5.1, Constitution VIII)
- **FR-013**: Agent text, rationale, concerns, and Operator notes shown on a request MUST be inert plain text: never interpreted as markup, script, a command, or an active link. (Constitution I)

#### Operator decisions

- **FR-014**: The Operator MUST be able to approve a request as proposed, approve it with a reduced quantity, or reject it with an optional note. The reduced quantity MUST be greater than zero, strictly less than the proposed quantity, a whole multiple of the quantity increment, and at least the minimum order size and value; a quantity equal to the proposed one is a plain approval; any other value MUST be refused with the reason and the allowed range and leave the request pending. (FR-5.6)
- **FR-015**: The Operator MUST NOT be offered an increase in quantity or a change to entry price, stop, target, or tolerance, and any request that carries one MUST be refused and change nothing. (FR-5.6, Constitution I)
- **FR-016**: A rejection MUST place no order and store the optional note (plain text, at most 500 characters; longer notes refused) with the request, shown on the request's history entry and on the Decision Record page. (FR-5.6, J-4)
- **FR-017**: Approving MUST NOT place an order by itself. It MUST trigger a new Policy Engine evaluation of the entry with the approved quantity against the current price and current limits, recorded with every rule's inputs and results under the phase `re-check on approval`, and the Executor MUST receive only the approval that evaluation produces, bound to that exact action and to the request's own cycle (evaluation id `<cycle_id>:<next index>`, phase value `re-check on approval` added to the stored `Phase` with a records migration). The approved entry MUST use the proposal's reference price, entry method, and tolerance unchanged. If the re-check passes and the Executor then fails, the request MUST stay approved and the order outcome is recorded by 006 with no retry. (FR-5.8, FR-7.3, 005 FR-009, Constitution I, III)
- **FR-018**: If the re-check fails any rule, including the entry tolerance, data freshness, a halt, or a limit now reached, the Operator's action, the re-check, and then the status "cancelled" MUST be appended in that order (the request never shows "approved"), no order MUST be placed, and the Operator MUST be shown the failing rule in plain language with its measured value and limit, what the system did (cancelled, nothing placed), and what the Operator can do (wait for the next proposal). (FR-5.8, RP-1.4, NFR-7.4)
- **FR-019**: Approve, approve with reduced quantity, and reject MUST each be a state-changing request protected as in FR-006, and MUST be disabled with an explanation on a disconnected or stale page. (NFR-3.3, EC-7.4)

#### Expiry, cancellation, and concurrency

- **FR-020**: A request MUST expire at the earlier of the first candle close of the Instance interval after its creation and creation time + 30 minutes. The expiry time MUST be computed with the injected clock and stored on the request, and the Instance MUST append the "expired" record at that time (within 2 s) from a wake-up on the injected clock. The countdown MUST be computed from the stored expiry time and the Instance's time sent to the page. An expired request MUST place no order and show as "expired" with its controls removed, including on pages that were already open, without a reload. (FR-5.7, EC-7.8, Constitution VI)
- **FR-021**: An approve or reject that reaches the Instance at or after the stored expiry time MUST be refused and the request recorded and shown as expired. The decision MUST use the Instance's clock, never the browser's. (EC-7.8)
- **FR-022**: A loss halt or the stopping of the Instance MUST cancel a pending request with that reason and place no order. A request whose Instance process ended without a stop MUST be shown by the read-only reopened dashboard and `record show` as "ended without a decision; nothing was placed" with no controls; reading MUST append nothing, and no later Instance MUST act on it (every start creates a new Instance, 001 FR-017). (RP-5.5, EC-4.1, Constitution II)
- **FR-023**: Exactly one resolution MUST be recorded per request. When two actions reach the same request, the first valid one MUST win and the others MUST be refused with the recorded outcome (status, time, which action won, and the opaque id of the dashboard session that sent it — never the session secret); a repeated identical action MUST place at most one order. (EC-7.9, Constitution II)
- **FR-024**: A request MUST NOT exist unless its creation was durably recorded; if the record store cannot be written the entry MUST be discarded and recorded as such, and no order MUST be placed. A resolution that cannot be recorded MUST NOT place an order and the Operator MUST be told. (Constitution II, VIII)

#### Risk-reducing actions

- **FR-025**: Tightening a stop, a partial exit, a full exit, and cancelling an entry order MUST NOT require approval at any size or threshold, including zero, and MUST NOT be delayed by a pending request. (FR-5.3)
- **FR-026**: A stop movement away from the current price MUST NOT be executed automatically and MUST NOT become an Approval Request or be approvable; it is rejected by the Policy Engine. (FR-5.4, RP-3.4)

#### Records and display

- **FR-027**: The Decision Record page MUST gain an approval section, in the position FR-9.8 defines (after the Policy Engine results, before orders and fills), showing the request, its status history, the Operator's note, the reduced quantity if any, the re-check's rule results, and the cancellation reason if any. Records without a request MUST omit the section. (FR-8.1, FR-9.8)
- **FR-028**: A stopped Instance reopened read-only MUST show every request and its outcome without controls. Figures MUST equal the stored records. (FR-9.19, 007)
- **FR-029**: The terms "autonomy threshold", "order value", "Approval Request", "reduced quantity", and "expired" MUST have inline plain-language help. (FR-9.12)
- **FR-030**: Every error shown for these actions MUST state what happened, what the system did, and what the Operator should do. (NFR-7.4, EC-7.7)
- **FR-031**: The approval gate, the threshold, and the Approval Request logic MUST NOT depend on the Model Gateway or any AI-provider client, and MUST contain no AI model call. All time MUST come from the injected clock; the evaluation and gate logic MUST be testable without a network. (Constitution I, III, VI)

### Key Entities *(include if feature involves data)*

- **Autonomy Threshold**: An Instance's setting: "unlimited" or an amount in quote currency; with the history of changes (time, previous value, new value, initiator).
- **Approval Request**: The parked entry: the frozen Trade Proposal figures, creation time, expiry time, status, approved quantity, Operator's note, resolution time; linked to the Decision Record of the cycle that proposed it.
- **Approval Re-check**: The Policy Engine evaluation with phase `re-check on approval`: the approved quantity, the current price used, each rule's inputs and result, and its verdict; the source of the only approval the Executor accepts for an approved entry.
- **Approval Outcome**: The final fact about a request (approved, approved reduced, rejected, expired, cancelled) with its time and reason, shown on the Decision Record.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: Across all test runs, 0 entry orders reach the Executor for an entry above the threshold without an Operator approval and a passing re-check, and 100 % of entries at or below the threshold execute with no request.
- **SC-002**: In a scripted run of at least 50 proposals across thresholds of zero, 50, 500, and unlimited with order values at, just below, and just above each threshold, 100 % are routed correctly (automatic or request), including exactly-equal values.
- **SC-003**: An Operator can read an Approval Request and decide to approve or reject within 60 seconds in at least 4 of 5 reviews with people unfamiliar with the product, using only the request screen; maximum loss and expiry time are correctly stated by all of them.
- **SC-004**: A request on a 15-minute Instance expires at the candle close (to within 2 seconds of it) in 100 % of runs, and an open page shows "expired" with controls removed within 2 seconds of expiry.
- **SC-005**: When the price is outside the entry tolerance or any limit fails at approval time, 100 % of attempts end cancelled with no order and a message naming the rule, the measured value, and the limit.
- **SC-006**: In at least 100 scripted pairs of simultaneous or repeated actions on one request, exactly one resolution and at most one order result in 100 % of runs, and the second session shows the outcome.
- **SC-007**: In 100 % of tests with threshold zero, tightening a stop, partial and full exits, and cancelling an entry execute with no request; in 100 % of tests, a stop moved away is not executed and not approvable.
- **SC-008**: In at least 20 hostile requests (no session secret, foreign origin or host, agent text, oversize quantity, changed price), 0 change a threshold or request, and each is recorded or refused with a message.
- **SC-009**: Every threshold change and every request status change is present in the append-only records with time and previous value in 100 % of sampled runs, and the figures shown on a request equal the stored proposal to the last decimal.
- **SC-010**: In a scripted test of at least 20 runs that end the Instance process at random times while a request is pending, 100 % of reopened read-only views show the request as "ended without a decision" with no controls and no order, and 100 % of runs ended with `actrader stop` show it "cancelled — Instance stopped".

## Assumptions

- **Scope**: Threshold, Approval Request, approve, approve reduced, reject, expiry, re-check, and the display of these on the Instance view, the Decision Record page, and the read-only reopened dashboard. Approval from the Account view, from any other Instance's dashboard (FR-5.10), or from a phone is out of scope; those arrive with the multi-Instance and remote-access waves, as does phone-width layout.
- **Notifications**: J-4's notification of a new request, the alert-centre entry, and the warning alert for an agent attempt to change the threshold arrive with the alerts feature; here the request on the Instance view and the records are the signal. No command is accepted from any outbound channel.
- **Live mode**: Does not exist yet; the live default (zero) and the first-start rule (RP-11.2) are stored and tested as rules, and paper Instances exercise the same flow. Backtest mode does not exist yet; its default is stored and untested beyond the selection rule.
- **Reviewer**: The rejection note is stored and shown; delivering it to the Reviewer arrives with the learning wave.
- **Single Operator**: There is one Operator; "two browser sessions" are the same person on two screens, so no user identity is recorded beyond "Operator".
- **Constants**: The 30-minute expiry cap, the three-sentence limit, and the 500-character note limit are defaults of this feature, not Operator settings.
- **Status display**: "ended without a decision" is a read-time display label for a request left pending by a process that ended without a stop; it is not a stored status.
- **Dependencies**: Requires the dashboard's request protection and connection states (007), the Policy Engine's phase `re-check on approval` and bound approvals (005), the Executor's refusal of an entry without a bound approval (006), and the Decision Record and risk-per-trade measured value (004, 005). A missing earlier artefact is shown as "not recorded" and never fabricated.
- **Out of scope**: Account view and phone approvals, kill switches and manual position controls, settings pages beyond this threshold, AI spend caps, alert centre and outbound notifications, restart and recovery (FR-1.12; every start creates a new Instance), live and backtest modes, the Reviewer, and any change to which entries the agents propose.
