# 005-multi-instance-account / 002 — Global Kill Switch and account loss halts

**Source:** [12 § RP-6 Kill switch](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-6-kill-switch), [12 § RP-5 Loss halts](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-5-loss-halts), [12 § RP-8 Spend caps](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-8-spend-caps), [03 § FR-7 Risk enforcement](../../agentic-crypto-trader/03-functional-requirements.md#fr-7-risk-enforcement), [02 § J-8 Halt and kill switch](../../agentic-crypto-trader/02-user-journeys.md#j-8-halt-and-kill-switch), [08 § EC-4 Halts and kill switch](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-4-halts-and-kill-switch), [08 § EC-6 Multiple Instances](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-6-multiple-instances), [08 § EC-1 Startup](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-1-startup)

**Prerequisites:** 005-multi-instance-account/001-account-view.

## Prompt

> One button stops everything. The Operator can halt all trading on an exchange account — or on every account — from any dashboard or the command line, and the account as a whole is protected by combined loss limits that no single Instance can see on its own.
>
> The Global Kill Switch applies the Instance kill to every Instance of the chosen exchange account or of all accounts, including Instances whose dashboards are not open, after asking once whether to keep positions with their stops or flatten. It blocks new live starts until the Operator clears it. Completion is reported per Instance, and any Instance that does not confirm is reported as unconfirmed and keeps generating Action-required alerts; another running Instance cancels and exits on its behalf using recorded order identifiers where the adapter allows, and the Operator is told to check the exchange directly. If the exchange is unreachable while flattening, the system retries with backoff indefinitely while resting stops remain. Account-level risk state — total allocation, combined result today, combined drawdown — is shared and stays correct as Instances start, stop, or fail. When combined loss today across live Instances reaches 5% of combined capital, all live Instances of the account halt entries until the daily reset; when combined equity falls 10% below its peak, they halt until a manual resume. The account's daily AI spend cap defaults to the sum of the Instance caps.
>
> Acceptance scenarios: when the Operator triggers the Global Kill Switch with "flatten" for one account, every Instance of that account is killed and flat, and a live start on that account is refused until cleared; when one Instance does not confirm the kill, it is reported unconfirmed and another Instance cancels its orders; when two Instances together lose 5% today while each is below its own 3% limit, both halt entries.

## Scope boundary

Same-pair coordination between Instances is 005-multi-instance-account/003-same-pair-instances.
