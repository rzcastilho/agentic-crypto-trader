# Feature Specification: AI Spend Tracking and Caps

**Feature Branch**: `feature/012-ai-spend-controls`

**Created**: 2026-12-30

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/002-operator-control/004-ai-spend-controls.md (id 004, ai-spend-controls)": AI model spend is a real cost even in paper mode, and on a small account it can quietly eat the results. The Operator sees what the agents cost and can trust that spending stops at limits they set.

**Source requirements**: FR-8.8, FR-8.9 (the AI part), FR-9.10, FR-8.1 (AI cost of the cycle), FR-4.7, FR-4.12, FR-7.5, NFR-12.1, NFR-12.2, NFR-12.3, NFR-4.5, NFR-5.1, NFR-5.2, NFR-7.4, NFR-3.3, RP-8.1, RP-8.4, RP-8.5, RP-5.5 (the halt pattern), AG-20.1, AG-20.3, AG §7 (reduced cycles), AG §6 (position management cycles), DM-16, DM-21, EC-2.11, C-5. Constitution principles I, II, III, IV, V, VI, VII, VIII, IX apply.

**Prerequisites**: 002-operator-control/003-settings-and-profiles (011: settings page, change mechanism, loosening confirmation, startup source labels), and through it 010-kill-switch-and-manual-control, 009-approval-gate, 007-instance-dashboard, 005-policy-engine (halts, banners, Instance Risk State), 004-agent-decision-cycle (agents, Model Gateway, usage records, Decision Record), 008-claude-code-provider (usage records for both providers; cost "unknown" unless prices are configured), 003-audit-trail, 001-cli-walking-skeleton (configuration layers, startup summary, `status`).

## Clarifications

### Session 2026-12-30 (specify)

No item below needed an Operator answer; each is derived from a cited source or is a recorded, testable default.

- Q: In which currency are prices, cost, and caps expressed? → A: **Default** (FR-8.8, Constitution IV, brief example "1,000 USDT allocation"). In the Instance's quote asset (for example USDT), as exact decimals. The Operator enters model prices already in that asset; the system does no currency conversion. Where the provider bills in another currency the Operator converts when entering the price, and the settings page says so beside the price fields.
- Q: What is a price setting? → A: **Derived** (FR-8.8, DM-16 "unit prices in force"). Per model tier (`standard`, `advanced`, or any tier the provider defines), a price per one million input units and a price per one million output units. A price may be zero only if the Operator enters zero explicitly. Cost of a request is `input units × input price + output units × output price`, scaled, computed once when the usage record is written and stored with the prices used. Later price changes never alter stored costs; a correction is a new appended entry.
- Q: What if a tier has no price? → A: **Default** (008 FR-022 "Cost stays unknown, never zero"). The request's cost is "unknown", never zero. Unknown costs are excluded from every total and are counted and shown beside it ("3 requests of unknown cost"). A cap or threshold cannot act on a cost it does not know. Therefore, with the Anthropic API provider, start is refused when any tier in use has no price, naming the tier and where to set it. With the Claude Code subscription provider, start continues with a prominent notice "AI spend caps are not enforced: no prices configured; set prices to enable them" shown in the startup summary, on the costs page, and in `status`; the costs page then reports usage units only for those requests. Setting prices later enables enforcement from the next cycle.
- Q: What is "expected AI spend per day" and how is the cap proposed? → A: **Default** (NFR-12.3, RP-8.1 "proposes a value from the interval"). Expected cost of one full cycle = the average cost of the last 20 full cycles of this Instance's current agent and tier configuration when at least 5 exist, otherwise a worst-case estimate: the maximum invocations per cycle (6, AG-20.1) at the fixed input and output allowances, at the highest prices in use (formula in the clarify-review session). Expected spend per day = cycles per UTC day for the chosen interval × expected full-cycle cost. The summary states which basis was used ("measured" or "worst-case estimate"). The **proposed daily cap = min(1.5 × expected daily spend, 5 % × allocation ÷ 30)**, each term rounded up to two decimals, so a normal day does not reach it, a runaway does, and the proposal never exceeds what the 30-day halt allows (clarify-review session). The proposal is shown, not applied: the Operator accepts it by setting the value or by using the proposed one explicitly (see next item).
- Q: Is a daily cap mandatory? How is it set? → A: **Default** (RP-8.1 "Set at start"). Every Instance has one. If the Operator gives none through the configuration layers or the command line, the proposed cap applies and the startup summary labels its source "proposed from interval". The cap must be a positive decimal with at most two fractional digits, not above the allocation; zero, negative, malformed, above-allocation, or missing-price-with-API-provider is refused at start with the reason. (Unpriced Claude Code case: see the clarify-review session.) A cap is never "off". The cap is a setting like those of 011: shown on the settings page with its default (the proposal), source, and explanation; changed from the dashboard through the 011 mechanism (recorded Operator Action, effective from the next cycle, request protection). **Raising** the cap is a loosening and needs the 011 confirmation, which states the old and new cap, the most the Instance may then spend per day, and that amount as a percentage of the allocation; lowering needs none. A cap lowered below today's spend takes effect as "reached" at the next evaluation. Cap changes made by agent output, news, or any text are ignored and recorded as 004 FR-026 already requires.
- Q: What does "reaches the cap" mean, and what day is it? → A: **Default** (brief scenario 1). Spend today at or above the cap (`>=`). "Today" is the UTC calendar day, using the injected clock. The check runs before every agent invocation and after every usage record is written. Overshoot is therefore at most the cost of the invocations in flight when the cap is reached (at most two: the parallel analysts; see the clarify-review session). The daily cap clears by itself at 00:00 UTC; no acknowledgement is needed (RP-8.1 asks for none).
- Q: What is the "minimum agent set"? → A: **Derived** (AG §6, FR-021 of 004, RP-8.1). Position management with the **Strategist alone** (no analysts, no Risk Manager), working from the snapshot, the position, and the risk state. Position Actions go from the Strategist to the Policy Engine without the Risk Manager (AG §6), so the set is enough to hold, tighten a stop, exit partly, or exit fully. The minimum set is limited to one invocation plus at most one validation retry. Its spend is recorded and counts toward the totals but is never blocked by the daily cap or the 30-day halt: protecting an open position must not depend on spend (NFR-4.5, Constitution II). The protective stop rests on the exchange regardless of any agent.
- Q: What happens when the cap is reached mid-cycle? → A: **Derived** (EC-2.11, brief scenario 1). The remaining agent invocations of the cycle are not made. No entry is proposed, approved, or executed from that cycle even if the Strategist had already proposed one (a proposal made before the cap is reached is recorded as "dropped: daily AI spend cap reached"). If a position is open and the Strategist has not yet decided on it in this cycle, one minimum-set invocation is made so the position is managed; a Position Action already decided is carried out as usual (risk-reducing actions are never withheld). The Decision Record outcome is "ended: daily AI spend cap reached" with the spend and cap figures, the agents that did run, and the agents that did not.
- Q: What do later cycles do while the daily cap is reached? → A: **Derived** (RP-8.1, FR-4.12 pattern). With a position open: minimum-set position management cycles only. With no position: no agents are invoked; the cycle is recorded as skipped with the reason and zero cost. Out-of-schedule cycles (FR-4.11) are position-only already and follow the first rule. An Operator-requested cycle (FR-4.13) follows the same rules; it is not a way around the cap. Entries are halted for the rest of the UTC day; the dashboard and `status` show "Entries paused: daily AI spend cap reached, resumes at 00:00 UTC".
- Q: What is the 30-day measure and when does the warning and halt apply? → A: **Derived** (RP-8.4, RP-8.5, brief scenario 2). Spend over the rolling 30 days is the sum of known costs of this Instance's usage records with timestamps in the last 30 × 24 hours, as of the evaluation time, divided by the Instance's **allocated capital** (the allocation set at start, not current equity). Both comparisons are strictly "exceeds": warning above **2 %**, entries halt above **5 %** (RP-8.4 and RP-8.5; on 1,000 USDT that is above 20 USDT and above 50 USDT; exactly 20 or 50 does neither). The percentages are fixed product values in this version, not settings (clarify-review session); no agent output can reach them. Evaluation runs after every usage record and at every candle close.
- Q: What does the 30-day warning do? → A: **Derived** (RP-8.4). It is raised once when the figure crosses from at-or-below to above the warning threshold, and stays displayed (dashboard banner, costs page, `status`) while above it; it clears when the figure is at or below the threshold again. It states the spend, the threshold, the window, and what to do. It blocks nothing. Each raise and clear is an appended record. Delivery to a notification channel belongs to the alerts feature; this feature provides the record and the on-screen notice only.
- Q: What does the 30-day halt do and how does it end? → A: **Derived** (RP-8.5, RP-5.5 pattern, FR-7.5). When the figure crosses from at-or-below to above the halt threshold, entries halt: no new entries, pending entries and Approval Requests are cancelled, and open positions remain with their stops and are managed with the minimum agent set. The halt is **latched**: it does not clear when spend falls below the threshold. It ends only by the Operator's **resume with acknowledgement** from the dashboard, a request protected as 007 requires (NFR-3.3). The resume dialog restates the 30-day spend, the threshold, and the allocation; says whether spend is currently above or below the threshold; and requires the Operator to confirm they accept resuming. Resume records the figures shown and the Operator's yes. If spend is still above the threshold at resume, the halt does not trip again until the figure has fallen to at-or-below and then crossed above again (edge-triggered); the dialog says this, and the daily cap still bounds each day. Resume is available only to the Operator; there is no automatic resume, and no override exists on the command line in this feature.
- Q: How do the 30-day halt and the daily cap interact with other halts and the kill switch? → A: **Derived** (005, 010). They are independent reasons; entries run only when none applies. Resuming one never ends another. A Killed Instance runs no cycles (010), so it spends nothing; its 30-day window keeps moving with time. Resuming from a kill (010) does not clear a latched spend halt.
- Q: Do spend halts and caps apply in paper mode? → A: **Derived** (brief "a real cost even in paper mode"). Yes, in every mode; the Operator's results are not combined across modes (FR-8.10) and the costs page shows the Instance's own mode only. Backtest and account-wide caps are outside this feature.
- Q: How is spend attributed per trade? → A: **Default** (DM-9 "allocated AI cost", FR-8.8). The AI cost of a trade is the cost of every cycle from the cycle that produced its entry through the cycle that closed it, including minimum-set cycles while it was open. Spend of cycles with no open position and no entry (the "no action" cycles) belongs to no trade and is reported as "not attributed to a trade". Per cycle: the cost on its Decision Record (sum of its usage records, failed attempts included). Per day: UTC day. Per Instance: since start, plus the rolling 30-day figure.
- Q: What is a "material change" for the pre-check, and when may a reduced cycle run? → A: **Default** (AG §7, NFR-12.2, brief scenario 3). The pre-check is deterministic code on values the system computes, never on agent statements. A cycle may be reduced only when **all** hold: no position is open; no entry or Approval Request is pending; the previous cycle ended "no action" or "reduced" (not an entry proposal, abandoned, or ended by a cap); the Instance is running normally; and there was **no material change** since the previous cycle's snapshot, meaning: the closing price moved by less than 0.5 × the pair's average candle range over the last 14 candles (measured as the average high-low range); the candle's traded volume is within 0.5× to 2× of the 14-candle average; no news item or exchange announcement is new since the previous cycle; and the previous cycle was not itself skipped or abandoned for lack of data. The first cycle after start and the first cycle after any resume or restart are never reduced. After **6 consecutive** reduced cycles the next cycle is a full cycle. These values are fixed product values in this version, documented, and not Operator settings.
- Q: How does a reduced cycle run? → A: **Derived** (AG §7). Only the Market Analyst is invoked. If its typed `view` is `neutral`, the cycle ends with outcome "no action" and the record flagged **reduced**, stating which pre-check signals were quiet, the previous cycle it was compared with, and the cost. If the Market Analyst reports a bullish or bearish view, or fails to return valid output, the cycle continues as a full cycle in the same cycle (the remaining roles run); the record states "reduced cycle escalated" and why. The invocation bound of 6 per cycle includes the Market Analyst's invocation.
- Q: How are "snapshot size" and "number of agent exchanges" bounded? → A: **Derived** (NFR-12.1, AG-20.1, AG-20.3). Two fixed bounds, not Operator settings: at most 6 agent invocations per cycle (two analysts, Strategist, Risk Manager, one revision, one validation retry); and the 004 snapshot bound of 64 KiB serialized per agent request, trimmed in the 004 order (oldest candles, then oldest announcements), never position, risk state, or current values; the Decision Record states what was dropped. A request needing more than the 6th invocation is not made; the cycle ends "no action", reason "invocation limit reached" (004), and no entry results. (Realigned in the clarify-review session.) The maximum cost of a cycle is therefore computable from the bounds and the prices.
- Q: Does a spend cap or halt change how the Policy Engine decides? → A: **Derived** (Constitution I, III). No. The Policy Engine, Approval Gate, Executor, and Position Monitor remain free of any dependency on the Model Gateway or a provider crate. The spend state is computed by deterministic code from stored usage records and given as an input to the entry path exactly as other halts are. The checks that stop an agent invocation sit in the orchestration step before the Model Gateway call, never between "action allowed" and "order sent". Per Constitution III, each of RP-8.1, RP-8.4, RP-8.5 has at least one passing and one failing automated case, including the exact-boundary cases.
- Q: What if the record store cannot be written? → A: **Default** (Constitution VIII, 010 and 011 precedent). A usage record that cannot be written cannot be counted, so the system stops making agent invocations for entries (as it would with an unwritable Decision Record), keeps position management as 010 and 004 define, and tells the Operator what happened, what the system did, and what to do.
- Q: What survives a restart? → A: **Derived** (NFR-5.2, Constitution VIII). Every figure is recomputed from stored usage records and stored records of caps, prices, halts, resumes, and acknowledgements, so a restarted Instance shows the same totals and the same latched halt. Full crash-recovery behaviour belongs to the restart feature; this feature stores its state so recomputation is possible.
- Q: What scope boundary applies? → A: **Derived** (brief). Account-wide spend caps (RP-8.2), the backtest spend cap (RP-8.3), and per-account spend reporting are delivered with the account and backtest waves; alerts delivery (notification channel) with the alerts feature; per-profile or per-role analytics with later features. Trade Review and Lesson spend will use the same usage record; no Reviewer is built here.

### Session 2026-12-30 (clarify review)

Reviewed against the constitution, the breakdown brief, the macro-spec (RP-8, RP-9, AG §7, AG-20, EC-2.11, NFR-12), the 004 and 008 specs, and the existing code. No item needs an Operator answer. Items below **supersede** any conflicting earlier item in this section, and the requirement text has been realigned to them.

- Q: Which snapshot bound and trimming order apply? → A: **Derived** (004 FR-010 and its Clarifications; code `agents/snapshot.rs` `MAX_SNAPSHOT_BYTES = 64 * 1024`). This feature **reuses** the bound 004 already delivers and does not change snapshot assembly: at most **64 KiB (65,536 bytes) of serialized snapshot per agent request**; when over, the **oldest candles are dropped first, then the oldest announcements**, the newest data is kept, and the truncation is recorded on the Decision Record (004 FR-010). The earlier "news first, then recent-cycle summaries, then candles" order is withdrawn. Test: an oversize snapshot is cut to ≤ 65,536 bytes in the 004 order and the record states what was dropped.
- Q: What happens when the invocation bound would be exceeded? → A: **Derived** (004 Clarifications, AG-20.1; code `MAX_INVOCATIONS = 6`, `OutcomeReason::InvocationLimitReached`). An invocation is one agent request that received a response (valid or not); a transport retry with no response is not an invocation (004). The system never starts an invocation whose required follow-up cannot fit within 6; the cycle then ends with outcome **"no action", reason "invocation limit reached"**, exactly as 004 records it, and no entry results. The earlier "abandoned: invocation bound" outcome is withdrawn; no new outcome is added.
- Q: How is the worst-case cycle cost computed? → A: **Default** (NFR-12.1, NFR-12.3; code `gateway/anthropic.rs` `MAX_TOKENS = 16_000`). Per invocation: an **input allowance of 65,536 input units** (one unit per byte of the 64 KiB snapshot bound; tokens are always fewer than bytes for this content, so this also covers the fixed instructions and is a conservative upper bound) and an **output allowance equal to the maximum output units the provider request allows** (16,000 in this version). Each allowance is priced at the **highest price of that kind among the tiers in use** by the Instance's roles. Worst-case cycle cost = `6 × (65,536 × max input price + 16,000 × max output price) / 1,000,000`. Test: with `standard` at 1/4 and `advanced` at 5/25 both in use, worst case = 6 × (65,536 × 5 + 16,000 × 25) / 1e6 = 4.36608.
- Q: Can the proposed cap exceed what the 30-day halt allows? → A: **Default** (RP-8.1 with RP-8.5; brief "on a small account it can quietly eat the results"). No. **Proposed daily cap = min(1.5 × expected daily spend, halt percentage × allocation ÷ 30)**, each term rounded up to two decimals before taking the minimum. When the expected daily spend × 30 exceeds the halt amount (halt percentage × allocation), the startup summary adds a warning stating both figures and that the Instance is expected to reach its daily cap or the 30-day halt. Test: 10,000 USDT allocation, 24 cycles/day, expected full-cycle cost 0.10 → expected 2.40/day, proposal 3.60 (ceiling 16.67); 1,000 USDT allocation, same configuration → proposal 1.67 (= 50 ÷ 30 rounded up) with the warning.
- Q: What are the accepted forms of a daily cap? → A: **Default** (convention: money in the quote asset, bounded by what the Instance has). A positive exact decimal with at most two fractional digits, not greater than the Instance's allocation. Zero, negative, malformed, more than two fractional digits, or above the allocation is refused (at start: start refused; from the dashboard: change refused) naming the setting and the accepted form.
- Q: Are the 30-day warning and halt percentages Operator settings? → A: **Derived** (RP-9: Operator-configurable values are those with bounds, "values outside these bounds are rejected" and "changing a bound itself is a product change"; RP-8.4/RP-8.5 have no RP-9 bounds; Constitution IX). In this version they are **fixed product values: warning above 2 %, halt above 5 % of allocated capital**. They are shown read-only in the startup summary, on the settings page, and on the costs page; no configuration key or command-line option sets them, and an attempt to set them in a configuration file is refused as an unknown key (as any unknown key is). The earlier "settable at start with `0 < warning < halt ≤ 100 %`" item is withdrawn. Making them settable is a later product change that must add RP-9 bounds.
- Q: How do caps work with the Claude Code provider and missing prices? → A: **Default** (008 FR-022 "unknown, never zero"; 008 overflow-credits decision; RP-8.1). With the Claude Code provider: (a) **no tier in use priced** → no expected spend or proposal can be computed; the startup summary says "Expected AI spend: unknown (no prices configured); no cap proposed"; a daily cap is **not required**; a cap the Operator gives is validated, stored, and shown, labelled "not enforced: no prices"; the "AI spend caps are not enforced" notice appears in the startup summary, `status`, and the costs page; the 30-day warning and halt cannot act either and the notice says so. (b) **Some tiers in use priced** → caps and thresholds act on known costs; the notice reads "AI spend caps partly enforced: tier <name> has no price", and the unknown-cost count is shown beside every total. (c) When prices for every tier in use are set later through the settings page, enforcement begins from the next cycle; if no cap was given, the proposed cap is computed at that point, put in force, labelled "proposed from interval", and recorded. With the Anthropic API provider every tier in use must be priced or start is refused (unchanged), so case (a) and (b) never arise for it.
- Q: What is the cost of a request that got no response? → A: **Derived** (004 data model §9; code `ModelUsage::new`: "Without a response the cost is `0` when the prices are known: nothing was billed"). A request attempt with no response is recorded with usage units `null` ("not reported") and cost **0** when the tier is priced (no response means nothing was billed), or **"unknown"** when the tier is unpriced. It is counted in the request count. The earlier edge-case text "usage not reported and cost unknown" is withdrawn for priced tiers.
- Q: Prices are documented "in USD" in the existing code; which unit applies? → A: **Derived** (earlier item, Constitution IV, brief). The Instance's quote asset, as decided above. Existing code comments and labels that say "USD" are to be realigned to "quote asset" during implementation; no stored value changes (stored prices carry no currency).
- Q: How large can overshoot of the daily cap be? → A: **Derived** (004: the two analysts run in parallel). The check before each invocation cannot stop a request already in flight, and the Market Analyst and News Analyst are started together. Overshoot by entry-path invocations is therefore at most the cost of the invocations in flight when the cap is reached: **at most two** (the parallel analysts), otherwise one. Minimum-set position management may add to it as already stated.
- Q: How are costs rounded and displayed? → A: **Default** (Constitution IV, NFR-5.2). Costs are stored and summed as exact decimals with no rounding (normalized, as the code does today); every cap and threshold comparison uses the exact sums. Display shows up to 4 fractional digits for per-request and per-cycle figures and 2 for daily, 30-day, per-trade, and per-Instance totals, rounded half-up for display only, with the quote asset named. Percentages are displayed with 2 fractional digits.
- Q: What does "neutral view" mean for ending a reduced cycle? → A: **Derived** (code `agents/roles.rs` `View`; Constitution I). The Market Analyst's typed `view` field only: `neutral` ends the reduced cycle; `bullish` or `bearish`, or invalid output, escalates. No judgement of the agent's free text ("no cited change in structure") is made; that wording is withdrawn.
- Q: How exactly are the pre-check signals measured? → A: **Default** (AG §7 "deterministic"). All on closed candles of the Instance interval, from exchange data the system stores: price move = |close of the current candle − close of the candle the previous cycle evaluated|; average range = mean of (high − low) over the **14 closed candles preceding** the current one; volume band = current candle volume ÷ mean volume of those 14 candles, quiet when 0.5 ≤ ratio ≤ 2; fewer than 14 prior candles → not quiet (full cycle). News signal: quiet only when the news source answered and returned no item or announcement newer than the previous cycle's time; a news fetch that failed or is unavailable → not quiet; a news source turned off by configuration → news signal counts as quiet. All values and the verdict are stored as the Pre-check Result.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - The Operator sees what the agents cost (Priority: P1)

The Operator has a paper Instance running. They enter what each model tier costs, and the system turns every recorded model request into a cost. Each Decision Record shows its cycle's AI cost, and the Operator can see AI spend per cycle, per trade, per day, and for the whole Instance, including how it splits across the agents.

**Why this priority**: Nothing else works without a trustworthy number. Caps need cost; the cost needs prices; the Operator cannot judge a small account's results without it.

**Independent Test**: Configure prices for two tiers, run scripted cycles against a fake provider that reports fixed usage per role, and check the per-cycle, per-trade, per-day, and per-Instance figures against hand-computed values; run one request on an unpriced tier and check it shows "unknown" and is excluded from totals.

**Acceptance Scenarios**:

1. **Given** `standard` priced at 1 and 4 per million input and output units and a request with 20,000 input and 1,000 output units, **When** its usage record is written, **Then** its cost is 0.024, the record shows the prices used, and the cycle's cost on the Decision Record is the sum of its records.
2. **Given** a tier with no price, **When** a request on it completes, **Then** its cost is "unknown", it is not counted as zero in any total, and the total shows how many requests were of unknown cost.
3. **Given** a closed trade whose entry cycle and two management cycles cost 0.10, 0.04, and 0.05, **When** the Operator views the trade, **Then** its AI spend is 0.19; cycles with no position and no entry are reported as "not attributed to a trade".
4. **Given** the Operator changes a price, **When** older records are viewed, **Then** their costs and shown prices are unchanged, and new requests use the new price from the next cycle.
5. **Given** a malformed, negative, or empty price entered, **When** it is submitted, **Then** it is refused naming the setting and the accepted form, and nothing changes.

---

### User Story 2 - The Operator knows the expected spend before starting (Priority: P1)

When an Instance starts, the startup summary states the expected AI spend per day for the chosen interval and configuration and proposes a daily cap from it. The Operator can accept the proposal or set another value before any money is spent.

**Why this priority**: A cap the Operator cannot size sensibly is either useless or constantly in the way. This makes the first run safe by default.

**Independent Test**: Start Instances with a 1-hour and a 4-hour interval and the same prices; check the stated expected daily spend and the proposal scale with the number of cycles per day, and that an explicit cap overrides the proposal and shows its source.

**Acceptance Scenarios**:

1. **Given** a 10,000 USDT allocation, a 1-hour interval, 24 cycles per day, and an expected full-cycle cost of 0.10, **When** the Instance starts, **Then** the summary states 2.40 per day, labelled with its basis ("measured" when at least 5 measured full cycles exist, otherwise "worst-case estimate"), and proposes a daily cap of 3.60.
1a. **Given** the same configuration on a 1,000 USDT allocation, **When** the Instance starts, **Then** the proposal is 1.67 (5 % × 1,000 ÷ 30, rounded up) and the summary warns that expected spend exceeds what the 30-day halt allows.
2. **Given** the Operator supplies a daily cap of 5 at start, **When** the summary prints, **Then** the cap is 5 with its source, the proposal is still shown beside it, and the cap is in force.
3. **Given** a zero, negative, malformed, more-than-two-fractional-digit, or above-allocation cap, **When** the Instance starts, **Then** start is refused with the reason and the accepted form.
4. **Given** the Anthropic API provider and an unpriced tier in use, **When** the Instance starts, **Then** start is refused naming the tier; with the Claude Code provider and no prices, **Then** start continues with no proposal, no cap required, and the "caps are not enforced" notice; with some tiers priced, **Then** the "partly enforced" notice names the unpriced tier.

---

### User Story 3 - Spending stops at the daily cap, and the position is still looked after (Priority: P1)

If the Instance's spend for the UTC day reaches the cap during a cycle, the cycle ends and new entries stop for the rest of the day. An open position is still managed with the smallest agent set, so a protected position never goes unmanaged because of a cost limit. At 00:00 UTC the cap resets by itself.

**Why this priority**: This is the guarantee in the brief's first scenario: the Operator can trust that spending stops.

**Independent Test**: Set a low cap, script a cycle whose second invocation takes spend to the cap, and check the remaining invocations are not made, no entry results, an open position is managed by the Strategist alone, later cycles that day do the same, and the next UTC day runs normally.

**Acceptance Scenarios**:

1. **Given** spend today of 2.95 against a cap of 3.00 and an open position, **When** a cycle's analyst invocation pushes it to 3.02, **Then** the cycle ends, the Risk Manager and any entry path are not run, the Strategist is invoked once for the position, and the Decision Record states "ended: daily AI spend cap reached" with 3.02 against 3.00.
2. **Given** the Strategist proposed an entry and the cap was then reached before the Risk Manager ran, **When** the cycle ends, **Then** the proposal is recorded as dropped, and no order, approval request, or entry follows.
3. **Given** the cap is reached and no position is open, **When** the next candle closes, **Then** no agent is invoked, the cycle is recorded as skipped with the reason and zero cost, and `status` and the dashboard show entries paused until 00:00 UTC.
4. **Given** the cap is reached and a position is open, **When** the next candle closes, **Then** a Strategist-only position cycle runs, its cost is recorded, and the stop and target stay in place whatever it decides.
5. **Given** spend exactly equal to the cap, **When** the next invocation would start, **Then** it is not made (reached means at or above).
6. **Given** the clock passes 00:00 UTC, **When** the next cycle starts, **Then** today's spend is zero and normal cycles run.
7. **Given** the Operator requests an immediate cycle with the cap reached, **When** it runs, **Then** it follows the same restrictions.

---

### User Story 4 - A warning, then a halt, when AI costs eat too much of the allocation (Priority: P1)

If the last 30 days of AI spend exceed 2 % of the allocated capital, the Operator is warned. If they exceed 5 %, entries halt and stay halted until the Operator resumes them on purpose, acknowledging the figures.

**Why this priority**: The daily cap bounds a day; this bounds the month. On a small account it is the difference between an experiment and a slow leak.

**Independent Test**: Run an Instance with a 1,000 allocation and feed usage records totalling 19.99, 20.00, 20.01, 50.00, and 50.01 over 30 days; check the warning and halt appear only at the strict crossings, the halt is latched, and resume needs the acknowledgement.

**Acceptance Scenarios**:

1. **Given** 30-day spend of 20.00 on a 1,000 allocation, **When** evaluated, **Then** nothing is raised; at 20.01 a warning is raised once, stated with the spend, threshold, window, and what to do, and it blocks nothing.
2. **Given** 30-day spend of 50.00, **When** evaluated, **Then** entries are not halted; at 50.01 entries halt, pending entries and Approval Requests are cancelled, and an open position keeps its stop and is managed with the minimum agent set.
3. **Given** the halt is latched and spend falls below 5 % as old records leave the window, **When** the Operator has not resumed, **Then** entries stay halted.
4. **Given** the halt, **When** the Operator chooses resume, **Then** a dialog restates the spend, threshold, allocation, and whether spend is above or below the threshold, and entries resume only after explicit acknowledgement, which is recorded with the figures shown.
5. **Given** the Operator resumes while spend is still above 5 %, **When** later evaluations run, **Then** the halt does not trip again until the figure has fallen to or below 5 % and crossed above again.
6. **Given** a request to resume without the acknowledgement, from a stale page, or from a page that fails the request protection, **When** it arrives, **Then** nothing changes and the Operator is told why.
7. **Given** a Killed Instance with a latched spend halt, **When** the Operator resumes from the kill, **Then** the spend halt remains.

---

### User Story 5 - A costs page shows fees and AI spend against the caps (Priority: P2)

The Operator opens a costs page that shows trading fees and AI spend over time, AI spend per agent, and where today's and the 30-day spend stand against the caps.

**Why this priority**: The figures matter most when they can be read at a glance; the controls work without the page.

**Independent Test**: Run scripted cycles over several simulated days with fills and fees, open the page, and check each figure against stored records; reopen a stopped Instance read-only and check the same page without any controls.

**Acceptance Scenarios**:

1. **Given** several days of records, **When** the page opens, **Then** it shows per day: trading fees and AI spend, with totals, and AI spend per agent role with request counts and unknown-cost counts.
2. **Given** today's spend 2.40 against a cap of 3.00, **When** the page opens, **Then** it shows the amount, percentage of the cap, and the time the cap resets; it shows 30-day spend as a percentage of the allocation against the 2 % and 5 % thresholds.
3. **Given** the Instance is in the paused or halted state because of spend, **When** the page opens, **Then** it says so first, and says what the Operator can do.
4. **Given** fees and AI spend, **When** the page shows total cost of operation, **Then** it is shown as a percentage of allocated capital and of gross result (not shown when gross result is zero or negative; it says why).
5. **Given** a reopened stopped Instance, **When** the page opens, **Then** all figures are readable and no control is offered.
6. **Given** a disconnected or stale page, **When** it is open, **Then** controls are disabled with the 007 explanation.

---

### User Story 6 - Quiet markets cost less (Priority: P2)

When no position is open and nothing material has changed since the last cycle, the system runs only the Market Analyst and ends the cycle if it finds nothing actionable. The Decision Record says the cycle was reduced.

**Why this priority**: It is the main lever for lowering routine spend without lowering protection, but it is optional to the caps.

**Independent Test**: Script two consecutive candles with quiet signals and no position; check the second runs with the Market Analyst only, ends "no action", and its record is flagged reduced with the quiet signals; then script a material move and check a full cycle runs.

**Acceptance Scenarios**:

1. **Given** the first cycle after start and a second candle with no material change and no position, **When** the second cycle runs, **Then** only the Market Analyst is invoked, the cycle ends "no action", and the record says "reduced" with the signals and the cost.
2. **Given** the same state but the Market Analyst reports a bullish view, **When** it returns, **Then** the cycle continues as a full cycle and the record says "reduced cycle escalated".
3. **Given** an open position, a pending Approval Request, a new news item, a price move beyond the threshold, or a volume outside the band, **When** the cycle starts, **Then** it is a full cycle.
4. **Given** six consecutive reduced cycles, **When** the seventh cycle starts, **Then** it is a full cycle.
5. **Given** the first cycle after a start, a resume, or a restart, **When** it starts, **Then** it is never reduced.
6. **Given** the previous cycle was skipped or abandoned for lack of data, **When** the cycle starts, **Then** it is not reduced.

---

### User Story 7 - Per-cycle spend is bounded and predictable (Priority: P3)

The Operator can predict the most a cycle can cost: the number of agent invocations per cycle and the size of each agent's snapshot are limited.

**Why this priority**: It underpins the expected-spend figure but is invisible to the Operator until something goes wrong.

**Independent Test**: Feed an oversized snapshot and a script that asks for extra invocations; check the snapshot is trimmed to the 004 bound in the 004 order with the record stating what was dropped, and the 7th invocation is never made.

**Acceptance Scenarios**:

1. **Given** a snapshot above 64 KiB serialized, **When** it is assembled, **Then** the oldest candles, then the oldest announcements are dropped (004 FR-010), the newest data, position, and risk state are kept, and the Decision Record lists what was dropped.
2. **Given** a cycle that would need a 7th invocation, **When** the orchestrator decides, **Then** it is not made and the cycle ends "no action", reason "invocation limit reached" (004), with no entry.
3. **Given** the fixed bounds and the prices in force, **When** the worst-case estimate is computed, **Then** it equals 6 × (65,536 input units × highest input price in use + 16,000 output units × highest output price in use) ÷ 1,000,000 and the startup summary uses it when fewer than 5 measured full cycles exist.

---

### Edge Cases

- A usage record for a failed or retried request still counts toward spend (cost is recorded per attempt).
- Costs of unknown value never count as zero; a day whose requests were all unpriced shows "unknown", not 0.
- The cap is lowered below today's spend: it is "reached" at the next evaluation; the change is accepted, not refused.
- The cap is raised while reached: entries resume at the next cycle after the change is in force (011 promotion), not instantly mid-cycle.
- The Operator wants a different 30-day percentage: the 2 % and 5 % thresholds are fixed in this version (Clarifications). The Operator changes the allocation basis of the 30-day percentage: allocation cannot change while an Instance runs; a restarted Instance uses the allocation it is started with, and the figure is recomputed from stored records.
- The 30-day window includes records from before this feature: records without a computable cost are counted as unknown and the figure says how many.
- Minimum-set cycles push spend above the cap: allowed and recorded; the costs page shows spend above 100 % of the cap and says it was position management.
- A cycle ends mid-flight because the cap was reached while the Approval Gate holds a pending request from an earlier cycle: the pending request is cancelled with the reason, as for any entry halt (RP-5.5 pattern). An approval already granted is carried out through the usual re-validation; the spend state is not a Policy Engine rule.
- The usage record cannot be written: see Clarifications; no further entry invocations are made.
- Two Operator screens act on a resume at once: requests apply in arrival order; the second finds the halt already cleared and is told so.
- The clock moves across 00:00 UTC during a cycle: the cycle's remaining invocations use the new day's spend; the cycle's own record shows the day of each usage record.
- A tier is changed mid-day (011): earlier records keep their tier and prices; new records use the new tier's price.
- No usage figures from the provider (a request fails before reporting usage): the record is written with usage "not reported" and cost 0 when the tier is priced (nothing billed) or "unknown" when it is not (004 data model §9), and counted in the request count.
- A reduced cycle's Market Analyst fails: the cycle escalates to a full cycle, subject to the bound of 6 invocations and the cap.

## Requirements *(mandatory)*

### Functional Requirements

**Prices and cost**

- **FR-001**: The system MUST hold an Operator-maintained price setting per model tier (price per one million input units and per one million output units) in the Instance's quote asset, resolvable through the configuration layers of 001 and changeable from the settings page through the 011 mechanism. Each price is a non-negative exact decimal; malformed or negative entries MUST be refused naming the setting and the accepted form. (FR-8.8, C-5)
- **FR-002**: The system MUST compute the cost of every usage record once, when it is written, from the units reported and the prices in force, and MUST store the prices and the cost with the record. A cost for a tier without a price MUST be "unknown", never zero, and a request whose provider reports no usage MUST have usage "not reported" and cost 0 when the tier is priced or "unknown" when it is not. Costs MUST be stored and summed exactly, with rounding for display only (Clarifications). Stored costs MUST NOT change when prices change; a correction MUST be a new appended entry referencing the original. (FR-8.8, DM-16, NFR-5.1)
- **FR-003**: Every usage record, including those of failed and retried attempts, MUST count toward spend. Unknown costs MUST be excluded from totals and caps and MUST be counted and displayed beside each total. (FR-8.8, NFR-5.2)
- **FR-004**: With the Anthropic API provider, start MUST be refused when any tier in use has no price. With the Claude Code provider and no tier in use priced, start MUST proceed without an expected-spend figure, a proposal, or a required cap, with a notice, in the startup summary, `status`, and the costs page, that spend caps and the 30-day thresholds are not enforced; with some tiers priced, caps MUST act on known costs and the notice MUST name the unpriced tiers ("partly enforced"). Enforcement MUST begin from the next cycle once every tier in use is priced; if no cap was given, the proposed cap MUST then be put in force, labelled "proposed from interval", and recorded.
- **FR-005**: The system MUST report AI spend per cycle (the Decision Record total), per trade (FR-8.8, attributed as in the Clarifications), per UTC day, per Instance since start, and over the rolling last 30 days, each with the number of requests and the number of unknown-cost requests. Spend per agent role MUST also be reported. Every figure MUST be reproducible from stored usage records. (FR-8.8, NFR-5.2)
- **FR-006**: The Decision Record of every cycle MUST state the cycle's AI cost, the number of agent invocations, whether the cycle was full, reduced, reduced-and-escalated, minimum-set, or ended by the daily cap, and the daily and 30-day spend at the cycle's end. (FR-8.1, FR-4.7)

**Startup summary and cap setting**

- **FR-007**: The startup summary MUST state the expected AI spend per day for the chosen interval and configuration with the basis used (measured or worst-case estimate), and MUST propose a daily cap of min(1.5 × the expected daily spend, 5 % × allocation ÷ 30), each term rounded up to two decimals, warning when expected daily spend × 30 exceeds 5 % of the allocation. The worst-case estimate MUST be computed as in the Clarifications (6 invocations × 65,536 input units and 16,000 output units at the highest prices in use). (NFR-12.3, RP-8.1)
- **FR-008**: Every Instance whose tiers in use are priced MUST have a positive daily AI spend cap, set at start through the configuration layers or the command line, or, when none is given, the proposed cap labelled "proposed from interval" (the unpriced Claude Code case follows FR-004). A cap MUST be a positive decimal with at most two fractional digits and not above the allocation; anything else MUST refuse the start (or the dashboard change) with the reason and the accepted form. (RP-8.1)
- **FR-009**: The daily cap MUST appear on the settings page with its value, default, source, and a plain-language explanation. A change MUST follow 011: stored at once, in force from the 011 promotion point, recorded as an Operator Action with the previous and new values, request-protected. Raising it MUST need the 011 loosening confirmation stating the old and new cap, the most the Instance may then spend per day, and that amount as a percentage of the allocation. Lowering needs none. (FR-7.5, DM-21)
- **FR-010**: The 30-day warning and halt percentages MUST be fixed product values in this version, 2 % and 5 % of the Instance's allocated capital, with no configuration key or command-line option to change them (RP-9 lists no bounds for them), and MUST appear read-only in the startup summary, on the settings page, and on the costs page. (RP-8.4, RP-8.5, RP-9, Constitution IX)

**Daily cap**

- **FR-011**: The system MUST evaluate spend for the current UTC day against the daily cap before every agent invocation and after every usage record. When spend is at or above the cap, entries MUST halt for the rest of the UTC day and the cap MUST clear by itself at 00:00 UTC without acknowledgement. (RP-8.1, EC-2.11)
- **FR-012**: When the cap is reached during a cycle, the system MUST NOT make further agent invocations for that cycle other than one minimum-set invocation for an open position not yet decided in the cycle, MUST NOT let any entry proceed from the cycle (a prior proposal MUST be recorded as dropped), MUST still carry out any Position Action already decided, and MUST end the cycle with outcome "ended: daily AI spend cap reached" and the figures. (EC-2.11, brief scenario 1)
- **FR-013**: While the cap is reached, a cycle with an open position MUST run the minimum agent set only; a cycle with no open position MUST invoke no agent and MUST be recorded as skipped with the reason and zero cost. Out-of-schedule and Operator-requested cycles MUST follow the same rules. (RP-8.1, FR-4.11, FR-4.13)
- **FR-014**: The minimum agent set MUST be the Strategist alone for position management, limited to one invocation plus at most one validation retry. Its spend MUST be recorded and counted but MUST NOT be blocked by the daily cap or the 30-day halt. Loss of the AI provider or exhausting any spend limit MUST NEVER block an exit or the resting protective stop. (RP-8.1, AG §6, NFR-4.5, Constitution II)

**30-day warning and halt**

- **FR-015**: After every usage record and at every candle close, the system MUST compute the rolling 30-day spend as a percentage of the Instance's allocated capital. It MUST raise a warning when the figure crosses from at-or-below to strictly above the warning threshold, keep it displayed while above, and clear it when the figure is at or below. The warning MUST state spend, threshold, window, and what to do, MUST block nothing, and each raise and clear MUST be an appended record. (RP-8.4)
- **FR-016**: When the figure crosses from at-or-below to strictly above the halt threshold, the system MUST halt entries: no new entries, pending entries and Approval Requests cancelled, open positions kept with their stops and managed with the minimum agent set. The halt MUST be latched and MUST NOT clear because spend falls. (RP-8.5, RP-5.5)
- **FR-017**: The Operator MUST be able to resume entries from the dashboard only, through a request protected as 007 requires. The dialog MUST state the 30-day spend, the threshold, the allocation, whether spend is currently above or below the threshold, and the re-trip rule, and MUST require explicit acknowledgement. The resume and the exact text shown MUST be recorded as an Operator Action; nothing MAY be inferred as acknowledgement. If spend is above the threshold at resume, the halt MUST NOT trip again until the figure has been at or below the threshold and crossed above again. (RP-8.5, FR-7.5, NFR-3.3)
- **FR-018**: The daily cap, the 30-day halt, and every other halt or kill MUST be independent reasons; entries run only when none applies. Resuming one MUST NOT clear another. The reason or reasons MUST be shown on the dashboard, in `status`, and in the cycle outcome. (RP-5.5, 005, 010)

**Reduced cycles and bounds**

- **FR-019**: The system MUST run a deterministic pre-check at the start of each scheduled cycle, using only values the system computes, and MAY run a reduced cycle only when all conditions in the Clarifications hold (no position, nothing pending, previous cycle quiet, no material change by the fixed signals, not the first cycle after start, resume, or restart, and fewer than 6 consecutive reduced cycles). (NFR-12.2, AG §7)
- **FR-020**: A reduced cycle MUST invoke only the Market Analyst. If its typed `view` is `neutral` the cycle MUST end "no action" with the record flagged reduced, naming the quiet signals, the compared cycle, and the cost. If its view is bullish or bearish, or its output is invalid, the cycle MUST continue as a full cycle flagged "reduced cycle escalated" with the reason. (AG §7, NFR-12.2)
- **FR-021**: Each cycle MUST remain bounded to at most 6 agent invocations and each agent's snapshot to 64 KiB serialized, reusing the 004 bounds and trimming order (oldest candles, then oldest announcements; newest data, position, and risk state kept; truncation recorded) without changing them. A needed invocation beyond the bound MUST NOT be made; the cycle MUST end "no action", reason "invocation limit reached", as 004 records it, with no entry. (NFR-12.1, AG-20.1, AG-20.3, 004 FR-010)

**Costs page and reporting**

- **FR-022**: The dashboard MUST have a costs page showing, for the Instance's own mode only: trading fees and AI spend over time (per UTC day), AI spend per agent role with request and unknown-cost counts, today's spend against the daily cap with the reset time, 30-day spend as a percentage of the allocation against the warning and halt thresholds, any active spend pause or halt first, and total cost of operation as a percentage of allocated capital and of gross result. (FR-9.10, FR-8.9, FR-8.10)
- **FR-023**: The costs page MUST be readable on a reopened stopped Instance without controls, MUST disable its controls with the 007 explanation when stale or disconnected, and MUST present figures with the unit and basis stated. (007, NFR-7.4)
- **FR-024**: `status` MUST show today's spend against the cap, the 30-day percentage, and any spend pause or halt, with a machine-readable (JSON) form. (NFR-8.4)

**Integrity and authority**

- **FR-025**: Spend state MUST be computed by deterministic code from stored usage records and stored records of caps, prices, halts, resumes, and acknowledgements, and MUST NOT depend on any agent output. Caps, prices, thresholds, halts, and resumes MUST NOT be changeable by agent output, news, announcements, or any text; an attempt MUST be ignored and recorded as 004 FR-026 requires. (Constitution I, C-5)
- **FR-026**: The Policy Engine, Approval Gate, Executor, and Position Monitor MUST NOT depend on the Model Gateway or any provider client. Spend gating MUST occur in the orchestration step before an agent invocation and as an input to the entry path, never between "action allowed" and "order sent". (Constitution I)
- **FR-027**: Every cap, price, threshold, halt, warning, resume, and acknowledgement MUST be an append-only record with UTC time and, for Operator changes, the type, previous and new values, and origin; the action-type list of DM-21 MUST be extended with a records migration. Operator-facing errors MUST state what happened, what the system did, and what the Operator should do. (DM-21, NFR-5.1, NFR-7.4, Constitution VIII)
- **FR-028**: If a usage record cannot be written, the system MUST make no further agent invocations for entries, MUST continue position management as 004 and 010 define, and MUST tell the Operator what happened, what the system did, and what to do. (Constitution VIII)
- **FR-029**: Every Policy-related rule added or exercised here (RP-8.1, RP-8.4, RP-8.5) MUST have automated passing and failing cases, including exact-boundary cases (at the cap, at 2.00 %, at 5.00 %). Every test MUST be hermetic, with time and provider usage injected. (Constitution III, VI)
- **FR-030**: This feature MUST NOT add account-wide caps, the backtest spend cap, a notification channel, a Reviewer, or analytics beyond those named, and MUST NOT add any setting whose bounds the Operator can widen at run time beyond those of FR-009 and FR-001, and MUST NOT make the 30-day thresholds configurable. (Constitution IX)

### Key Entities *(include if feature involves data)*

- **Price Setting**: A model tier's input and output prices per million units in the quote asset, with source and time in force; changes are appended, never edited.
- **Usage Record (Model Usage, DM-16)**: One per request attempt: role, tier, provider, units or "not reported", prices used, cost or "unknown", time. Extended by this feature only with the stored prices and cost rules above.
- **AI Spend Figure**: A derived total (per cycle, trade, UTC day, Instance, rolling 30 days, per role) with its request count and unknown-cost count; always reproducible from usage records.
- **Daily Spend Cap**: The Instance's per-UTC-day limit; value, source, and history of changes.
- **Spend Threshold Pair**: The fixed warning (2 %) and halt (5 %) percentages of allocated capital for the rolling 30 days; shown, not stored as settings.
- **Spend Halt**: The latched state "entries halted: 30-day AI spend", with the crossing time and figures, and the resume record with acknowledgement and shown text.
- **Spend Pause**: The state "entries paused: daily AI spend cap reached" until 00:00 UTC.
- **Cycle Mode**: Recorded on each Decision Record: full, reduced, reduced-and-escalated, minimum-set, ended by cap, or skipped by cap (the invocation-bound case keeps 004's "no action, invocation limit reached").
- **Pre-check Result**: The deterministic signals (price move, volume, news and announcements, state) and their values, stored with the Decision Record when a reduced cycle is considered.
- **Costs Page**: The read-only view of fees and spend against the caps.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: For 100 % of scripted cycles, the per-cycle, per-trade, per-day, per-role, and per-Instance AI spend shown to the Operator equals the hand-computed sum of the stored usage records at the prices in force when each was written.
- **SC-002**: When the daily cap is reached, 0 further agent invocations for entries are made that day, and the amount spent above the cap by entry-path cycles never exceeds the cost of the invocations in flight when it was reached (at most two, the parallel analysts), in every tested case.
- **SC-003**: With a position open and the cap reached, 100 % of tested cycles still invoke the Strategist alone and carry out its decisions, and 0 cycles block or delay an exit or leave a position without its resting stop.
- **SC-004**: On a 1,000 USDT allocation, the warning appears at the first record taking 30-day spend above 20 USDT, not at exactly 20, and entries halt at the first record taking it above 50 USDT, not at exactly 50, in 100 % of boundary tests; the halt stays after spend falls and ends only after an acknowledged resume.
- **SC-005**: The Operator sees the expected AI spend per day and a proposed cap (or, with the unpriced Claude Code provider, the "unknown / not enforced" notice) before the first agent invocation of every start.
- **SC-006**: With two consecutive quiet candles and no position, the second cycle invokes exactly one agent and its record says it was reduced; with any listed change signal present, 0 reduced cycles run.
- **SC-007**: No cycle ever makes more than 6 agent invocations or sends a snapshot above 64 KiB serialized, and the worst-case cost of a cycle can be stated before the first run from the prices alone.
- **SC-008**: An Operator can open the costs page and find today's spend against the cap, the 30-day percentage against both thresholds, and the split across agents within 30 seconds, without reading any other record.
- **SC-009**: After a restart, 100 % of spend figures and any latched halt equal those before it, and no agent output, news item, or message changes any cap, price, threshold, halt, or resume in any test.

## Assumptions

- Prices are entered by the Operator in the Instance's quote asset; no currency conversion or reference-rate lookup is performed here. A quote asset that is not pegged to the Operator's price currency is the Operator's responsibility.
- The subscription provider (008) normally has unknown cost; the Operator may enter prices to get an API-equivalent estimate, as 008 FR-022 documents. It is an estimate, not a bill, and the pages say so when prices are configured for that provider.
- "Allocated capital" for the 30-day percentage is the allocation set at start. Account-wide capital and the account-level sum of caps (RP-8.2) belong to later features.
- Fees on the costs page come from the stored fills of the Instance's mode (paper in this wave); live fees use the same records when live mode exists.
- A usage record's timestamp, not the cycle's start, assigns spend to a UTC day and to the rolling window.
- Reduced cycles apply to scheduled cycles only; Operator-requested and out-of-schedule cycles are never reduced.
- The fixed numeric values (2 % and 5 % thresholds, 1.5× proposal factor and allocation ÷ 30 ceiling, 65,536 input / 16,000 output worst-case allowances, 20-cycle and 5-cycle measurement rule, 0.5 × range, 0.5×–2× volume band, 14-candle averages, 6 consecutive reduced cycles, 6 invocations) are recorded product defaults chosen for predictability. They are documented and tested, are not Operator settings in this version, and can be changed only as a product change with matching test changes.
- Delivery of the warning and the halt to a notification channel, and an Alerts list entry with acknowledgement, belong to the alerts-and-health feature; this feature records and displays them.
- The single dashboard session of the Operator is the only actor for resume and settings changes; multi-user access is out of scope (Constitution IX).
