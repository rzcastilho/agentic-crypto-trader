# 00 — Overview

**Product:** Agentic Crypto Trader
**Spec slug:** `agentic-crypto-trader`
**Status:** Draft 1 for operator review

## 1. Vision

A personal trading tool in which a team of AI agents analyzes one spot trading pair, proposes trades, and executes them on a crypto exchange inside hard limits that the agents cannot change, while the operator sees and can audit every decision.

## 2. Problem statement

The operator is a software developer who is new to trading. Three things hurt today:

1. **Discretionary trading demands attention the operator does not have.** Crypto markets run without closing hours. Watching charts, news, and open positions by hand is not sustainable.
2. **Conventional rule-based bots are opaque and brittle.** They follow fixed rules, do not explain themselves, and do not take context such as news into account.
3. **A beginner has no safe path from idea to live money.** Without enforced limits, a rehearsal environment, and a record of why each trade happened, mistakes are expensive and nothing is learned from them.

The product addresses these by combining an agent team that reasons in the open, a deterministic risk layer that bounds what the agents can do, and a staged path from backtest to paper trading to live trading.

## 3. Target user

**The Operator** is the only user. The Operator owns the exchange account, runs the tool on their own machine, sets all limits, approves larger trades, and reads the audit trail. There are no other human roles in version 1. See `01-personas-and-jobs.md`.

## 4. Product shape

- The Operator starts the product from a **single command-line program**, giving a trading pair and a candle interval.
- Each start creates one **Instance**. An Instance trades exactly one pair on one exchange at one interval, in one of three modes: backtest, paper, or live.
- Each Instance serves its own **web dashboard** on a randomly chosen free local port and prints the address at startup.
- The Operator runs several Instances side by side to trade several pairs. Instances that use the same exchange account share an **Account Risk Budget** and a **Global Kill Switch**.
- Inside each Instance, an **Agent Team** runs a decision cycle at every candle close. A deterministic **Policy Engine** checks every order before it reaches the exchange.

## 5. Scope

### 5.1 In scope (version 1)

| Area | Included |
|---|---|
| Markets | Spot only, long-only (buy the base asset, later sell it back to the quote asset) |
| Exchanges | Binance as the first supported exchange, through an exchange-neutral adapter contract designed so further exchanges are added without changing agents, risk logic, or the dashboard. Coinbase is the planned second exchange and is used to validate the contract before it is finalized |
| Horizons | Determined by the interval parameter: short intervals behave intraday, long intervals behave as swing trading |
| Decision making | Multi-agent team: analysts, strategist, risk manager with veto, executor, reviewer |
| Autonomy | Configurable: automatic execution below a threshold, Operator approval above it |
| Modes | Backtest, paper trading, live trading |
| Interface | Command line to start and stop; web dashboard for everything else; secured remote access to the dashboard from the Operator's phone; read-only question-and-answer about past decisions |
| Records | Full decision audit trail, performance analytics, cost tracking for trading fees and AI model spend |
| Alerts | In-dashboard alerts, one outbound notification channel, and an external heartbeat check that reports when the machine goes silent |
| Safety | Kill switches, loss limits, size caps, mandatory protective stop, spend caps, credential safeguards |

### 5.2 Out of scope (version 1)

- Margin, futures, options, lending, staking, and any leveraged or short exposure.
- Cross-asset portfolio construction and rebalancing. Each Instance reasons about one pair only. A portfolio-level agent that allocates capital across Instances is a planned later extension.
- Cross-exchange arbitrage or one Instance trading on more than one exchange.
- High-frequency trading and any interval shorter than the minimum supported interval (see FR-1.4).
- Multiple human users, sharing, roles, and permissions.
- Deposits, withdrawals, and transfers of any kind. The product never moves funds off the exchange.
- Tax calculation and tax reports. Exports carry raw trade and cost data with values in a reporting currency (FR-8.13).
- A native mobile application. The Operator reaches the dashboard from a phone browser through secured remote access (FR-9.20).
- Adding to an open position, general news feeds, social sentiment, and further analyst roles (on-chain, fundamentals). All are later extensions.
- Managing positions or balances that an Instance did not open itself.

## 6. Success metrics

The product is successful when the following hold over a rolling 90-day period of live operation:

| ID | Metric | Target |
|---|---|---|
| SM-1 | Guardrail breaches (an order reaching the exchange that violates a hard limit) | Zero |
| SM-2 | Maximum drawdown per Instance and per account | Below 10% of allocated capital |
| SM-3 | Risk on any single trade | At most 1% of Instance capital |
| SM-4 | Explainability | 100% of orders trace to a complete Decision Record |
| SM-5 | Net result versus holding the pair | Reported for every Instance, after trading fees and AI model spend; no fixed target in version 1 |
| SM-6 | Unprotected exposure | No open position exists for longer than one minute without a resting protective stop on the exchange |
| SM-7 | AI model spend | Stays under the configured daily cap on every day |
| SM-8 | Staged rollout respected | No Instance trades live for a pair and interval without a completed backtest and a completed paper period |

SM-5 has no target on purpose. Version 1 measures whether the agent team adds value; it does not assume that it does.

## 7. Hard constraints

- **C-1 Pinned exchange.** Binance spot is the first and only exchange implemented in version 1.
- **C-2 Exchange neutrality.** No agent, risk rule, data entity, or dashboard element depends on a detail specific to one exchange. Everything exchange-specific lives behind the adapter contract in `05-integrations.md` (INT-1).
- **C-3 Single operator, self-hosted.** The product runs on machines the Operator controls: live Instances on an always-on machine, backtest and paper Instances on any machine. The dashboard is local by default; remote access requires authentication and an encrypted connection.
- **C-4 No withdrawal capability.** The product refuses to trade live with a credential that permits withdrawals, wherever the exchange lets that be checked.
- **C-5 Agents cannot change limits.** Only the Operator changes risk limits, and only through the dashboard or configuration.
- **C-6 One live Instance per pair and interval per account.** Several live Instances may trade the same pair on different intervals, each with its own allocation, position, and orders.

## 8. Existing system context

Greenfield. There is no system to migrate from. The product coexists with the Operator's manual use of the same exchange account and does not interfere with balances or orders it did not create.

## 9. Disclaimer

Trading crypto assets carries a high risk of loss. This specification describes a software tool. Its default limits are conservative engineering defaults, not financial advice, and nothing in it predicts or promises returns.

## 10. Document map

| File | Content |
|---|---|
| `01-personas-and-jobs.md` | The Operator and jobs-to-be-done |
| `02-user-journeys.md` | End-to-end flows |
| `03-functional-requirements.md` | Numbered functional requirements |
| `04-data-model.md` | Logical entities |
| `05-integrations.md` | Exchange adapter contract and other external systems |
| `06-non-functional-requirements.md` | Quality requirements |
| `07-architecture-overview.md` | Logical components |
| `08-edge-cases-and-error-handling.md` | Failure modes and states |
| `09-assumptions-and-open-questions.md` | Assumptions and open questions |
| `10-glossary.md` | Terms |
| `11-agent-team-and-decision-protocol.md` | Agent roles and the decision cycle |
| `12-risk-policy-and-guardrails.md` | Hard limits and their defaults |
