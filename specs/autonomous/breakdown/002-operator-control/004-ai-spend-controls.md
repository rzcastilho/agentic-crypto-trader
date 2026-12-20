# 002-operator-control / 004 — AI spend tracking and caps

**Source:** [12 § RP-8 Spend caps](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-8-spend-caps), [03 § FR-8 Records, analytics, and costs](../../agentic-crypto-trader/03-functional-requirements.md#fr-8-records-analytics-and-costs), [06 § NFR-12 Cost efficiency](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-12-cost-efficiency), [11 § 7. Reduced cycles](../../agentic-crypto-trader/11-agent-team-and-decision-protocol.md#7-reduced-cycles), [04 § DM-16 Model Usage](../../agentic-crypto-trader/04-data-model.md#dm-16-model-usage), [08 § EC-2 Decision cycle](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-2-decision-cycle)

**Prerequisites:** 002-operator-control/003-settings-and-profiles.

## Prompt

> AI model spend is a real cost even in paper mode, and on a small account it can quietly eat the results. The Operator now sees what the agents cost and can trust that spending stops at limits they set.
>
> The system converts recorded model usage per agent per cycle into cost using Operator-maintained price settings, and reports AI spend per cycle, per trade, per day, and per Instance. A costs page shows trading fees and AI spend over time, per agent, and against the caps. The startup summary states the expected AI spend per day for the chosen interval and configuration and proposes a daily cap from the interval. A daily cap per Instance stops new entries when reached, while position management continues with the minimum agent set; a cap reached mid-cycle ends the cycle. The system warns when AI spend over the last 30 days exceeds 2% of allocated capital and halts entries above 5%, with manual resume and acknowledgement. Per-cycle spend stays bounded and predictable by limiting snapshot size and the number of agent invocations. When no position is open and a deterministic pre-check finds no material change since the previous cycle, the system may run only the Market Analyst and end the cycle if it reports nothing actionable; the Decision Record states the cycle was reduced.
>
> Acceptance scenarios: when today's spend reaches the Instance cap during a cycle, the cycle ends, entries halt, and the open position is still managed; when 30-day spend on a 1,000 USDT allocation passes 20 USDT, a warning is raised, and past 50 USDT entries halt; when two consecutive candles show no material change and no position is open, the second cycle runs reduced and says so.

## Scope boundary

Account-wide spend caps and the backtest spend cap are delivered with the account and backtest waves.
