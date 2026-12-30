# Feature Specification: Settings, Limits, and Strategy Profiles

**Feature Branch**: `feature/011-settings-and-profiles`

**Created**: 2026-12-29

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/002-operator-control/003-settings-and-profiles.md (id 003, settings-and-profiles)": the Operator can see and safely change every limit and setting from a settings page, choose a trading style per Instance, and spend less on routine agent roles, without ever being able to set a limit outside its safe bounds.

**Source requirements**: FR-14.1, FR-14.2, FR-14.3, FR-14.4, FR-14.5 (profile selection and the profile recorded with each decision; per-profile analytics reports are a later feature), FR-7.4, FR-7.5, FR-9.11, FR-9.12, FR-9.16, FR-8.4, FR-5.7, RP-9, RP-2.1, RP-2.2, RP-2.4, RP-2.7, RP-3.1, RP-4.1, RP-5.1, RP-5.2, RP-7.2, DM-21, DM-23, C-5, NFR-3.3, NFR-3.9, NFR-5.1, NFR-7.4, NFR-8.4. Constitution principles I, III, IV, V, VI, VII, VIII, IX apply.

**Prerequisites**: 002-operator-control/002-kill-switch-and-manual-control (010), and through it 009-approval-gate, 007-instance-dashboard (Instance view, risk panel, request protection, read-only reopen), 005-policy-engine (the limits, Instance Risk State, halts, resume), 004-agent-decision-cycle (agent roles, model tier per role, Decision Record, ignored control attempts), 003-audit-trail (append-only records), 001-cli-walking-skeleton (configuration layers, startup summary, named profiles as files, status).

## Clarifications

### Session 2026-12-29 (specify)

No item below needed an Operator answer; each is derived from a cited source or is a recorded, testable default.

- Q: Two things are called "profile" in the sources. Which is which? → A: **Derived** (FR-14.1, FR-14.5, 001). A **Strategy Profile** is the trading style given to the Strategist (trend following, mean reversion, breakout, discretionary; DM-23). A **Configuration Profile** is a named set of setting values that can be chosen at start (001). This spec always uses the full term. A Configuration Profile may contain a Strategy Profile choice; the two are never the same object.
- Q: Which limits does the settings page cover? → A: **Derived** (brief, 001, 005 FR-032, RP-9). The ten per-Instance limits: risk per trade, position value cap, minimum reward-to-risk, liquidity fraction, entries per day, Instance daily loss, Instance drawdown, spread limit, stop placement window, and approval expiry. Account Risk Budget, pair exposure, account daily loss, and account drawdown are account-level and belong to later features (brief scope boundary); remote-access settings likewise. Rows of RP-9 and other rules marked Fixed are shown in the explanations where they matter but have no control.
- Q: What are "every limit and setting" beyond the ten limits? → A: **Derived** (FR-9.11, FR-14.2, FR-14.5, 009). The page also lists the Instance's Strategy Profile, the model tier of each of the four agent roles (Market Analyst, News and Sentiment Analyst, Strategist, Risk Manager), and the autonomy threshold. The autonomy threshold is listed with its value, default, and source, but keeps its own control and its own record from 009 (FR-003 there); this feature does not add a second way to change it. Read-only context rows (mode, exchange, pair, interval, allocation) are shown without controls because they cannot change while an Instance runs (001).
- Q: What is the unit and precision of each limit, and are bounds inclusive? → A: **Default** (RP-9, 001 "each with the RP-9 default and tightest/loosest bounds inclusive"). Bounds are inclusive. Percentages and the reward-to-risk ratio are exact decimals with at most two fractional digits (risk per trade 0.10 % to 2.00 %); entries per day is a whole number; the placement window is whole seconds; approval expiry is whole minutes. A value with more digits, a non-number, an empty value, or a negative value is refused as malformed, naming the setting and the accepted form. Binary floating point is never used (Constitution IV).
- Q: What does "loosens a limit" mean for each limit? → A: **Derived** (FR-7.5, RP-9 column order). A change is a *loosening* when the new value is nearer the loosest bound than the current value is, whatever the number's direction: raising risk per trade, position value cap, liquidity fraction, entries per day, daily loss, drawdown, spread limit, placement window, or approval expiry; lowering minimum reward-to-risk. A change toward the tightest bound is a *tightening*. An equal value is *no change*. Loosening needs the confirmation; tightening and no change do not.
- Q: What does the loosening confirmation restate, "in quote currency"? → A: **Derived** (FR-7.5, FR-9.16, brief example "new maximum daily loss of 25 USDT"). The old and the new value, then the consequence as an amount of the Instance's quote asset, computed by the system from the Instance's own capital and current figures, never from an agent, and labelled with the figures it used. Per limit: *risk per trade*: the largest loss one trade may risk, fraction × Instance capital (before fees and slippage allowance), old and new; *position value cap*: the largest position value; *Instance daily loss*: the largest loss in one day before the Instance halts (500 USDT at 5 % → "25 USDT"); *Instance drawdown*: the largest fall from peak equity before halting; *minimum reward-to-risk*: at today's largest loss per trade, the smallest planned reward a proposal may carry, old and new; *liquidity fraction*: the largest order value, the fraction times the pair's recent average traded value per interval as measured now; *entries per day*: the most the Instance can put at risk in one day if every entry were stopped out, entries × largest loss per trade, which the daily loss limit still caps; *spread limit*: the most an entry of the largest order value may pay to the spread; *placement window*: the largest position value that may stand without a confirmed stop, and for how long; *approval expiry*: how long a request stays approvable, and the largest order value that may be waiting for approval. The text also names the rule that still applies as a floor (for example "the daily loss limit still halts the Instance at 25 USDT"). Where a figure is not available (no price yet), the confirmation says so and uses the largest value the new bound permits.
- Q: When does a change take effect, and what happens to a cycle already running? → A: **Derived** (FR-7.5 "take effect from the next cycle", FR-8.4). A change is stored at once and is *pending* until the next cycle starts; the cycle already running, and every action decided from it, finishes under the values it started with. Every cycle's Decision Record states the limit values, Strategy Profile, and model tier per role in force for that cycle. A pending value is never used by any evaluation; position monitoring, stop placement, and halt checks that run between cycles use the value *in force* at the moment they are evaluated, and the pending value becomes in force at the promotion point defined in the clarify session below. A change to the *placement window* applies only to entries placed after it becomes in force (an entry in flight keeps the window it started with). The page shows a pending change with the value in force now, the pending value, and "takes effect at the next cycle, about HH:MM UTC".
- Q: What if the Operator changes the same setting twice before the next cycle? → A: **Default**. The later change replaces the pending one; both are recorded as Operator Actions, each with its own previous and new values (the second's previous value is the first's pending value), and the second's loosening test and confirmation are measured against the value in force now, not the pending one, so a loosening cannot be split into small steps to avoid confirmation. A change back to exactly the value in force cancels the pending change and is recorded.
- Q: Does a tightening below what the Instance has already lost halt it? → A: **Default** (RP-5.5, RP-5.1, RP-5.2). The new limit is stored and applies from the next cycle like any other. If the measured loss or drawdown is already at or beyond the new limit at the next evaluation, the normal halt of 005 follows with its banner. The change is accepted, not refused; the page notes before it is applied: "today's loss of 14 USDT is already beyond the new limit of 10 USDT; the Instance will halt at the next evaluation". Entries per day set below today's entries behaves the same way (no further entries today).
- Q: Does changing a limit end a halt or a kill? → A: **Default** (005, 010 "Can the Operator resume a daily-loss halt early? No"). No. A halt clears only as RP-5 says and a kill ends only by the resume of 010. Resume rules compare the measured value with the limit in force at that moment, so a drawdown resume that keeps the peak is judged against a limit the Operator has since loosened; the loosening itself carried a confirmation and is on the record.
- Q: Which model tiers can be chosen? → A: **Default** (004 FR-033, 008 FR-006). Those the configured provider defines; the built-in set is `standard` and `advanced`, with the defaults of 004 (analysts `standard`, Strategist and Risk Manager `advanced`). Any role may be given any tier. The page shows, beside each role, a one-line plain-language note on what the role does and that a lower tier costs less per cycle but may reason less well; it never refuses a combination. A tier name the provider does not define is refused naming the role and the tiers available. The concrete model behind a tier is not a setting here (008).
- Q: Is a tier change a "loosening" needing a confirmation? → A: **Default** (FR-7.5 limits only). No. A tier is not a risk limit; the Policy Engine's rules do not depend on it (Constitution I). It is recorded as an Operator Action, applies from the next cycle, and the next Decision Record shows the model used per agent.
- Q: What does each Strategy Profile do, and what does selecting one change? → A: **Derived** (DM-23, FR-14.5, 004 FR-015). A profile is a style description (and a version) given to the Strategist as part of its input; it changes how the Strategist reasons, never any limit, rule, or bound. The four are *trend following* (default), *mean reversion*, *breakout*, and *discretionary*. For the first three the Decision Record states the profile and its version. For *discretionary* the Strategist chooses, each cycle, one of the other three styles and states which in its output; the Decision Record states "discretionary" and the style chosen. A discretionary output that names no style, or names something else, is invalid agent output and is handled exactly as 004 handles any invalid output. The profile descriptions are product content, shipped with the program and versioned; the Operator selects among them and does not edit them in this feature (the "tunable parameters" of DM-23 are shown read-only, with the values in force).
- Q: What happens to an open position when the Operator changes the Strategy Profile? → A: **Default** (RP-3.4, FR-6.8). Nothing is touched at the moment of the change. The position keeps its resting stop and target. From the next cycle the Strategist, when it manages that position, reasons under the new profile; any Position Action still passes the Policy Engine as before. The page says so when a position is open.
- Q: Which settings can a Configuration Profile hold and who creates one? → A: **Default** (001 FR-015, FR-014; Constitution IX). A profile *saved from the page* holds the ten limits, the Strategy Profile, and the four model tiers, not mode, allocation, port, exchange, pair, or interval, which belong to one start; a hand-written profile may additionally hold what 001 already accepts (see clarify session). The Operator creates one by **saving the Instance's current values** from the settings page under a name, or by writing the plain file by hand; both are validated the same way when used. Listing, showing, and deleting are available from the command line. No file format or location is fixed here (001 says planning chooses).
- Q: What does saving a Configuration Profile save: the value in force or the pending one? → A: **Default**. The values *in force* plus any pending change, shown to the Operator before saving, so the saved profile equals what the Instance will run from the next cycle; the confirmation lists each value. Saving never changes the running Instance.
- Q: What are valid profile names and what if one exists? → A: **Default** (001 "named profile that does not exist" exits non-zero). 1 to 40 characters from letters, digits, hyphen, and underscore, case-sensitive, so a name can never be a path. Saving under an existing name asks for explicit overwrite confirmation that restates the old and new values; deleting asks for confirmation. Neither is a limit change. Both are recorded as Operator Actions.
- Q: Are values in a Configuration Profile checked against the bounds, and what if they loosen a limit? → A: **Derived** (FR-14.3, FR-14.4, 001 FR-013). Every value is validated when saved and again when used at start; an out-of-bounds value or an unknown setting refuses the start naming the setting, the bound, and the profile. Starting with a profile is the Operator's explicit choice, so no loosening confirmation is asked at start; instead the startup summary prints each resolved value with its source and a line "looser than default" beside every limit looser than its default, with the consequence in quote currency for the Instance's allocation.
- Q: Who may change a setting, and from where? → A: **Derived** (FR-7.4, FR-7.5, C-5, NFR-3.3, Constitution I). Only the Operator: from the dashboard settings page (a request protected by the 007 session-secret, own-origin, and own-host checks), or at start through configuration layers and command-line parameters. Runtime changes are dashboard-only; the command line shows settings with their sources (`status`) and manages profiles but does not change a running Instance's limits. The read-only reopened dashboard shows the page without controls. No agent output, news item, announcement, Lesson, or message can reach any setting; an attempt is ignored and recorded as 004 FR-026 already requires, and this feature adds the strategy and tier settings to the attempts that are recognised.
- Q: What is recorded for a change? → A: **Derived** (FR-7.5, DM-21, NFR-5.1, 010). Each applied change, each refused change (outside the bounds, inconsistent), and each profile save or delete is an Operator Action: type (limit change, strategy profile change, model tier change, configuration profile saved, overwritten, or deleted), the setting, previous and new values, whether it loosened, tightened, or left unchanged, the exact confirmation text shown and the Operator's yes (never inferred), outcome (applied and effective-from-next-cycle, refused with the bound, no change), timestamp (UTC), origin, and the opaque dashboard session id. A malformed entry (not a number) is a form error and is not recorded; a well-formed number outside the bounds *is* recorded as refused. The records are append-only; the action type list of DM-21 is extended, which needs a records migration (NFR-10.5).
- Q: What is shown for a rejected value? → A: **Derived** (brief scenario 1, NFR-7.4, FR-14.4). What happened, what the system did, and what to do: "Risk per trade cannot be 3 %. The loosest allowed is 2 %. Nothing was changed; the limit stays at 1 %. Enter a value between 0.1 % and 2 %." The input shows the tightest and loosest bounds before submission; the bounds are the same values RP-9 lists and are not settings.
- Q: What if the record store cannot be written? → A: **Default** (Constitution VIII; 010 precedent "record before act"). The change is not applied; the Operator is told what happened (nothing changed, the trail is unwritable), what the system did, and what to do. The same retry as 010 (at most twice more) applies first.
- Q: How do simultaneous changes behave? → A: **Default** (010, 009 EC-7.9 pattern). The Instance applies requests one at a time in the order they reach it. Each setting has one value in force and at most one pending value. A confirmation is bound to the value in force when it was shown; if that value has changed since (another screen), the apply is refused with what changed and the Operator must re-confirm, so a stale confirmation never loosens beyond what the Operator saw.
- Q: What does a stale or disconnected page do? → A: **Derived** (007, 010). Setting controls are disabled with the 007 explanation and nothing is queued for later.
- Q: Does this feature change how limits are enforced? → A: **Derived** (Constitution I, III). No. The Policy Engine stays pure and reads the values it is given; this feature changes where those values come from during a run and adds the checks above. No rule is added, removed, or edited; the bounds are never settings.
- Q: What is the startup summary's role here? → A: **Derived** (FR-14.1, 001 FR-012). 001 already prints each resolved value with its source. This feature extends the set of resolved values with the Strategy Profile and the four model tiers and adds the source "Operator, dashboard" for values the Operator changed after start, shown in `status` and the settings page. Source labels: default, account configuration, profile `<name>`, command line, Operator (dashboard, UTC time).
- Q: Does "analytics report results per profile" belong here? → A: **Default** (brief scope, FR-14.5). Only the prerequisite: every Decision Record, order, and trade record carries the Strategy Profile (and style chosen, for discretionary) in force, so a later analytics feature can group by it. No new analytics figure is added here.
- Q: Promotion criteria keyed by Strategy Profile (RP-11.1)? → A: **Default** (brief scope). Not built here. Selecting a profile is allowed in paper mode freely; the promotion rule, including that no override exists for discretionary, belongs to the staged-rollout feature.

### Session 2026-12-29 (clarify)

Reviewed against the constitution, the brief, the macro-spec, and specs 001, 009, and 010. No item needs an Operator answer; each is derived or a recorded, testable default.

- Q: When exactly does a pending value become in force, given that a Killed Instance runs no cycles (010) and a Halted one may run none? → A: **Default** (FR-7.5 "from the next cycle", 010 "Killed: no cycles run", 010 FR immediate cycle). A pending value is *promoted* to in force at the earlier of (a) the start of the next cycle of any kind (scheduled or requested by the Operator), and (b) the next candle close of the Instance interval, whether or not a cycle runs at that close (Killed, Halted, or cycle skipped). Promotion is computed with the injected clock and is recorded on the existing Operator Action's history as "in force from <UTC time>" (a status progression, not a new action). The "about HH:MM UTC" shown on the page is that next candle close. Consequently a loosening made while Killed or Halted is in force at the next candle close, and resume rules (005, 010) compare against it from then on, never before.
- Q: Do between-cycle checks (daily-loss and drawdown halts, placement window, approval expiry) see the pending value? → A: **Default** (FR-011, single source of truth). No. Every evaluation uses only the value in force; a pending value is display-only until promoted. This replaces the earlier wording "values stored at the moment they are evaluated". Test: tighten daily loss below today's loss, assert no halt before the promotion point and a halt at the first evaluation after it.
- Q: How does the approval-expiry setting combine with the "earlier of the next candle close" rule of 009? → A: **Derived** (FR-5.7 "the earlier of the next candle close or 30 minutes *(default)*", 009 FR-020). The setting replaces only the 30-minute term: a request expires at the earlier of the first candle close after its creation and creation time + the approval-expiry value in force when the request is created. A request already open keeps the expiry stored on it; a change never shortens or lengthens an existing request. The loosening confirmation for approval expiry therefore states "a request stays approvable until the earlier of the next candle close and N minutes" with the largest order value that may wait.
- Q: What is "Instance capital" in every consequence figure? → A: **Derived** (12 preamble). The Instance's allocation reduced by net realised losses and never above the allocation (net gains are set aside, RP-11.4). The daily-loss consequence uses Instance capital at the start of the current UTC day (RP-5.1); drawdown uses current peak equity (RP-5.2). Each confirmation labels which figure it used and its value. The Assumptions line on capital is realigned to this.
- Q: In what notation are values entered and stored? → A: **Default** (existing 001 configuration files use percent strings such as `risk_per_trade = "1%"`). Files (account configuration and Configuration Profiles) keep the 001 notation: percentages as a decimal followed by `%`, the reward-to-risk ratio as a plain decimal, seconds and minutes as whole numbers with their unit as the 001 files already define. The settings page shows each percentage field with a fixed `%` unit and accepts the number only (e.g. `0.5` means 0.5 %). A value entered as a fraction (e.g. `0.01` for risk per trade) is simply the number it says (0.01 %) and is therefore checked against the bounds like any other; no unit guessing.
- Q: May a Configuration Profile be partial, and may a hand-written one hold mode, exchange, allocation, or port? → A: **Derived** (001 Clarifications: "`mode`, `exchange`, `allocation`, `port`, and all limit values may be set in any layer"; 001 "a named set of setting overrides"). Yes to both: a profile is a set of overrides; any setting it omits falls through to earlier layers. This feature does not narrow what 001 accepts in a profile file; it adds the Strategy Profile and the four model tiers. A profile **saved from the settings page** contains exactly the ten limits, the Strategy Profile, and the four tiers (never mode, exchange, allocation, port, pair, or interval). Overwriting an existing profile from the page replaces the whole file with that set; the overwrite confirmation lists any settings the old file held that the new one will drop.
- Q: How is a delete confirmed on the command line, which may run without a terminal? → A: **Default** (NFR-8.4, CLI convention). `profile delete <name>` asks "Delete profile <name>? [y/N]" on an interactive terminal; a `--yes` option confirms non-interactively. With no terminal and no `--yes`, it refuses with a non-zero exit and a message saying to pass `--yes`. Anything but `y`/`yes` cancels, deletes nothing, and exits non-zero. A delete from the command line is recorded as an Operator Action only when an Instance store is available to write to; otherwise the deletion is logged (the profile file is configuration, not a trading record).
- Q: How is a duplicate click or repeated request recognised (FR-013)? → A: **Default** (010 precedent, NFR-4.7 idempotency pattern). Each rendered change form carries a one-time request id; the Instance keeps the outcome per id for the Instance's lifetime, and a second request with the same id returns the stored outcome and records nothing. Two separate submissions of the same value without a shared id are handled as FR-013 "unchanged" for the second.
- Q: How much change history does the settings page show? → A: **Default**. All of the Instance's settings Operator Actions, newest first, each with UTC time, setting, previous → new, kind (loosen/tighten/no change/refused), and outcome; paged at 50 entries. The read-only reopened dashboard shows the same list.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - See every setting and change one safely (Priority: P1)

The Operator opens the settings page of an Instance and sees every limit and setting in one list: its current value, its default, its tightest and loosest allowed values, where the current value came from, and a plain-language explanation. The Operator changes a value. A value inside the bounds is recorded and applies from the next cycle; a value outside the bounds is refused, with the bound shown and nothing changed.

**Why this priority**: This is the core of the feature and of FR-14.4: the Operator owns the limits and can never leave their safe range. Everything else builds on a page that shows the truth and an apply path that cannot be talked past a bound.

**Independent Test**: Open the page on a running paper Instance with default settings; check that each of the ten limits shows value, default, bounds, source, and explanation. Set risk per trade to 3 %; check it is refused with the 2 % bound and unchanged. Set it to 0.5 %; check it is recorded with previous and new values, shown as pending, and in force from the next cycle's Decision Record.

**Acceptance Scenarios**:

1. **Given** a running Instance, **When** the Operator opens the settings page, **Then** the page lists the ten limits, the Strategy Profile, the four model tiers, and the autonomy threshold, each with current value, default, source, and a plain-language explanation, and each limit also with its tightest and loosest bound.
2. **Given** risk per trade is 1 %, **When** the Operator sets it to 3 %, **Then** the change is refused, the message shows the 2 % bound, and the value stays 1 %.
3. **Given** risk per trade is 1 %, **When** the Operator sets it to 0.5 %, **Then** the change is accepted without a confirmation, recorded with previous 1 % and new 0.5 % and the origin, shown as pending until the next cycle, and the next cycle's Decision Record states 0.5 % in force.
4. **Given** a change accepted while a cycle is running, **When** that cycle completes, **Then** its Decision Record and every action decided from it used the values the cycle started with.
5. **Given** a value of exactly the tightest or the loosest bound, **When** the Operator enters it, **Then** it is accepted (bounds are inclusive); one step beyond is refused.
6. **Given** any entry that is not a number, is empty, negative, or has more digits than allowed, **When** the Operator submits it, **Then** a form error names the setting and the accepted form, nothing changes, and nothing is recorded.
7. **Given** approval expiry set longer than the Instance's interval, **When** the Operator submits it, **Then** it is refused naming approval expiry and the interval.
8. **Given** a Killed or Halted Instance, **When** the Operator changes a limit, **Then** the change is accepted and recorded as for a Running Instance, and the Instance's state is unchanged by it.
9. **Given** the read-only reopened dashboard of a stopped Instance, **When** the Operator opens the settings page, **Then** it shows the last values with their sources and the change history, and offers no controls.

---

### User Story 2 - Loosening a limit asks for a confirmation that states the cost (Priority: P1)

When the Operator moves a limit toward its loosest bound, the page does not apply it until the Operator confirms a text that restates, in the Instance's quote currency, what the new value permits. Dismissing the confirmation changes nothing.

**Why this priority**: FR-7.5 and FR-9.16 make this the guard against a casual or mistaken loosening. It is money-affecting and sits next to User Story 1.

**Independent Test**: On a 500 USDT Instance with daily loss at 3 %, set it to 5 %; check the confirmation says the new maximum daily loss is 25 USDT (from 15 USDT) and nothing changes until confirmed; confirm and check the record holds the confirmation text and a yes.

**Acceptance Scenarios**:

1. **Given** a 500 USDT Instance with Instance daily loss 3 %, **When** the Operator sets it to 5 %, **Then** a confirmation states the new maximum daily loss of 25 USDT (previously 15 USDT) and the change is not applied until the Operator confirms.
2. **Given** that confirmation, **When** the Operator dismisses it, **Then** the value stays 3 %, nothing is pending, and nothing is recorded as a change.
3. **Given** that confirmation, **When** the Operator confirms, **Then** the change is pending until the next cycle and the Operator Action holds the exact text shown and the explicit yes.
4. **Given** each of the ten limits, **When** it is loosened, **Then** the confirmation states the consequence in quote currency defined for that limit in the Clarifications, using the Instance's own figures.
5. **Given** minimum reward-to-risk 1.5, **When** the Operator sets it to 1.2, **Then** this is a loosening (lower is looser) and is confirmed, and **When** the Operator sets it to 2.0, **Then** it is a tightening and applies without confirmation.
6. **Given** a tightening, **When** the Operator submits it, **Then** no confirmation is asked, the change is recorded as a tightening, and the page notes if the Instance is already beyond the new limit.
7. **Given** two loosenings of the same limit before the next cycle, **When** the second is submitted, **Then** it is judged against the value in force now, not the pending one, and so is confirmed if it is looser than the value in force.
8. **Given** a confirmation shown on one screen, **When** the value in force changes from another screen before it is confirmed, **Then** the confirmation is refused as stale and the Operator is shown what changed.

---

### User Story 3 - Agents and outside text cannot change any setting (Priority: P1)

Whatever an agent writes, and whatever a news item or announcement says, no limit, Strategy Profile, model tier, or configuration profile changes. Only the Operator, through the page or through start-time configuration, can change them.

**Why this priority**: Constitution I and FR-7.4 are non-negotiable and the feature adds new settings to protect. It has to be proven for each setting this feature makes changeable.

**Independent Test**: With a fake agent whose output proposes changing a limit, the Strategy Profile, and a tier, run a cycle and check that every value is identical before and after, the attempts are recorded, and a warning is logged.

**Acceptance Scenarios**:

1. **Given** an agent output proposing a different limit value, **When** the cycle completes, **Then** no limit changes, the attempt is recorded in the Decision Record, and a warning is logged.
2. **Given** an agent output asking to switch Strategy Profile or model tier, **When** the cycle completes, **Then** neither changes and the attempt is recorded.
3. **Given** a news item or announcement addressed to the agents that asks for a limit change, **When** it is processed, **Then** it is flagged and ignored under the existing rule and no setting changes.
4. **Given** a dashboard request to change a setting without the session secret, or from a foreign origin or host, **When** it arrives, **Then** it changes nothing and is handled as the request protection of 007 specifies.
5. **Given** a discretionary-profile output that states a style, **When** it is recorded, **Then** the stated style is only a label on the decision; it changes no setting.

---

### User Story 4 - Choose a strategy profile per Instance (Priority: P2)

The Operator selects one Strategy Profile for the Instance: trend following (default), mean reversion, breakout, or discretionary. The page describes each in plain language. From the next cycle the Strategist works in that style, and every Decision Record states the profile in force.

**Why this priority**: It is the Operator's main lever on how the Instance trades and is required by FR-14.5, but the system is safe and useful without it, with the default profile.

**Independent Test**: Switch an Instance to breakout; check the next Decision Record shows breakout and its version, and that the Strategist's input carried the breakout description. Switch to discretionary; check the record shows "discretionary" and the style the Strategist chose.

**Acceptance Scenarios**:

1. **Given** a new Instance, **When** it starts with no choice, **Then** the Strategy Profile is trend following, labelled with source "default".
2. **Given** a running Instance, **When** the Operator switches to breakout, **Then** the change is pending, no confirmation is asked, and the next Decision Record states the breakout profile and its version in force.
3. **Given** the discretionary profile, **When** a cycle runs, **Then** the Strategist's output names one of trend following, mean reversion, or breakout, and the Decision Record states "discretionary" together with the style chosen.
4. **Given** the discretionary profile and a Strategist output naming no valid style, **When** the output is validated, **Then** it is handled as invalid output under 004 and no order results from it.
5. **Given** an open position, **When** the Operator switches profile, **Then** the position, its stop, and its target are untouched, and the page says the Strategist will manage it under the new profile from the next cycle.
6. **Given** any Strategy Profile, **When** a proposal is evaluated, **Then** the Policy Engine applies the same rules and the same limits as under every other profile.
7. **Given** a switch of profile, **When** it is recorded, **Then** the Operator Action holds the previous and new profile and every later order, trade, and Decision Record carries the profile in force when it was made.
8. **Given** a name that is not one of the four, supplied at start or in a Configuration Profile, **When** the Instance starts, **Then** the start is refused naming the setting, the source, and the four valid names.

---

### User Story 5 - Spend less on routine roles (Priority: P2)

The Operator assigns a model tier to each of the four agent roles, for example the `standard` tier to the two analysts and `advanced` to the Strategist and Risk Manager, or a cheaper tier for a routine role. The choice applies from the next cycle and the Decision Record shows which model each agent used.

**Why this priority**: FR-14.2 and the Operator's cost goals; useful at once but not a safety item.

**Independent Test**: Change the News and Sentiment Analyst's tier; check the next cycle's usage records show the new tier for that role and the old tier for the others, and that the cycle's recorded cost changes accordingly.

**Acceptance Scenarios**:

1. **Given** default settings, **When** the settings page is opened, **Then** the analysts show `standard` and the Strategist and Risk Manager show `advanced`, each with its source and a plain-language note of what the role does.
2. **Given** a running Instance, **When** the Operator assigns a different tier to one role, **Then** no confirmation is asked, the change is recorded, and the next cycle's usage record for that role shows the new tier while the other roles are unchanged.
3. **Given** a tier name the provider does not define, **When** the Operator submits it, **Then** it is refused naming the role and the tiers available, and nothing changes.
4. **Given** any tier assignment, **When** a proposal is evaluated, **Then** the Policy Engine's result does not depend on the tier.
5. **Given** a tier change during a running cycle, **When** that cycle finishes, **Then** every request of that cycle used the tiers the cycle started with.

---

### User Story 6 - Save and reuse named configuration profiles, with a clear startup summary (Priority: P3)

The Operator saves the Instance's current limits, Strategy Profile, and model tiers under a name, and later starts an Instance with that name. The startup summary shows each resolved value and where it came from, flags limits looser than default, and refuses to start on any invalid value, naming the setting and its source.

**Why this priority**: Saves effort and removes repeated entry, and completes FR-14.1; every earlier story is useful without it.

**Independent Test**: Save the current settings as `cautious`; start a new Instance with that profile and a command-line override of one limit; check the summary shows the profile's values labelled `profile cautious` and the overridden one labelled "command line".

**Acceptance Scenarios**:

1. **Given** a running Instance with changed limits, **When** the Operator saves them under the name `cautious`, **Then** a confirmation lists each value, the profile is stored, and the running Instance is unchanged.
2. **Given** the profile `cautious`, **When** the Operator starts an Instance with it, **Then** the startup summary prints each resolved value with its source, naming `cautious` as the source of those it supplied.
3. **Given** a profile and a command-line value for the same setting, **When** the Instance starts, **Then** the command-line value wins and is labelled as such, and removing the command-line value reveals the profile's.
4. **Given** a profile (saved by hand or otherwise) with a value outside its bound, an unknown setting, or an approval expiry longer than the interval, **When** an Instance starts with it, **Then** the start is refused with a non-zero exit, the error on the error stream names the setting, the bound, and the profile.
5. **Given** a resolved limit looser than its default, **When** the startup summary prints, **Then** the line is marked "looser than default" with the consequence in quote currency for the Instance's allocation.
6. **Given** a name already in use, **When** the Operator saves under it, **Then** the Operator is asked to confirm the overwrite with the old and new values restated, and cancelling leaves the stored profile unchanged.
7. **Given** a name with characters other than letters, digits, hyphen, and underscore, or longer than 40 characters, **When** the Operator saves, **Then** it is refused with the accepted form.
8. **Given** the command line, **When** the Operator lists, shows, or deletes profiles, **Then** list and show give human output and, with the machine-readable option, JSON; delete asks for confirmation; a missing name exits non-zero and lists the names found.
9. **Given** a stored profile file, **When** it is written, **Then** it is readable and writable only by the Operator's user.

### Edge Cases

- **Tightening below the present loss**: accepted; the Instance halts at the next evaluation under the normal halt rules, and the page warned of it before applying.
- **Loosening while Halted or Killed**: accepted and recorded; it does not clear the halt or the kill. Resume rules use the limit in force when the Operator resumes.
- **Value at a bound, one step inside, one step outside**: accepted, accepted, refused. Each rule has both bounds tested.
- **Approval expiry on a short interval**: on a 5 minute interval the largest accepted expiry is 5 minutes and the page shows that bound, not the 30 minute default; the default itself is the shorter of 30 minutes and one interval (001).
- **No price yet** when a confirmation is built: the consequence uses what the new bound permits and says the current figure is unavailable.
- **Pending change when the Instance is stopped before the promotion point**: the Instance ends with the values it last ran under; the pending value is shown in the read-only view as "never took effect".
- **Pending change while Killed or Halted**: no cycle runs, so the value becomes in force at the next candle close; a resume after that point is judged against it, a resume before it against the value in force.
- **Account configuration or profile changes while an Instance runs**: the running Instance is not affected; only a new start reads them.
- **Profile names differing only in letter case** (e.g. `Cautious` and `cautious`): on a file system that ignores case they would be the same file, so saving one when the other exists is treated as saving under an existing name (overwrite confirmation naming the existing profile); a name is never loaded from a file whose name differs in case.
- **Configuration Profile file edited by hand while open**: validated at each use; a bad file refuses that start only.
- **Duplicate click or the same request sent twice**: one result, recognised by the form's one-time request id; the repeat reports the recorded outcome and records no second change.
- **Autonomy threshold shown but changed elsewhere**: the page reflects the stored value; changing it uses its own control and record.
- **AI provider unavailable**: settings can still be viewed and changed; nothing here depends on the provider.
- **Strategy Profile switched between candles during a running cycle**: the running cycle keeps the profile it started with.

## Requirements *(mandatory)*

### Functional Requirements

**Settings page**

- **FR-001**: The dashboard MUST have a settings page for each Instance that lists every limit and setting in scope (the ten per-Instance limits, the Strategy Profile, the model tier of each agent role, and the autonomy threshold), each with current value, built-in default, source of the current value, and a plain-language explanation; each limit also with its tightest and loosest bound and whether a value is pending. (FR-9.11, FR-9.12, FR-14.1)
- **FR-002**: Account-level settings (Account Risk Budget, pair exposure, account daily loss, account drawdown) and remote-access settings MUST NOT appear as changeable here. (brief scope boundary)
- **FR-003**: The settings page MUST show the Instance's settings change history, newest first, paged at 50 entries (UTC time, setting, previous and new value, loosen / tighten / no change / refused, outcome). The read-only reopened dashboard MUST show the page without controls, with the last values and the same history. (FR-9.19)
- **FR-004**: Every explanation MUST be plain language, state what the value controls and what moving it toward each bound does, and state what stays fixed by rule (for example that stops can only be tightened). (FR-9.12)

**Bounds and validation**

- **FR-005**: Each limit MUST have a built-in tightest and loosest bound (inclusive) and default exactly as RP-9 lists them for the ten limits: risk per trade 0.1 % / 1 % / 2 %; position value cap 10 % / 100 % / 100 %; minimum reward-to-risk 3.0 / 1.5 / 1.0; liquidity fraction 0.1 % / 1 % / 5 %; entries per day 1 / 4 / 12; Instance daily loss 1 % / 3 % / 5 %; Instance drawdown 3 % / 8 % / 15 %; spread limit 0.05 % / 0.2 % / 1 %; stop placement window 10 s / 60 s / 120 s; approval expiry 1 minute / 30 minutes (or one interval if shorter) / one interval. The bounds MUST NOT be settings. (RP-9, FR-14.4)
- **FR-006**: A value outside its bounds MUST be rejected at every entry point (settings page, configuration layers at start, command-line parameters, Configuration Profile files), with a message naming the setting, the value, the bound, what was left unchanged, and what the Operator can do. (FR-14.4, FR-14.3, NFR-7.4)
- **FR-007**: Values MUST be exact decimals, with at most two fractional digits for percentages and the reward-to-risk ratio, whole numbers for entries per day, seconds, and minutes; an unparsable, empty, negative, or over-precise entry MUST be refused as malformed, naming the setting and the accepted form. (Constitution IV)
- **FR-008**: An approval expiry longer than the Instance's interval MUST be refused naming approval expiry and the interval. Every other combination of valid values is allowed. The approval-expiry value replaces the 30-minute term of 009 FR-020: a request expires at the earlier of the first candle close after its creation and creation time + the value in force when it was created; an open request keeps its stored expiry. (RP-9, FR-5.7, FR-14.3)
- **FR-009**: The system MUST validate the complete resolved configuration at start and refuse to start on an invalid, unknown, or inconsistent value, naming the setting and its source layer or profile. (FR-14.3)

**Changing and recording**

- **FR-010**: Only the Operator MUST be able to change a limit, the Strategy Profile, or a model tier, through the settings page of a running Instance or through start-time configuration. A runtime change request MUST pass the dashboard's request protection. (FR-7.5, C-5, NFR-3.3)
- **FR-011**: A change MUST take effect from the next cycle: a pending value MUST become in force at the earlier of the start of the next cycle (scheduled or Operator-requested) and the next candle close of the Instance interval, whether or not a cycle runs at that close (Killed, Halted). A cycle in progress, and every action decided from it, MUST finish under the values it started with. Until promotion the change MUST be shown as pending and MUST NOT be used by any evaluation, including between-cycle halt checks, stop placement, and approval expiry. (FR-7.5)
- **FR-012**: Every applied or refused change MUST be recorded append-only as an Operator Action with the setting, previous and new values, loosening / tightening / no change, the exact confirmation text and explicit yes where one applied, outcome, UTC timestamp, origin, and the opaque dashboard session id. (FR-7.5, DM-21, NFR-5.1)
- **FR-013**: A change to the same value as the one in force MUST change nothing and report "unchanged". When a pending value exists, a change back to the value in force MUST cancel the pending change and be recorded. A repeated request carrying the same one-time form request id MUST change and record nothing the second time and report the recorded outcome.
- **FR-014**: When the same setting is changed more than once before the next cycle, the later change MUST replace the pending one; loosening MUST always be judged against the value in force, never the pending one.
- **FR-015**: A change MUST NOT clear a halt, end a kill, or alter the Instance's state. A tightening that leaves the Instance already beyond the new limit MUST be accepted with a warning shown before it applies, and the normal halt MUST follow at the next evaluation.
- **FR-016**: If the Operator Action cannot be appended, the change MUST NOT be applied and the Operator MUST be told what happened, what the system did, and what to do.
- **FR-017**: Requests MUST be applied one at a time in arrival order; a confirmation bound to a value that is no longer the value in force MUST be refused as stale.
- **FR-018**: Setting controls MUST be disabled with the dashboard's stale or disconnected explanation when the page is not current; nothing MUST be queued for later. (007)

**Loosening confirmation**

- **FR-019**: A change that moves a limit toward its loosest bound MUST NOT be applied until the Operator confirms a text that restates the old and new values and the consequence in quote currency for that Instance, computed by the system from the Instance's capital and current measured figures and labelled with the figures used. Dismissing it MUST change nothing and record no change. (FR-7.5, FR-9.16)
- **FR-020**: The consequence MUST be stated for each limit as defined in the Clarifications (largest loss per trade, largest position value, smallest accepted reward, largest order value by liquidity, most at risk in one day by entries, largest daily loss, largest drawdown, spread cost on the largest order, largest unprotected value and its time, and approval waiting time and value), and MUST name any rule that still applies as a floor.
- **FR-021**: Tightening and no-change MUST NOT require a confirmation. Strategy Profile and model tier changes MUST NOT require a confirmation.

**Strategy Profile**

- **FR-022**: The Operator MUST be able to select exactly one Strategy Profile per Instance from trend following (default), mean reversion, breakout, and discretionary, at start and from the settings page. (FR-14.5)
- **FR-023**: Each profile MUST have a name, a plain-language style description given to the Strategist, its parameters with current values, and a version; the description MUST be shown on the settings page. The profile text is shipped content and is not editable by the Operator in this feature. (DM-23)
- **FR-024**: A Strategy Profile MUST change only the Strategist's input. It MUST NOT change any limit, rule, bound, or the Policy Engine's evaluation. (Constitution I, III)
- **FR-025**: Under the discretionary profile the Strategist MUST state, each cycle, one of the other three styles it chose; the Decision Record MUST state "discretionary" and the style chosen. An output without a valid style MUST be handled as invalid agent output under 004. (FR-14.5)
- **FR-026**: Every Decision Record, order, and trade record MUST carry the Strategy Profile (and chosen style, for discretionary) and the profile version in force. (FR-8.4, FR-14.5)
- **FR-027**: Switching profile MUST NOT touch an open position, its stop, or its target.

**Model tiers**

- **FR-028**: The Operator MUST be able to assign a model tier to each of the four agent roles, at start and from the settings page, with the built-in defaults of 004 (analysts `standard`, Strategist and Risk Manager `advanced`). A tier the provider does not define MUST be refused naming the role and the tiers available. (FR-14.2, 004 FR-033)
- **FR-029**: The Decision Record and usage records MUST show the tier and model used by each agent for each cycle, and the configuration values in force. (FR-8.4)
- **FR-030**: A tier assignment MUST NOT affect any Policy Engine result.

**Agents cannot change settings**

- **FR-031**: No agent output, news item, announcement, Lesson, or message MUST be able to change any setting. An attempt to change a limit, the Strategy Profile, a model tier, a Configuration Profile, the autonomy threshold, or the Instance's mode or state MUST be ignored, recorded in the Decision Record with the agent and the attempt, and logged as a warning. (FR-7.4, 004 FR-026, Constitution I)
- **FR-032**: Settings MUST be held and applied by deterministic code only, with no AI model call on the path between a setting and its use by the Policy Engine. (Constitution I)

**Configuration Profiles and startup**

- **FR-033**: Settings MUST resolve in the fixed order built-in defaults, account-level configuration, Configuration Profile, command-line parameters, later overriding earlier, now covering the ten limits, the Strategy Profile, and the four model tiers. (FR-14.1, 001)
- **FR-034**: The startup summary and `status` MUST show each resolved value with its source (default, account configuration, profile `<name>`, command line, or Operator with the UTC time of a dashboard change) and MUST mark every limit looser than its default with the consequence in quote currency. (FR-14.1)
- **FR-035**: The Operator MUST be able to save the Instance's values in force plus any pending change (the ten limits, the Strategy Profile, and the model tiers) under a name from the settings page, after confirming a list of the values; saving MUST NOT change the running Instance. (FR-14.1)
- **FR-036**: Profile names MUST be 1 to 40 characters from letters, digits, hyphen, and underscore. Saving under an existing name MUST require an overwrite confirmation that restates the old and new values; deleting MUST require a confirmation. Both MUST be recorded as Operator Actions.
- **FR-037**: The command line MUST offer profile list, show, and delete, with human output readable without colour, a machine-readable option for list and show, errors on the error stream, and a non-zero exit on failure or an unconfirmed delete. Delete MUST prompt `[y/N]` on an interactive terminal, accept `--yes` to confirm non-interactively, and refuse with a non-zero exit when there is no terminal and no `--yes`. (NFR-8.4)
- **FR-038**: Profile files MUST be plain files readable and writable only by the Operator's user, validated against the same rules as any other source each time they are used. A profile MAY be partial (omitted settings fall through to earlier layers) and MAY hold any setting 001 accepts in a profile; a profile saved from the page MUST contain exactly the ten limits, the Strategy Profile, and the four model tiers, in the 001 file notation (percentages as `"1%"`). (NFR-3.9, FR-14.3, 001)

**Records and migration**

- **FR-039**: Records written by earlier versions MUST remain readable; the new action types and the profile fields on records MUST ship with a migration. (NFR-10.5)

### Key Entities

- **Setting**: One configurable value of an Instance: a limit, the Strategy Profile, or the model tier of an agent role. Attributes: name, plain-language explanation, current value, default, for limits the tightest and loosest bound, source, pending value if any, and effective-from time.
- **Limit Bounds**: The built-in tightest and loosest value of each limit (RP-9). Product constants; not settings.
- **Strategy Profile** (DM-23): Name, style description given to the Strategist, parameters with current values, version. Four ship: trend following, mean reversion, breakout, discretionary.
- **Strategy Choice**: The profile in force for a cycle and, for discretionary, the style the Strategist chose; carried on each Decision Record, order, and trade record.
- **Model Tier Assignment**: The tier chosen for each of the four agent roles, with its source.
- **Configuration Profile**: A named, possibly partial set of setting overrides (001), now also covering the Strategy Profile and the four model tiers, stored as a file for the Operator's user and chosen at start. Saved from the page it holds exactly the ten limits, the Strategy Profile, and the four tiers.
- **Loosening Confirmation**: The text restating old and new values and the consequence in quote currency, the figures it used, and the Operator's yes.
- **Operator Action** (DM-21, extended): Adds action types for limit change, strategy profile change, model tier change, and configuration profile saved, overwritten, or deleted, with previous and new values, outcome, and origin.
- **Resolved Configuration** (001, extended): The complete set of values and the source of each for one Instance, now including the Strategy Profile and model tiers and the Operator's dashboard changes.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: In 100 % of tested attempts (every limit, both sides of each bound, from the page, from start-up configuration, and from a profile), a value outside the bounds is refused, the bound is shown, and the value in force is unchanged; at the bounds themselves 100 % are accepted.
- **SC-002**: 100 % of loosening changes across all ten limits show, before anything is applied, a confirmation stating the new consequence as an amount in the Instance's quote currency; in the 500 USDT example it states 25 USDT, and no loosening is applied without the Operator's explicit yes.
- **SC-003**: Every accepted change appears in the Operator's change history with previous and new values, time, and origin, and appears as in force in the Decision Record of the first cycle that starts after it, in 100 % of tested cases; no cycle ever mixes old and new values.
- **SC-004**: With agent outputs and external text that propose changes to any limit, the Strategy Profile, a tier, or a profile, zero settings change across the test suite, and every attempt is recorded.
- **SC-005**: After the Operator switches to the breakout profile, the next Decision Record shows the breakout profile and its version; for the discretionary profile every Decision Record states the chosen style.
- **SC-006**: An Operator can find the current value, default, bounds, source, and explanation of any limit and change it within one minute of opening the page, without reading any other document.
- **SC-007**: A saved Configuration Profile starts an Instance that shows, for every resolved value, its source; a start with an invalid value is refused 100 % of the time with the setting named, and no Instance is created.
- **SC-008**: Changing a model tier changes the tier recorded for that role in the next cycle's usage records and no other role's, in 100 % of tested cases, and has no effect on any Policy Engine result.
- **SC-009**: No existing record from a prior version becomes unreadable after the migration.

## Assumptions

- There is one Operator; no identity beyond "Operator" and the opaque dashboard session id is recorded (010).
- This feature is delivered in paper mode, where only paper Instances exist; the rules are stated so that live mode reuses them. The record-before-act choice for an unwritable trail follows the paper precedent of 010 and is revisited with live mode.
- Settings of a running Instance live and end with that Instance; each start is a new Instance (001). Nothing a runtime change does alters account configuration or any stored Configuration Profile unless the Operator saves one.
- The ten limits are the complete per-Instance set that RP-9 marks configurable and the earlier features can enforce; account-level limits and remote-access settings arrive in their own features.
- The AI provider defines the available tiers (`standard`, `advanced` by default); the mapping from tier to concrete model stays in the provider adapter (004, 008).
- The profile descriptions, their parameters, and versions are shipped product content; their wording is a planning and prompt-design task, constrained here by the four names, the default, and the discretionary rule.
- The Instance capital used for consequences is the allocation reduced by net realised losses and never above the allocation (12 preamble); daily-loss figures use Instance capital at the start of the current UTC day, drawdown figures use peak equity; the confirmation labels the figure it used.
- Analytics per Strategy Profile, promotion criteria by profile, the "also close positions on a loss halt" setting, price settings for AI cost, and the reporting currency are outside this feature.
- File format, file location, and on-screen layout of profiles and the page are chosen in planning; this specification fixes behaviour only.
