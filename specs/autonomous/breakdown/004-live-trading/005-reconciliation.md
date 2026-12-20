# 004-live-trading / 005 — Reconciliation with the exchange

**Source:** [03 § FR-6 Order execution and position management](../../agentic-crypto-trader/03-functional-requirements.md#fr-6-order-execution-and-position-management), [06 § NFR-5 Data integrity and auditability](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-5-data-integrity-and-auditability), [08 § EC-3 Orders and positions](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-3-orders-and-positions), [12 § RP-7 Market and health conditions](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-7-market-and-health-conditions), [02 § J-9 Restart and recovery](../../agentic-crypto-trader/02-user-journeys.md#j-9-restart-and-recovery)

**Prerequisites:** 004-live-trading/004-live-execution-and-protection.

## Prompt

> The exchange is the source of truth. A live Instance continuously checks that what it believes about its position, balances, and orders matches the exchange, fixes what it can explain, and stops trading when it cannot — so the Operator can still trade by hand in the same account without confusing the product.
>
> On start and every minute by default, the Instance reconciles its position, relevant balances, and open orders against the exchange. Differences it can explain are corrected by appended record entries, never by editing history. A position smaller than recorded — for example because the Operator sold manually — is adjusted, the stop is resized or cancelled, and an alert raised; a position that is gone is marked closed as Operator-external. A missing stop is replaced. Differences it cannot explain halt the Instance with an Action-required alert. When reconciliation fails or is two runs overdue, entries are blocked. After a restart, the live Instance reconciles before returning to Running, and the recovery summary lists what changed while it was down. The health panel shows the last reconciliation result.
>
> Acceptance scenarios: when the Operator sells half the Instance's BTC manually, the next reconciliation shrinks the recorded position, resizes the stop to the remainder, and raises an alert; when an unexplained extra open order tagged to the Instance appears, the Instance halts with an Action-required alert; when two consecutive reconciliations fail because the exchange is unreachable, entries are blocked until one succeeds.

## Scope boundary

Cross-Instance balance checks for several Instances on one pair are in 005-multi-instance-account/003-same-pair-instances.
