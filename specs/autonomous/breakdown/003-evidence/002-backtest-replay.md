# 003-evidence / 002 — Backtest replay

**Source:** [03 § FR-11 Backtesting](../../agentic-crypto-trader/03-functional-requirements.md#fr-11-backtesting), [02 § J-6 Backtest](../../agentic-crypto-trader/02-user-journeys.md#j-6-backtest), [07 § 6. Mode differences](../../agentic-crypto-trader/07-architecture-overview.md#6-mode-differences), [08 § EC-8 Backtest and paper](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-8-backtest-and-paper), [12 § RP-8 Spend caps](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-8-spend-caps), [04 § DM-22 Backtest Run](../../agentic-crypto-trader/04-data-model.md#dm-22-backtest-run)

**Prerequisites:** 003-evidence/001-performance-analytics.

## Prompt

> The Operator can check a configuration against history before spending weeks in paper mode: a backtest replays past candles for a pair and interval over a chosen date range through exactly the same decision cycle, agent protocol, and Policy Engine as paper and live, using simulated fills.
>
> The Operator starts the program in backtest mode with a pair, interval, date range, and starting allocation. Time is simulated, and agents see only what was knowable at each simulated moment: candles closed before it and news published before it. Before starting, the system estimates the number of cycles and the AI spend, shows both, and waits for confirmation when the estimate exceeds a configured amount; a backtest spend cap stops the run when reached and marks the partial result incomplete. Fills use the same configurable fill model as paper mode. An optional reduced-cost mode invokes the agent team only on candles that match a deterministic pre-filter. Backtests never contact the exchange for trading, run as fast as AI responses allow, and show progress, running AI cost, and interim results at least every 10 seconds. The Operator can pause, resume, and stop a run; an interrupted run resumes from its last completed cycle. Cycles affected by historical data gaps are skipped and listed; a date range that precedes the pair's listing is trimmed with a notice; with no historical news available, the News and Sentiment Analyst reports "no data" throughout.
>
> Acceptance scenarios: when the Operator requests a one-year backtest on a 1-hour interval, the program shows about 8,760 cycles and an AI spend estimate and waits for confirmation; when the spend cap is reached halfway, the run stops and is marked incomplete; when the machine restarts mid-run, resuming continues from the last completed cycle; when a decision is made at a simulated moment, the snapshot contains no candle that closed after it.

## Scope boundary

The Backtest Report, its reliability warnings, and run comparison are 003-evidence/003-backtest-report.
