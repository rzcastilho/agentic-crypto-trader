# 004-live-trading / 003 — Account coordinator and Account Risk Budget

**Source:** [03 § FR-7 Risk enforcement](../../agentic-crypto-trader/03-functional-requirements.md#fr-7-risk-enforcement), [03 § FR-1 Command line and Instance lifecycle](../../agentic-crypto-trader/03-functional-requirements.md#fr-1-command-line-and-instance-lifecycle), [12 § RP-2 Sizing and exposure](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-2-sizing-and-exposure), [08 § EC-6 Multiple Instances](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-6-multiple-instances), [08 § EC-1 Startup](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-1-startup), [07 § 4. Communication patterns](../../agentic-crypto-trader/07-architecture-overview.md#4-communication-patterns), [04 § DM-15 Account Risk State](../../agentic-crypto-trader/04-data-model.md#dm-15-account-risk-state), [06 § NFR-2 Scalability and capacity](../../agentic-crypto-trader/06-non-functional-requirements.md#nfr-2-scalability-and-capacity)

**Prerequisites:** 004-live-trading/002-binance-trading-adapter.

## Prompt

> The Operator sets one Account Risk Budget per exchange account — the most capital all live Instances together may use — and the product enforces it on the machine no matter how many Instances start, stop, or crash.
>
> A shared coordinator on the machine holds account-level state for each exchange account: the Account Risk Budget (1,000 units of the quote asset by default, configurable), total live allocation, and shared request-limit accounting so that the combined request rate of all Instances stays within the exchange's limits. Instance starts and allocation increases that would exceed the budget are refused, showing the remaining budget. Reservation is atomic: when two Instances check the budget at once, they cannot both consume the same room, and one may be refused. Allocations are reserved at start, and a live start is refused when the allocation exceeds free quote balance, showing the free balance, or is below the minimum workable allocation for the exchange's minimum order value at 1% risk. Only one live Instance may run per exchange account, pair, and interval; a second is refused and the program prints the address of the one already running. If the shared state cannot be read, live starts are refused while paper and backtest are still allowed. An Instance that crashes holding a position keeps its allocation reserved until the Operator stops it formally or its position closes. The command line shows the Account Risk Budget and its usage.
>
> Acceptance scenarios: with a budget of 1,000 USDT and 800 allocated, a live start with 300 is refused showing 200 remaining; when two Instances request the last 200 at the same moment, exactly one succeeds; when a live BTC/USDT 1h Instance is running, a second one is refused with the first one's address; when the shared state file is unreadable, a paper start still succeeds.

## Scope boundary

Account-wide loss halts, the Global Kill Switch, and the Account view are in 005-multi-instance-account.
