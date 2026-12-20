# 005-multi-instance-account / 001 — Account view across Instances

**Source:** [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard), [03 § FR-5 Autonomy and approval](../../agentic-crypto-trader/03-functional-requirements.md#fr-5-autonomy-and-approval), [03 § FR-3 Exchange neutrality](../../agentic-crypto-trader/03-functional-requirements.md#fr-3-exchange-neutrality), [03 § FR-8 Records, analytics, and costs](../../agentic-crypto-trader/03-functional-requirements.md#fr-8-records-analytics-and-costs), [02 § J-11 Daily review](../../agentic-crypto-trader/02-user-journeys.md#j-11-daily-review), [06 § NFR-4 Reliability and availability](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-4-reliability-and-availability), [07 § 3. Components](../../agentic-crypto-trader/07-architecture-overview.md#3-components)

**Prerequisites:** 004-live-trading (all files).

## Prompt

> The Operator runs several Instances side by side — one per pair, or the same pair on different intervals — and can manage all of them from any one dashboard. A daily check-in takes a few minutes: open any dashboard, switch to the Account view, see everything.
>
> Every Instance's dashboard gets an Account view whose content is the same in every dashboard. It lists every Instance on the machine with pair, interval, mode, state, position, result today, overall result, costs, and a link to its dashboard; shows Account Risk Budget usage per exchange account, with all exchange accounts shown together; lists pending Approval Requests across Instances, which can be approved or rejected right there; and shows a "since your last visit" summary. Account-level performance and AI spend per account are reported, never mixing backtest, paper, and live. The machine keeps a shared registry of Instances with their state and dashboard address, and detects Instances that vanished: other running Instances and the Account view report an Instance that stopped unexpectedly. One machine runs at least 10 concurrent Instances without one delaying another's cycle beyond its deadline, and shared account state stays consistent while they update it.
>
> Acceptance scenarios: when three Instances are running, opening any one's Account view shows all three with their results and links; when an approval is pending on the ETH/USDT Instance, the Operator approves it from the BTC/USDT dashboard's Account view; when an Instance process is killed abruptly, the other dashboards show it as stopped unexpectedly within a minute; when the Operator returns after a day, the since-last-visit summary lists trades, halts, and pending items since then.

## Scope boundary

Account-wide loss halts and the Global Kill Switch are 005-multi-instance-account/002-global-kill-and-account-halts.
