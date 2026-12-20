# 12 — Risk Policy and Guardrails

These rules are enforced by the Policy Engine and the Position Monitor, which contain no AI model. Agents cannot alter them. Default values are conservative engineering defaults for a new operator, not advice. The Operator may change values only within the bounds in RP-9.

"Instance capital" means the Instance's allocation reduced by net realized losses and never above the allocation; net gains are held as set-aside gains and are not traded (RP-11.4). Version 1 has no adds: an entry always opens a position.

## RP-1 Principles

| ID | Principle |
|---|---|
| RP-1.1 | Every rule is checked on every action. One failure rejects the action. There are no overrides at the action level. |
| RP-1.2 | Rules are evaluated on values the system computes from exchange data, never on values an agent states. |
| RP-1.3 | Rules never block an action that only reduces exposure, except when executing it would itself breach an exchange rule. |
| RP-1.4 | When a rule cannot be evaluated because data is missing, the result is a failure for entries and a pass for exits. |

## RP-2 Sizing and exposure

| ID | Rule | Default |
|---|---|---|
| RP-2.1 | **Risk per trade.** Quantity is at most: (risk fraction × Instance capital) ÷ (entry price − stop price), after expected fees and a slippage allowance. | Risk fraction 1% |
| RP-2.2 | **Position value cap.** Total position value after the entry is at most a fraction of Instance capital. | 100% (no borrowing is possible on spot) |
| RP-2.3 | **Account budget.** The sum of live Instance allocations on an exchange account is at most the Account Risk Budget. | 1,000 units of the quote asset; Operator-configurable |
| RP-2.4 | **Minimum reward-to-risk.** Planned reward divided by planned risk, after fees, is at least a minimum. | 1.5 |
| RP-2.5 | **One position per Instance.** | Fixed |
| RP-2.6 | **Adds.** Adding to an open position is not available in version 1. | Fixed |
| RP-2.7 | **Liquidity.** Order value is at most a fraction of the pair's recent average traded value per interval. | 1% |
| RP-2.8 | **Fee viability.** The planned gain to target exceeds a multiple of round-trip fees. | 3× |
| RP-2.9 | **Pair exposure across Instances.** The sum of allocations of live Instances trading the same pair is at most a fraction of the Account Risk Budget. | 50% |

## RP-3 Protective stop

| ID | Rule | Default |
|---|---|---|
| RP-3.1 | Every open position has a protective stop resting on the exchange for its full quantity. After an entry fill the stop is confirmed within a placement window. | 60 seconds |
| RP-3.2 | A proposal without a stop price is invalid. | Fixed |
| RP-3.3 | Stop distance from entry lies between a minimum (so normal noise does not trigger it) and a maximum, both expressed as multiples of recent average candle range. | 0.5× to 4× |
| RP-3.4 | A stop is never moved further from the current price than it is. It may only be tightened. | Fixed |
| RP-3.5 | If protection cannot be confirmed within the window, the position is sold at market and the Instance halts (FR-6.7). | Fixed |

## RP-4 Activity limits

| ID | Rule | Default |
|---|---|---|
| RP-4.1 | Maximum entries per day per Instance. | 4 |
| RP-4.2 | Minimum time between an exit and the next entry. | 1 interval |
| RP-4.3 | Cooldown after consecutive losing trades. | After 3 losses, no entries for 12 intervals or 24 hours, whichever is longer |
| RP-4.4 | No entry within a configured window before a scheduled daily reset if it would straddle the loss accounting boundary with unprotected risk. | Disabled |

## RP-5 Loss halts

| ID | Rule | Default | Resume |
|---|---|---|---|
| RP-5.1 | **Instance daily loss.** Realized plus unrealized loss today reaches a fraction of Instance capital at start of day. | 3% | Automatic at daily reset |
| RP-5.2 | **Instance drawdown.** Instance equity falls a fraction below its peak. | 8% | Manual, with acknowledgement |
| RP-5.3 | **Account daily loss.** Combined loss today across live Instances reaches a fraction of combined capital. | 5% | Automatic at daily reset |
| RP-5.4 | **Account drawdown.** Combined equity falls a fraction below its peak. | 10% | Manual, with acknowledgement |
| RP-5.5 | On any loss halt: no new entries; pending entries and Approval Requests are cancelled; open positions remain with their stops and continue to be managed. | Fixed | |
| RP-5.6 | The Operator may configure a loss halt to also close positions at market. | Off | |
| RP-5.7 | The daily reset happens at a fixed time in universal time, the same for all Instances. | Start of day, universal time | |
| RP-5.8 | A manual resume after a drawdown halt resets the peak to current equity only if the Operator chooses so explicitly; otherwise the halt re-trips on the next loss. | Ask | |

## RP-6 Kill switch

| ID | Rule |
|---|---|
| RP-6.1 | The Instance Kill Switch cancels the Instance's pending entry orders and Approval Requests and stops all cycles. |
| RP-6.2 | With "keep positions", protective stops and targets remain on the exchange and the Position Monitor keeps verifying them. |
| RP-6.3 | With "flatten", the system cancels the Instance's resting orders and sells the Instance's position at market, then verifies zero position or residual dust. |
| RP-6.4 | The Global Kill Switch applies RP-6.1 to RP-6.3 to every Instance of the chosen account or of all accounts, and blocks new live starts until cleared. |
| RP-6.5 | Kill switch actions bypass the autonomy threshold and all activity limits. They touch only orders and positions that belong to Instances. |
| RP-6.6 | The system reports completion per Instance and keeps alerting on any Instance not confirmed. |

## RP-7 Market and health conditions

Entries are blocked while any of these holds. Exits are unaffected.

| ID | Condition | Default |
|---|---|---|
| RP-7.1 | Market data older than tolerance. | 10 seconds for bid/ask; one missed candle |
| RP-7.2 | Spread wider than a limit, or visible book depth near the price insufficient for the order. | Spread above 0.2% |
| RP-7.3 | Clock offset from the exchange beyond tolerance. | 1 second |
| RP-7.4 | Repeated AI provider failures. | 3 consecutive abandoned cycles |
| RP-7.5 | Abnormal volatility: the latest candle's range exceeds a multiple of the recent average. | 4× |
| RP-7.6 | Price has moved beyond the proposal's entry tolerance since the proposal was made. | Tolerance set per proposal, capped at 0.5% |
| RP-7.7 | Last reconciliation failed or is overdue. | 2 missed reconciliations |
| RP-7.8 | Exchange reports the pair as not trading normally. | Fixed |
| RP-7.9 | Records cannot be written. | Fixed |

## RP-8 Spend caps

| ID | Rule | Default |
|---|---|---|
| RP-8.1 | AI spend per Instance per day. On reaching it: no new entries; position management continues with the minimum agent set. | Set at start; the startup summary proposes a value from the interval |
| RP-8.2 | AI spend per account per day. | Sum of Instance caps |
| RP-8.3 | AI spend per backtest run. | Shown and confirmed before the run |
| RP-8.4 | Warning when cumulative AI spend over the last 30 days exceeds a fraction of allocated capital. | 2% |
| RP-8.5 | Entries halt when cumulative AI spend over the last 30 days exceeds a fraction of allocated capital. Resume is manual, with acknowledgement. | 5% |

## RP-9 Bounds on Operator-configurable values

Values outside these bounds are rejected (FR-14.4). Changing a bound itself is a product change, not a setting.

| Rule | Tightest | Default | Loosest |
|---|---|---|---|
| RP-2.1 Risk per trade | 0.1% | 1% | 2% |
| RP-2.2 Position value cap | 10% | 100% | 100% |
| RP-2.4 Minimum reward-to-risk | 3.0 | 1.5 | 1.0 |
| RP-2.7 Liquidity fraction | 0.1% | 1% | 5% |
| RP-2.9 Pair exposure | 10% | 50% | 100% |
| RP-3.1 Placement window | 10 s | 60 s | 120 s |
| RP-4.1 Entries per day | 1 | 4 | 12 |
| RP-5.1 Instance daily loss | 1% | 3% | 5% |
| RP-5.2 Instance drawdown | 3% | 8% | 15% |
| RP-5.3 Account daily loss | 1% | 5% | 8% |
| RP-5.4 Account drawdown | 3% | 10% | 20% |
| RP-7.2 Spread limit | 0.05% | 0.2% | 1% |
| Approval expiry (FR-5.7) | 1 min | 30 min | 1 interval |

Rules marked "Fixed" above are not configurable.

## RP-10 Execution quality

| ID | Rule | Default |
|---|---|---|
| RP-10.1 | Market-type entries are allowed only when estimated slippage from the visible book is within a limit; otherwise the entry uses a limit price. | 0.1% |
| RP-10.2 | When measured slippage exceeds a limit on consecutive entries, entries halt with a warning. | 3 entries above 0.3% |
| RP-10.3 | Exits triggered by protection or kill use the fastest available order type regardless of slippage limits. | Fixed |

## RP-11 Staged rollout

| ID | Rule | Default |
|---|---|---|
| RP-11.1 | Live mode for an exchange, pair, interval, and strategy profile requires met promotion criteria or a recorded Operator override (FR-1.8, FR-1.9). No override exists for the discretionary profile. | Fixed |
| RP-11.2 | A live Instance started for the first time on a pair begins with the autonomy threshold at zero. | Fixed at first start; Operator may raise afterwards |
| RP-11.3 | The startup summary recommends a first live allocation that is small relative to the Account Risk Budget and states it as a suggestion. | 10% of budget |
| RP-11.4 | Raising an Instance's allocation is an Operator action checked against RP-2.3 and recorded. The system never raises an allocation itself. Gains are set aside and Instance capital is capped at the allocation; the Operator can switch an Instance to compounding. Set-aside gains stay in the account untouched: they do not refill Instance capital after later losses and move only when the Operator reassigns them. | Capped |

## RP-12 What the guardrails do not cover

Stated plainly so that the Operator does not over-trust them:

- A stop does not guarantee the exit price. A fast move or a gap can produce a loss larger than planned (EC-3.4).
- Limits bound losses per trade, per day, and per drawdown. They do not make a losing strategy profitable; a strategy can lose steadily inside every limit until a drawdown halt.
- The exchange itself is a risk the product cannot limit: outages, suspensions, or failure of the exchange are outside its control.
- Correlated pairs can lose together. Account-level limits bound the total but Instances do not reason about correlation in version 1.
