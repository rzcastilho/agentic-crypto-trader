# Feature Specification: Instance Dashboard and Decision Record Pages

**Feature Branch**: `feature/007-instance-dashboard`

**Created**: 2026-12-21

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/001-mvp/007-instance-dashboard.md (id 007, instance-dashboard)": the Operator can watch a paper Instance work and understand every decision it makes from a web dashboard served by the Instance itself. An Operator with no trading background can read a Decision Record page and explain why a trade was taken and what the maximum loss was.

**Source requirements**: FR-9.1 (Instance view only), FR-9.2 (header, without kill switches), FR-9.3, FR-9.4, FR-9.5, FR-9.6, FR-9.8 (without approval and Trade Review sections, which have no data yet), FR-9.12 (inline help for the terms and limits these two pages show), FR-9.15, FR-9.17 (local-only default), FR-9.19, NFR-1.5, NFR-3.2 (local binding), NFR-3.3, NFR-3.9, NFR-6.2, EC-7.1, EC-7.2, EC-7.3, EC-7.4, EC-7.5, EC-7.6, JTBD-4, J-5. Constitution principles I, V, VII, VIII, IX apply.

**Prerequisites**: 006-paper-execution (positions, orders, fills, results, simulated account), 005-policy-engine (rule results, Instance Risk State, halts), 004-agent-decision-cycle (agent reports, proposals, verdicts, Decision Records), 003-audit-trail (append-only records), 002-exchange-market-data (candles, best bid/ask, stale flag), 001-cli-walking-skeleton (Instance lifecycle, dashboard address, loopback binding).

## Clarifications

### Session 2026-12-21 (specify)

No item below needed an Operator answer; each is derived from a cited source or is a recorded, testable default.

- Q: What replaces the 001 placeholder page? → A: **Derived** (001 FR-027 "read-only", FR-9.1). The placeholder page becomes the **Instance view**; Decision Records get their own page per record. There is no Account view, settings, performance, costs, lessons, or Explainer page in this feature, and the header has no kill switches or approval controls (scope boundary).
- Q: What does "at most 2 seconds behind the Instance" mean? → A: **Derived** (NFR-1.5). Between an Instance state change (a fill, a position change, a feed update, an agent output, a halt) and the moment an open page shows it, at most 2 seconds pass on a normal local connection. A page need not redraw when nothing changed.
- Q: When is the page "disconnected" versus "stale"? → A: **Default** (FR-9.15, EC-7.4; 002's stale flag). **Stale data**: the Instance reports its market data as stale (002: best bid/ask older than 10 seconds, or a missing closed candle); the page shows the time of the last market data and a "market data stale" indicator with the reason. **Disconnected**: the page has received nothing from the Instance for 5 seconds (the Instance sends a heartbeat at least once per second while it runs) or the Instance has stopped; the page shows a banner that the displayed state is stale since a stated time, marks every figure as "last known", and disables its controls except links. The two conditions are shown separately.
- Q: Which controls exist to disable? → A: **Default** (scope boundary). This feature has no state-changing control. The "controls" that a disconnected banner disables are the interactive ones: selecting chart markers, the live-feed pause/resume, and navigation to records not already loaded; links to other Instances' dashboards (when known) and to already loaded Decision Records stay usable.
- Q: How does a marker map to a Decision Record? → A: **Default** (FR-9.3, 006). An **entry** marker opens the record of the cycle whose approved proposal produced the entry. An **exit** marker opens the record of the cycle that decided the exit when an agent decided it; when a system rule produced the exit (stop, target, time exit, forced exit — no agent decided it), it opens the record of the cycle that approved the entry, with the exit highlighted in the "Result" section and the rule that produced it named. Either way the page shows every Policy Engine rule result stored for that record, rule by rule (acceptance scenario 1).
- Q: How many candles does the chart show? → A: **Default** — the most recent 200 candles of the Instance interval, ending at the forming candle; the chart is fixed to this window (no zoom or pan in this version). Markers outside the window are listed in the trades list instead. Rationale: a bounded, predictable page (NFR-1.5) and simplicity (Constitution IX).
- Q: What is the "time until the first cycle"? → A: **Derived** (004: a cycle runs at every candle close). Before the first cycle completes, the page shows the close time of the current candle of the Instance interval and a countdown; if market-data warm-up (002) is still pending it says so and shows warm-up progress instead of promising a time. Example: a 15-minute Instance started at 10:07 UTC shows "first cycle at 10:15 UTC, in 8 minutes".
- Q: How is untrusted text kept inert on the pages? → A: **Derived** (Constitution I, 004 FR on announcements). Agent reasoning, rationale, and announcement text are shown as plain text only: never interpreted as markup, script, links that act on click, or commands. A record containing markup-like text shows it literally.
- Q: How are state-changing requests protected when this feature has none? → A: **Derived** (NFR-3.3). The feature ships the protection as a rule every state-changing request must pass and proves it with a check: a state-changing request that does not carry a per-session secret issued by the dashboard itself, or that arrives from another web origin, or whose address and host name are not the dashboard's own loopback address, is refused and changes nothing. Because the pages here expose no state-changing action, the check is exercised by a test-only request; later features reuse the rule. Requests with a foreign host name are also refused for read pages, so a hostile web page cannot read the Operator's records through a re-pointed host name.
- Q: How is a stopped paper Instance's dashboard reopened? → A: **Default** (FR-9.19). A new command-line action takes an Instance identifier, serves that Instance's stored records read-only on a loopback port (refined in the clarify session below: OS-assigned unless `--port` is given), prints the address, and runs until the Operator ends it with the usual interrupt; it never starts trading, never contacts the exchange for orders, and changes no stored record. It refuses a running Instance (it points to that Instance's own dashboard) and an unknown one (error on the error stream, non-zero exit).
- Q: Which "limits" does the risk panel list? → A: **Derived** (FR-9.6, 005 FR-012–FR-028). Every limit the Policy Engine holds for this Instance (risk per trade, position value, reward-to-risk, stop band, entries today, cooldown, consecutive losses, daily loss, drawdown, and so on as 005 defines), each with a plain-language name, the limit in force, the current measured value, and a closeness bar with a text status ("well inside", "close", "tripped"). Rules that have no current measurement show "not measured yet" with the reason; they are never hidden.
- Q: What are "close" thresholds? → A: **Default** — a limit is "close" when the measured value uses 80 % or more of the limit and "tripped" when the limit is reached on the blocking side; both states carry text and not only colour. Limits that are minimums (for example reward-to-risk at least 1.5) use the same fraction on the distance to the minimum (refined in the clarify session below).

### Session 2026-12-21 (clarify)

No item needed an Operator answer; each is derived from a cited source or is a recorded, testable default. Nothing is escalated to the Operator.

- Q: What is the reopen command's exact form? → A: **Default** (FR-9.19; follows the existing noun-style commands `status`, `trades`, `record show`, `verify`). `actrader dashboard <INSTANCE_ID> [--port <1024-65535>]`. Without `--port` the OS assigns a free loopback port (same as `start`); with `--port` that port is used and a busy port fails with a message on stderr and a non-zero exit. The Instance's start-time pinned port is not reused automatically. On success it prints exactly one line containing the `http://127.0.0.1:<port>/` address on stdout, then serves until SIGINT/SIGTERM and exits 0. It has no JSON option (Constitution V requires JSON only for list and status actions). Unknown identifier → stderr message and the same non-zero exit code the existing commands use for an unknown Instance.
- Q: Which Instances count as "running" (refused) versus reopenable? → A: **Default** (001 crash detection, FR-1.6). An Instance is "running" when its record's state is Starting, Running, Halted, or Stopping **and** its recorded process is alive — the same liveness test `status` uses. Any other Instance (Stopped, Failed, Killed, or a record whose process is gone) is reopenable; a record left as Running by a crashed process is shown with the header state "Running (last recorded) — process no longer alive". Reopen reads through the non-writing read path: it runs no crash-detection write, takes no Instance lock, and changes no file under the data directory (instance record, trail, oplog, market store, checkpoint), verified byte-for-byte (SC-008).
- Q: Which modes may be reopened? → A: **Derived** (FR-9.19, scope). Paper Instances. Backtest Instances do not exist yet; when they do they reuse the same action. The action never refuses on mode alone in this feature, because only paper Instances can exist.
- Q: Does a reopened dashboard contact the exchange to value an open position? → A: **Default** (FR-030, SC-008 "zero exchange requests"). No. It makes no network request of any kind other than serving its own loopback port. All figures are the last stored values and are labelled "final stored state, as of <UTC time of the last record>". An open simulated position shows its last recorded valuation with that label, never a recomputed one.
- Q: Where does the chart on a reopened dashboard get its candles? → A: **Derived** (002 market store: closed candles are kept in `candles-<interval>.jsonl` and never removed). The last 200 stored closed candles of the Instance interval ending at or before the Instance's stop time. Gaps in the stored series are drawn as gaps and named in text ("no candles stored from 10:15 to 11:00 UTC"); nothing is interpolated.
- Q: What does the activity feed show on page open mid-run and on a reopened dashboard? → A: **Default** (FR-9.5). The running Instance keeps the latest 200 activity events in memory (not a new stored record); a page that opens mid-cycle first receives that backlog, then live events, so the current cycle is never shown partially without saying so. Events from before the Instance process started are not shown in the feed (they are reachable through Decision Records). A reopened dashboard shows no live feed; in its place it says "Instance stopped — no live activity" and links to the latest Decision Record.
- Q: Which price values the position (current value, unrealized result, distances)? → A: **Derived** (006 position snapshot values the position at the latest best bid). Current value = quantity × latest best bid; unrealized result = quantity × (best bid − average entry); distance to stop/target = (target or stop − best bid), also as a percentage of the best bid. The panel labels the price as "valued at best bid". With no best bid yet, these figures show "not available — no price received yet", never zero.
- Q: What is "maximum loss" and "share of Instance capital" on the Decision Record summary? → A: **Derived** (005 FR-012 risk per trade, sizing: loss at the stop after expected fees and slippage on both legs, ÷ Instance capital). Maximum loss is the risk-per-trade measured loss stored in that cycle's Policy Engine inputs, and the share is that rule's stored measured value (maximum loss ÷ the stored Instance capital). For a cycle whose entry was rejected, the summary shows the figure as "would have risked <amount> (<share>) — not taken". For a no-action cycle (no proposal) the summary says "no trade proposed — nothing at risk". For a record whose cycle decided an exit or a position action, the summary shows the result of that action and the maximum loss of the position's entry record with a link to it.
- Q: What does the risk panel show for rules measured only when a proposal is evaluated (risk per trade, position value, reward-to-risk, stop band, and similar per-action rules)? → A: **Default** (FR-9.6). The measured value and result of the most recent evaluation, labelled with the time and a link to that cycle's Decision Record ("last proposal at 10:15 UTC"). Before any proposal has been evaluated they show "not measured yet — measured when a trade is proposed". Instance-level rules (entries today, cooldown, consecutive losses, daily loss, drawdown, halts) show the current value from the Instance Risk State.
- Q: How exactly is closeness computed? → A: **Default** (refines the specify-session rule). For a **maximum** limit L with measured value v (both ≥ 0): fraction = v ÷ L; "well inside" when fraction < 0.80, "close" when 0.80 ≤ fraction and the limit is not breached, "tripped" when the rule fails under 005's inclusive bounds (a value exactly at a maximum passes, so it is "close", not "tripped"). For a **minimum** limit M (for example reward-to-risk ≥ 1.5): "tripped" when v < M, "close" when M ≤ v < 1.25 × M, "well inside" when v ≥ 1.25 × M; the bar shows v against 2 × M, capped. For **time-based** limits (cooldown) the status is "tripped" while active with the remaining time in text, otherwise "well inside". For **count** limits (entries today, consecutive losses) the maximum-limit rule applies to the counts. The fraction is computed with exact decimals from the stored values; the dashboard computes no money figure (FR-010).
- Q: Which host names does the dashboard accept? → A: **Default** (NFR-3.3; 001 binds `127.0.0.1` only). `Host` must be exactly `127.0.0.1:<port>` or `localhost:<port>` for the dashboard's own port; anything else (including a missing `Host`, another port, `0.0.0.0`, or any other name) is answered with 421/403 and no record content, for every method. A state-changing request additionally requires an `Origin` (or, when absent, `Referer`) equal to one of those two origins **and** the per-session secret; failing either check → 403 and no change. The per-session secret is random, generated per dashboard process, at least 128 bits, delivered only inside the dashboard's own pages, and never written to logs or records.
- Q: How is an integrity-check failure shown? → A: **Default** (003 verify, FR-032). The dashboard runs the audit trail verification on load (and, for a running Instance, keeps 003's incremental head check). If it fails, every page shows a header warning "record integrity check failed at entry <n>" with the `actrader verify` command to run; each Decision Record at or after the first failing entry shows the same warning in its summary. Records are still shown, never hidden or repaired.
- Q: How are the trades list and "result today" bounded and defined? → A: **Default**. The trades list shows all trades of the Instance newest first, 50 per page with "older" navigation; each row links to the entry record and, when different, to the exit record. "Result today" is the realized plus unrealized result since 00:00 UTC, the same UTC day as 005's daily reset and identical to the `status` figure.
- Q: How is the "2 seconds behind" bound verified on a reopened dashboard? → A: **Default**. It does not apply: a reopened dashboard has no live source, shows no disconnected banner for lack of heartbeats, and instead shows the permanent "final stored state" label (Story 5 scenario 6). The 5-second disconnected rule applies only to pages of a running Instance and to a page whose server has gone away.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Watch a paper Instance live from one page (Priority: P1)

The Operator opens the address a paper Instance printed at start. A header always shows the exchange, pair, interval, mode, and Instance state; paper is labelled "SIMULATED — paper trading" in words, not only colour. The page shows a candle chart with the position's entry, stop, and target as lines and past entries and exits as markers, the current position (quantity, average entry, current value, unrealized result, distance to stop and target), open orders, and the Instance's capital. Everything updates on its own, within 2 seconds of the Instance's own state, and the time of the last market data is always visible with a clear stale or disconnected indicator.

**Why this priority**: This is the feature's reason to exist: JTBD-1/J-5 "see a working dashboard" and the Operator's only window into a paper Instance. Without it Stories 2–4 have nothing to hang from.

**Independent Test**: Start an Instance on fake market data with a scripted entry, then open the page. Confirm header fields, simulated label, candles, lines, markers, position figures, open orders and capital match the Instance's own `status` output. Script a fill and a price move and confirm the page changes within 2 seconds without a reload; script a feed stop and confirm the stale indicator and the "last market data" time.

**Acceptance Scenarios**:

1. **Given** a running paper Instance with no position, **When** the Operator opens its address, **Then** the header shows exchange, pair, interval, mode, and state, with the text "SIMULATED — paper trading", and the chart shows the most recent candles with no position lines.
2. **Given** an open position, **When** the page is open, **Then** the chart shows lines for entry, stop, and target (the stop and target only when set), and the position panel shows quantity, average entry, current value, unrealized result, and the distance to the stop and to the target both as a price difference and as a percentage of the current price.
3. **Given** an open page, **When** a fill is recorded by the Instance, **Then** the page shows the new position and a marker for the fill within 2 seconds, with no manual refresh.
4. **Given** one or more resting orders, **When** the page renders, **Then** it lists each open order with purpose (entry, stop, target), side, price, quantity, filled quantity, and status; with none, it says there are no open orders.
5. **Given** the Instance's market data is reported as stale, **When** the page renders, **Then** the header shows the time of the last received market data, a "market data stale" indicator with the reason, and the page still shows the last known figures marked as such.
6. **Given** the Instance's capital allocation, realized results, and open position, **When** the page renders, **Then** capital shows allocation, free cash, reserved cash, equity, and result today, matching the Instance's `status` output to the cent.

---

### User Story 2 - Read a Decision Record as a story (Priority: P1)

The Operator selects a marker on the chart (or a record in the list) and a Decision Record page opens. It reads top to bottom as a narrative: what the market looked like (snapshot summary), what each agent reported, what was proposed, who objected, what each Policy Engine rule measured and decided — one line per rule with its limit and the measured value in plain words — the orders and fills that followed, and the eventual result. A reader with no trading background can state why the trade was taken and what the maximum loss was.

**Why this priority**: JTBD-4 and the product's explainability promise (SM-4). A dashboard that shows state but not reasons fails the Operator's main job.

**Independent Test**: Use a stored record of a completed trade (entry, stop fill) built by the fake pipeline. Open its page. Confirm every section appears in the narrative order, every Policy Engine rule is listed with limit, measured value, and pass/fail, and a "why this trade" summary and a "maximum loss" figure appear in the first screen. Ask a reviewer with no trading background to answer "why was it taken?" and "what could be lost at most?" using only the page.

**Acceptance Scenarios**:

1. **Given** a record whose cycle ended in an entry, **When** the page opens, **Then** sections appear in this order: summary (outcome, one-sentence why, maximum loss in quote currency and as a share of Instance capital), snapshot summary, agent reports (each with role, view, confidence, reasoning, and what would change its mind), proposal (entry, stop, target, size, and the system-computed order value), objections (the Risk Manager's verdict and concerns), Policy Engine results, orders and fills, and result.
2. **Given** an exit marker is selected, **When** the Decision Record page opens, **Then** it shows every rule's result for that cycle, each with rule name, limit in force, measured value, and pass or fail with a plain-language explanation.
3. **Given** a rule failed in a cycle (an entry rejected), **When** the page opens, **Then** the failing rule is highlighted in text ("FAILED") and the summary states the action was not taken and why; sections for orders and fills say none occurred.
4. **Given** the trade has not finished, **When** the page opens, **Then** the result section says the position is still open and shows its current unrealized result as a live figure that updates like the Instance view.
5. **Given** a trading term (stop, target, slippage, drawdown, reward-to-risk, and every limit name on the page), **When** the Operator focuses or hovers it, **Then** a one-to-two-sentence plain-language explanation appears; the same text is reachable without a pointing device.
6. **Given** a record in which an agent's text contains markup, a link, or an instruction, **When** the page opens, **Then** the text is shown literally as plain text and nothing in it is executed or followed.

---

### User Story 3 - Follow the current cycle and the risk limits as they happen (Priority: P2)

While a cycle runs, a live activity feed lists which agent is working, each agent's output as it completes, the proposal, the verdicts, the Policy Engine result, and the outcome. A risk panel lists each limit, its measured value, and how close it is to tripping, so the Operator can see why an entry would or would not be allowed before a cycle ends. A halt is shown as a banner with its cause, the measured value, the limit, and how it resumes.

**Why this priority**: It makes the system's reasoning visible in real time (JTBD-4) and shows guardrails working (JTBD-2), but the Operator can already follow results through Stories 1 and 2.

**Independent Test**: Run a scripted cycle with fake agents and confirm the feed shows the working agent, then each output as it completes, in order, ending with the outcome, within 2 seconds of each event. Set limits and risk state so one limit is at 85 % and one is tripped; confirm the risk panel text for each. Trip the daily loss halt and confirm the banner.

**Acceptance Scenarios**:

1. **Given** a cycle in progress, **When** an agent starts and completes, **Then** the feed shows "working" for that agent, then its output summary with a link to the full report, in the order the events occurred.
2. **Given** a completed cycle, **When** the feed shows its end, **Then** it shows the outcome (entry, position action, or no action) with the reason and a link to its Decision Record.
3. **Given** the Policy Engine's limits for the Instance, **When** the risk panel renders, **Then** each limit shows a plain-language name, the limit in force, the measured value, and a closeness bar with a text status; a limit at 85 % of its bound shows "close", and a tripped one shows "tripped" in text.
4. **Given** an active halt, **When** any page of the Instance renders, **Then** a banner shows the halt's cause, the measured value, the limit, since when, and the resume condition (automatic at the daily reset, or by the Operator with acknowledgement), and states that exits and stops keep working.
5. **Given** a measurement that is unavailable (for example fewer than the candles a rule needs), **When** the risk panel renders, **Then** that rule shows "not measured yet" with the reason and is not omitted.

---

### User Story 4 - Never see a blank, misleading, or silently outdated page (Priority: P2)

Whatever the Instance is doing, the page says so. Right after start it shows when the first cycle will run. With no trades yet it explains that "no action" cycles are normal and links to the latest record. While loading it shows a skeleton of the view. When the link to the Instance drops, a banner marks the shown state as stale and disables the interactive controls. A stopped Instance's page is read-only and shows its final state and what remains open.

**Why this priority**: A trader-in-training trusts what a page says; an empty or frozen page that looks live is the worst failure for a dashboard (EC-7.1–EC-7.5). It does not add information, so it follows the main stories.

**Independent Test**: With an injected clock, start a 15-minute Instance at 10:07 UTC and confirm the page says the first cycle runs at 10:15 UTC with a countdown; complete cycles with no entry and confirm the explanation and link; block responses and confirm the skeleton and then the stale banner after 5 seconds; stop the Instance and confirm the read-only final view.

**Acceptance Scenarios**:

1. **Given** a 15-minute Instance that has just started, **When** the page opens, **Then** it states the time of the first cycle, a countdown, and what will happen then (the agent team looks at the market and decides to enter or take no action).
2. **Given** one or more completed cycles all ending in "no action", **When** the Instance view renders, **Then** it explains that "no action" is a normal and frequent outcome and links to the latest Decision Record.
3. **Given** the page is loading its first data, **When** the response has not arrived, **Then** it shows a skeleton of the view's panels (never a blank page) and, if known, the time of the last data.
4. **Given** an open page, **When** the connection to the Instance drops (nothing received for 5 seconds), **Then** a banner states the shown state is stale since a stated time, figures are labelled "last known", and interactive controls are disabled; when the connection returns the banner clears and the page shows current state without a reload.
5. **Given** a stopped Instance, **When** its page is shown (reopened per Story 5), **Then** it is read-only, shows the final state, the reason for stopping, and the position, stop, and target that remain, stating that the simulated position remains open and is no longer monitored.
6. **Given** a record or Instance the page cannot load, **When** the request fails, **Then** the page says what happened, what the system did (nothing changed), and what the Operator should do, and offers a way back to the Instance view.

---

### User Story 5 - Reopen a stopped paper Instance read-only, and keep the dashboard private (Priority: P2)

After an Instance stops, the Operator can still review everything it did by running a command that serves its stored records read-only on the local machine. Whenever a dashboard is running, only this machine can reach it, and no web page the Operator happens to have open can make it change anything.

**Why this priority**: The Operator's learning happens after the trade, often after the Instance has ended (FR-9.19); privacy and cross-site protection are Constitution VII obligations that must exist before any later feature adds an action.

**Independent Test**: Stop an Instance that holds a position; run the reopen action and confirm the address works, the pages match the final state, nothing in the stored records changes (byte-for-byte), and no exchange request is made. From a second host name and from a second origin, send read and state-changing requests and confirm refusal.

**Acceptance Scenarios**:

1. **Given** a stopped paper Instance with records, **When** the Operator runs `actrader dashboard <INSTANCE_ID>`, **Then** the program prints a loopback address, serves the Instance view and every Decision Record read-only, and keeps serving until interrupted.
2. **Given** a running Instance, **When** the Operator runs the reopen action for it, **Then** the program says the Instance is running, prints its own dashboard address, and serves nothing new.
3. **Given** an identifier that does not exist, **When** the Operator runs the reopen action, **Then** the error stream says so and the exit code is non-zero.
4. **Given** the dashboard of any Instance, **When** another machine on the network requests it, **Then** the connection is refused or unreachable.
5. **Given** a web page from another origin open in the Operator's browser, **When** it submits a state-changing request to the dashboard, **Then** the request is refused with no change, and a request with a foreign host name is refused for reads too.
6. **Given** the reopened dashboard, **When** the Operator looks for any action that changes state, **Then** none exists, and all Instance-view live figures are labelled as the final stored state.

---

### Edge Cases

- **Instance halted** (EC-7.6): banner on every page with cause, measured value, limit, since-time, and resume condition; entries are shown as blocked; exits and the stop still shown as working.
- **Instance stopped with an open position** (EC-7.5): the page shows that the simulated position remains open and is no longer monitored, with its stop and target as last recorded.
- **Decision Record not found or not yet written** (a marker for a cycle still running): the page says the record is not finished and offers the live feed; it does not show an error page.
- **Record partially unavailable** (an agent failed, no data, or a section was not produced): the section shows that state in words ("Sentiment analyst: no data — news unavailable") and the narrative order is unchanged.
- **Approval and Trade Review sections**: not available in this version; they are omitted from the narrative with no empty headings, and the page does not imply an approval happened.
- **Many markers close together**: markers on one candle group into one marker listing each trade; selecting offers each record.
- **Position opened before the chart's 200-candle window**: the entry marker is outside the chart; the trades list still lists it, with a link to its record.
- **Very long agent reasoning**: shown up to the stored bound with the stored truncation marker visible; the page never hides that text was truncated.
- **Money values**: shown with exact decimals at the pair's quote-currency precision; never rounded in a way that hides a loss (a loss shown as "0" while non-zero is a defect).
- **Time display**: all times are UTC with the zone written, plus relative wording ("3 minutes ago") where helpful.
- **Two browser tabs open on one Instance**: each updates independently; neither alters the Instance.
- **A page left open for hours**: continues to update without growth that slows it; the feed keeps the latest 200 events and links to older ones through records.
- **Browser without a pointing device or with a screen reader**: the status text, tooltips, and markers are reachable by keyboard; state is never conveyed by colour alone.
- **Dashboard port in use at reopen**: without `--port`, reopen takes an OS-assigned free loopback port and prints it; a `--port` that is busy gives a clear error on stderr and a non-zero exit.
- **No Internet during page use**: the pages work completely offline from the Operator's machine; nothing is fetched from third-party servers.
- **Instance record unreadable or corrupt** (reopen): the program reports which record, what it did (nothing served), and what to do, and exits non-zero.

## Requirements *(mandatory)*

### Functional Requirements

#### Header and general behaviour

- **FR-001**: Every dashboard page MUST show a persistent header with the exchange, pair, interval, mode, and Instance state (including halted and stopped). Paper and backtest modes MUST be labelled as simulated in words ("SIMULATED — paper trading") and not only by colour. (FR-9.2)
- **FR-002**: The header MUST NOT contain kill switches, approval controls, or any state-changing control in this feature; those arrive with their own features. (FR-9.2 scope, Scope boundary)
- **FR-003**: The pages MUST update without a manual refresh, with a delay of at most 2 seconds between an Instance state change and its appearance on an open page on a normal local connection. (FR-9.15, NFR-1.5)
- **FR-004**: The header MUST show the time of the last received market data and a distinct indicator when the data is stale (with the reason from the Instance's stale flag) and a distinct indicator when the Instance is disconnected. (FR-9.15, EC-7.4, 002)
- **FR-005**: Every dashboard page MUST be usable without loading anything from the Internet: all scripts, styles, fonts, and images are part of the Instance's executable. No third-party request MUST be made by a page. (Constitution V, NFR-6.2)

#### Instance view

- **FR-006**: The Instance view MUST show a candle chart of the most recent 200 candles of the Instance interval ending at the forming candle, with lines for the open position's entry, stop, and target, and markers for past entries and exits. Selecting a marker MUST open the Decision Record it maps to under the Clarifications mapping rule. (FR-9.3)
- **FR-007**: The Instance view MUST show the current position — quantity, average entry, current value, unrealized result (in quote currency and as a percentage), distance to stop, distance to target, all valued at the latest best bid and labelled "valued at best bid" — or an explicit "no open position" state. With no best bid received, valuation figures MUST read "not available — no price received yet", never zero. (FR-9.4, 006)
- **FR-008**: The Instance view MUST list open orders (purpose, side, price, quantity, filled quantity, status) and show Instance capital (allocation, free cash, reserved cash, equity, result today). (FR-9.4)
- **FR-009**: The Instance view MUST show a list of the Instance's trades (open and closed), newest first, 50 per page with "older" navigation, with entry time, exit time, result, and a link to each Decision Record (entry, and exit when different), so every marker has a non-graphical equivalent.
- **FR-010**: Figures on the Instance view MUST equal the Instance's own stored state and `status` output at the same instant; the page MUST NOT compute money figures differently from the Instance. (Constitution IV)

#### Activity feed and risk panel

- **FR-011**: The Instance view MUST show a live activity feed of the current cycle: which agent is working, each agent's output as it completes, the proposal, the verdicts, the Policy Engine result, and the outcome, in event order, with a link to the cycle's Decision Record. The running Instance MUST keep the latest 200 events in memory and send that backlog to a page when it opens, before live events. A reopened dashboard MUST show "Instance stopped — no live activity" with a link to the latest Decision Record instead of the feed. (FR-9.5)
- **FR-012**: The Instance view MUST show a risk panel listing every limit the Policy Engine holds for the Instance with its plain-language name, limit in force, current measured value, and closeness to tripping as both a bar and a text status ("well inside", "close", "tripped") computed per the clarify-session closeness rule (maximum: close at ≥ 80 % of the limit; minimum: close below 1.25 × the minimum; tripped only when the rule fails under 005's inclusive bounds; time-based: tripped while active with remaining time). Per-action rules MUST show the most recent evaluation with its time and a link to its record. A limit with no measurement MUST show "not measured yet" with the reason. (FR-9.6, 005)
- **FR-013**: When the Instance is halted, every page MUST show a banner with the cause, measured value, limit, since-time, and resume condition, and MUST state that exits and protective stops keep working. (EC-7.6, RP-5.5)

#### Decision Record page

- **FR-014**: A Decision Record page MUST present the cycle in this order: summary, snapshot summary, each agent's report, the proposal, objections, Policy Engine results rule by rule, orders and fills, and the eventual result. Sections without data for the record (approval, Trade Review) MUST be omitted rather than shown empty. (FR-9.8)
- **FR-015**: The summary MUST state the outcome, a one-sentence reason in plain language, and the maximum loss at the stop (after expected fees and slippage) in quote currency and as a share of Instance capital, both taken from the risk-per-trade rule's stored inputs and measured value for that cycle (not from an agent's statement). A rejected entry MUST show it as "would have risked … — not taken"; a no-action cycle MUST say "no trade proposed — nothing at risk"; an exit or position-action record MUST show the action's result and link to the entry record's maximum loss. (JTBD-4, RP-1.2, 005 FR-012)
- **FR-016**: The Policy Engine section MUST list every rule evaluated in that cycle with the rule name, limit in force, measured value, pass or fail in text, and the plain-language explanation stored with the result; failed rules MUST be marked in text and sorted first within the section. (FR-9.8, acceptance scenario 1)
- **FR-017**: The agent-reports section MUST show for each agent its role, view, confidence, reasoning (with the stored truncation marker if truncated), and what would change its mind; an agent with no output MUST show its state ("failed", "no data", "skipped") and the reason. Discrepancies between an agent's stated numbers and the computed values MUST be shown beside the report.
- **FR-018**: The orders-and-fills section MUST list each order and fill belonging to the record's trade with prices, quantities, fee, slippage, and time; the result section MUST show the realized result net of fees and, while the trade is open, the live unrealized result.
- **FR-019**: Every trading term and every limit name on the Instance view and Decision Record page MUST have inline plain-language help reachable by pointer, keyboard, and screen reader. (FR-9.12)
- **FR-020**: Text from agents, announcements, and any external source MUST be rendered as inert plain text: never interpreted as markup, script, or a command, and never turned into an active link. (Constitution I)

#### Empty, loading, disconnected, and stopped states

- **FR-021**: Before the first cycle completes, the Instance view MUST show the time of the first cycle and a countdown, or the market-data warm-up status when that is what delays it, and what will happen at that time. (EC-7.1)
- **FR-022**: When cycles have completed and no trade has occurred, the Instance view MUST explain that "no action" cycles are normal and link to the latest Decision Record. (EC-7.2)
- **FR-023**: While data is loading, every page MUST show a skeleton of its panels and the time of the last data when known; no page MUST ever render blank. (EC-7.3)
- **FR-024**: When nothing has been received from the Instance for 5 seconds, or the Instance has stopped, the page MUST show a banner that the shown state is stale since a stated time, label figures "last known", and disable interactive controls except links; the banner MUST clear without a reload when updates resume. (EC-7.4)
- **FR-025**: A stopped Instance's page MUST be read-only and show the final state, the stop reason, and what remains (an open simulated position, its stop and target) with the statement that it is no longer monitored. (EC-7.5, 006)
- **FR-026**: Every error shown on a page MUST state what happened, what the system did, and what the Operator should do. (Constitution VIII, NFR-7.4)

#### Access, privacy, and reopening

- **FR-027**: The dashboard MUST be served only on the local machine's loopback interface and be unreachable from other machines. Remote access is out of scope. (FR-9.17, NFR-3.2, Constitution VII)
- **FR-028**: The dashboard MUST refuse (no record content) any request whose `Host` is not exactly `127.0.0.1:<port>` or `localhost:<port>` for its own port, for reads and writes alike, and MUST refuse with 403 and no change any state-changing request whose `Origin` (or, absent that, `Referer`) is not one of those origins or that lacks the per-session secret (random, ≥ 128 bits, per dashboard process, delivered only in its own pages, never logged or recorded). (NFR-3.3, Clarifications)
- **FR-029**: This feature MUST NOT expose any state-changing action; a test-only state-changing request MUST be used to prove FR-028 so later features can rely on it. (Scope boundary, FR-9.16 deferred)
- **FR-030**: The program MUST provide `actrader dashboard <INSTANCE_ID> [--port <1024-65535>]`, which reopens a non-running paper Instance's dashboard read-only from its stored records on a loopback port (OS-assigned unless `--port` is given), prints the `http://127.0.0.1:<port>/` address on stdout, serves until interrupted (exit 0), never starts trading, places no order, makes no exchange or other outbound network request, runs no crash-detection write, and changes no file in the data directory. Figures MUST be labelled "final stored state, as of <UTC time>". It MUST refuse (explaining, with the running dashboard's address) when the Instance is running under the `status` liveness test, and MUST fail with a message on the error stream and a non-zero exit code when the Instance is unknown, its records cannot be read, or a `--port` is busy. (FR-9.19, NFR-8.4)
- **FR-031**: The dashboard MUST NOT display, log, or transmit any secret (API key, credential) or the secret store's contents. (Constitution VII)
- **FR-032**: The dashboard MUST treat the records it reads as append-only and tamper-evident sources: it MUST NOT write to them, and a failed audit trail verification MUST show a header warning on every page naming the first failing entry and the `actrader verify` command, and every Decision Record at or after that entry MUST carry the same warning in its summary; records are still shown, never hidden or repaired. (Constitution VIII, 003)

### Key Entities *(include if feature involves data)*

- **Instance View State**: The set of figures the Instance view shows at one instant: header fields, market-data freshness, position, open orders, capital, risk panel entries, current cycle events, active halts, connection state.
- **Chart Marker**: A past entry or exit on the chart; links a fill (or a group of fills on one candle) to the Decision Record it opens.
- **Activity Event**: One step of a cycle shown in the feed: agent start, agent output, proposal, verdict, Policy Engine result, outcome; with the cycle it belongs to.
- **Risk Panel Entry**: One Policy Engine limit with its name, limit in force, measured value, closeness fraction, and status text.
- **Decision Record View**: The narrative form of one stored Decision Record, composed of its summary, snapshot summary, agent reports, proposal, objections, rule results, orders and fills, and result.
- **Connection State**: Connected, stale data, or disconnected, with the since-time and the time of the last market data.
- **Session Secret**: The per-session value the dashboard issues to its own pages and requires on any state-changing request.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: After the Operator opens the dashboard address of a running paper Instance, the page shows the header, chart, position state, capital, and risk panel in under 2 seconds on an ordinary computer, and never shows a blank page while loading.
- **SC-002**: 95 % of Instance changes (fill, position change, agent output, halt, market-data state) appear on an open page within 2 seconds, and 100 % within 5 seconds, measured over a scripted run of at least 100 events.
- **SC-003**: In a review with at least 5 people who have no trading background, at least 4 can, using only a Decision Record page, correctly state why the trade was taken and what the maximum loss was, in under 3 minutes each.
- **SC-004**: For every trade made by a paper Instance in a scripted 7-day run, 100 % of its entry and exit markers open a Decision Record page that lists every Policy Engine rule evaluated in that cycle with its measured value and result.
- **SC-005**: When the connection to the Instance is cut, the stale banner appears within 6 seconds of the cut in 100 % of runs, and the figures remain labelled "last known" until updates resume; no page ever shows a stale state as current.
- **SC-006**: For a 15-minute Instance started at a known time, the first-cycle time stated on the page is exactly the close of the current candle in 100 % of runs, and the countdown agrees with the clock to within 2 seconds.
- **SC-007**: A request from another machine, with a foreign host name, or from another web origin changes nothing and returns no record in 100 % of attempts across a test set of at least 20 hostile requests.
- **SC-008**: Reopening a stopped paper Instance leaves its stored records byte-for-byte unchanged and issues zero order or exchange requests, in 100 % of runs.
- **SC-009**: Money figures on the pages equal the Instance's own `status` and stored records to the last decimal in 100 % of sampled comparisons; no loss is displayed as zero.
- **SC-010**: A page left open for 8 hours with a busy Instance keeps updating within the 2-second bound with no growth in the page's memory beyond the bounded feed and chart window.

## Assumptions

- **Scope**: Only the Instance view and Decision Record pages, plus the read-only reopen action. No Account view, approvals, kill switches, manual close, settings changes, performance analytics, costs, lessons, Explainer, or remote access. Live mode does not exist yet; the pages label paper and backtest as simulated and are built so live mode can be labelled unmistakably later.
- **Data source**: Everything shown is read from the Instance's own state and its stored, append-only records (001–006); the dashboard computes no money figure itself (FR-010). Candles on a reopened (stopped) dashboard are the last 200 closed candles in 002's market store ending at or before the stop time; gaps are drawn as gaps and the missing period is named in text, never interpolated.
- **Approval and Trade Review**: Not produced by any earlier feature, so the narrative omits them. When later features add them, they slot into the Decision Record order of FR-9.8 without changing this feature's pages.
- **Interface choices**: A modern desktop web browser on the Operator's machine is assumed. Phone-width layout (FR-9.18) is deferred to the feature that adds approval and kill switch controls, since those are what it protects.
- **Update cadence**: The Instance publishes state changes as they occur and a heartbeat at least once per second; the 2-second and 5-second values are defaults of this feature and are constants, not Operator settings.
- **Language**: Plain-language help and labels are English; the trading terms glossary (`10-glossary.md`) is the source for wording.
- **Concurrency**: Any number of local browser tabs may watch one Instance; viewing never changes the Instance's behaviour or cost.
- **Dependencies**: Requires the stale flag and last-received times (002), the Instance Risk State and rule results (005), and positions, orders, fills, and results (006). A missing earlier artefact for a record is shown as "not recorded" and never fabricated.
