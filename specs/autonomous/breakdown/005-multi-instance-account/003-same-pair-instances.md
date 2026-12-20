# 005-multi-instance-account / 003 — Several live Instances on one pair

**Source:** [03 § FR-6 Order execution and position management](../../agentic-crypto-trader/03-functional-requirements.md#fr-6-order-execution-and-position-management), [03 § FR-1 Command line and Instance lifecycle](../../agentic-crypto-trader/03-functional-requirements.md#fr-1-command-line-and-instance-lifecycle), [12 § RP-2 Sizing and exposure](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-2-sizing-and-exposure), [08 § EC-6 Multiple Instances](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-6-multiple-instances), [09 § 2. Assumptions](../../agentic-crypto-trader/09-assumptions-and-open-questions.md#2-assumptions), [09 § 1. Resolved decisions](../../agentic-crypto-trader/09-assumptions-and-open-questions.md#1-resolved-decisions)

**Prerequisites:** 005-multi-instance-account/002-global-kill-and-account-halts.

## Prompt

> The Operator can trade the same pair live on different intervals — say BTC/USDT on 1 hour and on 1 day — with each Instance keeping its own allocation, position, stop, and orders, while the account as a whole stays within a pair exposure cap and balances always add up.
>
> Live Instances on the same pair with different intervals are allowed. Each tracks its own position from its own attributed fills, keeps its own protective stop for its own quantity, and never sells more than its own position; when one Instance's stop triggers, only its quantity is sold. The sum of allocations of live Instances on the same pair may not exceed 50% of the Account Risk Budget by default, and a start that would exceed it is refused showing the remaining room. At every reconciliation the system checks that the account's base-asset balance covers the sum of all Instance positions in that asset; when it does not (for example after a manual sale), the shortfall cannot be attributed automatically, so all Instances on that pair halt and the Operator assigns the shortfall to an Instance in the dashboard. Two Instances on the same pair holding opposing views are allowed and flagged in the Account view, which also shows the combined position per pair. Live Instances whose pairs overlap on opposite sides — one's base asset is another's quote asset — are refused in live mode with an explanation.
>
> Acceptance scenarios: with a 1,000 USDT budget and a 400 USDT BTC/USDT 1h Instance live, a 200 USDT BTC/USDT 1d start is refused showing 100 USDT room; when the 1h Instance's stop fills, the 1d Instance's position and stop are unchanged; when the Operator sells BTC manually leaving less than the two positions combined, both Instances halt and the dashboard asks which Instance absorbs the shortfall; when a live BTC/USDT Instance runs, a live USDT/BRL start is refused, since USDT is the first pair's quote asset and the second's base asset.

## Scope boundary

No portfolio-level allocation or correlation reasoning across pairs; that is a later product version.
