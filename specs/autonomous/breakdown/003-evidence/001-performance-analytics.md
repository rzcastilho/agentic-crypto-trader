# 003-evidence / 001 — Performance analytics and benchmark

**Source:** [03 § FR-8 Records, analytics, and costs](../../agentic-crypto-trader/03-functional-requirements.md#fr-8-records-analytics-and-costs), [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard), [00 § 6. Success metrics](../../agentic-crypto-trader/00-overview.md#6-success-metrics), [06 § NFR-5 Data integrity and auditability](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-5-data-integrity-and-auditability), [06 § NFR-2 Scalability and capacity](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-2-scalability-and-capacity)

**Prerequisites:** 002-operator-control (all files).

## Prompt

> The Operator can now answer the question that matters most: is the agent team adding value over simply holding the pair, after every cost? The product assumes nothing — it measures and shows the comparison on every performance view.
>
> For each Instance the system computes realized and unrealized result, result net of trading fees, result net of fees and AI spend, return on allocated capital, maximum drawdown, number of trades, win rate, average gain and average loss, reward-to-risk achieved versus planned, average holding time, slippage, and time in the market. It reports total cost of operation — fees plus AI spend — as a percentage of allocated capital and of gross result. Every Instance has a benchmark: buying the pair with the full allocation at Instance start and holding it, shown beside the Instance result everywhere. Results are attributed to exit type (stop, target, agent exit, time exit, Operator, halt) and to strategy profile, and each group is reported separately. Backtest, paper, and live results are never combined in one figure. A performance page shows these figures with an equity curve against the benchmark and a drawdown curve, filterable by date range. Every number is reproducible from stored orders, fills, and usage records, and the page stays responsive with two years of records.
>
> Acceptance scenarios: when a paper Instance has closed five trades, the performance page shows its net result after fees and AI spend beside the buy-and-hold result for the same period; when the Operator filters to last week, both curves and all figures recompute for that range; when an Instance's trades closed by stop and by target, each exit type shows its own count and result.

## Scope boundary

No account-wide aggregation across Instances (005-multi-instance-account) and no reporting-currency conversion (008-records-and-polish).
