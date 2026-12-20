# 001-mvp / 002 — Exchange-neutral market data from Binance

**Source:** [05 § INT-1 Exchange (through the adapter contract)](../../agentic-crypto-trader/05-integrations.md#int-1-exchange-through-the-adapter-contract), [05 § INT-1.1 Contract: what every adapter provides](../../agentic-crypto-trader/05-integrations.md#int-11-contract-what-every-adapter-provides), [05 § INT-6 Time source](../../agentic-crypto-trader/05-integrations.md#int-6-time-source), [03 § FR-3 Exchange neutrality](../../agentic-crypto-trader/03-functional-requirements.md#fr-3-exchange-neutrality), [12 § RP-7 Market and health conditions](../../agentic-crypto-trader/12-risk-policy-and-guardrails.md#rp-7-market-and-health-conditions), [08 § EC-5 Data and connectivity](../../agentic-crypto-trader/08-edge-cases-and-error-handling.md#ec-5-data-and-connectivity), [04 § DM-3 Market Snapshot](../../agentic-crypto-trader/04-data-model.md#dm-3-market-snapshot)

**Prerequisites:** 001-mvp/001-cli-walking-skeleton.

## Prompt

> A running Instance now sees its market: it validates the pair against the exchange, warms up on history, and keeps live candles, best bid and ask, and traded volume current, so later features can reason and trade on trustworthy data. The rest of the product talks to the exchange only through an exchange-neutral adapter contract; Binance spot is the first and only adapter, and no part outside the adapter may know a Binance-specific symbol, endpoint, or error. This slice covers the contract's identity, reference, and market-data parts: declared capabilities, the list of tradable spot pairs mapped to the canonical form, per-pair trading rules (price and quantity increments, minimum and maximum order size, minimum order value, fee schedule), exchange time, historical candles, and live candle, bid/ask, and volume updates — pushed where possible, with polling as a fallback. It uses public data only and needs no exchange credential.
>
> On start the Instance rejects a pair that is not listed or not tradable on spot, naming close matches, and rejects an interval the exchange does not offer. It loads enough history for its interval and one longer interval and computes technical indicators deterministically. It detects gaps and staleness: bid/ask older than 10 seconds or one missed candle marks data stale, which will block entries; the dashboard header shows the time of the last received data. It compares the machine clock with exchange time at start and periodically, flagging an offset above 1 second. Adapter errors are normalized into common categories: rejected by rule, insufficient balance, rate limited, temporarily unavailable, authentication failure, unknown outcome.
>
> Acceptance scenarios: when the Operator starts "BTC/USDX", the program exits listing the nearest listed pairs; when the live connection drops, the Instance reconnects, falls back to polling, marks data stale after the tolerance, and backfills missing candles on recovery; when a newly listed pair lacks enough history for indicators, the Instance runs but shows a countdown until entries are possible; when clock offset reaches 1.5 seconds, the Instance reports the condition that will block entries.

## Scope boundary

No account data, balances, or order placement; the trading half of the adapter contract arrives in 004-live-trading.
