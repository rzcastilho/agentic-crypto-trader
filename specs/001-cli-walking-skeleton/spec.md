# Feature Specification: CLI Walking Skeleton

**Feature Branch**: `feature/001-cli-walking-skeleton`

**Created**: 2026-12-20

**Status**: Draft

**Input**: User description: "Implement the feature specified in specs/autonomous/breakdown/001-mvp/001-cli-walking-skeleton.md (id 001, cli-walking-skeleton)": the Operator installs one command-line program and starts, lists, and stops trading Instances, each with its own local placeholder web page. Nothing trades yet.

**Source requirements**: FR-1.1, FR-1.2, FR-1.4, FR-1.5, FR-1.6, FR-1.10 (list and stop only), FR-1.11 (stop semantics, no positions yet), FR-1.13, FR-14.1, FR-14.3, FR-14.4 (limit bounds), NFR-8.4, NFR-3.2 (loopback binding), NFR-3.9 (owner-only files), EC-1.2, EC-1.6, J-2 (start path), DM-2 (Instance attributes and lifecycle). Constitution principles V, VII, IX apply.

## Clarifications

### Session 2026-12-20 (clarify reviewer)

Derived from sources:

- Q: Which hard limits are "active limit values" in this feature? → A: Exactly the 13 Operator-configurable rows of RP-9 (risk per trade, position value cap, minimum reward-to-risk, liquidity fraction, pair exposure, placement window, entries per day, Instance daily loss, Instance drawdown, account daily loss, account drawdown, spread limit, approval expiry), each with the RP-9 default and tightest/loosest bounds inclusive. Rules marked "Fixed" are not settings. Source: `12-risk-policy-and-guardrails.md` RP-9, FR-14.4.
- Q: What counts as an "internally inconsistent" value in this feature? → A: Approval expiry whose loosest bound is "1 interval" (RP-9): a configured approval expiry longer than the Instance's interval is rejected, naming both `approval expiry` and `interval` and their sources. Source: RP-9, FR-14.3.
- Q: Which mode, exchange values are accepted? → A: mode ∈ {`paper`, `backtest`, `live`} written exactly in lower case; only `paper` starts (FR-1.2 + feature scope). Exchange ∈ {`binance`} written exactly in lower case; default `binance` (Constitution IV, C-1).
- Q: Two paper Instances on the same pair and interval? → A: Allowed (FR-1.7 restricts live only).

Assumed defaults (no source settles them; conventional choice taken):

- Q: Supported interval set? → A: Exactly `5m`, `15m`, `30m`, `1h`, `4h`, `1d` (case-sensitive, no surrounding whitespace accepted). All are standard exchange candle intervals inside the FR-1.4 range; the error lists them in that order.
- Q: Approval expiry default when the interval is shorter than 30 min? → A: Effective default = the shorter of 30 minutes and one interval (5m → 5 min, 15m → 15 min, otherwise 30 min), labelled source "default". Only an explicitly configured value above one interval is rejected.
- Q: Default capital allocation? → A: 1,000 units of the pair's quote asset, mirroring the RP-2.3 default Account Risk Budget figure; labelled source "default". Allocation must be a positive exact decimal with at most 8 fractional digits; zero, negative, non-numeric, or more digits are rejected naming `allocation`. No upper bound in paper mode (budget checks arrive with live mode / Account Risk Budget).
- Q: Pair form? → A: `BASE/QUOTE`, each side 2–20 characters of `A–Z` and `0–9`, exactly one `/`, base ≠ quote, no surrounding whitespace. Anything else is rejected naming `pair` and showing `BASE/QUOTE` (e.g. `BTC/USDT`).
- Q: Pinned port range? → A: Integer 1024–65535 inclusive; other values rejected naming `port`. Unpinned: the OS assigns a free ephemeral port on the loopback interface (bind to port 0), which satisfies "free port at random".
- Q: Which settings flow through the configuration layers? → A: `pair` and `interval` are command-line only (required). `mode`, `exchange`, `allocation`, `port`, and all limit values may be set in any layer (defaults, account configuration, profile, command line). Any other key in a configuration file is an unknown setting and rejected.
- Q: Foreground or detached? → A: Foreground. The start action prints the summary and keeps running in that terminal until stopped; each Instance is its own OS process (satisfies FR-1.13 isolation). Interrupt/terminate signals (Ctrl-C, SIGTERM) perform the same graceful stop as the stop action, reason "stopped by signal". List, status, and stop work from any other terminal. A detach option is out of scope.
- Q: Does list show finished Instances? → A: Yes. List shows every Instance record on the machine in all states, newest start first; dashboard address is shown only while the state is Starting, Running, or Stopping and is empty (`null` in machine-readable output) otherwise. Records are retained; pruning is out of scope.
- Q: Stop of an unknown, Stopped, or Failed Instance? → A: Unknown identifier → error on stderr, non-zero exit. Already Stopped → message "already stopped" on stdout, exit 0, record unchanged. Failed → message that it is not running (with its failure reason), exit 0, state stays Failed (DM-2 has no Failed→Stopping transition).
- Q: Crash detection persistence? → A: When list, status, or stop finds an Instance in Starting, Running, or Stopping whose process is gone, it persists the transition to Failed with reason "process exited without a clean stop" and the detection time (UTC); later reads show the same Failed record.
- Q: Restarting a Stopped/Failed Instance? → A: Out of scope (resume is FR-1.12, later). Every start creates a new Instance with a new identifier.
- Q: Machine-readable format? → A: JSON, selected by an explicit output option on list and status; stdout carries only the JSON document. Errors still go to stderr as human-readable text.
- Q: Identifier matching for status/stop? → A: Exact full identifier match. Identifiers are unique on the machine and never reused.
- Q: Dashboard freshness? → A: Page is rendered per request from current Instance state (a reload shows the latest state). No auto-refresh required. After stop the port is released, so the page is no longer served.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Start a paper Instance and see its dashboard (Priority: P1)

The Operator runs the program's start action with a trading pair (e.g. `BTC/USDT`) and a candle interval (e.g. `1h`). The program validates the input, resolves all settings, picks a free local port, serves a placeholder dashboard page, and prints a startup summary: dashboard address, Instance identifier, exchange, pair, interval, mode, capital allocation, and active limit values. The Instance reports state Running. The dashboard page shows the same identifier, pair, interval, mode, state, and the reason for the latest state transition.

**Why this priority**: This is the walking skeleton itself. Every later feature (market data, agents, policy, execution, real dashboard) plugs into a running, addressable, stateful Instance. Without it nothing else can be built or demonstrated.

**Independent Test**: Run the start action with `BTC/USDT` and `1h`. Confirm the summary lists every required value, the printed address opens a page showing the Instance's state as Running with a transition reason, and the page is reachable only from the local machine.

**Acceptance Scenarios**:

1. **Given** no other Instances are running, **When** the Operator starts an Instance with pair `BTC/USDT` and interval `1h` and no optional parameters, **Then** the Instance runs in paper mode on the default exchange, a free local port is chosen, and the summary prints dashboard address, Instance identifier, exchange, pair, interval, mode, allocation, and active limit values.
2. **Given** a started Instance, **When** the Operator opens the printed dashboard address, **Then** a placeholder page shows the Instance identifier, pair, interval, mode, current state, and the reason for the latest transition.
3. **Given** the Operator starts an Instance, **When** startup completes, **Then** the Instance passed through Starting and is now Running, and the transition reason is available on both the command line and the dashboard.
4. **Given** two Instances started with different pairs, **When** both run, **Then** each has its own identifier and its own dashboard port, and stopping or failing one does not affect the other.
5. **Given** the Operator pins a dashboard port that is free, **When** the Instance starts, **Then** the dashboard is served on exactly that port.

---

### User Story 2 - Invalid input is refused with a clear message (Priority: P1)

The Operator mistypes or supplies an unsupported or inconsistent value. The program refuses to start, prints to the error stream what was wrong and how to fix it, names the offending setting, and exits with a non-zero status. No Instance is left behind.

**Why this priority**: Operator trust and safety depend on bad input never producing a half-configured Instance. Validation is also the contract every later feature's settings plug into.

**Independent Test**: Start with interval `2m`; with a pinned port already in use; with a malformed pair; with mode `live`; with a non-positive allocation; with an out-of-bounds limit. Each must exit non-zero with a message naming the setting, and `list` must show no new Instance.

**Acceptance Scenarios**:

1. **Given** interval `2m`, **When** the Operator starts an Instance, **Then** the program exits non-zero and the error names the interval setting and lists the supported intervals.
2. **Given** a pinned port that another process is already using, **When** the Operator starts an Instance, **Then** the program exits non-zero with a message saying the port is in use.
3. **Given** a pair not in canonical `BASE/QUOTE` form (e.g. `BTCUSDT`), **When** the Operator starts an Instance, **Then** the program exits non-zero naming the pair setting and showing the expected form.
4. **Given** mode `backtest` or `live`, **When** the Operator starts an Instance, **Then** the program exits non-zero stating that only paper mode is accepted in this version.
5. **Given** a configuration value that is invalid (wrong type, non-positive allocation, outside the allowed bounds) or inconsistent with another value, **When** the Operator starts an Instance, **Then** the program refuses to start and names the setting and, where relevant, the source (file, profile, or command-line) it came from.
6. **Given** any failure, **When** the program exits, **Then** the message is written to the error stream, the exit status is non-zero, and no secret value appears in the message.

---

### User Story 3 - List and stop Instances (Priority: P1)

The Operator lists the Instances on the machine (identifier, pair, interval, mode, state, dashboard address) in human-readable or machine-readable form, and stops a chosen Instance. A stopping Instance moves through Stopping to Stopped and its dashboard is released.

**Why this priority**: Without list and stop the Operator cannot manage what was started; machine-readable output is the hook for scripting and later automation.

**Independent Test**: Start a paper Instance, run list in machine-readable form and find the Instance in state Running with its dashboard address, stop it, and confirm the state progression Stopping then Stopped and that the port is freed.

**Acceptance Scenarios**:

1. **Given** a running paper Instance, **When** the Operator lists Instances in machine-readable form, **Then** the output is valid structured data containing that Instance with state Running and its dashboard address.
2. **Given** several Instances, **When** the Operator lists them in the default form, **Then** a plain-text table shows identifier, pair, interval, mode, state, and address, readable without colour.
3. **Given** a running Instance, **When** the Operator stops it, **Then** it moves through Stopping to Stopped, the stop is reported with the transition reason, and its dashboard port is released.
4. **Given** an Instance identifier that does not exist, **When** the Operator asks to stop it, **Then** the program reports that on the error stream and exits non-zero. **Given** an Instance already Stopped (or Failed), **When** the Operator asks to stop it, **Then** the program states it is already stopped (or not running, with the failure reason), exits zero, and leaves the record unchanged.
5. **Given** an Instance whose process has died without a clean stop, **When** the Operator lists Instances, **Then** it is not shown as Running; it is shown as Failed with a reason.
6. **Given** a single Instance identifier, **When** the Operator requests its status (human or machine-readable), **Then** state, reason for the latest transition, and the resolved settings are shown.

---

### User Story 4 - Layered configuration with visible provenance (Priority: P2)

Settings resolve in a fixed order: built-in defaults, then account-level configuration, then a named profile, then command-line parameters; later layers override earlier ones. The startup summary prints each resolved value together with where it came from (default, account configuration, profile name, or command line).

**Why this priority**: Every later feature adds settings. The resolution order and provenance display must exist and be trusted before limits and strategy profiles arrive. Defaults alone already satisfy Stories 1–3, so this ranks below them.

**Independent Test**: Provide an account-level configuration setting a capital allocation, a profile overriding it, and a command-line value overriding the profile; each start shows the winning value and its source, and removing a layer reveals the previous layer's value.

**Acceptance Scenarios**:

1. **Given** no configuration files and no optional parameters, **When** an Instance starts, **Then** every printed value is labelled as coming from built-in defaults.
2. **Given** account-level configuration setting the allocation, **When** an Instance starts, **Then** the allocation shows the configured value labelled as account configuration.
3. **Given** account configuration and a named profile both setting the same value, **When** the Operator starts with that profile, **Then** the profile value wins and is labelled with the profile name.
4. **Given** a command-line parameter and a profile setting the same value, **When** an Instance starts, **Then** the command-line value wins and is labelled as the command line.
5. **Given** a named profile that does not exist, **When** the Operator starts an Instance, **Then** the program exits non-zero naming the profile and listing the profiles that were found.
6. **Given** a configuration file containing an unrecognised setting name, **When** an Instance starts, **Then** the program refuses to start and names the unknown setting rather than silently ignoring it.
7. **Given** a configured hard-limit value outside its built-in bounds, **When** an Instance starts, **Then** the program refuses to start and names the setting and the allowed range.

---

### Edge Cases

- **Pinned port in use / no free port**: exit with a message that names the port (or says none is available); no Instance record is left in state Starting.
- **Pinned port outside the valid range or privileged**: rejected as an invalid configuration value naming the port setting.
- **Two Instances for the same pair and interval in paper mode**: allowed (FR-1.7 restricts only live mode, which is not available yet); each gets its own identifier and port.
- **Interval written with different case or spacing** (`1H`, ` 1h`): rejected unless it exactly matches a supported value; the message lists the supported ones.
- **Pair with lower-case, extra separators, or identical base and quote** (`btc/usdt`, `BTC//USDT`, `BTC/BTC`): rejected naming the pair setting. Whether the exchange actually lists the pair is out of scope here (see Assumptions).
- **Allocation zero, negative, non-numeric, or with more fractional digits than the quote asset allows**: rejected naming the allocation setting.
- **Program killed abruptly or machine restarted**: the next list shows such Instances as Failed (not Running), with a reason; stale records never block a new start or a port.
- **Stop requested twice, or while Starting**: second stop is idempotent; stop during Starting completes the start attempt's cleanup and ends Stopped.
- **Instance lifecycle record cannot be read or written** (permissions, corrupt file): start refuses with a message naming the location and what to do; list reports the unreadable entry instead of crashing.
- **Output not a terminal / colour unavailable**: output is identical in content and has no escape codes.
- **Dashboard requested from another machine**: the page is not reachable, as it is bound to the local machine only.
- **Concurrent starts**: two simultaneous starts never receive the same port or the same identifier.
- **Secrets**: credentials are never accepted as command-line parameters, and none appear in any output (none are needed in this feature).

## Requirements *(mandatory)*

### Functional Requirements

**Command line**

- **FR-001**: The product MUST be delivered as one self-contained executable providing the actions start, list, status, and stop (FR-1.1, FR-1.10, Constitution V).
- **FR-002**: The start action MUST require a trading pair and a candle interval (FR-1.1).
- **FR-003**: The start action MUST accept optional parameters: mode, exchange, capital allocation in the pair's quote asset, a named configuration profile, and a pinned dashboard port (FR-1.2, FR-1.5).
- **FR-004**: The pair MUST be accepted only in one canonical form, base asset and quote asset separated by `/` (e.g. `BTC/USDT`), each side 2–20 characters of `A–Z`/`0–9`, no surrounding whitespace, with base and quote different (FR-1.3).
- **FR-005**: The interval MUST be exactly one of `5m`, `15m`, `30m`, `1h`, `4h`, `1d` (case-sensitive); any other value MUST be rejected with an error that names the setting and lists all supported intervals (FR-1.4, EC-1.2).
- **FR-006**: Mode MUST be written `paper`, `backtest`, or `live` and MUST default to `paper`. Only paper MUST be accepted in this version; backtest and live MUST be rejected with a message that they are not yet available (FR-1.2).
- **FR-007**: Exchange MUST default to `binance`, the only supported exchange; an unsupported exchange MUST be rejected listing the supported ones (FR-1.2).
- **FR-008**: Human-readable output MUST be fully readable without colour and MUST NOT depend on terminal capabilities. List and status actions MUST offer a machine-readable output option that emits a single valid JSON document on stdout and nothing else (NFR-8.4).
- **FR-009**: All failures MUST be printed to the error stream and end with a non-zero exit status; successful actions MUST exit zero. Error messages MUST state what happened, what the program did, and what the Operator should do (Constitution VIII, NFR-7.4).
- **FR-010**: The program MUST NOT accept a credential, secret, or token as a command-line parameter (FR-2.1, Constitution VII).

**Configuration**

- **FR-011**: Settings MUST resolve in this fixed order, later overriding earlier: built-in defaults, account-level configuration, named profile, command-line parameters (FR-14.1).
- **FR-011a**: `pair` and `interval` MUST come from the command line only. `mode`, `exchange`, `allocation`, `port`, and every limit value MUST be settable in any layer. Allocation MUST default to 1,000 units of the quote asset and MUST be a positive decimal with at most 8 fractional digits.
- **FR-012**: The startup summary MUST print every resolved value together with its source layer, naming the profile when the source is a profile (FR-14.1).
- **FR-013**: The program MUST validate the full resolved configuration before starting and MUST refuse to start on an invalid, unknown, or internally inconsistent value, naming the setting and its source (FR-14.3).
- **FR-014**: The active limit values (the Operator-configurable hard limits with their built-in defaults and bounds) MUST be resolvable through the same layers, MUST be printed in the startup summary and shown on the dashboard, and values outside their built-in bounds MUST be rejected (FR-14.4, RP-9). The limit set is exactly the 13 RP-9 rows with RP-9 defaults and inclusive bounds, except that the approval-expiry default is the shorter of 30 minutes and one interval; a configured approval expiry longer than one interval MUST be rejected as inconsistent, naming both `approval expiry` and `interval`. These limits are display-and-validate only in this feature; nothing enforces them yet.
- **FR-015**: The account-level configuration and named profiles MUST be stored as plain files in a per-user location; files the product creates MUST be readable and writable only by the Operator's user (NFR-3.9).

**Instance lifecycle**

- **FR-016**: Every Instance MUST be in exactly one of Starting, Running, Halted, Killed, Stopping, Stopped, or Failed at all times, and every transition MUST carry a human-readable reason (FR-1.6, DM-2). In this feature only the transitions Starting→Running, Starting→Failed, Running→Stopping→Stopped, and a crash detected as →Failed are reachable; Halted and Killed exist in the state set for later features.
- **FR-017**: Each Instance MUST get a unique identifier at start, never reused on the machine; status and stop match it exactly (DM-2). Every start creates a new Instance; restart/resume is out of scope.
- **FR-018**: On start the program MUST choose a free local port at random, or use the pinned port (1024–65535) when given, binding to the loopback interface only, and MUST exit with a clear message if the pinned port is in use or no port is available (FR-1.5, EC-1.6).
- **FR-019**: On successful start the program MUST print the dashboard address, Instance identifier, exchange, pair, interval, mode, allocation, and active limit values (FR-1.5).
- **FR-020**: Each Instance MUST run independently; the failure or stop of one MUST NOT stop, block, or corrupt another (FR-1.13).
- **FR-021**: The list action MUST show for every Instance on the machine: identifier, pair, interval, mode, state, and dashboard address. List MUST include Instances in every state, newest start first; the address is shown only while Starting, Running, or Stopping (empty / `null` otherwise). An Instance whose process has disappeared without a clean stop MUST be shown as Failed with reason "process exited without a clean stop", never as Running, and that Failed transition MUST be persisted when list, status, or stop detects it.
- **FR-022**: The status action MUST show one Instance's state, reason for the latest transition, and resolved settings with their sources.
- **FR-023**: The stop action MUST move the Instance through Stopping to Stopped, release its dashboard port, persist the final state with its reason, and report that no positions or orders remain open (none exist yet) (FR-1.11). Stopping an already Stopped or Failed Instance MUST exit zero with a message and leave the record unchanged; an unknown identifier MUST exit non-zero. The start action runs in the foreground; an interrupt or terminate signal to it MUST perform the same graceful stop with reason "stopped by signal".
- **FR-024**: Starting MUST NOT leave a visible Instance behind when validation fails; a start that fails after the Instance record exists MUST end in Failed with a reason.

**Dashboard placeholder**

- **FR-025**: Each Instance MUST serve a placeholder dashboard page at its address showing identifier, exchange, pair, interval, mode, allocation, active limits, current state, and the reason for the latest transition. State MUST be conveyed with text, not colour alone (NFR-8.2). The page is rendered from current state on each request.
- **FR-026**: The dashboard MUST be served from the single executable (no separate asset files required at run time) and MUST bind to the local machine only by default (Constitution V, VII; NFR-3.2).
- **FR-027**: The dashboard MUST be read-only in this feature: it exposes no state-changing action.

**Out of scope for this feature**: market data, exchange connectivity and pair-listing checks, agents, orders, any trading, backtest and live modes, promotion criteria, kill switches, setup check, Account Risk Budget, resume of prior state, real dashboard content, authentication for remote access.

### Key Entities

- **Instance**: One started run of the program for a pair, interval, and mode. Attributes: identifier, exchange, pair, interval, mode, state, reason for latest transition, capital allocation, resolved configuration with the source of each value, dashboard address (current run only), started and stopped times in UTC (DM-2).
- **Instance State**: One of Starting, Running, Halted, Killed, Stopping, Stopped, Failed, with the reason for the latest transition.
- **Resolved Configuration**: The complete set of settings for an Instance, each paired with the layer it came from (default, account configuration, profile, command line).
- **Configuration Profile**: A named set of setting overrides the Operator selects at start.
- **Limit Values**: The Operator-configurable hard-limit settings, each with a default and built-in bounds, displayed and validated here but not yet enforced.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: From a fresh install, an Operator can start a paper Instance and see its dashboard page in under 1 minute using only the printed summary, with no extra setup.
- **SC-002**: A started Instance reaches the Running state and its dashboard responds within 3 seconds on a typical laptop.
- **SC-003**: 100% of the rejected-input scenarios (unsupported interval, port in use, malformed pair, unsupported mode, invalid or out-of-bounds value, unknown profile or setting) exit non-zero, write to the error stream, and name the offending setting.
- **SC-004**: After starting then listing in machine-readable form, the Instance is present in state Running with a working dashboard address in 100% of runs; after stop it is reported Stopped and the port can be reused immediately.
- **SC-005**: With five Instances running at once, stopping or crashing any one leaves the other four listed as Running with working dashboards.
- **SC-006**: For every printed setting, an Operator can tell which layer supplied it, verified by test cases covering all four layers.
- **SC-007**: All human-readable output remains complete and unambiguous with colour disabled, and all machine-readable output parses as valid structured data in 100% of runs.
- **SC-008**: The product installs as a single file with no additional runtime, interpreter, or asset directory.

## Assumptions

- **Supported intervals**: the fixed set is 5m, 15m, 30m, 1h, 4h, 1d, written exactly so (see Clarifications). The source requirement fixes only the range (5 minutes to 1 day).
- **Default exchange**: Binance, the only adapter in version 1 (Constitution IV). No exchange connection is made in this feature, so the pair is checked for canonical form only; "listed for spot trading" validation arrives with the exchange feature (FR-1.3 remainder, EC-1.1).
- **Default allocation and limits**: hard-limit defaults and bounds come from RP-9; allocation defaults to 1,000 quote-asset units since no balance can be read yet (see Clarifications). They are printed but not enforced.
- **Instance records**: Instance state is kept in a per-user location on the machine so that separate invocations of the program can list and stop each other's Instances. Records are readable only by the Operator's user. How "process disappeared" is detected is a planning decision.
- **Foreground**: the start action runs the Instance in the foreground of its terminal as its own process; list, status, and stop work from another terminal (see Clarifications).
- **Configuration location**: account-level configuration and profiles are files under the Operator's per-user configuration directory; their exact names and format are chosen in planning. Absence of either file is normal and not an error.
- **Loopback only**: no remote access, sign-in, or encryption in this feature; the dashboard is local only.
- **Time**: all timestamps are recorded in UTC (NFR-5.4).
- **Single Operator, single machine**: no multi-user concerns (Constitution IX).
- **Later features** (market data, audit trail, agent cycle, policy engine, paper execution, real dashboard) depend on this feature's Instance lifecycle and configuration resolution; they are not started here.
