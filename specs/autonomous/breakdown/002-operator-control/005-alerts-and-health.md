# 002-operator-control / 005 — Alerts, notifications, and health panel

**Source:** [03 § FR-10 Alerts and notifications](../../agentic-crypto-trader/03-functional-requirements.md#fr-10-alerts-and-notifications), [05 § INT-4 Outbound notification channel](../../agentic-crypto-trader/05-integrations.md#int-4-outbound-notification-channel), [06 § NFR-7 Observability](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-7-observability), [04 § DM-20 Alert](../../agentic-crypto-trader/04-data-model.md#dm-20-alert), [02 § J-11 Daily review](../../agentic-crypto-trader/02-user-journeys.md#j-11-daily-review)

**Prerequisites:** 002-operator-control/004-ai-spend-controls.

## Prompt

> The Operator no longer has to keep the dashboard open: the product tells them when something needs attention, through the dashboard and one outbound notification channel, and shows the health of everything the Instance depends on.
>
> Alerts have three severities: Action required (approval pending, unprotected position, unreconciled state, kill not confirmed), Warning (halt, a limit above 80% used, stale data, exchange degraded, spend cap near), and Info (entry, exit, backtest finished, daily summary). Every alert appears in a dashboard alert centre with time, Instance, severity, description, and a link to the relevant record; Action-required alerts stay visible until resolved or acknowledged. The Operator configures one outbound channel and the minimum severity sent (Warning by default), can send a test notification, and sees delivery failures in the dashboard; delivery is retried with backoff and never blocks trading. Notifications carry no credentials and no full balances; an approval notification carries the proposal summary and a dashboard link, but approval happens only in the dashboard. Duplicate alerts for an ongoing condition are suppressed and a recovery notice is sent when it clears. A daily summary reports result, trades, halts, costs, and pending items. A health panel shows exchange connectivity, data freshness, AI provider status, notification status, clock offset, and request-limit usage. Every error shown to the Operator states what happened, what the system did, and what the Operator should do.
>
> Acceptance scenarios: when data goes stale for ten minutes, exactly one Warning is sent and one recovery notice follows when data returns; when the notification channel is unreachable, the dashboard shows the failure and cycles continue on time; when the Operator sends a test notification, its delivery result is shown.

## Scope boundary

No commands are accepted from the notification channel, and the external heartbeat monitor is a separate feature in 006-remote-and-always-on.
