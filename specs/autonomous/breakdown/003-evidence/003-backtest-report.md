# 003-evidence / 003 — Backtest report and comparison

**Source:** [03 § FR-11 Backtesting](../../agentic-crypto-trader/03-functional-requirements.md#fr-11-backtesting), [02 § J-6 Backtest](../../agentic-crypto-trader/02-user-journeys.md#j-6-backtest), [08 § EC-8 Backtest and paper](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-8-backtest-and-paper), [09 § 4. Known risks](../../agentic-crypto-trader/09-assumptions-and-open-questions.md#4-known-risks)

**Prerequisites:** 003-evidence/002-backtest-replay.

## Prompt

> When a backtest finishes, the Operator gets a report that is honest about what it can and cannot show. The product treats a backtest as a functional check of a configuration — did it run without breaching a guardrail — not as evidence of profitability.
>
> The Backtest Report contains the full performance analytics, the buy-and-hold benchmark, drawdown, the full trade list linked to Decision Records, and every setting used, and states whether reduced-cost mode was used. Reliability warnings appear in a fixed, prominent position: the AI models may have been trained on data covering the tested period and may appear better informed than they would be live; simulated fills are approximations; historical news coverage may be incomplete; and results on few trades are not statistically meaningful. The report states the number of trades and flags fewer than 30 as insufficient; with zero trades it states that no conclusion about profitability is possible. Data gaps and trimmed ranges are listed. The Operator can compare two backtests of the same pair, interval, and date range side by side, setting by setting and figure by figure. A finished backtest's dashboard can be reopened read-only from the command line.
>
> Acceptance scenarios: when a backtest closes 12 trades, the report shows the count with an "insufficient" flag and the reliability warnings above the results; when the Operator compares two runs that differ only in strategy profile, the comparison highlights that difference and both result sets; when a run produced no trades, the report says no profitability conclusion is possible.

## Scope boundary

Promotion eligibility derived from backtests is 003-evidence/004-promotion-tracking.
