# 04 — Data Model

Logical entities only. Types are logical: identifier, text, number, amount (a number with an asset), timestamp, duration, enumerated value, reference, list. Storage design is out of scope.

## 1. Entity overview

```mermaid
erDiagram
    EXCHANGE_ACCOUNT ||--o{ INSTANCE : hosts
    EXCHANGE_ACCOUNT ||--|| ACCOUNT_RISK_STATE : has
    INSTANCE ||--o{ DECISION_RECORD : produces
    INSTANCE ||--o{ POSITION : holds
    INSTANCE ||--|| INSTANCE_RISK_STATE : has
    DECISION_RECORD ||--o{ AGENT_REPORT : contains
    DECISION_RECORD ||--o| TRADE_PROPOSAL : yields
    DECISION_RECORD ||--o{ POLICY_EVALUATION : includes
    TRADE_PROPOSAL ||--o| APPROVAL_REQUEST : may_need
    DECISION_RECORD ||--o{ ORDER : results_in
    ORDER ||--o{ FILL : has
    POSITION ||--o{ ORDER : built_from
    POSITION ||--o| TRADE_REVIEW : reviewed_by
    INSTANCE ||--o{ LESSON : scoped_to
    INSTANCE ||--o{ ALERT : raises
    DECISION_RECORD ||--o{ MODEL_USAGE : costs
```

## 2. Entities

### DM-1 Exchange Account
One account on one exchange, as used by the product.

| Attribute | Type | Notes |
|---|---|---|
| Account reference | identifier | Internal; never the credential |
| Exchange | enumerated value | Which adapter |
| Label | text | Operator-chosen |
| Detected permissions | list of enumerated values | From the last setup check |
| Declared capabilities | list | From the adapter (FR-3.2) |
| Account Risk Budget | amount | Per quote asset |

### DM-2 Instance
One running or past combination of exchange account, pair, interval, and mode.

| Attribute | Type | Notes |
|---|---|---|
| Instance identifier | identifier | |
| Exchange Account | reference | Absent for backtests without an account |
| Pair | text (canonical base and quote) | |
| Interval | enumerated value | |
| Mode | enumerated value | Backtest, paper, live |
| State | enumerated value | See lifecycle below |
| State reason | text | |
| Capital allocation | amount in quote asset | |
| Autonomy threshold | amount | |
| Resolved configuration | structured settings with source of each | FR-14.1 |
| Strategy profile | reference | |
| Dashboard address | text | Current run only |
| Started, stopped | timestamps | |
| Promotion override | yes/no with timestamp | FR-1.9 |

**Lifecycle.**

```mermaid
stateDiagram-v2
    [*] --> Starting
    Starting --> Running: validation and reconciliation pass
    Starting --> Halted: reconciliation unresolved
    Starting --> Failed: cannot start
    Running --> Halted: limit or health rule trips
    Halted --> Running: condition clears or Operator resumes
    Running --> Killed: kill switch
    Halted --> Killed: kill switch
    Killed --> Running: Operator resumes explicitly
    Running --> Stopping: Operator stops
    Halted --> Stopping
    Killed --> Stopping
    Stopping --> Stopped
    Running --> Failed: unrecoverable error
    Stopped --> Starting: restart
    Failed --> Starting: restart
```

### DM-3 Market Snapshot
The information assembled for one cycle.

Attributes: snapshot identifier; Instance; cycle time; candle series (per interval used); indicator values; best bid, best ask, spread; recent volume; position summary; risk state summary; list of News Items; list of Lessons in force; data freshness timestamps per source.

### DM-4 News Item
An external text item relevant to the pair's assets.

Attributes: identifier; source name; published time; received time; headline; body or excerpt; assets mentioned; severity assessed by the system (none, low, high); trust level of the source (Operator-configured).

### DM-5 Decision Record
The complete account of one cycle. Append-only.

| Attribute | Type |
|---|---|
| Record identifier | identifier |
| Instance | reference |
| Cycle time and trigger | timestamp; enumerated (scheduled, event, Operator request) |
| Market Snapshot | reference |
| Agent Reports | list of references |
| Outcome | enumerated: no action, entry proposed, position action, abandoned, skipped |
| Trade Proposal or Position Action | reference, optional |
| Risk Manager verdict | enumerated: approved, reduced, vetoed; with reasons |
| Policy Evaluations | list of references |
| Approval Request | reference, optional |
| Orders | list of references |
| Agent instruction versions and models in force | structured |
| Cycle duration | duration |
| Cycle AI cost | amount |

### DM-6 Agent Report
One agent's contribution to one cycle.

Attributes: agent role; input summary; structured output; reasoning text; stated confidence; objections raised; started and finished timestamps; Model Usage reference.

### DM-7 Trade Proposal
Attributes: identifier; side; entry method; reference price; entry tolerance; quantity; order value; protective stop price; profit target (optional); time-based exit (optional); maximum loss; planned reward-to-risk ratio; rationale; evidence references; status.

**Lifecycle.**

```mermaid
stateDiagram-v2
    [*] --> Drafted
    Drafted --> Vetoed: Risk Manager veto
    Drafted --> RiskApproved: approved or reduced
    RiskApproved --> PolicyRejected: any rule fails
    RiskApproved --> AwaitingApproval: passes, above threshold
    RiskApproved --> Executing: passes, at or below threshold
    AwaitingApproval --> Executing: Operator approves and re-check passes
    AwaitingApproval --> Rejected: Operator rejects
    AwaitingApproval --> Expired: no response in time
    AwaitingApproval --> Cancelled: re-check fails
    Executing --> Filled
    Executing --> PartiallyFilled
    Executing --> Unfilled: entry window ends
    Executing --> Failed: exchange rejects
```

### DM-8 Position Action
A decision about an open position. Attributes: type (hold, adjust stop, partial exit, full exit); new stop price or exit quantity; rationale; initiator (agent team, system rule, Operator).

### DM-9 Policy Evaluation
Attributes: rule identifier (RP number); inputs measured; limit value in force; result (pass, fail); evaluation time; phase (initial, re-check on approval).

### DM-10 Approval Request
Attributes: Trade Proposal; created time; expiry time; status (pending, approved, approved reduced, rejected, expired, cancelled); approved quantity; Operator note; resolution time.

### DM-11 Order
Attributes: internal identifier; client-generated request identifier; exchange-assigned identifier; Instance; Decision Record or Operator action; purpose (entry, protective stop, profit target, exit, kill-switch exit); side; type; price(s); quantity; status (pending submission, open, partially filled, filled, cancelled, rejected, unknown); timestamps for each status change; simulated yes/no.

### DM-12 Fill
Attributes: Order; exchange fill identifier; price; quantity; fee amount; fee asset; fee converted to quote; values in reporting currency with each rate and rate source used; timestamp; slippage against reference price.

### DM-13 Position
The Instance's holding in its pair from first entry fill to final exit.

Attributes: identifier; Instance; status (open, closed, residual dust); quantity; average entry price; current protective stop; current target; opened and closed timestamps; realized result gross and net of fees; exit type; allocated AI cost; Trade Review reference.

### DM-14 Instance Risk State
Attributes: Instance capital; set-aside gains; Instance equity; peak equity; current drawdown; result today; entries today; consecutive losses; cooldown until; AI spend today; active halts (list of rule identifiers with since-when).

### DM-15 Account Risk State
Shared by all Instances of one Exchange Account. Attributes: total allocated; combined equity; combined peak; combined drawdown; combined result today; AI spend today across Instances; global kill status; list of live Instances.

### DM-16 Model Usage
Attributes: Decision Record or Review; agent role; model tier; input and output usage units; unit prices in force; computed cost; timestamp.

### DM-17 Trade Review
Attributes: Position; expectation at entry; what happened; assessment of each agent's contribution; mistakes identified; candidate Lessons; created time.

### DM-18 Lesson
Attributes: identifier; statement; scope (Instance, pair, all); origin mode (backtest, paper, live); supporting trades; status (pending, accepted, rejected, retired); Operator edits; accepted time; performance before and after.

### DM-19 Parameter Change Proposal
Attributes: parameter; current value; proposed value; rationale; supporting evidence; status (pending, accepted, rejected); effective-from cycle.

### DM-20 Alert
Attributes: identifier; Instance or account; severity; type; description; linked record; raised time; acknowledged time; cleared time; notification delivery status.

### DM-21 Operator Action
Every Operator-initiated change. Attributes: action type (limit change, threshold change, approval, rejection, manual close, kill, resume, Lesson decision, override); previous and new values; confirmation given; timestamp; origin (dashboard, command line).

### DM-22 Backtest Run
Attributes: Instance; date range; fill model settings; reduced-cost mode yes/no; progress; estimated and actual AI spend; report reference; reliability flags.

### DM-23 Strategy Profile
Attributes: name; style description given to the Strategist; tunable parameters and current values; version.

### DM-24 Promotion Status
Keyed by exchange, pair, interval, and strategy profile. Attributes: completed backtests; paper period start; paper days accumulated; paper closed trades; breaches; gaps; eligible yes/no.

### DM-25 Operator Question
Attributes: question text; subject record; answer; records cited; Model Usage reference; timestamp.

### DM-26 Remote Session
Attributes: start and end time; device description; network origin; sign-in result; whether the device was seen before; Operator Actions performed.

## 3. Relationship rules

- **DM-R1** Every Order belongs to exactly one Instance and references exactly one Decision Record or Operator Action.
- **DM-R2** Every Fill belongs to exactly one Order.
- **DM-R3** An Instance has at most one open Position.
- **DM-R4** An open Position in paper or live mode always has an associated open protective stop Order, except during the placement window allowed by RP-3.1.
- **DM-R5** Records from different modes never share a Position, and analytics never aggregate across modes.
- **DM-R6** Decision Records, Orders, Fills, Policy Evaluations, and Operator Actions are never modified after creation except for status progression of Orders, Proposals, and Approval Requests, each of which keeps its full history.

## 4. Retention

- **DM-RT1** Trading records, Decision Records, and Operator Actions are kept indefinitely unless the Operator deletes an entire Instance's history deliberately.
- **DM-RT2** Raw market data used in snapshots is kept in full for one year *(default)* and may be compacted afterwards, provided each Decision Record remains reproducible from what is kept.
