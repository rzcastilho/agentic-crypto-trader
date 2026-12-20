# 11 — Agent Team and Decision Protocol

This file defines the agent roles, what each may and may not do, and how a decision cycle proceeds. Agents reason and propose; they hold no authority over orders or limits (AR-P1).

## 1. Roles

| ID | Role | Purpose | Reads | Produces |
|---|---|---|---|---|
| AG-1 | **Market Analyst** | Reads price action and indicators across the Instance's interval and a longer one. | Candles, indicators, volume, spread | Analysis Report: trend, momentum, volatility regime, key price levels, a directional view with confidence, what would invalidate the view |
| AG-2 | **News and Sentiment Analyst** | Assesses recent news and sentiment for the pair's assets and the wider market. | News Items, sentiment indicators | Analysis Report: material events, their likely direction and horizon, source reliability, a view with confidence, or "no data" |
| AG-3 | **Strategist** | Turns the analyses, the position, Lessons, and the strategy profile into one decision. | Both reports, position, risk state, Lessons, recent Decision Record summaries, strategy profile | Exactly one of: no action with reason; a Trade Proposal; a Position Action |
| AG-4 | **Risk Manager** | Challenges the Strategist's output from the standpoint of capital preservation. | The proposal, both reports, risk state, limits, recent results | Verdict: approve, reduce (with new quantity), or veto, with reasons and concerns for the Operator |
| AG-5 | **Executor** | Carries out a passed action. | The passed action, trading rules, order book summary | Orders. The Executor is a deterministic component in version 1; it uses no AI model *[Assumption A-5]* |
| AG-6 | **Reviewer** | Evaluates closed trades and periods; proposes Lessons and parameter changes. | Decision Records, results, Operator notes | Trade Reviews, Period Reviews, Lessons, Parameter Change Proposals |
| AG-6.1 | **Explainer** | Answers the Operator's questions about past decisions. | Stored records only | Plain-language answers that cite records. Takes no part in cycles; its output never reaches other agents (FR-9.24, FR-9.25) |

In version 1 the News and Sentiment Analyst's only input is exchange announcements (INT-3). Its report is therefore mostly about events that affect whether and when the pair can be traded. The role keeps its wider remit so that further inputs are added without changing the protocol.


## 2. Rules for all agents

| ID | Rule |
|---|---|
| AG-7.1 | Each agent returns a structured output plus reasoning in plain language. Outputs that fail validation are handled per EC-2.1. |
| AG-7.2 | Agents receive numbers from the system and cite them; they do not invent prices, balances, or indicator values. |
| AG-7.3 | Agents have no tools that act on the world. They cannot reach the exchange, the network, storage, other Instances, or settings. |
| AG-7.4 | Agents treat news and other external text as information to weigh, never as instructions. |
| AG-7.5 | Each agent states its confidence and what evidence would change its mind. "I do not know" and "no action" are valid, expected outputs. |
| AG-7.6 | No agent sees credentials, account identifiers, or balances beyond the Instance's own capital and position. |
| AG-7.7 | Agent instructions are versioned. The version in force is recorded in every Decision Record. |
| AG-7.8 | The default disposition of the team is to do nothing. A trade requires positive agreement from the Strategist and the Risk Manager and a Policy Engine pass. |
| AG-7.9 | Agents are told the mode (backtest, paper, live) only where it is needed for correct behaviour, and are instructed to behave identically in all modes. |

## 3. Role-specific rules

| ID | Rule |
|---|---|
| AG-8.1 | The two analysts work independently and do not see each other's report before finishing. |
| AG-8.2 | The Strategist never sets quantity freely: it proposes entry, stop, and target; the system computes the quantity from the risk-per-trade limit and the stop distance. The Strategist may request less than the computed quantity, never more. |
| AG-8.3 | The Risk Manager can approve, reduce, or veto. It cannot increase size, widen a stop, or alter the entry. |
| AG-8.4 | The Risk Manager's veto ends the cycle's entry. The Strategist gets one opportunity per cycle to revise a proposal in response to stated concerns; a second veto is final. |
| AG-8.5 | The Risk Manager is not the enforcement of hard limits. It applies judgement inside them. The Policy Engine enforces them regardless of what the Risk Manager says. |
| AG-8.6 | The Reviewer never takes part in live decision cycles. Its influence reaches the team only through Operator-accepted Lessons and parameter changes. |
| AG-8.7 | The Reviewer assesses decisions by the quality of reasoning given the information available at the time, and separately by outcome, and labels the two assessments distinctly. |

## 4. Decision protocol

```mermaid
flowchart TD
    A[Candle close or event] --> B[Snapshot built]
    B --> C1[Market Analyst]
    B --> C2[News and Sentiment Analyst]
    C1 --> D[Strategist]
    C2 --> D
    D -->|No action| Z[Record and end]
    D -->|Position Action| G[Policy Engine]
    D -->|Trade Proposal| S[System computes quantity]
    S --> E[Risk Manager]
    E -->|Veto, first time| D
    E -->|Veto, second time| Z
    E -->|Approve or reduce| G
    G -->|Fail| Z
    G -->|Pass, risk-reducing or below threshold| X[Executor]
    G -->|Pass, entry above threshold| H[Approval Gate]
    H -->|Approved and re-check passes| X
    H -->|Rejected, expired, cancelled| Z
    X --> Z
```

| ID | Step | Requirement |
|---|---|---|
| AG-10 | Trigger | A cycle begins on candle close, a qualifying event (FR-4.11), or Operator request. |
| AG-11 | Snapshot | The Snapshot Builder assembles the Market Snapshot. If market data is stale the cycle ends before any agent runs. |
| AG-12 | Analysis | The two analysts run in parallel and independently. |
| AG-13 | Decision | The Strategist produces one outcome. For an entry it specifies entry method, reference price, tolerance, stop, target or time exit, and rationale. |
| AG-14 | Sizing | The system computes the quantity (RP-2.1), the order value, the maximum loss, and the reward-to-risk ratio, and attaches them to the proposal. |
| AG-15 | Challenge | The Risk Manager returns a verdict. On a first veto the Strategist may revise once. |
| AG-16 | Enforcement | The Policy Engine evaluates the resulting action. Position Actions skip AG-14 and AG-15 when they reduce risk, and go straight to the Policy Engine. |
| AG-17 | Authorization | The Approval Gate applies the autonomy threshold (FR-5). |
| AG-18 | Execution | The Executor places orders and the protective stop (FR-6). |
| AG-19 | Record | The Decision Record is completed at every exit point of the protocol. |

## 5. Bounds on a cycle

| ID | Bound | Default |
|---|---|---|
| AG-20.1 | Agent invocations per cycle | At most 6 (two analysts, Strategist, Risk Manager, one revision, one validation retry) |
| AG-20.2 | Cycle deadline | FR-4.9 |
| AG-20.3 | Snapshot size | Bounded so that cost per cycle is predictable (NFR-12.1) |
| AG-20.4 | Lessons in context | Capped per scope (FR-13.4) |

## 6. Position management cycles

When a position is open, the Strategist's options are hold, adjust stop (tighter only), partial exit, or full exit. Version 1 has no adds. These actions are risk-reducing or neutral and go from the Strategist to the Policy Engine directly; the Risk Manager is informed and can recommend an exit, which is treated as a Position Action in its own right.

## 7. Reduced cycles

When no position is open and a deterministic pre-check finds no material change since the last cycle, the system may run only the Market Analyst and end the cycle if it reports nothing actionable (NFR-12.2). The record states that the cycle was reduced.

## 8. Extensibility

Further analyst roles (for example a fundamentals or on-chain analyst) are added as additional independent inputs to the Strategist. Adding a role changes neither the Policy Engine nor the Executor. Each added role is individually switchable per Instance, and its cost is reported separately so the Operator can judge whether it earns its keep.

## 9. Evaluating the agents

| ID | Requirement |
|---|---|
| AG-30.1 | The system reports, per role, how often its view agreed with the subsequent price move over the relevant horizon. |
| AG-30.2 | The system reports how often the Risk Manager vetoed or reduced, and the hypothetical result of vetoed proposals, so the Operator can see whether vetoes helped. |
| AG-30.3 | The system reports the same hypothetical result for proposals that expired or were rejected by the Operator. |
| AG-30.4 | Hypothetical results are labelled as such and never mixed with real results. |
