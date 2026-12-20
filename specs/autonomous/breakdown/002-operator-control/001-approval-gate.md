# 002-operator-control / 001 — Approval gate and autonomy threshold

**Source:** [03 § FR-5 Autonomy and approval](../../agentic-crypto-trader/03-functional-requirements.md#fr-5-autonomy-and-approval), [02 § J-4 A trade that needs approval](../../agentic-crypto-trader/02-user-journeys.md#j-4-a-trade-that-needs-approval), [04 § DM-10 Approval Request](../../agentic-crypto-trader/04-data-model.md#dm-10-approval-request), [08 § EC-7 Dashboard states](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-7-dashboard-states)

**Prerequisites:** 001-mvp (all files).

## Prompt

> The Operator decides how much the agents may do alone. Each Instance has an autonomy threshold expressed as order value in the quote currency: entries at or below it execute automatically after passing the Policy Engine; entries above it wait for the Operator's approval. This lets the Operator rehearse in paper mode exactly the approval flow that live trading will use.
>
> The default threshold is unlimited in paper and backtest modes and zero in live mode; the Operator changes it from the dashboard and the change is recorded with time and previous value. Risk-reducing actions — tightening a stop, partial or full exits, cancelling an entry — never need approval, and loosening a stop is never automatic. An Approval Request fits on one screen: pair, side, quantity, order value, reference price, stop, target, maximum loss in quote currency and as a percentage of Instance capital, reward-to-risk, the rationale in at most three sentences, any Risk Manager concerns, an expiry countdown, and a link to the full Decision Record. Pending requests appear at the top of the Instance view. The Operator can approve, approve with a reduced quantity, or reject with an optional note that is stored for later review; increasing quantity or changing prices is not offered. A request expires at the earlier of the next candle close or 30 minutes, and an expired request places nothing. At most one request is pending per Instance. On approval the Policy Engine re-validates against the current price and current limits, and if the price is outside the entry tolerance or any limit now fails, the proposal is cancelled and the Operator is told why. Raising the threshold requires a confirmation that restates the effect.
>
> Acceptance scenarios: when a paper Instance with a threshold of 50 USDT proposes a 120 USDT entry, an Approval Request appears instead of an order; when the Operator approves after price moved beyond tolerance, the proposal is cancelled with the reason; when nobody responds before the next candle close, the request shows as expired and its controls disappear; when two browser sessions act on the same request, the first action wins and the second sees the outcome.

## Scope boundary

No approvals from the Account view or from a phone; those arrive with multi-Instance and remote access waves.
