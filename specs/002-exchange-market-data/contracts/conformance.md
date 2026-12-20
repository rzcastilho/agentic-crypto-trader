# Contract: Adapter conformance suite

Feature `002-exchange-market-data`. Requirements: FR-009, INT-1.4, SC-008, US6-5/6.

`crate::exchange::conformance` exposes `pub async fn run<A: ExchangeAdapter>(adapter: &A,
fixture: &ConformanceFixture) -> ConformanceReport`. A report is a list of
`(check_id, Pass | Fail(String))`; an adapter conforms when every check passes. The suite is the
acceptance gate for any future adapter.

`ConformanceFixture` names what the environment guarantees: one tradable pair, one listed
non-tradable pair (optional for live runs), one interval offered, one not offered (if any),
and the expected rules for the tradable pair (exact values for recorded runs; "present and
positive" for live runs).

| Check id | Verifies |
|---|---|
| `CAP-1` | `capabilities()` lists ≥ 1 interval, all within the product set; `realtime`, `test_environment` declared; order/stop capabilities are `NotYetProvided` |
| `PAIR-1` | `list_pairs()` returns canonical `BASE/QUOTE` only (regex `^[A-Z0-9]+/[A-Z0-9]+$`), no duplicates |
| `PAIR-2` | the fixture's tradable pair is listed with `tradable_spot = true`; the non-tradable one with `false` |
| `RULE-1` | `trading_rules()` returns positive increments, `min ≤ max`, `min_order_value ≥ 0`, fee source set |
| `RULE-2` | rules for an unlisted pair → `RejectedByRule` + `PairNotTrading` |
| `TIME-1` | `exchange_time()` returns `sent_at ≤ received_at` and a time within 1 h of the injected clock |
| `HIST-1` | `candles(Latest{201})` returns ≤ 201 candles, strictly increasing open times, aligned to the interval, at most one not closed and only as last |
| `HIST-2` | paging with `From{start}` returns candles starting at or after `start` with no duplicates across two pages |
| `HIST-3` | every candle satisfies the OHLC/volume rules |
| `BOOK-1` | `book_top()` returns `bid < ask`, both > 0 |
| `VOL-1` | `volume_24h()` returns `last_24h ≥ 0` |
| `LIVE-1` | if `realtime`: `subscribe()` yields at least one `Book` and one `Candle` event within 30 s (recorded: immediately); else returns `TemporarilyUnavailable` |
| `LIVE-2` | if `realtime`: closing the feed ends event delivery and releases the connection |
| `ERR-1` | each of the six categories is producible by a scripted failure and is surfaced unchanged (fake + recorded stub only; skipped live) |
| `ERR-2` | an unrecognised failure on a read call → `TemporarilyUnavailable` |
| `RATE-1` | with consumed budget at 80 %, the next request is delayed until the window resets and `health().rate_limited_until` is set; no `RateLimited` error if the deadline allows (fake + stub; skipped live) |
| `RATE-2` | a retry-after instruction is obeyed (no request before it) |
| `NEUT-1` | no `ExchangeError::message` produced during the run contains an exchange symbol, URL, or numeric code |

Runs:

| Target | How | Default suite? |
|---|---|---|
| `FakeExchange` | `tests/conformance.rs::fake_conforms` | yes |
| `BinanceAdapter` vs loopback stub with recorded responses | `tests/conformance.rs::binance_recorded_conforms` | yes |
| `BinanceAdapter` vs real public endpoints | `tests/live_binance.rs` (`#[ignore]`), `mise run test-live` | no (opt-in) |
