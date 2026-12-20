# Phase 0 Research: Exchange-Neutral Market Data from Binance

Feature: `002-exchange-market-data` · Spec: [spec.md](./spec.md) · Plan: [plan.md](./plan.md)

Every Technical Context unknown is resolved below. Format per item: **Decision / Rationale /
Alternatives considered**. Research items R1–R20 of feature 001
(`specs/001-cli-walking-skeleton/research.md`) remain in force; this file numbers its items
M1–M22 to avoid confusion. Crate versions are pinned exactly in `Cargo.lock` when first added
(constitution: Technology Stack); the lines named here are the intended major/minor lines.

---

## M1. Where the exchange code lives (crate shape)

- **Decision**: Stay in the single package `crates/actrader` (library + one binary). Add two
  top-level modules: `exchange` (neutral contract, error categories, capabilities, in-process
  fake, conformance suite, and the private `exchange::binance` adapter) and `market` (neutral
  market-data engine: series, indicators, freshness/staleness, warm-up, clock check, snapshot
  persistence, close-match ranking).
- **Rationale**: Constitution V requires one binary target; Principle IX forbids speculative
  structure. A module boundary is enough to enforce exchange neutrality because the neutrality
  check (M18) is a source scan plus Rust privacy (`binance` is `pub(crate)`-only and re-exports
  nothing exchange-specific).
- **Alternatives considered**: separate `actrader-exchange` / `actrader-binance` crates — cleaner
  dependency isolation, but the workspace would grow by two crates for one adapter; deferred
  until a second adapter or the trading half arrives and needs it.

## M2. Adapter contract shape (static vs dynamic dispatch)

- **Decision**: `pub trait ExchangeAdapter: Send + Sync + 'static` using native `async fn` in
  traits (Rust 2024, stable since 1.75) with `-> impl Future<Output = …> + Send` signatures.
  Consumers are generic (`MarketEngine<A: ExchangeAdapter>`, `conformance::run<A>()`). `main`
  monomorphises over `BinanceAdapter`; tests over `FakeExchange` / the Binance adapter pointed at
  a loopback stub.
- **Rationale**: No `async-trait` crate (one fewer dependency, no boxing); generic dispatch keeps
  the contract checkable at compile time. Only one adapter exists, so `dyn` is not needed.
- **Alternatives considered**: `async-trait` + `Box<dyn ExchangeAdapter>` — needed only for
  run-time adapter selection among several, which version 1 does not have (C-1); hand-written
  `Pin<Box<dyn Future>>` signatures — noisy without benefit.

## M3. HTTP client and TLS

- **Decision**: `reqwest` 0.12 with `default-features = false` and the rustls feature set using
  the **`ring`** crypto provider and **bundled `webpki-roots`** CA certificates (no system trust
  store lookup, no OpenSSL). `rustls` 0.23 is added explicitly only if needed to install the
  `ring` provider. `deny.toml` keeps banning `openssl`, `openssl-sys`, `native-tls`, and adds
  `aws-lc-sys` / `aws-lc-rs` so a transitive default cannot switch the provider to one that
  requires CMake and a C toolchain.
- **Rationale**: Constitution V mandates pure-Rust TLS. `ring` builds with the Rust toolchain's
  `cc` path only; `aws-lc-rs` needs CMake/NASM, which `mise.toml` does not provide. Bundled roots
  keep the binary self-contained (no dependency on the host's certificate directory), which
  matters for the "copy one file onto the always-on machine" goal.
- **Alternatives considered**: `hyper` + `hyper-rustls` directly (more code for the same stack);
  `ureq` (blocking — would need a thread per request inside a tokio program); native roots
  (`rustls-native-certs`) — fails on minimal hosts without a CA bundle.

## M4. WebSocket client for the live feed

- **Decision**: `tokio-tungstenite` (0.2x line, same major as reqwest's tokio) with its
  rustls + `webpki-roots` feature. One combined-stream connection per Instance carrying: kline
  stream at the Instance interval, kline stream at the next longer interval (when one exists),
  best bid/ask stream, and rolling 24-hour ticker stream. Server pings are answered by
  tungstenite automatically; a read with no frame for 30 s is treated as a dropped connection.
  The exchange's forced 24-hour disconnect is handled by the normal reconnect + backfill path.
- **Rationale**: Most-used async WebSocket client; rustls-capable; the dashboard's axum server
  already depends on tokio. One connection per Instance keeps connection counts tiny (version 1
  runs few Instances) and isolates Instances (each its own process per 001).
- **Alternatives considered**: `fastwebsockets` (lower level, manual TLS wiring); a shared
  multiplexed connection across Instances — impossible without IPC since Instances are separate
  processes (001).

## M5. Binance endpoints and data mapping (adapter-internal)

- **Decision** (all inside `exchange::binance`; nothing outside the adapter sees these names):
  - Base URLs: REST `https://api.binance.com`, stream `wss://stream.binance.com:9443`.
    (`data-api.binance.vision` is the public-data-only mirror; kept as a documented alternative,
    not used by default because exchangeInfo filters must match the trading host.)
  - Pairs + rules: `GET /api/v3/exchangeInfo` (full list, needed for close-match ranking; also
    supplies the `REQUEST_WEIGHT` per-minute limit). Tradable on spot ⇔ `status == "TRADING"`
    and `isSpotTradingAllowed`. Canonical pair = `baseAsset/quoteAsset`; the
    symbol ↔ canonical map is built from this response and is private to the adapter.
  - Rules: `PRICE_FILTER.tickSize` → price increment; `LOT_SIZE.stepSize/minQty/maxQty` →
    quantity increment / min / max order size; `NOTIONAL.minNotional` (or legacy
    `MIN_NOTIONAL.minNotional`) → minimum order value. Parsed directly from strings into
    `rust_decimal::Decimal` (never through `f64`). Fee schedule = constant 0.001 maker / 0.001
    taker, source `exchange default tier` (spec Clarifications).
  - Time: `GET /api/v3/time`.
  - History: `GET /api/v3/klines?symbol&interval&startTime&limit=1000`, paged by `startTime`.
  - Bid/ask poll: `GET /api/v3/ticker/bookTicker?symbol`; 24 h volume poll:
    `GET /api/v3/ticker/24hr?symbol` (base volume field).
  - Live: combined stream `/stream?streams=<sym>@kline_<i>/<sym>@kline_<j>/<sym>@bookTicker/<sym>@ticker`.
    Kline payload's closed flag marks a closed candle; prices/volumes parsed from strings.
  - Offered intervals: the exchange's documented spot kline interval set (1s, 1m, 3m, 5m, 15m,
    30m, 1h, 2h, 4h, 6h, 8h, 12h, 1d, 3d, 1w, 1M) is an adapter constant (the exchange exposes no
    endpoint for it); capabilities report its intersection with the product's supported set.
- **Rationale**: Public, unauthenticated endpoints only (FR-2.6, FR-004). Decimal-from-string
  parsing satisfies Constitution IV.
- **Alternatives considered**: per-symbol `exchangeInfo?symbol=` at start (cheaper weight, but
  close-match ranking needs the full list); REST-only polling (would not meet the 10-second
  bid/ask freshness cheaply and wastes request weight).

## M6. Rate limiting

- **Decision**: Adapter-internal `RequestBudget`: reads the per-minute weight limit from
  exchangeInfo (fallback 6000), reads the consumed weight from each response's used-weight
  header, and before each request pauses until the next minute window when consumption ≥ 80 %
  of the limit. HTTP 429 / 418 and any `Retry-After` header set a hard "not before" instant that
  every request honours. While paused, adapter health reports `rate_limited = true`; the
  `RateLimited` category reaches the caller only when a request's own deadline expires first.
  Waits use `tokio::time` so tests drive them with paused time.
- **Rationale**: Exchange counts weight per client address, so honouring the reported consumed
  weight naturally coordinates separate Instance processes without an IPC file (spec
  Clarifications). 418 (address ban) is the escalation of ignored 429s and must never be
  provoked.
- **Alternatives considered**: client-side token bucket only (cannot see other processes'
  usage); shared lock file across Instances (new cross-process protocol, not needed).

## M7. Error classification

- **Decision**: Neutral `ErrorCategory` enum with exactly six variants (`RejectedByRule`,
  `InsufficientBalance`, `RateLimited`, `TemporarilyUnavailable`, `AuthenticationFailure`,
  `UnknownOutcome`) plus an optional neutral `ErrorReason` (`PairNotTrading`, `InvalidInterval`,
  `Unreachable`, `Malformed`) and an Operator-facing message. Binance mapping (adapter-internal):
  429/418 → rate limited; 5xx, timeouts, connect errors, malformed bodies → temporarily
  unavailable; codes for invalid/unknown symbol → rejected by rule + `PairNotTrading`;
  invalid-interval → rejected by rule + `InvalidInterval`; 401 / API-key codes → authentication
  failure; insufficient-balance codes → insufficient balance (present for completeness, not
  reachable from public endpoints); "status unknown / execution status unknown" codes → unknown
  outcome. Anything unrecognised on a read-only call → temporarily unavailable (FR-008).
- **Rationale**: FR-3.8 / INT-1.2.5 fix the six categories; the reason field lets the market
  engine detect pair suspension (RP-7.8) without leaking exchange codes.
- **Alternatives considered**: a seventh "pair not trading" category — contradicts the
  six-category contract.

## M8. In-process fake exchange and process-level hermetic tests

- **Decision**: Two hermetic doubles:
  1. `exchange::fake::FakeExchange` — an in-process `ExchangeAdapter` with scriptable pairs,
     rules, intervals, time offset, candle history, live events, injected errors, and request
     budget. Used by unit tests, `market` engine tests, and the conformance suite. Compiled
     always (small, unreachable from the CLI) so `tests/` can use it without a feature flag.
  2. `tests/common/fake_binance.rs` — a loopback stub of the public REST + stream endpoints
     (axum, already a dependency, with its `ws` feature) serving recorded JSON fixtures from
     `crates/actrader/tests/fixtures/binance/`. Process-level tests (spawned `actrader start`)
     point the real Binance adapter at it with `ACTRADER_BINANCE_REST_URL` /
     `ACTRADER_BINANCE_STREAM_URL`. The adapter accepts a non-TLS URL **only** for loopback
     hosts.
  Real-endpoint tests live in `tests/live_binance.rs` and are `#[ignore]` (run with
  `mise run test-live`).
- **Rationale**: Constitution VI requires hermetic default tests. Spawned processes cannot share
  an in-process fake, so CLI tests need a loopback server; pointing the *real* adapter at
  recorded responses also gives the "Binance adapter passes conformance against recorded
  responses" evidence (US6). The loopback-only rule prevents the override from silently
  downgrading a remote connection to cleartext.
- **Alternatives considered**: a hidden `--fake-exchange` flag compiling a fixture-driven fake
  into the CLI (test hook in the operator surface); `wiremock` (heavier, no WebSocket support).

## M9. Neutral market-data engine design

- **Decision**: Split the engine into a **pure state machine** and a thin **async driver**.
  `market::state::MarketState` consumes `MarketInput` values (history page, live event, poll
  result, clock-check result, rules refresh, feed connected/disconnected) together with a
  `Now { wall: OffsetDateTime, mono: Duration }` and returns `Vec<Action>` (request backfill,
  poll bid/ask, start polling, stop polling, persist snapshot, …). It performs no I/O and reads
  no clock. `market::driver` owns the adapter, timers (`tokio::time`), the feed task, and
  executes actions.
- **Rationale**: Staleness, backfill, warm-up countdown, and clock rules become table-driven unit
  tests with no runtime (Constitution VI); the same state machine will later serve paper and
  backtest modes. Mirrors Constitution III's "no I/O, time passed in" pattern even though this is
  not the Policy Engine.
- **Alternatives considered**: one async task mutating shared state directly — hard to test
  deterministically; actor framework — unnecessary dependency.

## M10. Monotonic time in the injected clock

- **Decision**: Extend `clock::Clock` with `fn monotonic(&self) -> std::time::Duration` (time
  since an arbitrary fixed origin). `SystemClock` returns `tokio::time::Instant::now()` minus a
  process-start origin (so tests with `tokio::time::pause()` advance it virtually); add
  `ManualClock` for tests with independently settable wall and monotonic readings (to prove
  wall-clock jumps do not affect freshness). Existing `FixedClock`/`SteppingClock` get a
  monotonic reading derived from their wall readings.
- **Rationale**: Spec Clarifications: age measured on monotonic time, displayed time is wall UTC.
- **Alternatives considered**: `std::time::Instant` in state (cannot be constructed at arbitrary
  values in tests).

## M11. Candle series integrity and closed-candle detection

- **Decision**: `CandleSeries` holds closed candles in a `VecDeque` keyed by open time (UTC),
  capped at 1,000 per series, plus `Option<Candle>` forming. Insert rules: reject non-closed
  into the closed list; duplicate open time with identical values → ignore; duplicate with
  different values (late correction) → replace and mark indicators dirty; out-of-order →
  sorted insert. History from REST: a kline is closed iff its close time is earlier than the
  exchange time measured during the same warm-up (open last kline dropped). Gap = consecutive
  closed open times differing by more than one interval. A gap that a successful backfill
  confirms the exchange itself has no candles for (later candles exist, none returned for the
  range) is recorded as `exchange_gap` and does not keep data stale.
- **Rationale**: FR-016, FR-023, edge cases (duplicates, late updates). Exchange-side history
  holes (historic maintenance windows) cannot be backfilled; without the exchange-confirmed
  exception the Instance would stay stale forever on such pairs.
- **Alternatives considered**: treating any hole as permanent staleness (blocks valid pairs);
  interpolating missing candles (fabricates data — never acceptable).

## M12. Indicator arithmetic and determinism

- **Decision**: All indicators in `market::indicators` as pure functions over
  `&[Candle]` → `IndicatorValue` (`Available(Decimal)` / `Unavailable`), using `rust_decimal`
  (96-bit mantissa, 28 significant digits) at full internal precision and rounding reported
  values with `round_dp_with_strategy(8, MidpointNearestEven)`. Square root for Bollinger bands:
  in-crate Newton iteration on `Decimal` from a fixed initial guess, stopping when two iterates
  are equal or after 100 iterations (deterministic). Indicators are recomputed from scratch over
  the last 1,000 closed candles on each close (≤ 1 ms for this set; no incremental state that
  could drift). Zero-volume / zero-range candles are valid; divisions are guarded (RSI rules in
  spec; Bollinger with zero deviation yields bands equal to middle).
- **Rationale**: FR-015, SC-003, Constitution IV (no `f64`). Recomputing from scratch removes
  incremental-update order dependence.
- **Alternatives considered**: `ta` / `yata` crates (use `f64`); `rust_decimal`'s `maths`
  feature `sqrt` (acceptable, but the spec fixes "deterministic Newton iteration" and an
  in-crate one is ~15 lines and fully under test).

## M13. Independent indicator reference fixtures

- **Decision**: An oracle in `crates/actrader/tests/support/oracle.rs` implements the same
  textbook definitions with exact rational arithmetic (`num-rational::BigRational`,
  `num-bigint`; dev-dependencies only), square root by rational Newton to 10⁻⁴⁰, then rounds
  half-to-even to 8 dp. An `#[ignore]` test (`mise run fixtures`) regenerates
  `tests/fixtures/indicators/<name>.expected.csv` from `<name>.candles.csv`; the default test
  compares the production `Decimal` implementation against the committed files exactly, and runs
  each computation 100 times (SC-003). Fixture histories: steady uptrend, choppy range, a
  zero-volume/flat stretch, and a 1d series with large prices.
- **Rationale**: "Independent high-precision computation, committed as test fixtures" (spec)
  without adding a Python toolchain to `mise.toml`. Exact rationals are a genuinely different
  arithmetic, so shared-bug risk is limited to the definitions themselves (which the spec fixes).
- **Alternatives considered**: Python `decimal` script (needs Python pinned in mise for one
  generator); hand-computed tables (error-prone for 200-period series).
- **Risk**: a value whose exact expansion lies within 10⁻²⁰ of a rounding midpoint could round
  differently in 28-digit `Decimal`. Mitigation: the oracle flags any value within 10⁻¹⁸ of a
  midpoint and the fixture generator rejects that history.

## M14. Warm-up

- **Decision**: Required series = Instance interval + `Interval::next_longer()` (5m→15m, 15m→30m,
  30m→1h, 1h→4h, 4h→1d, 1d→none). Warm-up requests the most recent 201 klines per series (one
  page; the newest may be open and is dropped), loads closed candles, and computes per-series
  `remaining = max(0, 200 − closed)`. Estimate = `max(remaining × interval)` across series.
  Start waits for this load under a 60-second overall timeout (including rate-limit pauses);
  timeout after the record exists → Failed with an actionable message (FR-014).
- **Rationale**: Spec Clarifications fix the counts and the example (40 × 1h / 10 × 4h → 160 / 190
  remaining, 760 h).
- **Alternatives considered**: background warm-up after Running (spec says start waits).

## M15. Freshness, staleness, and feed state

- **Decision**: Per data kind (`BidAsk`, `Candles`, `Volume`) store `last_received_wall` (UTC) and
  `last_received_mono`. Stale reasons (a set; each independently active):
  `BidAskOlderThan10s` (mono age > 10 s), `CandleMissed` (wall now > expected close + 10 s and the
  closed candle absent), `SeriesGap` (unfilled gap pending backfill), `PairNotTrading`.
  Feed state: `Live`, `ReconnectingPolling { attempt, next_retry_at }`, `PollingOnly` (adapter
  declares no real-time data). Quiet-market probe: on `Live`, no bid/ask for 5 s → one
  bid/ask request. Disconnected → poll bid/ask + latest kline + 24 h volume every 5 s;
  reconnect delays 1, 2, 4, 8, 16, 32, 60, 60 … s (no jitter — one client per Instance, and
  deterministic tests). On reconnect → backfill from last closed open time (paged, 1,000 per
  page) before clearing `SeriesGap`. Evaluation runs on every input and on a 250 ms tick, so
  staleness is flagged within 1 s of crossing a tolerance (SC-004).
- **Rationale**: FR-019–FR-023, spec Clarifications.
- **Alternatives considered**: exponential backoff with jitter (needs injected RNG for no benefit
  with one connection per process).

## M16. Clock-offset check and periodic tasks

- **Decision**: `offset_ms = exchange_time − (send_wall + (recv_wall − send_wall)/2)` using the
  injected clock; flagged when `|offset_ms| > 1000`; unreachable → `Unknown` (blocking). Runs at
  start and every 5 minutes; the same tick re-reads the pair's trading status. Rules refresh
  every 60 minutes (also re-reads status); failure keeps last good rules (warn log), age > 24 h →
  `rules_stale`. Any adapter error with reason `PairNotTrading` triggers an immediate status
  re-read.
- **Rationale**: FR-025, FR-006, RP-7.3, RP-7.8.
- **Alternatives considered**: NTP query (not the exchange's notion of time, which is what
  matters for candle boundaries and order timestamps).

## M17. Close-match ranking

- **Decision**: In `market::matching` (neutral; operates on canonical pairs): group 1 = tradable
  pairs sharing the base or the quote asset; group 2 = other tradable pairs whose canonical text
  is within Levenshtein distance 2 of the requested text. Sort within group by distance, then
  alphabetically; group 1 first; cap 5. Levenshtein implemented in-crate (~20 lines). Empty →
  "no close matches found".
- **Rationale**: Spec Clarifications. Too small to justify a crate (`strsim`).
- **Alternatives considered**: `strsim` crate — fine but unnecessary.

## M18. Automated exchange-neutrality check (SC-008)

- **Decision**: `crates/actrader/tests/neutrality.rs` walks `crates/actrader/src/**/*.rs`,
  excluding `src/exchange/binance/`, and fails on any of: exchange host names (`binance.com`,
  `binance.vision`), REST path prefixes (`/api/v3`), stream suffixes (`@kline`, `@bookTicker`,
  `@ticker`), rate-limit header names (`X-MBX`), concatenated symbol literals (regex
  `"[A-Z0-9]{2,}(USDT|USDC|BTC|ETH|BNB|FDUSD)"`), and numeric exchange error-code literals
  (regex `-(1|2)\d{3}\b` in string or integer literals). The exchange *name* (`Exchange::Binance`
  in `domain/mode.rs`, and the adapter selection in `exchange/mod.rs`) is allowed: it is the
  Operator-chosen identity, not exchange-specific data. Uses `std::fs` and a small hand-rolled
  matcher (no `regex` crate).
- **Rationale**: SC-008 requires an automated check; combined with Rust privacy (binance module
  is not `pub`), leakage through types is impossible and leakage through strings is caught.
- **Alternatives considered**: clippy `disallowed-names`/custom lint (cannot scope by module
  easily); `regex` dev-dependency (unnecessary for six patterns).

## M19. Cross-process status: the market snapshot file

- **Decision**: The running Instance writes `<state>/instances/<id>.market.json` (atomic write via
  the existing `paths` helper, mode 0600) on every state change, coalesced to at most 5 writes/s,
  and at least once per second (heartbeat). Content = the `market` object of the status contract
  plus `written_at`. `status` reads it; if the record is Running and the snapshot is older than
  5 s, or the owner is dead (001 crash detection), the market section is shown as
  "not current (last written …)". Snapshot carries `schema_version: 1`. The file is runtime state,
  not an audit record; it is deleted only with the Instance record (never by stop), so a stopped
  Instance still shows its last market state.
- **Rationale**: Spec clarify: separate foreground processes need a file-based view; Constitution
  VII permissions. Separate file avoids rewriting the lifecycle record ≥1/s and keeps 001's record
  schema unchanged (NFR-10.5).
- **Alternatives considered**: embedding market data in the Instance record (record rewrites
  every second, schema bump); a local query socket (new protocol for a read that a file solves).

## M20. CLI, status, and dashboard changes

- **Decision**: `start` validation order: arguments/config (001) → exchange reachable +
  capabilities → interval offered → pair listed/tradable (close matches) → bind port → create
  record (Starting) → warm-up (≤ 60 s) → Running → print summary (with canonical pair, exchange,
  rules, warm-up state). Exit codes reuse 001: invalid pair/interval → 2, exchange unreachable or
  warm-up timeout → 1. `status` human output gains a "Market" section; `--json` gains one
  additive `market` object (decimals as strings, times RFC 3339 UTC). Dashboard header shows last
  received time, fresh/stale + reasons, feed state, clock offset; page has
  `<meta http-equiv="refresh" content="5">`.
- **Rationale**: 001 FR-024 (no record on validation failure), FR-027/FR-028, additive JSON keeps
  001 consumers working.
- **Alternatives considered**: SSE/WebSocket push to the dashboard (real dashboard feature 007).

## M21. Operational logging

- **Decision**: `tracing` events: `info` on feed connect/disconnect/reconnect, backfill
  start/finish (count), warm-up completion; `warn` on rules-refresh failure, stale transitions,
  clock flag, rate-limit pause; `debug` per request. Log fields use canonical pairs only; the
  adapter logs exchange symbols at `trace` level inside its own module at most (excluded from
  the neutrality check by path, but still never at `info`+). No credential exists to leak.
- **Rationale**: Constitution VIII (structured, levelled, separate from audit).

## M22. New dependencies and supply-chain impact

- **Decision**: Runtime: `reqwest` (rustls/ring/webpki-roots, no defaults), `tokio-tungstenite`
  (rustls/webpki-roots), `futures-util` (stream/sink combinators for the socket, often already
  transitive), `rustls` only if explicit provider install is needed; `axum` gains feature `ws`
  only in dev (test stub) — if Cargo feature unification makes that awkward, the stub uses
  `tokio-tungstenite`'s server side instead. Dev: `num-bigint`, `num-rational`. All MIT/Apache-2.0
  /ISC (ring: ISC + OpenSSL-style licence text — `deny.toml` gets a crate-scoped exception for
  `ring` if `cargo deny` reports its licence expression, mirroring the existing `option-ext`
  exception). `webpki-roots` is CDLA-Permissive-2.0 in recent versions → crate-scoped exception.
- **Rationale**: Constitution Dependencies rule; keep the allow-list narrow via crate-scoped
  exceptions rather than widening it.
- **Alternatives considered**: none cheaper that meet rustls + async + WebSocket.
