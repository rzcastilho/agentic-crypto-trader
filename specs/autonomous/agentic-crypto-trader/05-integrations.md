# 05 — Integrations

All integrations are described logically. The only pinned vendor is Binance as the first exchange (constraint C-1).

## INT-1 Exchange (through the adapter contract)

**Purpose.** Market data, trading rules, account state, and order execution for spot trading.

**Principle.** The product talks to an exchange only through an adapter that fulfils the contract below. The rest of the product knows nothing about any particular exchange. The first adapter targets Binance spot.

### INT-1.1 Contract: what every adapter provides

| Group | Operation (logical) | Direction | Notes |
|---|---|---|---|
| Identity | Declare capabilities | Adapter → system | FR-3.2 |
| Identity | Report credential permissions, or state that it cannot | Adapter → system | FR-2.4 |
| Reference | List tradable spot pairs in canonical form | Pull | Maps canonical pair to the exchange's own symbol |
| Reference | Trading rules for a pair | Pull, refreshed periodically | Price and quantity increments, size and value minimums, fee schedule |
| Reference | Exchange time | Pull | For clock offset checks |
| Market data | Historical candles for a pair and interval | Pull | For warm-up and backtests |
| Market data | Live candle updates and closes | Push preferred, pull fallback | |
| Market data | Best bid, best ask, order book summary | Push preferred, pull fallback | |
| Market data | Recent trades or volume | Push or pull | |
| Account | Balances | Pull, plus push where available | |
| Account | Orders and fills for a pair since a time | Pull | For reconciliation |
| Account | Order and fill updates | Push where available | |
| Trading | Place order (market, limit, stop) with a client-generated identifier and Instance tag | Request/response | |
| Trading | Place paired stop and target, where supported | Request/response | Optional capability |
| Trading | Cancel order | Request/response | |
| Trading | Query order by client-generated or exchange identifier | Request/response | Needed for unknown outcomes (FR-6.13) |
| Health | Connectivity and rate-limit status | Adapter → system | |

### INT-1.2 Contract: what every adapter guarantees

- **INT-1.2.1** It expresses pairs, prices, quantities, timestamps, order states, and errors in the product's neutral vocabulary.
- **INT-1.2.2** It respects the exchange's request limits itself, queues or delays requests as needed, and reports when it is being limited. Order cancellation and risk-reducing orders take priority over all other requests.
- **INT-1.2.3** It never retries a trading request whose outcome is unknown. It reports "unknown outcome" and lets the system query first.
- **INT-1.2.4** It reconnects dropped real-time connections on its own and reports gaps so the system can backfill.
- **INT-1.2.5** It classifies every error into the categories of FR-3.8.
- **INT-1.2.6** It offers a simulated mode for paper trading, or routes to the exchange's test environment where one exists.

### INT-1.3 Failure handling expectations

| Condition | Expected behaviour |
|---|---|
| Market data gap | System marks data stale; no entries while stale (RP-7.1); backfill on recovery |
| Trading temporarily unavailable | Entries are abandoned for the cycle; risk-reducing orders are retried with backoff; alert raised |
| Rate limited | Requests delayed; cycle may be abandoned; risk-reducing requests go first |
| Authentication failure | Instance halts; action-required alert |
| Pair suspended or delisted | Instance halts; Operator alerted with position status |
| Exchange maintenance announced | Where the adapter can detect it, entries stop ahead of the window |

### INT-1.4 Multi-exchange readiness

- A conformance checklist derived from INT-1.1 and INT-1.2 determines whether a new adapter is accepted. The setup check runs the non-trading parts of it against the real exchange.
- Differences between exchanges that the contract deliberately absorbs: symbol naming, increment and minimum rules, fee models (including fees charged in a third asset), order type names, stop order semantics, timestamp formats, error codes, rate limit schemes, and how orders are tagged.
- Coinbase is the planned second exchange. Before the first adapter is finalized, the contract is reviewed against that exchange's published spot trading behaviour for stop order semantics, order attribution, permission introspection, fee model, and available candle intervals. Gaps are resolved in the contract, not worked around in the first adapter.
- Differences the contract surfaces instead of hiding: missing capabilities (FR-3.6, FR-3.7) and whether permission introspection exists (FR-2.4).

## INT-2 AI model provider

**Purpose.** Runs the language models behind each agent role.

| Aspect | Description |
|---|---|
| Data out | Agent instructions, Market Snapshot content, Lessons, prior agent outputs for the cycle |
| Data in | Agent outputs and usage figures |
| Direction and frequency | Request/response, several requests per cycle |
| Never sent | Credentials, account identifiers, full balances (FR-2.2) |
| Abstraction | Agents are defined independently of any provider; the provider and model tier per role are configuration (FR-14.2). Supporting more than one provider is allowed by design. |
| Failure handling | Per-request timeout and limited retry inside the cycle deadline; on failure the cycle is abandoned for entries; open positions remain protected by resting stops; repeated failures raise a warning and then halt entries (RP-7.4) |
| Cost | Usage figures are recorded for every request (DM-16) |

## INT-3 News and sentiment sources

**Purpose.** Text items about the pair's assets and the broader crypto market for the News and Sentiment Analyst. In version 1 the only configured input is the exchange's own announcements: listings, delistings, trading suspensions, and maintenance. General news feeds, social sentiment, and market-wide indicators fit the same contract and are later additions; market-wide indicators are first in line because they are structured and have history usable in backtests.

| Aspect | Description |
|---|---|
| Data in | Headlines, excerpts, publication times, source names; optionally aggregate sentiment indicators |
| Direction and frequency | Pull on a schedule and at cycle start; push where a source supports it |
| Trust | Each source has an Operator-set trust level. All content is treated as untrusted data and never as instructions (NFR-3.7) |
| Failure handling | The cycle proceeds without news and the snapshot states that news is unavailable; the analyst reports reduced confidence |
| Optionality | The product works with no news source configured; the News and Sentiment Analyst then reports "no data" |
| Backtests | Only sources that provide historical items with publication times are used in backtests (FR-11.2) |

## INT-4 Outbound notification channel

**Purpose.** Delivers alerts to the Operator when the dashboard is not open.

| Aspect | Description |
|---|---|
| Data out | Alert text, severity, Instance label, link to the dashboard |
| Direction | Outbound only; no commands are accepted from the channel in version 1 |
| Failure handling | Retries with backoff; failure shown in the dashboard; trading is never blocked (FR-10.4) |
| Privacy | No credentials, no full balances (FR-10.5) |

## INT-5 Local secret store

**Purpose.** Holds exchange and AI provider credentials on the Operator's machine.

Read-only from the product's side. The product reads secrets at start and when the setup check runs. Absence of a required secret produces a clear message naming what is missing, never its value.

## INT-6 Time source

**Purpose.** Accurate time for candle boundaries, order timestamps, and expiry.

The system compares the machine clock with exchange time at start and periodically. An offset beyond tolerance halts entries (RP-7.3).

## INT-7 External heartbeat monitor

**Purpose.** Tells the Operator when the machine running live Instances has gone silent, which the machine cannot report itself.

| Aspect | Description |
|---|---|
| Data out | A periodic "alive" signal with a machine label and the count of live Instances; no trading data |
| Direction | Outbound only |
| Behaviour | When signals stop for longer than the tolerance, the monitor notifies the Operator through a route that does not depend on the machine |
| Failure handling | If the monitor is unreachable, the dashboard shows a warning; trading continues |

## INT-8 Reference exchange rate sources

**Purpose.** Converts trade and fee values into the reporting currency for exports (FR-8.13).

| Aspect | Description |
|---|---|
| Data in | Two rates between the quote asset and the reporting currency: the exchange's market rate at fill time, and an official daily reference rate for the fill date |
| Direction and frequency | Pull, at fill time or shortly after |
| Failure handling | The fill is recorded without a converted value and filled in later; exports mark rows whose rate is missing or was obtained late |

## Integration summary

| ID | System | Required for live | Required for paper | Required for backtest |
|---|---|---|---|---|
| INT-1 | Exchange | Yes | Market data only | Historical data only |
| INT-2 | AI model provider | Yes | Yes | Yes |
| INT-3 | News and sentiment | No | No | No |
| INT-4 | Notifications | Recommended | No | No |
| INT-5 | Secret store | Yes | For AI provider | For AI provider |
| INT-6 | Time source | Yes | Yes | No |
| INT-7 | Heartbeat monitor | Recommended | No | No |
| INT-8 | Reference rate source | For exports only | No | No |
