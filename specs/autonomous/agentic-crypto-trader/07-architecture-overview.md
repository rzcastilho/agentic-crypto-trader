# 07 — Architecture Overview

Logical components and responsibilities only. No technology choices.

## 1. Guiding principles

- **AR-P1 Reasoning and authority are separated.** Agents reason and propose. Deterministic components decide whether an action is allowed and carry it out. No AI model sits on the path between "allowed" and "order sent".
- **AR-P2 Safety survives the product.** Protection for open positions rests on the exchange, so it holds when the product is down.
- **AR-P3 One contract per outside dependency.** Exchange, AI model provider, news, and notifications each sit behind a neutral contract so they can be swapped or multiplied.
- **AR-P4 Instances are isolated; account risk is shared.** Each Instance is self-contained. A small shared layer coordinates what must be account-wide.
- **AR-P5 Everything is recorded before it is acted upon.**

## 2. Component overview

```mermaid
flowchart LR
    subgraph Operator side
        CLI[Command Line]
        DASH[Dashboard]
    end
    subgraph Instance
        SUP[Instance Supervisor]
        MD[Market Data Service]
        SNAP[Snapshot Builder]
        ORCH[Agent Orchestrator]
        AG[Agent Team]
        PE[Policy Engine]
        AP[Approval Gate]
        EX[Executor]
        PM[Position Monitor]
        REC[Record Keeper]
        AN[Analytics]
        AL[Alerting]
        SIM[Fill Simulator]
    end
    subgraph Shared on the machine
        ACC[Account Coordinator]
        REG[Instance Registry]
        STORE[(Record Store)]
    end
    subgraph Outside
        ADP[Exchange Adapter]
        XCH[(Exchange)]
        LLM[(AI Model Provider)]
        NEWS[(News Sources)]
        NOTIF[(Notification Channel)]
    end
    CLI --> SUP
    DASH <--> SUP
    SUP --> ORCH
    MD --> SNAP --> ORCH
    NEWS --> SNAP
    ORCH <--> AG
    AG <--> LLM
    ORCH --> PE
    PE <--> ACC
    PE --> AP --> EX
    DASH --> AP
    EX --> ADP
    EX --> SIM
    ADP <--> XCH
    ADP --> MD
    PM --> EX
    ADP --> PM
    SUP --> REG
    REC --> STORE
    AN --> STORE
    AL --> NOTIF
    AL --> DASH
```

## 3. Components

| ID | Component | Responsibility | AI inside |
|---|---|---|---|
| AR-1 | **Command Line** | Parses parameters, starts and stops Instances, lists Instances, triggers kill switches, runs the setup check. | No |
| AR-2 | **Instance Supervisor** | Owns the Instance's state machine, schedules cycles at candle closes, enforces cycle deadlines, coordinates start-up reconciliation and shutdown. | No |
| AR-3 | **Market Data Service** | Maintains candles, bid/ask, and volume for the pair from the adapter; detects gaps and staleness; computes indicators. | No |
| AR-4 | **Snapshot Builder** | Assembles the Market Snapshot, including news, Lessons, position, and risk state; marks untrusted content; bounds its size. | No |
| AR-5 | **Agent Orchestrator** | Runs the decision protocol: invokes each role in order, passes outputs between roles, validates structure, enforces the limit on exchanges per cycle, records each Agent Report. | No (it drives agents) |
| AR-6 | **Agent Team** | The roles defined in file 11. Each role receives context and returns a structured output with reasoning. | Yes |
| AR-7 | **Policy Engine** | Evaluates every proposed action against every hard limit using computed, not agent-stated, values. Issues a pass bound to one action and one cycle, or a rejection with reasons. | No |
| AR-8 | **Approval Gate** | Compares order value with the autonomy threshold, creates and expires Approval Requests, triggers re-validation on approval. | No |
| AR-9 | **Executor** | The only component that sends trading requests. Conforms orders to trading rules, places entries, protective stops, targets, and exits, handles unknown outcomes. Holds the exchange credential in live mode. | No |
| AR-10 | **Position Monitor** | Runs continuously between cycles: tracks fills, verifies the protective stop exists and matches the position, enforces time-based exits, triggers event cycles, performs periodic reconciliation. | No |
| AR-11 | **Fill Simulator** | Stands in for the exchange's trading side in backtest and paper modes using the fill model. | No |
| AR-12 | **Exchange Adapter** | Implements the INT-1 contract for one exchange. | No |
| AR-13 | **Account Coordinator** | Shared across Instances of one exchange account: Account Risk Budget, combined loss and drawdown, global kill status, single-live-Instance rule, shared request-limit accounting. | No |
| AR-14 | **Instance Registry** | Shared list of Instances on the machine with their state and dashboard addresses; detects Instances that vanished. | No |
| AR-15 | **Record Keeper** | Writes Decision Records, orders, fills, evaluations, Operator Actions, and usage as append-only entries, before the corresponding action where applicable. | No |
| AR-16 | **Analytics** | Derives performance, benchmark, cost, and attribution figures from records. | No |
| AR-17 | **Alerting** | Classifies events into alerts, de-duplicates, shows them in the dashboard, sends them to the notification channel. | No |
| AR-18 | **Dashboard** | Presents Instance and Account views; accepts Operator actions and passes them to the Supervisor, Approval Gate, or settings. | No |
| AR-19 | **Review Service** | Runs the Reviewer role after trades close and at period ends; manages Lessons and parameter change proposals. | Yes (Reviewer role) |
| AR-20 | **Model Gateway** | Single path to the AI model provider: applies role-to-model-tier mapping, timeouts, spend caps, usage recording, and content rules (FR-2.2). | No |
| AR-21 | **Explainer** | Answers Operator questions from stored records only. Has read access to records and no path to the Agent Team, settings, or the Executor. | Yes |
| AR-22 | **Remote Access Gateway** | Single stable entry point per machine for remote dashboard access: sign-in, sessions, lockout, per-action remote permissions, routing to Instance dashboards. | No |
| AR-23 | **Heartbeat Emitter** | Sends the periodic alive signal to the external monitor. | No |

## 4. Communication patterns

| Interaction | Pattern |
|---|---|
| Candle close → cycle start | Event-driven |
| Orchestrator ↔ agents | Sequential request/response within a cycle, with one parallel step for the analysts |
| Proposal → Policy Engine → Approval Gate → Executor | Synchronous chain; each step produces a record before the next begins |
| Approval | Asynchronous; waits for the Operator until expiry |
| Executor ↔ exchange | Request/response for commands; pushed updates for order and fill events, with polling as fallback |
| Position Monitor | Continuous loop independent of cycles |
| Instance ↔ Account Coordinator | Synchronous read-and-reserve when checking account limits, so two Instances cannot both consume the same remaining budget |
| Global kill | Broadcast to all Instances; each confirms; unconfirmed Instances are reported |
| Dashboard | Pushed updates from the Instance; Operator actions as requests |
| Records | Written synchronously before money-affecting actions; analytics derived asynchronously |

## 5. Trust boundaries

1. **Agent boundary.** Everything an agent produces is untrusted input to the rest of the system: validated for structure, checked for numeric consistency, and subject to the Policy Engine.
2. **External content boundary.** News and other outside text is untrusted input to agents.
3. **Credential boundary.** Only the Executor and the Exchange Adapter handle the exchange credential; only the Model Gateway handles the AI provider credential.
4. **Operator boundary.** Only authenticated Operator actions change limits, thresholds, state, or Lessons.
5. **Remote boundary.** Everything arriving from outside the machine passes the Remote Access Gateway, which permits only the remotely allowed actions (FR-9.23).

## 6. Mode differences

| Component | Backtest | Paper | Live |
|---|---|---|---|
| Market Data Service | Historical replay | Live | Live |
| Executor target | Fill Simulator | Fill Simulator or exchange test environment | Exchange |
| Account Coordinator | Not used | Simulated account | Real account |
| Clock | Simulated | Real | Real |
| Everything else | Identical | Identical | Identical |

## 7. Deliberately excluded

Deployment layout, process boundaries, storage technology, interface technology, and hosting are decisions for a downstream design document. This specification requires only the logical separation and guarantees stated above.
