# 003-evidence / 004 — Promotion criteria tracking

**Source:** [03 § FR-1 Command line and Instance lifecycle](../../agentic-crypto-trader/03-functional-requirements.md#fr-1-command-line-and-instance-lifecycle), [03 § FR-12 Paper trading](../../agentic-crypto-trader/03-functional-requirements.md#fr-12-paper-trading), [02 § J-7 Paper trading and promotion to live](../../agentic-crypto-trader/02-user-journeys.md#j-7-paper-trading-and-promotion-to-live), [12 § RP-11 Staged rollout](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-11-staged-rollout), [04 § DM-24 Promotion Status](../../agentic-crypto-trader/04-data-model.md#dm-24-promotion-status), [08 § EC-8 Backtest and paper](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-8-backtest-and-paper)

**Prerequisites:** 003-evidence/003-backtest-report.

## Prompt

> The Operator can see at a glance how close each pair, interval, and strategy profile is to being eligible for live trading, based on evidence the product has gathered itself. The path from rehearsal to real money is staged and visible.
>
> Promotion status is tracked per exchange, pair, interval, and strategy profile. It requires at least one completed backtest without a guardrail breach and a breach-free paper period that scales with the interval: for intervals up to 1 hour, at least 30 days and 20 closed trades; for longer intervals, at least the longer of 30 days and 120 intervals, and 10 closed trades. Paper results count only for the same exchange, pair, and interval, and only for uninterrupted operation: the system records gaps when a paper Instance is offline, and offline days do not count. The dashboard shows progress toward each criterion. When all criteria are met, the dashboard states that the combination is eligible for live mode; it never starts live trading itself.
>
> Acceptance scenarios: when a 15-minute paper Instance has run 31 days with 18 closed trades, the dashboard shows the time criterion met and 18 of 20 trades; when a daily-interval Instance has run 40 days, the dashboard shows the requirement as the longer of 30 days and 120 intervals, about four months; when a paper Instance was offline for two days, those days are listed as a gap and excluded; when a guardrail breach occurs in a backtest, that backtest does not satisfy the criterion.

## Scope boundary

Enforcing the criteria at live start, and the override, belong to 004-live-trading/006-live-start-gate.
