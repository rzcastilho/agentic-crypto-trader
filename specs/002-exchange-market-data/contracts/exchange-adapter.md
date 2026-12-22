# Contract: Exchange adapter (Rust library interface)

Feature `002-exchange-market-data`. Requirements: FR-001–FR-009, FR-031, INT-1.1 (identity,
reference, market-data, health groups), INT-1.2, INT-1.4, Constitution IV.

This is the only way any code outside `crates/actrader/src/exchange/binance/` reaches an
exchange. Types are defined in [data-model.md §1](../data-model.md). Signatures are normative in
shape; exact generic bounds may be refined during implementation without changing semantics.

```rust
pub trait ExchangeAdapter: Send + Sync + 'static {
    // Identity / capabilities
    fn capabilities(&self) -> &Capabilities;

    // Reference data
    fn list_pairs(&self) -> impl Future<Output = Result<Vec<PairListing>, ExchangeError>> + Send;
    fn trading_rules(&self, pair: &Pair)
        -> impl Future<Output = Result<TradingRules, ExchangeError>> + Send;
    fn pair_trading(&self, pair: &Pair) -> impl Future<Output = Result<bool, ExchangeError>> + Send;
    fn exchange_time(&self) -> impl Future<Output = Result<ExchangeTime, ExchangeError>> + Send;

    // Market data (request/response)
    fn candles(&self, pair: &Pair, interval: Interval, range: CandleRange)
        -> impl Future<Output = Result<CandlePage, ExchangeError>> + Send;
    fn book_top(&self, pair: &Pair) -> impl Future<Output = Result<BookTop, ExchangeError>> + Send;
    fn volume_24h(&self, pair: &Pair)
        -> impl Future<Output = Result<RecentVolume, ExchangeError>> + Send;

    // Market data (live) — only when capabilities().realtime
    fn subscribe(&self, pair: &Pair, intervals: &[Interval])
        -> impl Future<Output = Result<LiveFeed, ExchangeError>> + Send;

    // Health
    fn health(&self) -> AdapterHealth;
}
```

- `CandleRange`: `Latest { count }` or `From { start: OffsetDateTime, count }`; `count ≤
  page_limit()` (Binance: 1,000). `CandlePage { candles, exchange_now }` — candles ordered by open
  time; the adapter sets `closed` using `exchange_now`.
- `LiveFeed`: a `tokio::sync::mpsc::Receiver<MarketEvent>` plus a cancel handle. Dropping it or
  calling `close()` ends the socket and all reconnect attempts (US4-7). The adapter emits
  `Disconnected` on loss, retries per the engine-provided backoff policy, and emits `Connected` on
  recovery; it does **not** backfill — the engine does, via `candles()`.

## Behavioural rules

1. **Neutral vocabulary only.** Inputs and outputs use `Pair` (canonical `BASE/QUOTE`),
   `Interval`, neutral `Candle`/`BookTop`/`RecentVolume`, and `ExchangeError`. No exchange
   symbol, URL, header, or numeric error code crosses this boundary, including in
   `ExchangeError::message` and `tracing` fields above `trace`.
2. **Public data only.** No method takes, reads, or requires a credential (FR-004, FR-013).
   There is no account, balance, or order method in this feature (FR-031); they are added in 004.
3. **Exact decimals.** All prices, sizes, volumes, increments, and fees are `Decimal` parsed from
   the exchange's textual representation; `f32`/`f64` never appear (Constitution IV).
4. **Self-throttling.** The adapter delays its own requests: pause at ≥ 80 % of the
   exchange-reported consumed request budget until the next window; obey retry-after; while
   paused `health().rate_limited_until` is `Some`. A request returns
   `ErrorCategory::RateLimited` only if it cannot complete before its deadline (US6-3).
5. **Error classification.** Every failure is exactly one `ErrorCategory`; unrecognised failures
   of these read-only calls are `TemporarilyUnavailable`. A request about a pair the exchange
   reports as not trading returns `RejectedByRule` with reason `PairNotTrading`.
6. **Candle hygiene.** Returned candles are validated (data-model Candle rules); an invalid
   candle is dropped and reported as `Malformed` rather than passed on.
7. **Book hygiene.** `book_top` / `MarketEvent::Book` never deliver `bid ≥ ask` or zero prices;
   such frames are dropped and do not count as received data.
8. **Capabilities are truthful.** `intervals` lists only intervals the exchange actually serves;
   `realtime == false` means `subscribe` returns `TemporarilyUnavailable` and the engine polls.

## Implementations in this feature

| Implementation | Location | Purpose |
|---|---|---|
| `BinanceAdapter` | `src/exchange/binance/` (`pub(crate)` internals; only `BinanceAdapter::connect()` is exported via `exchange::connect`) | production, public endpoints |
| `FakeExchange` | `src/exchange/fake.rs` | in-process, scriptable, hermetic tests |

Endpoint override (test support, adapter-internal): `ACTRADER_BINANCE_REST_URL`,
`ACTRADER_BINANCE_STREAM_URL`. Non-TLS (`http://`, `ws://`) is accepted only when the host is a
loopback address; anything else is refused at start with exit 2.

Conformance: see [conformance.md](./conformance.md).
