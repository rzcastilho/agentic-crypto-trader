# 09 — Assumptions and Open Questions

This file has three parts: decisions the Operator has made, assumptions still standing, and questions still open.

## 1. Resolved decisions

The Operator answered two rounds of open questions. Each decision is folded into the sections listed.

| ID | Question | Decision | Folded into |
|---|---|---|---|
| D-1 | Likely second exchange | Coinbase | Overview scope, INT-1.4, J-12 |
| D-2 | Same pair live on two intervals | Allowed; each Instance has its own allocation, position, and orders | C-6, FR-1.7, FR-6.18, RP-2.9, EC-6.6 to EC-6.9 |
| D-3 | Portfolio-level allocation agent | Later version | Overview out of scope |
| D-4 | Chat with agents | Read-only question-and-answer; no influence on trading | FR-9.24 to FR-9.26, AG-6.1, AR-21, J-13 |
| D-5 | Approving from the notification | No; dashboard only | FR-10.5 |
| D-6 | Default risk limits | Kept: 1% per trade, 3% daily, 8% Instance and 10% account drawdown | File 12 |
| D-7 | Account Risk Budget | Default of 1,000 units of the quote asset, configurable | RP-2.3 |
| D-8 | Compounding | Gains set aside; Instance capital capped at allocation | RP-11.4, file 12 definitions |
| D-9 | Position on loss halt | Kept with its stop | RP-5.5, RP-5.6 |
| D-10 | Daily reset | Start of day, universal time | RP-5.7 |
| D-11 | Adding to winners | Removed from version 1 | FR-6.4, RP-2.6, EC-2.4, file 11 section 6 |
| D-12 | AI spend | Warn at 2% and halt entries at 5% of allocated capital per 30 days | RP-8.4, RP-8.5 |
| D-13 | Strategy profiles | Trend following (default), mean reversion, breakout, discretionary | FR-14.5 |
| D-14 | News inputs | Exchange announcements only in version 1 | INT-3, FR-4.2, file 11 |
| D-15 | Backtest reliability | Warn; treat backtests as a functional check and rely on paper trading | FR-11.7, FR-11.10 |
| D-16 | Extra analyst roles | Later | Overview out of scope |
| D-17 | Reproducibility | Stored output is the authoritative record | NFR-5.6 |
| D-18 | Hosting | Laptop for backtest and paper; always-on machine for live | C-3, FR-1.14, J-15 |
| D-19 | Remote dashboard access | In version 1, secured | FR-9.20 to FR-9.23, NFR-3.2, AR-22, J-14 |
| D-20 | Watchdog | External heartbeat alert | FR-10.8, INT-7, NFR-4.6 |
| D-21 | Raw market data retention | One year in full, then compacted | DM-RT2 |
| D-22 | Tax-related exports | Raw export with values in Brazilian reais; no tax calculation | FR-8.11, FR-8.13, INT-8 |
| D-23 | Second sign-in factor | Device-bound passkey or hardware key | FR-9.21 |
| D-24 | Reachability of the always-on machine | Private network or tunnel only; never a public address | FR-9.20 |
| D-25 | Pair exposure cap | 50% of the Account Risk Budget | RP-2.9 |
| D-26 | Same-pair Instances that disagree | Flag only; Instances stay independent | FR-6.18, EC-6.8 |
| D-27 | Reporting-currency rates | Record both the exchange market rate and the official daily rate | FR-8.13, INT-8 |
| D-28 | Promotion criteria | Scale with interval | FR-1.8 |
| D-29 | Remote actions | Risk-reducing and approval actions only | FR-9.23 |
| D-30 | Set-aside gains | Stay untouched until the Operator reassigns them | RP-11.4 |
| D-31 | Next news input after version 1 | Market-wide indicators | INT-3 |
| D-32 | Discretionary profile in live mode | Paper first; no override | FR-1.9, RP-11.1 |
| D-33 | Promotion evidence per profile | Yes | FR-1.8, DM-24 |
| D-34 | Further Brazilian reporting fields | Not in version 1; revisit with an accountant | NFR-11.3 |

## 2. Assumptions

| ID | Assumption | Affects |
|---|---|---|
| A-1 | The Operator is the only person with access to the machines and the only holder of dashboard sign-in factors. | Personas, FR-9.21 |
| A-2 | Long horizons are served by long intervals on a single pair; cross-asset rebalancing waits for the later portfolio agent (D-3). | Scope |
| A-3 | Trading is long-only. "Sell" always means selling what the Instance bought. | FR-6.2, RP-2 |
| A-4 | Intervals shorter than 5 minutes are impractical given agent deliberation time and AI cost. | FR-1.4, FR-4.9 |
| A-5 | The Executor is deterministic and uses no AI model in version 1, although it is presented as a team role. | AG-5, AR-9 |
| A-6 | All live Instances for one exchange account run on one machine and share state locally. | AR-13, FR-1.14, FR-7.10 |
| A-7 | Live Instances on the same account whose pairs overlap on opposite sides (one's base asset is another's quote asset) are refused, to keep balance attribution unambiguous. | EC-6.3 |
| A-8 | An Instance's capital is a logical reservation of the quote asset made by the product; the exchange account is not split into sub-accounts. | FR-6.3, EC-6.2 |
| A-9 | Confirmed by the Operator as D-25. | RP-2.9 |
| A-10 | The remaining default values in file 12 not covered by D-6 (activity limits, market condition thresholds, slippage limits) are drafter-proposed starting points. | File 12 |
| A-11 | The scaling values in the promotion criteria (30 days and 20 trades up to 1 hour; the longer of 30 days and 120 intervals, and 10 trades, above that) are drafter-proposed. A daily-interval Instance therefore needs about four months of paper trading. | FR-1.8 |
| A-12 | First live autonomy threshold is zero: every live entry needs approval until the Operator raises it. | FR-5.2, RP-11.2 |
| A-13 | Confirmed by the Operator as D-29. | FR-9.23 |
| A-14 | The exchange can attribute orders to Instances (by tag or equivalent) reliably enough to separate several Instances' positions in one pair. This is true for the first exchange and must be confirmed for the second. | FR-6.3, FR-6.18 |
| A-15 | The benchmark is buy-and-hold of the same pair with the same allocation from Instance start. | FR-8.6 |
| A-16 | Paper trading uses an internal fill simulator by default, with the exchange's test environment as an option. | FR-12 |
| A-17 | English is the only interface language in version 1. | NFR-9.1 |
| A-18 | Lessons are short natural-language statements placed in agent context. Version 1 does no retraining or automated optimization of models. | FR-13 |
| A-19 | The quote asset is normally a stablecoin and is the unit of account; the reporting currency is used in exports only. | FR-8, NFR-9.3 |
| A-20 | The Operator accepts that an AI provider receives market data, position sizes relative to Instance capital, and the agents' reasoning. | NFR-6, INT-2 |
| A-21 | With set-aside gains (D-8), drawdown is measured on Instance capital plus unrealized result, so set-aside gains do not cushion the drawdown limit. | RP-5.2, DM-14 |
| A-22 | The Explainer may use a cheaper model tier than the decision roles. | FR-14.2, FR-9.26 |

## 3. Open questions

No questions are open. Both rounds are resolved (D-1 to D-34). New questions raised during design are added here with options, recommendation first.

## 4. Known risks

| ID | Risk | Mitigation in this spec |
|---|---|---|
| R-1 | The agent team does not outperform holding the pair, after costs. | Benchmark on every view (FR-8.6); no profitability assumption (SM-5); staged rollout. |
| R-2 | Backtests overstate skill because models know the past. | Warnings (FR-11.7); backtests treated as a functional check (FR-11.10); paper period required. |
| R-3 | AI spend erodes a small account. | Daily caps, 30-day warning and halt (RP-8); net-of-cost reporting (FR-8.9); reduced cycles (NFR-12.2). |
| R-4 | External text manipulates agents. | Version 1 reads exchange announcements only; trust boundaries (NFR-3.7); agents have no tools (AG-7.3); the Policy Engine bounds the worst case. |
| R-5 | Agents behave inconsistently between runs. | Structured outputs, validation, default-to-no-action (AG-7.8), stored output as record (NFR-5.6). |
| R-6 | A gap through the stop exceeds planned loss. | Stated openly (RP-12); volatility guard (RP-7.5); small risk per trade. |
| R-7 | Exchange outage or failure. | Resting stops (NFR-4.1); stated as uncovered (RP-12). |
| R-8 | Operator over-trusts the tool and raises limits early. | Bounds (RP-9); confirmation with consequences (FR-7.5); promotion criteria; risk-increasing actions are local-only (FR-9.23). |
| R-9 | The adapter contract fits only the first exchange. | Capability declaration (FR-3.2); contract review against the second exchange before finalizing (INT-1.4). |
| R-10 | Remote access is compromised. | Two factors, lockout, session expiry, new-device alerts, local-only risk-increasing actions (FR-9.21 to FR-9.23); no withdrawal capability (C-4) bounds the damage to trading inside limits. |
| R-11 | Several Instances on one pair concentrate risk or confuse attribution. | Pair exposure cap (RP-2.9); per-Instance attribution and balance check (FR-6.18); halt on unattributable shortfall (EC-6.7). |
