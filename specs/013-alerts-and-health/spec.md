# Feature Specification: Alerts, Notifications, and Health Panel

**Feature Branch**: `feature/013-alerts-and-health`

**Created**: 2026-12-30

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/002-operator-control/005-alerts-and-health.md (id 005, alerts-and-health)": The Operator no longer has to keep the dashboard open: the product tells them when something needs attention, through the dashboard and one outbound notification channel, and shows the health of everything the Instance depends on.

**Source requirements**: FR-10.1 to FR-10.7, INT-4, NFR-7.2, NFR-7.4, NFR-4.5, NFR-3.1 (credentials only in the secret store), NFR-3.3, NFR-3.10, DM-20, J-11, EC-2.10, EC-3.9, EC-3.11, EC-3.15, EC-4.3, EC-5.1, EC-5.4, RP-5.5 (halts), RP-6.6, RP-7.3, RP-8.4, D-5

**Prerequisites**: 002-operator-control/004-ai-spend-controls (012: spend warning, halt and cap records), and through it 011 settings and profiles, 010 kill switch and manual control, 009 approval gate, 007 instance dashboard, 005 policy engine, 003 audit trail.

## Clarifications

### Session 2026-12-30 (specify)

No item below needed an Operator answer; each is derived from a cited source or is a recorded, testable default.

- Q: What kinds of alert exist and what severity does each have? → A: **Derived** (FR-10.1). **Action required**: approval pending, unprotected position, unreconciled state, kill not confirmed, entry halted by insufficient balance after an Operator transfer, pair trading suspended with a position open. **Warning**: any halt (policy, spend, clock, other), a limit above 80 % used, stale data, exchange degraded, spend cap near or reached, 30-day spend above the warning threshold, an agent's attempt to change a limit (EC-2.10), a notification-channel delivery failure. **Info**: entry, exit, backtest finished, daily summary. A type has exactly one fixed severity in this version; the Operator does not re-grade types. The "Lesson pending" Info type of FR-10.1 is not raised here because Lessons arrive in a later feature.
- Q: What is an "ongoing condition" for duplicate suppression? → A: **Derived** (FR-10.7). A condition is identified by its alert type, its Instance (or account), and its subject (for example the data source, the limit, or the position). While a condition is active, a second occurrence raises no new alert and sends no new notification. The existing alert shows how many times the condition was seen and when last. The condition clears when the system next observes it absent (see the per-type rules in FR-007).
- Q: What does "limit above 80 % used" mean? → A: **Default** (FR-10.1, brief). *(Narrowed in the clarify-review session: only Instance daily loss and Instance drawdown; the daily AI spend cap is covered by the spend-cap type.)* Of those limits, the used share is at or above 80 %, crossing from below. It clears when the share is below 80 % again. Whether a limit is "used" is computed from stored risk state, never from agent output.
- Q: When is data "stale", and what is the ten-minute rule? → A: **Default** (brief scenario 1, EC-5.1). Stale means the Instance's market data has not advanced beyond the data-freshness tolerance already defined by 002 and 005 (the tolerance that fails entries). The Warning is raised once the Instance has been in that state for ten continuous minutes (a fixed product value in this version) and not before; shorter gaps raise nothing. One recovery notice follows when fresh data is next received. A gap that begins, ends, and re-begins within the window restarts the ten minutes.
- Q: What is a recovery notice? → A: **Derived** (FR-10.7). An Info-severity record linked to the cleared alert, stating what cleared and for how long it lasted. It is sent to the outbound channel only if the original alert was sent (an alert that never reached the severity threshold or never left the machine has no recovery notice sent). It is always shown in the alert centre against the original alert.
- Q: What does "acknowledged" mean and which alerts can be acknowledged? → A: **Derived** (FR-10.2). Acknowledgement is an Operator dashboard action, recorded as an Operator Action, that marks an Action-required alert as seen without clearing the condition. An acknowledged alert leaves the "needs attention" list but stays in the history and keeps suppressing duplicates while the condition lasts. A condition that clears resolves its alert automatically. Warning and Info alerts need no acknowledgement and may be dismissed from the visible list by the Operator (still kept in history).
- Q: Does a repeated reminder exist for an unacknowledged Action-required alert? → A: **Default** (EC-4.3 "repeat action-required alerts until acknowledged"). Yes. An Action-required alert not acknowledged or resolved is re-sent to the outbound channel every 15 minutes (a fixed value in this version), each marked as a reminder, until acknowledged or resolved. Reminders do not create new alert records and are not counted as duplicates.
- Q: Which notification channel? → A: **Default** (INT-4 "one channel", Constitution IV "own trait"). The channel sits behind its own trait. Version 1 ships one implementation: an HTTPS message post to an Operator-supplied destination address (a webhook-style channel accepted by common chat and push services). The destination address is treated as a credential: held in the local secret store (written by the Operator, never by the product; see clarify-review session), shown only as a masked tail, never logged, never put in records. Further channel kinds are later work and need no behavioural change here.
- Q: What is the minimum-severity setting? → A: **Derived** (FR-10.3). *(Scope and persistence set by the Operator answer to Q1: one persisted account-level value, see FR-016.)* One setting: Info, Warning, or Action required; default Warning. Alerts below it are shown in the dashboard only. Changing it follows the 011 settings mechanism (stored at once, recorded as an Operator Action with previous and new values, request-forgery protected). Lowering it is a loosening of notification noise only and needs no risk-loosening confirmation, because it changes no risk limit.
- Q: What does "delivery is retried with backoff and never blocks trading" mean testably? → A: **Derived** (INT-4, NFR-4.5, FR-10.4). Sending happens off the decision path: no cycle, order, stop, exit, halt, or kill waits for, or is delayed by, a send, a retry, or a channel outage. Failed sends are retried with growing waits (30 s, 1 min, 2 min, 5 min, then every 10 min) for at most 24 hours, after which the notification is marked "not delivered" and stops retrying. Notifications pending retry are kept in order of severity then age; when the channel recovers, a backlog sends newest Action-required first. The queue is bounded (500 entries); on overflow the oldest Info items are dropped and the drop is recorded and shown.
- Q: What is shown for a delivery failure? → A: **Derived** (FR-10.4, NFR-7.4). The dashboard notification-status area and the affected alert show: the failure (reason in plain language, never the destination address), the time of the first and last attempt, the number of attempts, when the next retry is due, and the instruction ("Check the destination address and that the service is reachable; send a test notification"). A channel unreachable for more than 15 minutes raises one Warning alert (it appears in the alert centre only, since the channel is the thing that is down) and a recovery notice goes out when it works again.
- Q: What can a notification contain? → A: **Derived** (FR-10.5, NFR-3.1, D-5). Only: severity, alert type and plain description, Instance label (name, mode, pair), time, and a dashboard link. An approval notification adds the proposal summary (side, pair, quantity, intended entry, stop, maximum loss in quote asset) and a link to the Approval Request; there is no approve, reject, or reply path from the channel. Never included: credentials, destination address, session tokens, account balances or total equity, order identifiers, or agent free text beyond the system-written description. The maximum-loss figure and proposal quantities are not balances; the total free balance and allocation are excluded. A guard checks every outbound message against these exclusions before sending, and a message that would break them is not sent and is recorded as a defect warning.
- Q: What is the dashboard link? → A: **Default** (007 loopback binding). A link built from the dashboard's configured base address (default: the local loopback address and port). When remote access is configured, the configured external address is used. The link carries no credentials or tokens; opening it requires the normal dashboard sign-in.
- Q: What does the daily summary cover and when is it sent? → A: **Derived** (FR-10.6, J-11). One summary per account per UTC day at a fixed time (default 00:05 UTC for the previous UTC day; the Operator can change the hour), covering each Instance: result for the day (net of fees and AI cost) in the quote asset, number of trades opened and closed, halts raised and their reasons, AI and fee costs, and pending items (open positions, pending approvals, unacknowledged Action-required alerts, active halts). It is an Info alert, sent when the Info severity is enabled (and always shown in the alert centre). It contains no total balances. If the machine was off at the scheduled time, the missed summary is produced once on start and marked late. A day with no activity still produces a summary stating that.
- Q: What does the health panel show and at what granularity? → A: **Derived** (NFR-7.2). Per Instance: exchange connectivity (connected, degraded, disconnected, with the time of the last good contact), data freshness (age of the latest candle and of the real-time feed against tolerance), last reconciliation result and time, AI provider status (available, degraded, unavailable, based on recent request outcomes; for the subscription provider the last known result), notification status (channel configured or not, last successful send, pending retries, failures), clock offset against exchange time with the 1 s tolerance of RP-7.3, and request-limit usage (share of the exchange's published limit used in the current window, with a warning when high). Each item shows a status symbol and text (never colour alone), the figure, the time it was measured, and an explanation of what it means and what to do when not healthy. A stale or disconnected view follows 007.
- Q: When is exchange "degraded" and what is "request-limit usage high"? → A: **Default** (FR-10.1, EC-5.1). Degraded: requests to the exchange are failing or slow beyond fixed thresholds over the last five minutes (failure share at or above 20 %, or median response time above 5 s), or the real-time feed is down and polling is in use. Request-limit usage high: at or above 80 % of the exchange's published window limit, raising the same type of "limit above 80 % used" Warning for the subject "exchange request limit". These values are fixed in this version.
- Q: Is the health panel per Instance or per account? → A: **Derived** (NFR-7.2 "per Instance"; J-11). Shown on each Instance view; the account-wide parts (notification channel, clock offset, request-limit usage per exchange account) are the same figures repeated. A compact health summary also appears on the alert centre page.
- Q: What does a delivery result for the test notification show? → A: **Derived** (FR-10.4, brief scenario 3). The Operator presses "Send test notification". The test message is labelled as a test, carries no data from any Instance, and bypasses the minimum-severity setting but not the exclusion guard. The dashboard shows within 15 seconds one of: delivered (with time), failed (plain reason, what the system did, what the Operator should do), or still trying (it is not retried in the background beyond three quick attempts; the Operator presses again). A test never creates an alert and never appears in the alert centre; its result is recorded as an Operator Action and shown beside the channel setting.
- Q: What if no channel is configured? → A: **Default** (FR-10.3 "optionally", J-1). Everything works in the dashboard alone; the notification status says "No channel configured; alerts are shown in the dashboard only", and the startup summary says the same. No warning is raised for the absence of a channel.
- Q: How do alerts relate to the records already produced by earlier features? → A: **Derived** (009 to 012 "arrives with the alerts feature"). Earlier features recorded halts, banners, spend warnings, pending Approval Requests, kill confirmation status, and agent-attempt warnings as records. This feature reads those records (and their changes) and raises alerts from them; it does not change their meaning. Each alert links to the record it came from. Alerts are derived from stored records, so an alert missed during a restart is raised on start from the state found.
- Q: What happens to alerts across a restart? → A: **Derived** (Constitution II, VIII). Alerts, their acknowledgements, their clearing, their delivery states, and the pending-retry queue are stored. After a restart, active conditions are re-evaluated from stored state: those still true remain the same alert (no duplicate, no new notification), those no longer true are cleared and get a recovery notice, and new ones are raised. Time spent offline is shown as a gap in health history.
- Q: Does an alert ever change trading behaviour? → A: **Derived** (Constitution I, II). No. Alerting observes and reports. It has no handle on orders, stops, the Policy Engine, or the Approval Gate, and the Policy Engine, Approval Gate, Executor, and Position Monitor do not depend on it or on the channel. Text from agents, news, or announcements never forms alert text beyond system-written descriptions, and nothing received from the channel is read.
- Q: Who may see and act on alerts? → A: **Derived** (Constitution IX, 007). The single Operator through the dashboard. Acknowledging, dismissing, changing channel settings, and sending a test are state-changing actions protected as 007 requires. Reading the alert centre needs no extra action.

### Session 2026-12-30 (clarify review)

Items below supersede any earlier wording they contradict; the requirement text has been realigned. One material item was escalated (Q1) and is answered in the next session.

- Q: How is the destination address configured, given the product never writes the secret store? → A: **Derived** (INT-5 "read-only from the product's side"; 004 FR-029 "the product MUST NOT write the secret store"; Constitution VII). The Operator puts the destination in the existing owner-only `secrets.toml` under key `notification_destination`, or in the environment variable `ACTRADER_NOTIFICATION_DESTINATION` (secret store first, then environment, as 004). The product reads it at Instance start and again each time the Operator presses "Send test notification" (INT-5 "when the setup check runs"); it never accepts it from a dashboard form, a command-line parameter, or a configuration file. The settings page shows "configured (…last 4 characters)" or "not configured" plus the file and key to edit; there is no input field for it. A value that is not an `https://` URL is not used: the channel is reported "not configured: destination must start with https://", with the file and key, never the value. "Destination changed" / "removed" edge cases apply when a re-read finds a different or absent value.
- Q: What is sent on the wire, and what counts as delivered? → A: **Default** (webhook convention). One HTTPS `POST` per message with `Content-Type: application/json` and body `{"text": "<message>", "content": "<message>"}` (the same plain text in both fields, so the common chat-webhook formats accept it), TLS via the existing `rustls` stack (Constitution V), 10 s timeout per attempt, no redirects followed. Any 2xx response = "accepted by the destination". Every other outcome (network error, timeout, non-2xx including 429) is a failed attempt retried on the FR-018 schedule; the plain reason shown is one of "could not connect", "timed out", "refused by the destination (HTTP <code>)", "rate-limited by the destination". The response body is never read into records or shown.
- Q: The channel-unreachable Warning is never sent (the channel is down), yet a recovery notice "goes out"; how does that fit the "recovery only if the original was sent" rule? → A: **Default** (FR-10.4, FR-10.7 intent: the Operator must learn notifications were missed). The channel-failure Warning is the single exception: when a send next succeeds, one recovery notice is sent stating the outage start, its duration, and how many notifications were delayed, withdrawn, or marked not delivered meanwhile, sent before the backlog. All other types keep the rule.
- Q: What happens to 15-minute reminders while the channel is down? → A: **Default** (no-alert-storm intent, FR-10.7). At most one reminder per alert is pending in the queue; a newer reminder replaces the queued one (its time updated). A backlog therefore never holds more than one reminder per unacknowledged Action-required alert.
- Q: Which limits count for "limit above 80 % used"? → A: **Default** (FR-10.1 intent: warn before a limit trips a halt; RP-2.5 makes "open-position count" always 1 of 1). Only limits whose reaching halts the Instance and that are tracked per Instance in this version: Instance daily loss (RP-5.1) and Instance drawdown (RP-5.2). Used share = measured value ÷ limit, from stored risk state. Per-trade gates (risk per trade, position value cap, liquidity, entries per day) and the open-position count are not "used" limits and raise nothing. The daily AI spend cap is covered only by the **spend cap near or reached** type (no second alert for the same cap): "near" = today's spend at or above 80 % of the daily cap, crossing from below; "reached" = at or above 100 % (one alert episode whose description updates from near to reached; it clears at the daily reset or when spend is below 80 %). Account daily loss/drawdown arrive with account-level limits. Request-limit usage keeps its own subject ("exchange request limit") as stated earlier.
- Q: What is the daily summary's "result"? → A: **Default** (RP-5.1, RP-5.7, 012). Per Instance, for the UTC day: equity change = realized result of trades closed that day + change in unrealized result of the open position since the start of the day, both net of exchange fees (the same measure RP-5.1 uses), then AI spend of that day (012 usage records, known costs; unknown-cost count shown, never zero-filled), then **result = equity change − AI spend**. All three figures are shown, in the quote asset, exact decimals. Instances listed: every Instance with any process time, trade, halt, cost, or pending item that day. Changing the summary hour keeps minute :05 (summary at HH:05 UTC for the previous full UTC day).
- Q: Is dismissing a Warning or Info alert an Operator Action, and does it affect counts? → A: **Default** (DM-21 "every Operator-initiated change"). Yes, recorded and request-forgery protected. Dismissal only hides the alert from the default list ("Dismissed" filter shows it); an active dismissed Warning still counts in FR-013 active counts and still suppresses duplicates. Dismissal never sends anything.
- Q: What happens to Instance-dependent conditions when an Instance stops? → A: **Default** (FR-10.7, 001 stop). Instance conditions measured only while the Instance runs (stale data, exchange degraded) end at a graceful stop with clearing reason "Instance stopped". Account-scoped run-time conditions (request-limit, clock offset, channel failure) end only when the last Instance stops, with reason "no Instance running" (Q1 answer). their recovery notice (only if the original was sent) says so. Conditions derived from stored state (unprotected position, unreconciled state, kill not confirmed, active halts) stay active across the stop and are re-evaluated at the next start (FR-009). Pending Approval Requests are cancelled by stop per existing rules, so their alert resolves.
- Q: What are the AI provider health thresholds, and does AI loss raise an alert? → A: **Default** (mirrors the exchange rule). Over the last five minutes of gateway requests: **degraded** when the failure share is at or above 20 % or median response time is above 60 s; **unavailable** when the last 3 requests all failed; otherwise available; "no recent requests" shows the last known result and its time. Health panel only: no AI-provider alert type is added (FR-10.1's list is closed; loss of the AI provider already holds entries without operator action, NFR-4.5).
- Q: When is "kill not confirmed" raised? → A: **Derived** (010 Clarifications, RP-6.6). When 010 records a flatten verification as unconfirmed (first failed verification), with subject the Instance; it clears when 010 records confirmation (including the dust case). Kill with "keep positions" raises nothing.
- Q: Types whose source feature does not exist yet (backtest finished, unreconciled state in a paper-only build)? → A: **Default** (Constitution IX). The types are defined with their severity, subject and clearing rule; they are raised from their source records once those records exist. FR-035 coverage for them uses stored fixture records. In paper mode the health item "last reconciliation" shows "not applicable in this mode".
- Q: How often are seen count and last-seen stored, given append-only records? → A: **Default** (storage convention). Seen count and last-seen are appended at most once per minute per active alert and always at clearing; the in-memory value is shown live. An evaluation does not append a record when nothing else changed.
- Q: Test notification timing? → A: **Default** (FR-022 "within 15 seconds", three quick attempts). Three attempts, 4 s timeout each, 1 s apart; the result is shown as soon as one succeeds or all three fail; total ≤ 15 s.
- Q: What does "since last visit" count from? → A: **Default**. The time the Operator last opened the alert centre, stored as a plain timestamp (not an Operator Action); first visit counts from the start of the record store.

### Session 2026-12-30 (Operator answer)

- Q1: Who owns alerting, delivery, and the daily summary when several Instance processes run at once? → A: **Operator answer: option B, account-shared with a single sender.** Alerts, the notification queue, and the notification settings live in one account-level store under the data directory (the state directory, beside `instances/`), shared by every Instance process of that data directory. Exactly one running Instance process, the one holding the account sender lock, delivers notifications, raises the account-level alerts, and produces the per-account daily summary. If it stops, another running Instance takes over. Minimum severity and summary hour are persisted account-level values, changed from any dashboard and kept across starts. Nothing is sent while no Instance runs. The requirement text is realigned as follows. Details marked **Default** are conventional choices filled in under this answer:
  - **Who writes alerts** (**Default**, FR-1.13 isolation). Each running Instance evaluates its own Instance-scoped conditions (approval pending, unprotected position, halts, stale data, limits, entry/exit, and the rest) and appends their alerts to the account store. Only the sender evaluates account-scoped conditions: clock offset, exchange request-limit usage per exchange account, channel failure, and the daily summary. Store appends are serialized across processes so that deduplication (FR-006) holds account-wide: two processes that observe the same condition produce one alert.
  - **Sender lock** (**Default**, mirrors the 001 Instance lock). The lock is an owner-only lock file in the account store. A lock whose holder process is no longer alive is stale and may be taken, as 001 treats stale Instance locks. A running Instance that does not hold the lock tries to take it at least every 30 seconds, so a takeover happens within 60 seconds of the sender stopping or crashing. Taking and releasing the lock is recorded as a system event (which Instance became sender, and when). The health panel's notification status names the Instance currently sending.
  - **Takeover** (**Default**, Constitution II, FR-009). The new sender continues from the stored queue, attempt history, reminder times, rate-limit window, and summary state. It does not resend a notification already recorded as accepted. It re-evaluates the account-scoped conditions as FR-009 does at start. A send that was in flight when the old sender died, with no recorded outcome, is retried once more (at-least-once delivery). That single possible duplicate after a crash is accepted and is the only allowed exception to "0 duplicate notifications".
  - **Account-scoped conditions on handover** (**Default**). Clock offset, request-limit, and channel-failure conditions belong to the account, not to the sending Instance. They do not clear when the sender hands over: the new sender re-measures them. They clear with reason "no Instance running" only when the last running Instance stops (FR-008a).
  - **No Instance running** (Operator answer). Nothing is sent and nothing is evaluated. Queued notifications, reminders, and retry timers wait in the store. The 24-hour retry limit counts from the first attempt in wall-clock time, so items that pass it while nothing runs are marked "not delivered" at the next start. Their alerts stay in the alert centre. A missed daily summary is produced once, marked late, by the next sender (FR-021).
  - **Settings** (Operator answer; changes go through the 011 mechanism). Minimum severity (default Warning) and summary hour (default 00) are stored account-level values in the account store. They can be changed from any running Instance's dashboard. Each change takes effect for the sender within 30 seconds, is recorded once as an Operator Action with the previous and new values, and is protected against request forgery. The values are kept across starts. They are not part of the 011 per-Instance resolution order: no profile, account configuration file, or command-line flag sets them. Two dashboards changing a setting at once are applied in arrival order; each change is recorded.
  - **Visibility**. Every dashboard's alert centre reads the account store, so it shows the alerts of all Instances. Acknowledging or dismissing an alert from any dashboard applies account-wide (arrival order, as in the edge case for two screens). The "since last visit" timestamp is account-level.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - See what needs attention in one place (Priority: P1)

The Operator opens the dashboard and sees an alert centre listing every alert from every Instance with its time, Instance, severity (by symbol and text), description, and a link to the record it concerns. Action-required alerts stay at the top and visible until the condition resolves or the Operator acknowledges them. The Operator follows a link from an alert to the exact approval request, halt, position, or Decision Record behind it.

**Why this priority**: Without a single place that says "this needs you", the Operator has to hunt through Instance pages; everything else in this feature (notifications, summaries) builds on the alert record.

**Independent Test**: With a scripted Instance, create an approval request, an unprotected-position condition, a halt, a trade entry, and a closed trade. Open the alert centre and check each appears once with the right severity, Instance, time, description and working link, with Action-required items pinned until acknowledged or resolved.

**Acceptance Scenarios**:

1. **Given** an approval request is pending, **When** the Operator opens the alert centre, **Then** one Action-required alert shows the Instance, time, a plain description, and a link to the approval request, and it stays visible after the Operator navigates away and returns.
2. **Given** an Action-required alert is visible, **When** the Operator acknowledges it, **Then** it leaves the "needs attention" list, stays in the history marked acknowledged with the time, and the acknowledgement is recorded as an Operator Action.
3. **Given** the condition behind an Action-required alert ends (the approval is decided), **When** the system next evaluates it, **Then** the alert is marked resolved with the time without any Operator action.
4. **Given** several Instances produce alerts, **When** the Operator filters by Instance or severity, **Then** only matching alerts appear and the counts per severity are shown.
5. **Given** an Instance is restarted with an unprotected position condition still true, **When** it starts, **Then** the same alert continues (one alert, not two) and no new notification is sent for it beyond the reminder rule.

---

### User Story 2 - Be told when the dashboard is closed (Priority: P1)

The Operator configures one outbound notification channel and chooses the minimum severity to send (Warning by default). When an alert at or above that severity is raised, the system sends a notification carrying the alert, the Instance label and a dashboard link. If the destination is unreachable, the dashboard shows the failure, delivery is retried with growing waits, and trading cycles continue on time throughout.

**Why this priority**: This is the headline value of the feature: the Operator no longer has to watch the screen. Equal in priority to Story 1 because the channel must work and must be safe (no secrets, no blocking).

**Independent Test**: With an in-process fake channel, raise one alert of each severity at the default minimum and check only Warning and Action-required are sent; take the fake channel down and check the failure shows in the dashboard, retries follow the schedule, and the next cycle starts on schedule with a measured delay of zero attributable to the send.

**Acceptance Scenarios**:

1. **Given** a channel is configured and the minimum severity is Warning, **When** an Info alert and a Warning alert are raised, **Then** only the Warning is sent, and both appear in the alert centre.
2. **Given** the Operator lowers the minimum severity to Info, **When** the next Info alert is raised, **Then** it is sent, and the change is recorded as an Operator Action.
3. **Given** the notification channel is unreachable, **When** a Warning is raised, **Then** the dashboard shows the delivery failure with a plain-language reason, the attempt count, the next retry time and what the Operator should do, retries follow growing waits, and every cycle in that period starts on its scheduled time.
4. **Given** the channel recovers while retries are pending, **When** the next retry succeeds, **Then** the pending notifications are sent, newest Action-required first, and each alert's delivery status shows delivered with the time.
5. **Given** an approval request is pending, **When** its notification is sent, **Then** it contains the proposal summary (side, pair, quantity, entry, stop, maximum loss) and a dashboard link, and contains no way to approve or reject from the channel.
6. **Given** any alert is sent, **When** the message is inspected, **Then** it contains no credential, no destination address, no account balance or total equity.
7. **Given** an Action-required alert is neither acknowledged nor resolved, **When** 15 minutes pass, **Then** a reminder is sent, repeated every 15 minutes until acknowledged or resolved.
8. **Given** no channel is configured, **When** alerts are raised, **Then** they appear in the dashboard, the notification status says no channel is configured, and no failure or warning is raised for that.

---

### User Story 3 - Check the channel works with a test (Priority: P2)

Before relying on the channel, the Operator presses "Send test notification" and sees the delivery result: delivered, failed with the reason and what to do, or still trying.

**Why this priority**: It lets the Operator verify the setup at once (J-1 step 5) but the channel already delivers without it.

**Independent Test**: With the fake channel in turn working, refusing, and timing out, press test and check the result shown within 15 seconds in each case and that no alert is created.

**Acceptance Scenarios**:

1. **Given** a working channel, **When** the Operator sends a test, **Then** the dashboard shows "delivered" with the time within 15 seconds and the received message is labelled as a test with no Instance data.
2. **Given** a channel that refuses the message, **When** the Operator sends a test, **Then** the dashboard shows "failed" with the plain reason, what the system did (nothing further is retried), and what to do.
3. **Given** a minimum severity of Action required, **When** the Operator sends a test, **Then** the test is still sent (the test bypasses the minimum).
4. **Given** the Operator sends a test, **When** it completes, **Then** no alert is created and the result is recorded as an Operator Action and shown beside the channel setting.

---

### User Story 4 - No alert storm: one alert per condition, with a recovery notice (Priority: P2)

When a condition lasts, the Operator gets one alert and one recovery notice, not one per cycle. For stale data: after ten continuous minutes of stale data, exactly one Warning is raised and sent; when data returns, exactly one recovery notice follows.

**Why this priority**: An alert channel that repeats itself is muted by the Operator, and then it protects nothing. It depends on Stories 1 and 2.

**Independent Test**: Drive a scripted data feed stale for twenty minutes and back, and count alerts and notifications: exactly one Warning and one recovery. Repeat with a gap of nine minutes: none.

**Acceptance Scenarios**:

1. **Given** the market data has been stale for ten continuous minutes, **When** the next evaluation runs, **Then** exactly one Warning is raised and sent, and further evaluations while still stale add only to its seen count.
2. **Given** that Warning is active, **When** fresh data arrives, **Then** the alert is cleared and exactly one recovery notice is sent, stating how long the condition lasted.
3. **Given** data is stale for nine minutes and recovers, **When** the period ends, **Then** no alert and no notification were raised.
4. **Given** a halt condition is active, **When** the same halt is observed in later cycles, **Then** no new alert is raised; **and when** it ends, one recovery notice is sent.
5. **Given** a condition clears and later recurs, **When** it recurs, **Then** it is a new alert (a new episode) and is sent again.

---

### User Story 5 - Daily summary for the daily review (Priority: P3)

Each day the Operator receives, and finds in the alert centre, a summary: result for the day, trades, halts, costs, and pending items for each Instance of the account.

**Why this priority**: It supports the daily review journey (J-11) but no safety depends on it.

**Independent Test**: Run a scripted day with two trades, one halt, known AI and fee costs and a pending approval, and check the summary figures equal the hand-computed ones.

**Acceptance Scenarios**:

1. **Given** a UTC day with trades, a halt and costs, **When** the summary time passes, **Then** one Info summary lists, per Instance, the day's result, trades opened and closed, halts and reasons, costs, and pending items, with each figure equal to the stored records.
2. **Given** a day with no activity, **When** the summary time passes, **Then** a summary stating no activity is still produced.
3. **Given** the machine was off at the scheduled time, **When** it starts, **Then** the missed summary is produced once and marked late.
4. **Given** the summary is sent, **When** it is inspected, **Then** it contains no total balance or credential.

---

### User Story 6 - See the health of everything the Instance depends on (Priority: P2)

The Operator opens the health panel and sees, with symbol and text, the status and last-measured time of exchange connectivity, data freshness, AI provider status, notification status, clock offset, and request-limit usage, with an explanation of what to do when one is not healthy.

**Why this priority**: It lets the Operator see why alerts occur and spot trouble early; the alerts themselves work without it.

**Independent Test**: With fakes, set each dependency in turn to healthy, degraded and failed, and check the panel shows the matching status, figure, time and guidance, and that a degraded exchange raises its Warning once.

**Acceptance Scenarios**:

1. **Given** all dependencies are healthy, **When** the Operator opens the panel, **Then** each of the six areas shows a healthy status with symbol, text, figure and measurement time.
2. **Given** the exchange requests are failing at 30 %, **When** the panel updates, **Then** exchange connectivity shows degraded, the Warning "exchange degraded" is raised once, and the panel says what the system is doing and what the Operator should do.
3. **Given** the clock is 1.4 s from exchange time, **When** the panel updates, **Then** the clock offset shows beyond tolerance, entries are halted by the existing rule, and the matching Warning appears once.
4. **Given** the notification channel has failures, **When** the Operator opens the panel, **Then** notification status shows the failure, last successful send, and pending retries.
5. **Given** the dashboard is disconnected from the Instance, **When** the panel is shown, **Then** it is marked stale with its last-known state, as 007 requires.

---

### User Story 7 - Errors that explain themselves (Priority: P2)

Every error the Operator sees (in an alert, the health panel, a failed action, a notification result) states what happened, what the system did about it, and what the Operator should do, if anything.

**Why this priority**: Constitution VIII and NFR-7.4 require it, and alerts are where errors are most visible.

**Independent Test**: Trigger each alert type and each channel failure in a test and check that every Operator-facing error text carries all three parts and no secret.

**Acceptance Scenarios**:

1. **Given** a delivery failure, **When** it is shown, **Then** it states what happened (could not reach the destination), what the system did (will retry at the shown time, trading unaffected), and what to do (check the address, send a test).
2. **Given** an unreconciled-state alert, **When** it is shown, **Then** it states what differs, that entries are halted, and what the Operator should check.
3. **Given** any error text, **When** inspected, **Then** it contains no credential, no destination address, and no balance.

---

### Edge Cases

- Many alerts at once (a failing exchange raising several types): each condition has its own alert; notifications are sent individually, but at most 10 notifications per minute are sent, with an excess sent as one combined message of the remaining alerts' headlines; the rate rule never delays an Action-required alert beyond one minute.
- The destination returns "accepted" but the message never arrives: not detectable; delivery means the destination accepted the message, and the dashboard says "accepted by the destination".
- The destination address is changed while retries are pending (found different at the next start or test re-read): pending notifications go to the new destination; the old address is discarded; the change is recorded as a system event (not an Operator Action, since the Operator changed a file outside the product) without the address value.
- The destination address is removed (channel disabled): pending notifications are marked "not sent: channel removed"; alerts stay in the alert centre.
- The alert condition clears before its notification was ever sent: the notification is withdrawn from the queue, the alert is marked resolved, and no recovery notice is sent (nothing was sent to recover from).
- An Action-required condition resolves while a reminder is queued: the reminder is withdrawn and a recovery notice is sent.
- The system clock moves backwards or forwards: alert times use the injected clock and UTC; ordering in the alert centre uses a monotonic sequence as a tie-break; a large clock offset raises its own alert (RP-7.3) and does not stop alerting.
- The record store cannot be written when an alert would be raised: the alert is kept in memory and shown with a notice that it is not yet stored, sent anyway when its severity qualifies, and stored when writing resumes; the failure itself is an Action-required alert shown in the dashboard and sent if possible.
- An alert description contains text from an external source (a news headline): descriptions are system-written from typed fields; external text is never inserted, and anything shown is escaped.
- A very long outage of the dashboard: alerts and their delivery continue; on reopening, the "since last visit" counts show alerts raised meanwhile.
- The Operator acknowledges an alert that was already resolved: the request is accepted and recorded, and the Operator is told it had already resolved.
- Two screens acknowledge at once: applied in arrival order; the second is told it was already acknowledged.
- Several Instances share one exchange account and one channel: one channel, one queue, and one rate limit (10 per minute) serve all, operated by the single sender holding the account lock (FR-037). Each notification carries the Instance label. Account-level conditions (clock, request limit, channel failure) are one alert per account, not per Instance. One daily summary per account covers every Instance.
- The sending Instance stops or crashes while others run: another running Instance takes the sender lock within 60 seconds and continues from the stored queue. A send in flight at a crash, with no recorded outcome, may be repeated once.
- No Instance runs: nothing is sent. Queued items wait in the store and are handled by the next sender (the 24-hour limit still applies, measured in wall-clock time).
- Paper Instance alerts: the same types apply, labelled with mode; "unprotected position" and similar apply to simulated protection; notifications for paper Instances are labelled paper.
- The destination rate-limits or rejects for size: a message is limited to 2,000 characters; longer text is shortened with a dashboard link; a rate-limit reply is a delivery failure that is retried with the normal waits.
- A notification is sent for a clock-offset alert while the clock is wrong: the message time is the system time in UTC and states the measured offset.

## Requirements *(mandatory)*

### Functional Requirements

**Alert model and severities**

- **FR-001**: The system MUST raise alerts at exactly three severities, **Action required**, **Warning**, and **Info**, with the types and fixed severities listed in the Clarifications, and MUST assign each type exactly one severity. (FR-10.1)
- **FR-002**: Each alert MUST be stored as an append-only record with identifier, Instance or account, severity, type, system-written description, linked record, raised time, acknowledged time, cleared time, seen count, last-seen time, and notification delivery status, and a change of state MUST be appended, not edited. (DM-20, Constitution VIII)
- **FR-003**: An alert description and every field of an outbound message MUST be written by the system from typed values. Text from an agent, news item, announcement, or exchange free text MUST NOT be inserted into an alert or notification and MUST be escaped wherever shown. (Constitution I, EC-2.10)
- **FR-004**: Alerts MUST be derived from stored records and observed state by deterministic code, MUST NOT depend on any agent output, and MUST have no ability to place, change, or cancel an order, stop, halt, or approval. Reading and raising alerts MUST NOT be on the path between "action allowed" and "order sent". (Constitution I, II)
- **FR-005**: The Policy Engine, Approval Gate, Executor, Position Monitor, and Model Gateway MUST NOT depend on the notification channel, and loss of the channel MUST NEVER cause an entry or block an exit. (NFR-4.5)

**Raising, deduplicating, and clearing**

- **FR-006**: The system MUST suppress an alert for a condition that is already active (same type, Instance or account, and subject), increasing its seen count instead, and MUST send no new notification for it. (FR-10.7)
- **FR-007**: The system MUST mark a condition cleared when it next observes the condition absent, MUST record the clearing time and duration, and MUST send one recovery notice when the original alert had been sent (exception: the channel-failure Warning always gets its recovery notice when a send next succeeds, sent before the backlog, stating outage start, duration, and counts of delayed, withdrawn, and not-delivered notifications). A recurrence after clearing MUST be a new alert. Per-type clearing rules MUST be: approval pending, when the request is decided, expired, or cancelled; unprotected position, when the stop rests for the full quantity or the position is closed; unreconciled state, when reconciliation matches; kill not confirmed, when every confirmation is received; halt, when the halt is lifted; limit above 80 %, when below 80 %; stale data, when fresh data is received; exchange degraded, when the thresholds are no longer exceeded; spend cap near or reached, at the daily reset or when today's spend is below 80 % of the daily cap; channel failure, when a send succeeds.
- **FR-008**: The system MUST raise the stale-data Warning only after the Instance's data has been stale for ten continuous minutes, MUST raise exactly one Warning for that episode, and MUST send exactly one recovery notice when data returns. A stale period shorter than ten minutes MUST raise nothing. (Brief scenario 1)
- **FR-008a**: At a graceful Instance stop, that Instance's run-time conditions (stale data, exchange degraded) MUST clear with reason "Instance stopped". Account-scoped run-time conditions (request-limit, clock offset, channel failure) MUST NOT clear on a sender handover; they MUST clear with reason "no Instance running" only when the last running Instance stops. Stored-state conditions (unprotected position, unreconciled state, kill not confirmed, halts) MUST stay active until re-evaluated at the next start.
- **FR-009**: Alerts MUST be re-evaluated from stored state at start so that conditions still true continue as the same alert, conditions no longer true are cleared, and new conditions are raised, without duplicate alerts or duplicate notifications. (Constitution II)
- **FR-010**: Info alerts for entry, exit, and backtest finished MUST be raised from the corresponding stored records exactly once per record. The daily summary MUST be raised as in FR-021.

**Alert centre**

- **FR-011**: The dashboard MUST have an alert centre listing every alert with time, Instance, severity (symbol and text, never colour alone), description, state (active, acknowledged, resolved), and a link to the relevant record, newest first within severity, with filters by Instance, severity, and state. (FR-10.2, NFR-8.2)
- **FR-012a**: The Operator MUST be able to dismiss Warning and Info alerts from the default list as a request-forgery-protected Operator Action; a dismissed alert MUST stay in history under a "Dismissed" filter, MUST still count in active counts while its condition is active, and MUST still suppress duplicates.
- **FR-012**: Action-required alerts MUST remain in the "needs attention" list until resolved or acknowledged. The Operator MUST be able to acknowledge them from the dashboard only, as a request-forgery-protected action recorded as an Operator Action; acknowledgement MUST NOT clear the condition or stop duplicate suppression. (FR-10.2, NFR-3.3)
- **FR-013**: The dashboard MUST show on every Instance page and on the alert centre the count of active Action-required and Warning alerts, and the alert centre MUST be readable on a reopened stopped Instance, without controls. A stale or disconnected view MUST follow 007. The "since last visit" count MUST state alerts raised since the Operator last opened the alert centre. (J-11, 007)
- **FR-014**: The alert centre and its links MUST be keyboard operable, state severity by symbol and text, and show times in UTC with the Operator's locale formatting. (NFR-8.1, NFR-8.2, NFR-9.2)

**Outbound channel and delivery**

- **FR-015**: The system MUST support one Operator-configured outbound notification channel behind its own trait, with one implementation in this version (an HTTPS JSON `POST` of `{"text", "content"}` to an Operator-supplied `https://` destination, 10 s timeout, no redirects, 2xx = accepted), MUST read the destination only from key `notification_destination` in `secrets.toml` or, absent that, `ACTRADER_NOTIFICATION_DESTINATION`, at start and at each test send, MUST NOT write the secret store or accept the destination from the dashboard, command line, or configuration files, and MUST show it only masked (last 4 characters). The channel MUST be optional. (FR-10.3, INT-4, Constitution IV, VII)
- **FR-016**: The Operator MUST be able to set the minimum severity sent (Info, Warning, Action required; default Warning) from the settings page of any running Instance's dashboard, recorded as an Operator Action, stored as one persisted account-level value in the account store, kept across starts, and applied by the sender within 30 seconds of the change. It MUST NOT be set by a profile, configuration file, or command-line flag. Alerts below it MUST appear only in the dashboard. (FR-10.3)
- **FR-017**: Delivery MUST be asynchronous to the decision path: no cycle, order, stop, exit, halt, kill, or approval step MUST wait for a send or a retry, and cycle timing MUST be unchanged by channel failure. (FR-10.4, NFR-4.5)
- **FR-018**: A failed send MUST be retried with the waits in the Clarifications for at most 24 hours, MUST keep an ordered bounded queue, MUST record every attempt with time and plain-language outcome, and MUST mark a notification "not delivered" after the limit. (INT-4)
- **FR-019**: The dashboard MUST show every delivery failure in the notification status and on the affected alert, with the plain reason, attempt count, next retry time, and what the Operator should do, and MUST raise one Warning when the channel has been unreachable for more than 15 minutes, with a recovery notice when it works again. (FR-10.4, NFR-7.4)
- **FR-020**: The system MUST send a reminder every 15 minutes for each Action-required alert neither acknowledged nor resolved, marked as a reminder, MUST NOT create new alerts for reminders, MUST keep at most one queued reminder per alert (a newer one replaces it), and MUST stop when the alert is acknowledged or resolved. (EC-4.3)
- **FR-021**: The system MUST produce one daily summary per account per UTC day, produced by the sender (FR-037), at HH:05 UTC with an Operator-changeable hour (default 00, a persisted account-level value set like FR-016), covering the previous full UTC day, with the content in the Clarifications and result = equity change (realized + change in unrealized, net of fees) − that day's AI spend, each figure shown, MUST show it in the alert centre, and MUST send it when the Info severity is enabled. A missed summary MUST be produced once on start and marked late. (FR-10.6, J-11)
- **FR-022**: The Operator MUST be able to send a test notification from the dashboard; the system MUST re-read the destination, make up to three attempts (4 s timeout each, 1 s apart), and show the delivery result (delivered, failed with reason and guidance, or still trying) within 15 seconds, MUST label the message as a test with no Instance data, MUST bypass the minimum severity, MUST NOT create an alert, and MUST record the result as an Operator Action. (FR-10.4, brief scenario 3)
- **FR-023**: The system MUST rate-limit outbound messages as in the Edge Cases without delaying an Action-required alert more than one minute, MUST shorten any message above 2,000 characters with a dashboard link, and MUST withdraw queued notifications for conditions that clear before sending. (INT-4)

**Content and privacy**

- **FR-024**: An outbound notification MUST contain only the items listed in the Clarifications and MUST NOT contain any credential, the destination address, a session token, an account balance or total equity, an order identifier, or agent or external free text. (FR-10.5, NFR-3.1, Constitution VII)
- **FR-025**: An approval notification MUST contain the proposal summary and a dashboard link to the Approval Request, and approval, rejection, and any other command MUST be possible only in the dashboard. The system MUST NOT read, accept, or act on any reply or inbound message from the channel. (FR-10.5, INT-4, D-5)
- **FR-026**: A guard MUST check every outbound message against FR-024 before sending; a message that would break it MUST NOT be sent and MUST be recorded and shown as a Warning describing the defect without the offending value. (Constitution VII)
- **FR-027**: The dashboard link in a notification MUST carry no credential or token, and opening it MUST require the normal sign-in. (NFR-3.2)
- **FR-028**: The dashboard MUST list the notification channel under the dependencies of NFR-3.10 with what is sent to it. (NFR-3.10)

**Health panel**

- **FR-029**: The dashboard MUST have a health panel on each Instance showing exchange connectivity, data freshness, last reconciliation result, AI provider status, notification status, clock offset, and request-limit usage, each with status symbol and text, figure, time measured, and, when not healthy, an explanation of what is happening, what the system is doing, and what the Operator should do. (NFR-7.2, NFR-8.2, NFR-7.4)
- **FR-029a**: AI provider status MUST be available, degraded (last 5 min failure share ≥ 20 % or median response > 60 s), or unavailable (last 3 requests failed), shown in the health panel only, with no alert type.
- **FR-030**: Health statuses MUST be computed by deterministic code from observed outcomes and stored records using the fixed thresholds in the Clarifications, MUST be recomputed at least every 30 seconds while the Instance runs, and MUST be reproducible from stored measurements. A health reading MUST NOT itself cause any trading action.
- **FR-031**: The system MUST raise the Warnings of FR-001 for degraded exchange, request-limit usage at or above 80 %, and clock offset beyond tolerance, once per episode, with recovery notices, and MUST keep their linked health item reachable from the alert.
- **FR-032**: `status` MUST show the active alert counts by severity and the health summary, with a machine-readable (JSON) form. (NFR-8.4)

**Errors**

- **FR-033**: Every error shown to the Operator by this feature, in an alert, the health panel, a channel result, or a failed action, MUST state what happened, what the system did, and what the Operator should do if anything, and MUST contain no credential, destination address, or balance. (NFR-7.4, Constitution VIII)
- **FR-034**: If an alert record cannot be written, the system MUST keep the alert in memory and show it with a notice, MUST still attempt sending it when its severity qualifies, MUST store it when writing resumes, and MUST raise an Action-required alert for the storage failure. (Constitution VIII)

**Quality**

- **FR-035**: Every alert type, deduplication and clearing rule, the ten-minute stale rule at its exact boundary (9 min 59 s and 10 min 00 s), the severity threshold, retry schedule, and exclusion guard MUST have automated passing and failing cases. Every test MUST be hermetic, with the channel, exchange, AI provider, and time replaced by in-process fakes and an injected clock. (Constitution III, VI)
**Account sharing (Q1)**

- **FR-037**: Alerts, notifications and their attempts, the queue, reminder and rate-limit state, daily summaries, and the notification settings MUST be stored in one account-level store under the data directory, shared by all Instance processes of that data directory. Each Instance MUST write its own Instance-scoped alerts there, with cross-process serialized appends so that deduplication holds account-wide. Every dashboard's alert centre MUST read the whole store. Acknowledgement, dismissal, and the "since last visit" time MUST apply account-wide.
- **FR-038**: Exactly one running Instance process at a time, the holder of the account sender lock, MUST deliver notifications and reminders, apply the rate limit, raise the account-scoped alerts (clock offset, request-limit, channel failure), and produce the daily summary. A process that does not hold the lock MUST NOT send. A stale lock (holder no longer alive) MUST be takeable. Non-holders MUST retry the lock at least every 30 seconds, so that takeover happens within 60 seconds. Each change of sender MUST be recorded as a system event and shown in notification status. The new sender MUST continue from the stored state without resending notifications already recorded as accepted. Only a send that was in flight at a crash, with no recorded outcome, MAY be repeated once.
- **FR-039**: While no Instance runs, nothing MUST be sent. Stored queue items MUST be handled by the next sender, with the 24-hour retry limit measured in wall-clock time from the first attempt.
- **FR-036**: This feature MUST NOT accept commands from the channel, MUST NOT add a second channel, MUST NOT add the external heartbeat monitor or heartbeat status (006-remote-and-always-on), MUST NOT add remote or phone-specific layouts, MUST NOT add account-level halts, and MUST NOT change any risk limit or its bounds.

### Key Entities *(include if feature involves data)*

- **Alert (DM-20)**: One episode of a condition: Instance or account, severity, type, description, linked record, raised, acknowledged and cleared times, seen count, delivery status. State changes are appended.
- **Alert Type**: A fixed kind of condition with one severity, a subject, a clearing rule, and a link target.
- **Condition Episode**: The span from a condition being observed to being observed absent; the unit of suppression and of recovery notices.
- **Notification**: One message built from an alert, a reminder, a recovery notice, a summary, or a test: content, target alert, attempts, outcomes, state (queued, delivered, not delivered, withdrawn).
- **Notification Channel**: The single account-level outbound destination, its masked address, its last result, the current sender Instance, and the persisted account-level minimum-severity setting.
- **Account Alert Store**: The account-level store under the data directory holding alerts, notifications, queue, summaries, and the account-level notification settings (minimum severity, summary hour, last-visit time), shared by all Instance processes.
- **Sender Lock**: The account-level lock whose holder is the single sending Instance process; it can be taken when stale.
- **Delivery Attempt**: One send try with time and plain-language outcome, never containing the address.
- **Daily Summary**: A per-account, per-UTC-day Info record of results, trades, halts, costs, and pending items per Instance.
- **Health Reading**: A measured status for one dependency (exchange, data, reconciliation, AI provider, notification, clock, request-limit) with figure, time, and guidance.
- **Acknowledgement**: An Operator Action marking an Action-required alert as seen.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: When data goes stale for 10 continuous minutes and then returns, exactly 1 Warning and exactly 1 recovery notice are sent; for a stale period of 9 minutes 59 seconds, 0 are raised, in 100 % of boundary tests.
- **SC-002**: With the channel unreachable for 1 hour, 100 % of cycles start on their scheduled time with 0 ms added by notification delivery, 0 entries are made or exits blocked because of it, and the dashboard shows the failure, attempt count and next retry throughout.
- **SC-003**: A test notification shows its delivery result to the Operator within 15 seconds in 100 % of tested cases (delivered, refused, and unreachable), and creates 0 alerts.
- **SC-004**: Across scripted runs covering every alert type, 0 outbound messages contain a credential, the destination address, or an account balance, and 100 % of approval notifications contain the proposal summary and a dashboard link and no action path.
- **SC-005**: An ongoing condition produces exactly 1 alert and at most 1 recovery notice per episode, for conditions lasting from 1 to 1,000 evaluations, in 100 % of tested cases.
- **SC-006**: An Action-required alert is visible in the alert centre in 100 % of tested cases until resolved or acknowledged, and an Operator can find it and follow its link to the record in under 30 seconds.
- **SC-007**: After a restart or a sender handover in the middle of any active condition, 100 % of alerts, acknowledgements, and pending notifications equal those before it, with 0 duplicate alerts and 0 duplicate notifications (except at most 1 repeat of a send in flight at a crash).
- **SC-012**: With two Instances running, each condition produces 1 alert and its notifications are sent by exactly 1 process; account-level conditions and the daily summary are produced once per account; after the sender is stopped, the other Instance resumes delivery within 60 seconds in 100 % of tested cases.
- **SC-008**: The daily summary's figures (result, trades, halts, costs, pending items) equal the hand-computed values from stored records for 100 % of scripted days, and a day with no activity still yields a summary.
- **SC-009**: The Operator can read the state of all six dependencies on the health panel, and what to do about any unhealthy one, in under 30 seconds without opening another page.
- **SC-010**: 100 % of Operator-facing error texts produced by this feature contain what happened, what the system did, and what to do, and 0 contain a credential, address or balance.
- **SC-011**: No agent output, news item, announcement, or inbound channel message changes any alert, setting, halt, or approval in any test.

## Assumptions

- The alert types, fixed times and thresholds named in the Clarifications (ten minutes, 15-minute reminders and unreachable window, retry schedule, 24-hour retry limit, 500-entry queue, 2,000-character limit, 10 per minute rate, 20 % and 5 s degradation, 80 % limits, daily summary at 00:05 UTC) are fixed product values in this version except where the Clarifications give the Operator a setting (minimum severity, summary hour); they can be revisited by a later feature with a migration where stored.
- The single Operator is the only actor; multi-user access is out of scope (Constitution IX).
- The first channel is a webhook-style HTTPS destination; which messaging service sits behind it is the Operator's choice and outside this feature. The product does not guarantee that the destination service forwards the message to the Operator's device.
- The health panel reads measurements the market-data, exchange, gateway, and clock parts already collect (002, 004, 005, 008) and adds only the deterministic status rules and the display; no new exchange capability is added. Where a measurement is not yet available for an Instance mode (for example request-limit usage in paper mode with no exchange orders), the item shows "not applicable in this mode", not healthy.
- The Operator's account is described per exchange account, and in this wave each account has a single Instance mode, so the "per account" daily summary and account-level alerts are for that account's Instances. The account store is one per data directory (Q1). The multi-Instance account view and account-level halts belong to later features, and 006-remote-and-always-on may later add an always-on sender that takes the same sender lock.
- Alerts for Lessons and live-only conditions that arise in later features reuse this alert model and add types without changing it.
- The external heartbeat monitor and its status on the dashboard (FR-10.8, INT-7) belong to 006-remote-and-always-on; remote-session alerts (new device, lockout) arrive with that feature.
- Spend warnings, halts, and the daily cap from 012 are recorded there; this feature raises their alerts and delivers them, as 012 states.
- Records written by earlier versions remain readable; the new alert, notification, summary, and health records and the extended Operator Action types ship with a records migration. (Constitution VIII)
