# Data Model: Exchange-Neutral Market Data from Binance

Feature: `002-exchange-market-data` · Plan: [plan.md](./plan.md) · Research: [research.md](./research.md)

All types below are **neutral** (live outside `exchange::binance`) unless marked *adapter-internal*.
Money/quantity fields are `rust_decimal::Decimal` (Constitution IV); times are UTC
`time::OffsetDateTime`; monotonic readings are `std::time::Duration` since the clock origin.
Entities from feature 001 (`Pair`, `Interval`, `Exchange`, `Record`, `InstanceState`) are reused
unchanged except where noted.

---

## 1. Exchange contract types (`exchange` module)

### Capabilities
| Field | Type | Rule |
|-------|------|------|
| `exchange` | `Exchange` | identity (001 enum) |
| `intervals` | `BTreeSet<Interval>` | offered ∩ product-supported (5m,15m,30m,1h,4h,1d) |
| `realtime` | `bool` | false ⇒ engine polls from start (US3-5) |
| `test_environment` | `bool` | Binance: true (declared, unused here) |
| `order_types` | `NotYetProvided` | placeholder until 004 |
| `stop_semantics` | `NotYetProvided` | placeholder until 004 |

### PairListing
| Field | Type | Rule |
|-------|------|------|
| `pair` | `Pair` | canonical `BASE/QUOTE`, uppercase |
| `tradable_spot` | `bool` | listed but not tradable ⇒ false |

### TradingRules
| Field | Type | Rule |
|-------|------|------|
| `pair` | `Pair` | |
| `price_increment` | `Decimal` | > 0 |
| `quantity_increment` | `Decimal` | > 0 |
| `min_order_size` | `Decimal` | ≥ 0 |
| `max_order_size` | `Decimal` | ≥ `min_order_size` |
| `min_order_value` | `Decimal` | ≥ 0 (quote units) |
| `fees` | `FeeSchedule` | |
| `fetched_at` | `OffsetDateTime` | wall time of last successful fetch |

Derived: `age = now − fetched_at`; `stale = age > 24 h` (FR-006).

### FeeSchedule
| Field | Type | Rule |
|-------|------|------|
| `maker` | `Decimal` | fraction (0.001 = 0.1 %) |
| `taker` | `Decimal` | fraction |
| `source` | `FeeSource` | `ExchangeDefaultTier` in this feature (`AccountSpecific` reserved for 004) |

### ExchangeTime
| Field | Type |
|-------|------|
| `exchange_time` | `OffsetDateTime` |
| `sent_at` / `received_at` | `OffsetDateTime` (injected clock) |

### Candle
| Field | Type | Rule |
|-------|------|------|
| `interval` | `Interval` | |
| `open_time` | `OffsetDateTime` | aligned to interval boundary |
| `close_time` | `OffsetDateTime` | = `open_time + interval` (exclusive end) |
| `open`,`high`,`low`,`close` | `Decimal` | > 0; `low ≤ min(open,close)`, `high ≥ max(open,close)` |
| `volume` | `Decimal` | base asset, ≥ 0 (zero allowed) |
| `closed` | `bool` | forming candles never enter indicators |

Invalid candles (violating any rule) are rejected with category `TemporarilyUnavailable` /
reason `Malformed` and do not refresh freshness.

### BookTop
| Field | Type | Rule |
|-------|------|------|
| `bid`, `ask` | `Decimal` | > 0 and `bid < ask`; else rejected (FR-021) |
| `spread` | `Decimal` | derived `(ask − bid) / ((ask + bid)/2)`, reported 8 dp half-even |
| `received_at` | `OffsetDateTime` | |

### RecentVolume
| Field | Type |
|-------|------|
| `current_candle` | `Decimal` (base, from forming candle) |
| `last_24h` | `Decimal` (base, rolling) |
| `received_at` | `OffsetDateTime` |

### MarketEvent (adapter → engine, live feed)
`Candle(Candle)` · `Book(BookTop)` · `Volume24h { volume, at }` · `Connected` ·
`Disconnected { since }` · `RateLimited { until }`.

### ExchangeError
| Field | Type | Rule |
|-------|------|------|
| `category` | `ErrorCategory` | exactly one of the six (below) |
| `reason` | `Option<ErrorReason>` | `PairNotTrading` · `InvalidInterval` · `Unreachable` · `Malformed` |
| `message` | `String` | what happened, neutral vocabulary, no exchange codes |

`ErrorCategory`: `RejectedByRule` · `InsufficientBalance` · `RateLimited` ·
`TemporarilyUnavailable` · `AuthenticationFailure` · `UnknownOutcome`.
Unrecognised read-only errors ⇒ `TemporarilyUnavailable` (FR-008).

### AdapterHealth
| Field | Type |
|-------|------|
| `reachable` | `bool` |
| `rate_limited_until` | `Option<OffsetDateTime>` |
| `weight_used` / `weight_limit` | `u32` / `u32` (neutral "request budget") |

### Adapter-internal (`exchange::binance`, never exported)
`SymbolMap { by_symbol: HashMap<String, Pair>, by_pair: HashMap<Pair, String> }`,
`RequestBudget`, raw response DTOs (`serde`, `deny_unknown_fields` **off** for exchange payloads
— exchange adds fields without notice; only fields read are declared), stream frame DTOs.

---

## 2. Market engine types (`market` module)

### CandleSeries
| Field | Type | Rule |
|-------|------|------|
| `interval` | `Interval` | |
| `closed` | `VecDeque<Candle>` | strictly increasing `open_time`, no duplicates, cap 1,000 |
| `forming` | `Option<Candle>` | `open_time` > last closed |
| `gaps` | `Vec<GapRange>` | missing open-time ranges pending backfill |
| `exchange_gaps` | `Vec<GapRange>` | confirmed absent at exchange (not stale) |

Insert transitions: new closed → append/sorted insert; same `open_time` identical → ignore;
same `open_time` different → replace + recompute; forming → replace `forming`.

### IndicatorSet (per series, tied to last closed candle)
| Field | Type |
|-------|------|
| `as_of` | `OffsetDateTime` (open time of last closed candle) |
| `sma20`,`sma50`,`sma200` | `IndicatorValue` |
| `ema12`,`ema26` | `IndicatorValue` |
| `rsi14` | `IndicatorValue` |
| `macd` | `{ line, signal, histogram }` each `IndicatorValue` |
| `atr14` | `IndicatorValue` |
| `bollinger` | `{ middle, upper, lower }` each `IndicatorValue` |
| `avg_volume20` | `IndicatorValue` |

`IndicatorValue = Available(Decimal /* 8 dp half-even */) | Unavailable` — never 0 for missing.
Minimum closed candles: SMA n → n; EMA n → n; RSI 14 → 15; MACD → 26 (line), 34 (signal);
ATR 14 → 14; Bollinger → 20; avg volume → 20.

### WarmUp
| Field | Type | Rule |
|-------|------|------|
| `required` | `Vec<Interval>` | Instance interval + `next_longer()` (none for 1d) |
| `remaining` | `BTreeMap<Interval, u32>` | `max(0, 200 − closed_count)` |
| `estimate` | `Option<Duration>` | `max(remaining × interval)`; `None` when complete |
| `complete` | `bool` | all remaining = 0 |

State transition: `Insufficient → Complete` when the last remaining reaches 0 (never back).

### Freshness (per `DataKind` = `BidAsk` · `Candles` · `Volume`)
| Field | Type |
|-------|------|
| `last_received_wall` | `Option<OffsetDateTime>` (displayed) |
| `last_received_mono` | `Option<Duration>` (age) |

### FeedState
`Live` · `ReconnectingPolling { attempt: u32, next_retry_at: OffsetDateTime }` · `PollingOnly`.

Transitions: `Live --disconnect--> ReconnectingPolling(1)`;
`ReconnectingPolling(n) --retry fails--> ReconnectingPolling(n+1)` (delay `min(2^(n-1), 60)` s);
`ReconnectingPolling --connected--> Live` (+ backfill action);
`PollingOnly` is terminal for adapters without real-time data.

### Staleness
| Field | Type |
|-------|------|
| `reasons` | `BTreeSet<StaleReason>` |
| `stale` | `bool` = `!reasons.is_empty()` |

`StaleReason`: `BidAskOlderThan10s` · `CandleMissed` · `SeriesGap` · `PairNotTrading` ·
`NoDataYet` (before the first bid/ask). Each is set/cleared independently on every evaluation.

### ClockCheck
| Field | Type | Rule |
|-------|------|------|
| `offset_ms` | `Option<i64>` | `None` ⇒ "unknown" (blocking) |
| `checked_at` | `Option<OffsetDateTime>` | |
| `blocking` | `bool` | `offset_ms.is_none() || |offset_ms| > 1000` |

### BlockingConditions (exposed, not enforced — FR-024)
`entries_blocked: bool` = `stale || clock.blocking || !warm_up.complete`, with `reasons:
Vec<String>` (Operator text).

### MarketState (pure aggregate, one per Instance)
`pair`, `capabilities`, `rules: TradingRules`, `series: BTreeMap<Interval, CandleSeries>`,
`indicators: BTreeMap<Interval, IndicatorSet>`, `book: Option<BookTop>`,
`volume: RecentVolume`, `freshness`, `feed`, `staleness`, `clock`, `warm_up`, `pair_trading:
bool`. API: `fn apply(&mut self, input: MarketInput, now: Now) -> Vec<Action>`;
`fn view(&self, now: Now) -> MarketView`.

`MarketInput`: `History { interval, candles, exchange_now }` · `Event(MarketEvent)` ·
`PollBook(Result<BookTop, ExchangeError>)` · `PollCandles(…)` · `PollVolume(…)` ·
`Backfill { interval, range, result }` · `ClockChecked(Result<ExchangeTime, ExchangeError>)` ·
`Rules(Result<TradingRules, ExchangeError>)` · `PairStatus(Result<bool, ExchangeError>)` · `Tick`.

`Action`: `RequestBook` · `StartPolling` · `StopPolling` · `ScheduleReconnect { at }` ·
`Backfill { interval, from, to }` · `RecheckPairStatus` · `Persist`.

### MarketView / snapshot file
Serialisable projection of `MarketState` at `now`; identical to the `market` object in
[contracts/market-status.schema.json](./contracts/market-status.schema.json). Persisted as
`<state>/instances/<id>.market.json` with `schema_version: 1` and `written_at`.

---

## 3. Relationships

```text
Instance Record (001) 1 ── 1 MarketSnapshot file (written by owner process)
Instance 1 ── 1 MarketState ── 1 TradingRules ── 1 FeeSchedule
MarketState 1 ── 1..2 CandleSeries (instance interval [+ next longer]) ── 1 IndicatorSet each
MarketState 1 ── 0..1 BookTop, 1 RecentVolume, 3 Freshness, 1 FeedState, 1 Staleness, 1 ClockCheck, 1 WarmUp
ExchangeAdapter 1 ── 1 Capabilities; produces PairListing*, TradingRules, ExchangeTime, Candle*, MarketEvent*, ExchangeError
```

## 4. Changes to feature-001 types

- `Clock` trait: add `fn monotonic(&self) -> Duration`; new `ManualClock` test clock (research M10).
- `Interval`: add `fn next_longer(self) -> Option<Interval>`.
- `Record`: **unchanged** (market data lives in the separate snapshot file; NFR-10.5 — no
  migration needed).
- `AppError`: new constructors for exchange-start failures; exit codes unchanged (invalid
  pair/interval → 2, unreachable/timeout → 1).
