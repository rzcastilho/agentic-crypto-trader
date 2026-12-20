# 02 — User Journeys

Each journey lists a trigger, the main path, decision points, and alternate paths. Requirement IDs refer to `03-functional-requirements.md`.

## J-1 One-time setup

**Trigger.** The Operator has installed the product and has an exchange account.

1. The Operator creates an exchange credential restricted to reading account data and spot trading, with withdrawals disabled and, where the exchange supports it, restricted to the Operator's network address.
2. The Operator stores the exchange credential and the AI model provider credential in the local secret store the product reads from (FR-2.1).
3. The Operator runs the setup check command. The system verifies each credential, reports the permissions it detected, and reports the account's spot balances (FR-2.3).
4. The Operator sets the Account Risk Budget: the total capital all Instances together may use on this exchange account (FR-7.2).
5. The Operator optionally connects the outbound notification channel and sends a test message (FR-10.4).

**Alternate paths.**

- *Credential allows withdrawals.* The check fails with an explanation. Live mode stays blocked until the Operator replaces the credential. Backtest and paper modes remain available (FR-2.4).
- *No exchange credential at all.* Backtest and paper modes work using public market data only.

## J-2 Start an Instance

**Trigger.** The Operator wants to trade or rehearse a pair.

1. The Operator runs the command with a pair and an interval, and optionally a mode, an exchange, and a capital allocation. Mode defaults to paper; exchange defaults to the first supported exchange.
2. The system validates the pair against the exchange's tradable spot pairs, the interval against supported intervals, and the allocation against the Account Risk Budget.
3. The system picks a free local port, starts the dashboard, and prints the address, the Instance identifier, the mode, and the active limits.
4. The system loads recent market history, reconciles any position and orders this Instance left behind in a previous run (J-9), and enters the **Running** state.
5. The first decision cycle runs at the next candle close.

```mermaid
flowchart TD
    A[Operator runs command with pair and interval] --> B{Pair, interval, allocation valid?}
    B -- No --> X[Print reason and exit]
    B -- Yes --> C{Live mode?}
    C -- No --> F[Start dashboard on free port]
    C -- Yes --> D{Promotion criteria met and credential safe?}
    D -- No --> Y[Refuse live; explain what is missing]
    D -- Yes --> E{Another live Instance on same pair, interval, and account?}
    E -- Yes --> Z[Refuse; show the running Instance address]
    E -- No --> F
    F --> G[Load history and reconcile prior state]
    G --> H[Running: wait for candle close]
```

**Alternate paths.**

- *Live requested without a completed backtest and paper period for this pair and interval.* The system refuses and lists what is missing. The Operator may override with an explicit acknowledgement flag; the override is recorded in the audit trail (FR-1.9).
- *Allocation exceeds the remaining Account Risk Budget.* The system refuses and shows the remaining budget.

## J-3 A decision cycle that executes automatically

**Trigger.** A candle closes for the Instance's interval.

1. The system assembles the Market Snapshot.
2. The analysts each produce an Analysis Report.
3. The Strategist produces a Trade Proposal or a decision to do nothing.
4. The Risk Manager reviews the proposal and approves, reduces, or vetoes it.
5. The Policy Engine checks the resulting proposal against every hard limit.
6. The notional value is at or below the autonomy threshold, so the Executor places the entry order and, on fill, the protective stop.
7. The dashboard shows the new position, and the Decision Record is complete and readable.

```mermaid
sequenceDiagram
    participant M as Market Data
    participant A as Analysts
    participant S as Strategist
    participant R as Risk Manager
    participant P as Policy Engine
    participant O as Operator
    participant E as Executor
    participant X as Exchange
    M->>A: Market Snapshot at candle close
    A->>S: Analysis Reports
    S->>R: Trade Proposal
    R->>P: Approved or reduced proposal
    P-->>S: Rejected with reasons (cycle ends)
    P->>E: Passed, below threshold
    P->>O: Passed, above threshold: approval request
    O->>E: Approve before expiry
    E->>X: Entry order
    X->>E: Fill
    E->>X: Protective stop order
```

**Alternate paths.**

- *No trade.* The Strategist decides to do nothing. The Decision Record still stores the reports and the reason.
- *Veto.* The Risk Manager vetoes. The cycle ends; the reason is recorded.
- *Policy rejection.* The Policy Engine rejects. The cycle ends; the failing rule is recorded. There is no retry within the same cycle.
- *Cycle overrun.* The team does not finish before the cycle deadline. The cycle is abandoned with no order (FR-4.9).

## J-4 A trade that needs approval

**Trigger.** A proposal passes the Policy Engine with a notional value above the autonomy threshold.

1. The system creates an Approval Request and sends a notification containing pair, side, size, entry reference price, stop, target, maximum loss in quote currency, and expiry time.
2. The Operator opens the dashboard, reads the summary and, if wanted, the full Decision Record.
3. The Operator approves.
4. The Policy Engine re-checks the proposal against current price and limits.
5. The Executor places the orders.

**Alternate paths.**

- *Reject.* The Operator rejects, optionally with a note. The note is stored and given to the Reviewer.
- *Expiry.* No response before expiry. The proposal expires and nothing is traded.
- *Price moved.* The re-check finds the price outside the proposal's entry tolerance. The proposal is cancelled and the Operator is told why.
- *Approve with smaller size.* The Operator reduces the size before approving. Increasing size is not offered.

## J-5 Managing and closing a position

**Trigger.** An Instance holds a position.

1. At each cycle, the team reassesses the position: hold, tighten the stop, take partial profit, or exit.
2. Risk-reducing actions (tightening a stop, reducing or closing the position) execute without Operator approval at any size.
3. The position closes through the protective stop, the profit target, an agent exit decision, a time-based exit, a halt with flatten, or the Operator.
4. On close, the system records the realized result net of fees and queues a Trade Review.

**Alternate path.** The Operator closes the position manually from the dashboard at any time. The Decision Record marks the exit as Operator-initiated.

## J-6 Backtest

**Trigger.** The Operator wants evidence before paper trading.

1. The Operator starts the command in backtest mode with a pair, interval, date range, and starting allocation.
2. The system replays history candle by candle, running the same decision cycle and the same Policy Engine, with simulated fills, fees, and slippage.
3. The dashboard shows progress, running cost of AI model usage, and interim results. The Operator can stop early.
4. On completion, the system produces a Backtest Report: results, comparison with holding the pair, drawdown, trade list, and prominent reliability warnings (FR-11.7).

**Decision point.** Before a long backtest starts, the system shows an estimate of AI model spend and waits for confirmation (FR-11.3).

## J-7 Paper trading and promotion to live

1. The Operator runs a paper Instance. It uses live market data and simulated orders.
2. The dashboard shows the paper period's length and the promotion criteria status (FR-1.8).
3. When criteria are met, the dashboard states that the pair and interval are eligible for live mode. It does not start live trading itself.
4. The Operator stops the paper Instance and starts a live Instance with a chosen allocation.

## J-8 Halt and kill switch

**Trigger A — automatic halt.** A loss limit, drawdown limit, spend cap, or health check trips.

1. The Instance enters **Halted**. New entries stop. Existing positions keep their protective stops; exits remain allowed.
2. The system sends a notification stating the cause and what is needed to resume.
3. The Operator reads the cause. Daily limits clear automatically at the next daily reset; drawdown halts require a manual resume with an acknowledgement.

**Trigger B — Operator kill switch.**

1. The Operator presses the Instance Kill Switch or the Global Kill Switch, in any dashboard or by command.
2. The system asks one question: keep positions with stops in place, or sell all Instance positions now.
3. The system cancels pending entry orders, applies the choice, and enters **Killed**.
4. The system confirms the resulting state per Instance: positions, open orders, balances.

**Alternate path.** The exchange is unreachable while flattening. The system retries, reports per Instance what it could not confirm, and keeps alerting until the Operator acknowledges (EC-4.3).

## J-9 Restart and recovery

**Trigger.** An Instance stopped unexpectedly, or the Operator restarts it.

1. On start, the Instance reads its last known state and queries the exchange for its own orders and fills since then.
2. It reconciles: fills that happened while down are recorded; a position without a protective stop gets one immediately; orphaned entry orders are cancelled.
3. The dashboard shows a recovery summary. If anything cannot be reconciled, the Instance starts in **Halted** and asks the Operator to resolve it.

## J-10 Review and learning

1. After each closed trade, the Reviewer writes a Trade Review: what was expected, what happened, what the team should have seen.
2. Periodically, the Reviewer writes proposed Lessons and, where relevant, proposed changes to strategy parameters.
3. Lessons appear in the dashboard as pending. The Operator accepts, edits, or rejects each one.
4. Accepted Lessons become part of the agents' context from the next cycle. Rejected ones are kept for the record and not used.

## J-11 Daily review

1. The Operator opens any dashboard and switches to the account view.
2. The view lists every Instance with mode, state, position, result today, result overall, and costs.
3. The Operator reads the "since last visit" summary, opens Decision Records of interest, and checks spend against caps.

## J-12 Adding another exchange (future; Coinbase planned)

1. A new exchange adapter that satisfies the adapter contract is added to the product.
2. The Operator stores a credential for that exchange and runs the setup check, which reports the exchange's declared capabilities.
3. The Operator starts an Instance naming that exchange. Limits, agents, dashboard, and records behave identically. A separate Account Risk Budget applies per exchange account.
4. If the exchange lacks a required capability, the system refuses live mode on it and states which capability is missing (FR-3.6).

## J-13 Asking about a decision

1. The Operator opens a Decision Record, trade, halt, or performance figure and types a question, for example "why was this entry vetoed?".
2. The Explainer answers in plain language from stored records and links to the records it used.
3. The Operator follows the links to verify the answer.

**Alternate path.** The Operator asks the Explainer to change something or to trade. It does nothing and states where in the dashboard that action is performed.

## J-14 Approving from a phone away from home

**Precondition.** The Operator has enabled remote access on the always-on machine and registered two sign-in factors.

1. A notification announces an Approval Request and links to the machine's remote entry address.
2. The Operator signs in with two factors.
3. The entry page lists the Instances and pending requests. The Operator opens the request and approves, reduces, or rejects it.
4. The session ends on sign-out or after inactivity.

**Alternate paths.**

- *Unknown device.* Sign-in succeeds and the system raises a warning alert naming the new device.
- *Local-only action.* The Operator tries to loosen a limit remotely. The system refuses and explains that the action requires local access.
- *Lockout.* Repeated failed sign-ins lock remote access and raise an alert. Local access is unaffected.

## J-15 Moving from laptop to always-on machine

1. The Operator completes a backtest and a paper period on the laptop.
2. The Operator exports promotion status, accepted Lessons, profiles, and settings.
3. On the always-on machine the Operator imports them and runs the setup check.
4. The Operator starts the live Instance there. The promotion criteria are satisfied by the imported evidence, and the import is visible in the audit trail.
