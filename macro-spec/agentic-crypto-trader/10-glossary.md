# 10 — Glossary

| Term | Definition |
|---|---|
| **Account Coordinator** | Shared component that tracks account-wide budget, losses, kill status, and request-limit usage across Instances. |
| **Account Risk Budget** | The maximum total capital the Operator lets all live Instances on one Exchange Account use. |
| **Account view** | Dashboard view covering all Instances and Exchange Accounts. |
| **Adapter** | The component that connects the product to one exchange and fulfils the adapter contract (INT-1). |
| **Agent** | An AI-model-backed role that reads context and returns a structured output with reasoning. |
| **Agent Report** | One agent's recorded contribution to a cycle. |
| **Agent Team** | The set of roles defined in file 11. |
| **Allocation** | The amount of quote asset the Operator assigns to an Instance. |
| **Approval Request** | A request for the Operator to approve an entry above the autonomy threshold. |
| **Autonomy threshold** | The order value at or below which entries execute without Operator approval. |
| **Backtest** | A run of the decision cycle over historical data with simulated orders. |
| **Base asset** | The asset being bought or sold in a pair (the first one named). |
| **Benchmark** | The result of buying the pair with the full allocation at Instance start and holding. |
| **Bid / ask** | The best price buyers offer / the best price sellers ask at a moment. |
| **Candle** | A summary of price over one interval: open, high, low, close, and volume. |
| **Capability** | A feature an adapter declares its exchange supports. |
| **Canonical pair** | The product's exchange-neutral way of naming a pair. |
| **Cooldown** | A period without entries after consecutive losses. |
| **Cycle (decision cycle)** | One pass of the decision protocol, normally at a candle close. |
| **Decision Record** | The complete, append-only account of one cycle. |
| **Drawdown** | The fall of equity from its highest point, as a percentage. |
| **Dust** | A leftover quantity too small to trade under exchange rules. |
| **Entry** | An order that opens or increases a position. |
| **Entry tolerance** | How far price may move from a proposal's reference price before the entry is no longer valid. |
| **Equity** | Instance capital plus unrealized result. |
| **Exchange Account** | One account on one exchange, as used by the product. |
| **Executor** | The only component that sends trading requests. |
| **Exit** | An order that reduces or closes a position. |
| **Explainer** | AI-backed role that answers the Operator's questions from stored records and has no influence on trading. |
| **Fill** | A completed trade, in whole or part, of an order. |
| **Flatten** | Sell all of an Instance's position immediately. |
| **Global Kill Switch** | Operator action that stops all Instances of an account or of all accounts. |
| **Halt** | Automatic state in which an Instance makes no new entries but keeps managing its position. |
| **Hard limit** | A rule in file 12 enforced by the Policy Engine. |
| **Heartbeat** | Periodic alive signal sent to an external monitor so that silence can be detected and reported. |
| **Indicator** | A value computed from price and volume data, used as input for analysis. |
| **Instance** | One running combination of exchange, pair, interval, and mode, with its own dashboard. |
| **Instance capital** | The Instance's allocation reduced by net realized losses, never above the allocation unless the Operator enables compounding. |
| **Interval** | The length of one candle and the rhythm of an Instance's decision cycles. |
| **Kill** | Operator-triggered state in which an Instance stops all activity. |
| **Lesson** | A short statement derived from reviews that, once accepted by the Operator, is given to agents as context. |
| **Limit order** | An order to trade at a stated price or better. |
| **Live mode** | Mode in which real orders are placed with real funds. |
| **Long-only** | Trading that only buys and later sells what was bought; never sells borrowed assets. |
| **Market order** | An order to trade immediately at the best available price. |
| **Market Snapshot** | The information assembled for one cycle. |
| **Mode** | Backtest, paper, or live. |
| **Operator** | The single human user. |
| **Pair** | Two assets traded against each other: base and quote. |
| **Paper mode** | Mode using live market data and simulated orders. |
| **Policy Engine** | Deterministic component that checks every action against the hard limits. |
| **Position** | An Instance's holding of the base asset from first entry to final exit. |
| **Position Action** | A decision about an open position: hold, adjust stop, partial exit, full exit. |
| **Position Monitor** | Component that supervises orders and positions continuously between cycles. |
| **Profit target** | The price at which a position is planned to close with a gain. |
| **Promotion criteria** | Conditions that a pair and interval must meet in backtest and paper modes before live mode is allowed without override. |
| **Protective stop** | A resting order on the exchange that sells the position if price falls to the stop price. |
| **Quote asset** | The asset in which a pair's price is expressed and in which allocation and results are measured. |
| **Realized / unrealized result** | Gain or loss on closed trades / on the open position at current price. |
| **Reconciliation** | Comparing the product's records with the exchange and correcting differences. |
| **Remote Access Gateway** | The single authenticated entry point for reaching dashboards from outside the machine. |
| **Reporting currency** | The currency in which exports also express trade and fee values. |
| **Reward-to-risk ratio** | Planned gain to target divided by planned loss to stop. |
| **Risk per trade** | The amount that would be lost if the protective stop is hit at its price. |
| **Set-aside gains** | Net realized gains held outside Instance capital and not traded. |
| **Slippage** | The difference between the expected price and the actual fill price. |
| **Spot** | Buying and selling assets for immediate settlement, without leverage. |
| **Spread** | The difference between the best ask and the best bid. |
| **Strategy profile** | A named style and set of tunable parameters given to the Strategist. |
| **Time-based exit** | A planned close of the position at a set time if it is still open. |
| **Trade Proposal** | The Strategist's structured proposal for an entry. |
| **Trade Review** | The Reviewer's assessment of a closed trade. |
| **Trading rules** | An exchange's constraints for a pair: price and quantity increments, minimum sizes, fees. |
| **Veto** | The Risk Manager's rejection of a proposal. |
