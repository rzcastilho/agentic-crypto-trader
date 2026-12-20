# 004-live-trading / 006 — Live start gate and staged rollout

**Source:** [03 § FR-1 Command line and Instance lifecycle](../../agentic-crypto-trader/03-functional-requirements.md#fr-1-command-line-and-instance-lifecycle), [12 § RP-11 Staged rollout](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-11-staged-rollout), [02 § J-2 Start an Instance](../../agentic-crypto-trader/02-user-journeys.md#j-2-start-an-instance), [02 § J-7 Paper trading and promotion to live](../../agentic-crypto-trader/02-user-journeys.md#j-7-paper-trading-and-promotion-to-live), [06 § NFR-11 Compliance](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-11-compliance), [00 § 9. Disclaimer](../../agentic-crypto-trader/00-overview.md#9-disclaimer), [03 § FR-9 Dashboard](../../agentic-crypto-trader/03-functional-requirements.md#fr-9-dashboard)

**Prerequisites:** 004-live-trading/005-reconciliation.

## Prompt

> The Operator can now start a live Instance, but only along the staged path: backtest, then paper, then live with a small allocation and every entry approved. This makes the first real trade a deliberate, informed step.
>
> Starting in live mode checks the credential verdict, the Account Risk Budget, the single-live-Instance rule, and the promotion criteria for the exchange, pair, interval, and strategy profile. When the criteria are unmet, the start is refused with the list of what is missing, and proceeds only when the Operator passes an explicit acknowledgement; the override is recorded in the audit trail and a persistent "started without promotion" marker appears in the dashboard. No override exists for the discretionary profile, which needs its own paper evidence. The first-run flow and the first live start show the risk disclaimer and require acknowledgement once. A live Instance started for the first time on a pair begins with the autonomy threshold at zero, so every entry needs approval until the Operator raises it. The startup summary recommends a first live allocation of about 10% of the Account Risk Budget, stated as a suggestion. Live mode is visually unmistakable and labelled in text in the dashboard header. Raising an allocation is an Operator action checked against the budget; the system never raises one itself. Gains are set aside: Instance capital is capped at the allocation, and set-aside gains stay untouched until the Operator reassigns them; the Operator can switch an Instance to compounding.
>
> Acceptance scenarios: when the Operator starts live for a pair with 12 of 20 paper trades, the start is refused listing the missing 8 trades; when the Operator repeats it with the acknowledgement flag, the Instance starts and the dashboard shows the "started without promotion" marker; when the Instance uses the discretionary profile, the acknowledgement is not accepted; when the first live entry is proposed, an Approval Request is created even for a tiny order.

## Scope boundary

Running several live Instances together and their shared limits are 005-multi-instance-account.
