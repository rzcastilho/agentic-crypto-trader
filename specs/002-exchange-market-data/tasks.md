---

description: "Task list for Exchange-Neutral Market Data from Binance (feature 002)"
---

# Tasks: Exchange-Neutral Market Data from Binance

**Input**: Design documents from `/specs/002-exchange-market-data/`

**Prerequisites**: plan.md, spec.md, research.md (M1–M22), data-model.md, contracts/ (exchange-adapter.md, conformance.md, cli.md, dashboard.md, market-status.schema.json), quickstart.md

**Tests**: INCLUDED. The spec and Constitution VI require a hermetic, test-first suite (FR-009, FR-030, SC-003, SC-008): fake exchange, pure state-machine unit tests with `ManualClock`, recorded-fixture conformance, indicator oracle fixtures, loopback-stub process tests. Within each story, write the test tasks first and confirm they fail before implementing.

**Organization**: Tasks are grouped by user story so each story can be implemented and tested independently (after Phase 2).

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US6 from spec.md (omitted in Setup, Foundational, Polish)
- All paths are relative to the repository root and spelled out in full in every task.
- Constrained fields are cited as `data-model.md` followed by the `Entity.field` names; the canonical rule lives there and is not restated.

## Path Conventions

Single Cargo package `crates/actrader/` (lib + one bin), per plan.md Structure Decision. New library modules: `crates/actrader/src/exchange/` and `crates/actrader/src/market/`. Integration tests and fixtures under `crates/actrader/tests/`.

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Dependencies, supply-chain policy, tooling tasks, empty module skeletons.

- [X] T001 Add workspace dependencies `reqwest` 0.12 (default-features off; rustls + `ring` provider + `webpki-roots`), `tokio-tungstenite` (rustls + `webpki-roots`), `futures-util`, and dev-only `num-bigint`, `num-rational` (plus `axum` `ws` feature for the test stub only if feature unification allows, else use tokio-tungstenite server side) in `Cargo.toml` and `crates/actrader/Cargo.toml`; refresh `Cargo.lock`; confirm `cargo tree -i openssl-sys` and `cargo tree -i aws-lc-sys` report no match (research M3, M22)
- [X] T002 [P] Update `deny.toml`: add bans for `aws-lc-sys` / `aws-lc-rs`, keep `openssl`/`openssl-sys`/`native-tls` banned, add crate-scoped licence exceptions for `ring` and `webpki-roots` only if `cargo deny` reports them (research M22)
- [X] T003 [P] Add mise tasks `test-live` (runs ignored `tests/live_binance.rs`) and `fixtures` (runs the ignored indicator-oracle generator) in `mise.toml`
- [X] T004 Create module skeletons: `pub mod exchange; pub mod market;` in `crates/actrader/src/lib.rs`; empty `crates/actrader/src/exchange/{mod,types,error,fake,conformance}.rs`, `crates/actrader/src/exchange/binance/{mod,rest,stream,symbols,budget,errors}.rs` (module `binance` private to `exchange`), `crates/actrader/src/market/{mod,series,indicators,state,health,warmup,matching,driver,snapshot}.rs`; keep `#![forbid(unsafe_code)]`; `cargo build --locked` passes

**Checkpoint**: Workspace builds with new deps and empty modules; `mise run deny` passes.

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Clock, neutral contract types, error model, trait, fake exchange, candle series, snapshot persistence. No user story can start before this completes.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete

### Tests for Foundational ⚠️ write first, confirm failing

- [X] T005 [P] Unit tests in `crates/actrader/src/clock.rs` for `Clock::monotonic` and `ManualClock`: independently settable wall and monotonic readings, a wall jump does not move monotonic, `FixedClock`/`SteppingClock` derive monotonic from wall readings (research M10, FR-026)
- [X] T006 [P] Table-driven unit test for `Interval::next_longer` (5m→15m→30m→1h→4h→1d→`None`) in `crates/actrader/src/domain/interval.rs` (data-model.md `WarmUp.required`)
- [X] T007 [P] Unit tests in `crates/actrader/src/exchange/types.rs` for `Candle::new` and `BookTop::new`: every violation of data-model.md (`Candle.open_time`, `Candle.close_time`, `Candle.open`, `Candle.high`, `Candle.low`, `Candle.close`, `Candle.volume`, `BookTop.bid`, `BookTop.ask`) returns category `TemporarilyUnavailable` reason `Malformed`; zero-volume candle accepted; crossed/zero book rejected; `BookTop.spread` at 8 dp half-even; `Candle.closed` set as given; `TradingRules` derived `age`/`stale` on `ManualClock` (data-model.md `TradingRules.fetched_at`): `age = now − fetched_at`, exactly 24 h old not stale, 24 h + 1 s stale (FR-006, FR-016, FR-021)
- [X] T008 [P] Unit tests in `crates/actrader/src/exchange/fake.rs` for each `FakeExchange` knob: tradable and listed-not-tradable pairs, rules, offered intervals, `realtime` flag, exchange-time offset read from an injected `ManualClock`, paged candle history (drops/forms last candle), live event injection, per-call injected errors for all six categories, request-budget simulation setting `AdapterHealth.rate_limited_until` from the injected clock (FR-030)
- [X] T009 [P] Unit test for the market snapshot path helper (`<state>/instances/<id>.market.json`, mode 0600, atomic replace) in `crates/actrader/src/paths.rs` (Constitution VII, research M19)
- [X] T010 [P] Unit tests in `crates/actrader/src/error.rs` asserting exact what/done/fix text (contracts/cli.md) and exit codes for exchange-start errors: unreachable (exit 1), interval not offered (exit 2), pair not listed / not tradable (exit 2), history timeout (exit 1), invalid endpoint override (exit 2) (FR-029, NFR-7.4)
- [X] T011 [P] Unit tests plus `proptest` ordering/dedup invariants in `crates/actrader/src/market/series.rs` for data-model.md (`CandleSeries.closed`, `CandleSeries.forming`, `CandleSeries.gaps`, `CandleSeries.exchange_gaps`): strictly increasing, no duplicates, cap 1,000, sorted insert, identical duplicate ignored, differing duplicate replaces and flags recompute, forming never enters closed, gap detection and `exchange_gap` recording (research M11, FR-016, US2-6)
- [X] T012 [P] Unit test in `crates/actrader/src/market/snapshot.rs`: `MarketView` round-trips through atomic write/read and every key required by contracts/market-status.schema.json is present (`schema_version: 1`, `written_at`, decimals as strings, RFC 3339 UTC) (FR-027)

### Implementation for Foundational

- [X] T013 [P] Extend `Clock` with `fn monotonic(&self) -> Duration` in `crates/actrader/src/clock.rs`: `SystemClock` returns `tokio::time::Instant` elapsed since a process-start origin (virtualised by `tokio::time::pause`), `FixedClock`/`SteppingClock` derive it from wall readings, add `ManualClock`; makes T005 pass (research M10, FR-026)
- [X] T014 [P] Add `Interval::next_longer(self) -> Option<Interval>` in `crates/actrader/src/domain/interval.rs`; makes T006 pass (data-model.md `WarmUp.required`)
- [X] T015 [P] Implement the neutral error model in `crates/actrader/src/exchange/error.rs`: `ErrorCategory` (exactly the six variants) and `ErrorReason` per data-model.md (`ExchangeError.category`, `ExchangeError.reason`, `ExchangeError.message`), `AdapterHealth` per data-model.md (`AdapterHealth.rate_limited_until`), `thiserror`-based `Display`; messages never carry exchange symbols/URLs/codes
- [X] T016 Implement contract types in `crates/actrader/src/exchange/types.rs`: `Capabilities` (data-model.md `Capabilities.intervals`, `Capabilities.realtime`, `Capabilities.test_environment`, `Capabilities.order_types`, `Capabilities.stop_semantics`), `PairListing` (data-model.md `PairListing.pair`, `PairListing.tradable_spot`), `TradingRules` with derived `age`/`stale` (data-model.md `TradingRules.price_increment`, `TradingRules.quantity_increment`, `TradingRules.min_order_size`, `TradingRules.max_order_size`, `TradingRules.min_order_value`, `TradingRules.fetched_at`), `FeeSchedule` (data-model.md `FeeSchedule.maker`, `FeeSchedule.taker`, `FeeSchedule.source`), `ExchangeTime`, `RecentVolume`, `CandleRange`, `CandlePage`, `MarketEvent`, `LiveFeed` (mpsc receiver + `close()`); all money values `rust_decimal::Decimal`, times UTC `OffsetDateTime`; makes T007's `TradingRules` age/stale cases pass (FR-006)
- [X] T017 Add validated constructors to `crates/actrader/src/exchange/types.rs`: `Candle::new` enforcing data-model.md (`Candle.open_time`, `Candle.close_time`, `Candle.open`, `Candle.high`, `Candle.low`, `Candle.close`, `Candle.volume`, `Candle.closed`) and `BookTop::new` enforcing data-model.md (`BookTop.bid`, `BookTop.ask`) and computing `BookTop.spread` (8 dp half-even); violations return `ExchangeError` category `TemporarilyUnavailable` reason `Malformed`; makes T007 pass (FR-016, FR-021)
- [X] T018 Define `pub trait ExchangeAdapter` (native async fn in trait, `-> impl Future + Send`) exactly per contracts/exchange-adapter.md in `crates/actrader/src/exchange/mod.rs`, plus `exchange::connect()` stub selecting the adapter from `Exchange` and taking an injected `Arc<dyn Clock>`; no account/order/credential method (FR-001, FR-031)
- [X] T019 Implement `FakeExchange` in `crates/actrader/src/exchange/fake.rs`: in-process, always compiled, constructed with an injected `Arc<dyn Clock>` (no direct wall-clock or `Instant::now` read) used for exchange time, `ExchangeTime.sent_at`/`ExchangeTime.received_at`, `BookTop.received_at` and `AdapterHealth.rate_limited_until`; scriptable pairs (tradable and listed-not-tradable), rules, offered intervals, `realtime` flag, exchange-time offset, candle history (paged, drops/forms last candle), live event injection, per-call injected errors for all six categories, request-budget simulation with `AdapterHealth`; makes T008 pass (FR-026, FR-030)
- [X] T020 [P] Add market snapshot path helper in `crates/actrader/src/paths.rs`; makes T009 pass (Constitution VII, research M19)
- [X] T021 [P] Add exchange-start error constructors in `crates/actrader/src/error.rs` in the what/done/fix shape of contracts/cli.md; makes T010 pass (FR-029, NFR-7.4)
- [X] T022 [P] Implement `CandleSeries` in `crates/actrader/src/market/series.rs` per data-model.md (`CandleSeries.closed`, `CandleSeries.forming`, `CandleSeries.gaps`, `CandleSeries.exchange_gaps`); makes T011 pass (research M11, FR-016)
- [X] T023 Implement `MarketView` serialisable projection and atomic write/read in `crates/actrader/src/market/snapshot.rs` following contracts/market-status.schema.json; makes T012 pass (FR-027)

**Checkpoint**: Foundation ready — contract, fake, series, snapshot, clock exist; user stories can begin.

---

## Phase 3: User Story 1 - Start only on a real, tradable pair and a supported interval (Priority: P1) 🎯 MVP

**Goal**: `actrader start` validates exchange reachability, interval, and pair (with ranked close matches) before any record exists, then shows canonical pair, rules, fees; no credential needed.

**Independent Test**: Against the loopback stub: `BTC/USDX` → exit 2 with `BTC/USDT` suggested and empty `list`; listed-not-tradable → exit 2; non-offered interval → exit 2 listing offered; stub down → exit 1; valid start → Running with `Market:`, `Rules:`, `Fees:` lines.

### Tests for User Story 1 ⚠️ write first, confirm failing

- [X] T024 [P] [US1] Record public-endpoint fixtures (exchange info incl. a listed-not-tradable pair, `BTC/USDT`, `BTC/USDC`, `ETH/USDT`, `WBTC/BTC`; server time; error bodies) in `crates/actrader/tests/fixtures/binance/*.json`
- [X] T025 [P] [US1] Loopback REST stub serving those fixtures (with request counters and scriptable failures/delays) in `crates/actrader/tests/common/fake_binance.rs`; helpers in `crates/actrader/tests/common/mod.rs` to spawn `actrader start` with `ACTRADER_BINANCE_REST_URL` / `ACTRADER_BINANCE_STREAM_URL`
- [X] T026 [P] [US1] Unit tests for close-match ranking (group 1 shared base/quote before group 2 edit-distance ≤ 2, ties alphabetical, cap 5, none → "no close matches found") in `crates/actrader/src/market/matching.rs` (research M17)
- [X] T027 [P] [US1] Unit tests in `crates/actrader/src/exchange/binance/symbols.rs`: exchange symbol ↔ canonical uppercase `BASE/QUOTE` round-trip for data-model.md `PairListing.pair` (incl. `WBTC/BTC`, lowercase input normalised), unknown symbol/pair → `None` (FR-005)
- [X] T028 [P] [US1] Unit tests in `crates/actrader/src/exchange/binance/errors.rs` for each of the six categories, `PairNotTrading`/`InvalidInterval` reasons, and unrecognised → `TemporarilyUnavailable` (US6-4, FR-008)
- [X] T029 [P] [US1] Rate-limit unit tests in `crates/actrader/src/exchange/binance/budget.rs` using tokio paused time and `ManualClock`: pause at ≥ 80 %, resume next window, retry-after obeyed, `rate_limited_until` set from the injected clock, `RateLimited` only if the deadline expires (US6-3, RATE-1, RATE-2)
- [X] T030 [US1] Process tests in `crates/actrader/tests/market_start.rs` covering the quickstart §5 table rows: unlisted pair, listed-not-tradable, interval not offered, exchange unreachable, valid start prints Rules/Fees, no credential configured still succeeds, non-loopback cleartext override → exit 2; every rejection leaves `list` empty (US1-1…6, SC-001)
- [X] T031 [US1] Extend `crates/actrader/tests/market_start.rs` with a `status` assertion: after a valid start, human output has the `Market` section (Pair, Rules, Fees, fetched age) and `--json` has the additive top-level `market` key (`null` when no snapshot); plus `MarketDriver` unit tests in `crates/actrader/src/market/driver.rs` using `FakeExchange`, `ManualClock` and tokio paused time: rules fetched once at start and re-fetched every 60 minutes, a failed refresh keeps the last good rules and logs a warning, and rules not refreshed for more than 24 h are reported stale in the snapshot (FR-027, FR-006)

### Implementation for User Story 1

- [X] T032 [P] [US1] Implement close-match ranking + in-crate Levenshtein in `crates/actrader/src/market/matching.rs`; makes T026 pass (FR-010)
- [X] T033 [P] [US1] Implement private symbol↔canonical map in `crates/actrader/src/exchange/binance/symbols.rs` for data-model.md `PairListing.pair`; makes T027 pass (FR-005; symbols never leave the module)
- [X] T034 [P] [US1] Implement error mapping (HTTP status / exchange codes → six `ErrorCategory`, `PairNotTrading`/`InvalidInterval` reasons, unknown → `TemporarilyUnavailable`) in `crates/actrader/src/exchange/binance/errors.rs`; makes T028 pass (FR-008, research M7)
- [X] T035 [P] [US1] Implement `RequestBudget` (80 % pause on used-weight header, retry-after "not before", `rate_limited_until` computed from the injected `Clock`, tokio-time waits, fallback limit 6000) in `crates/actrader/src/exchange/binance/budget.rs`; makes T029 pass (FR-007, research M6)
- [X] T036 [US1] Implement REST DTOs and mapping for exchange info, server time in `crates/actrader/src/exchange/binance/rest.rs`: pair listing for data-model.md (`PairListing.pair`, `PairListing.tradable_spot`: tradable ⇔ trading status + spot allowed), rules parsed from strings into `Decimal` for data-model.md (`TradingRules.price_increment`, `TradingRules.quantity_increment`, `TradingRules.min_order_size`, `TradingRules.max_order_size`, `TradingRules.min_order_value`), constant standard-tier fees for data-model.md (`FeeSchedule.maker`, `FeeSchedule.taker`, `FeeSchedule.source`), offered intervals ∩ product set for data-model.md `Capabilities.intervals`, plus data-model.md (`Capabilities.test_environment`, `Capabilities.order_types`, `Capabilities.stop_semantics`); DTOs declare only fields read (no `deny_unknown_fields`) (research M5)
- [X] T037 [US1] Implement `BinanceAdapter` in `crates/actrader/src/exchange/binance/mod.rs`, constructed with the injected `Arc<dyn Clock>` passed by `exchange::connect()` and shared with `RequestBudget` and the stream (no direct wall-clock or `Instant::now` read; all `ExchangeTime.sent_at`/`ExchangeTime.received_at`, `BookTop.received_at`, `AdapterHealth.rate_limited_until`, no-frame timeout and reconnect delays derive from it or tokio time): endpoint config with env overrides where `http://`/`ws://` is accepted only for loopback hosts, `capabilities`, `list_pairs`, `trading_rules`, `pair_trading`, `exchange_time`, `health`; wire into `exchange::connect()` in `crates/actrader/src/exchange/mod.rs` (FR-004, FR-013, FR-026; candles/book/volume/subscribe added in later stories)
- [X] T038 [US1] Implement start-time validation order in `crates/actrader/src/instance.rs` per contracts/cli.md steps 1–5 (connect → interval → pair/close matches → bind port → create record); all rejections happen before any record is written (FR-010, FR-011, FR-012, 001 FR-024)
- [X] T039 [US1] Load trading rules after the record exists and write the first market snapshot via a minimal `MarketDriver` in `crates/actrader/src/market/driver.rs`; refresh rules every 60 minutes keeping last good rules on failure and logging a warning; makes T031's driver cases pass (FR-006, research M16, M21)
- [X] T040 [US1] Print the startup summary lines `Market:`, `Rules:`, `Fees:` in `crates/actrader/src/output.rs` and wire `BinanceAdapter` into `start` in `crates/actrader/src/main.rs` (contracts/cli.md step 7)
- [X] T041 [US1] Read the snapshot in `status`: `crates/actrader/src/store.rs` loads `<id>.market.json` alongside the record; `crates/actrader/src/output.rs` adds the human `Market` section (Pair, Rules, Fees, fetched age, "not current" rule) and the additive top-level `market` key in `--json` (`null` when no snapshot); makes T031 pass (FR-027, FR-006)

**Checkpoint**: US1 independently functional — MVP slice: validated start with rules shown.

---

## Phase 4: User Story 2 - Warm up on history and compute indicators deterministically (Priority: P1)

**Goal**: Load 200 closed candles at the Instance interval and the next longer one, compute the fixed indicator set exactly, and show warm-up complete or a per-series countdown.

**Independent Test**: Fixed fixture histories match oracle reference values exactly (100 identical runs); 40×1h / 10×4h history → run with `1h: 160 remaining, 4h: 190 remaining`, ~760h; `1d` requires only its own series.

### Tests for User Story 2 ⚠️ write first

- [X] T042 [P] [US2] Candle histories for fixtures (steady uptrend, choppy range, zero-volume/flat stretch, large-price 1d) as `crates/actrader/tests/fixtures/indicators/<name>.candles.csv`
- [X] T043 [P] [US2] Exact-rational indicator oracle (`num-rational` BigRational, rational Newton sqrt to 1e-40, half-even 8 dp, flags values within 1e-18 of a rounding midpoint) in `crates/actrader/tests/support/oracle.rs`, plus an `#[ignore]` generator writing `<name>.expected.csv` (run by `mise run fixtures`) (research M13)
- [X] T044 [US2] Indicator tests in `crates/actrader/tests/indicators.rs`: every fixture matches its committed `.expected.csv` exactly at 8 dp; each computation repeated 100 times identical; unavailable (never 0) below minimum candles for each indicator in data-model.md `IndicatorSet`; only `Candle.closed` candles enter indicators (data-model.md `Candle.closed`) (SC-003, FR-015)
- [X] T045 [P] [US2] Property tests for decimal rounding invariants (half-even 8 dp, idempotent rounding) in `crates/actrader/src/market/indicators.rs` (data-model.md `IndicatorValue`)
- [X] T046 [P] [US2] Unit tests in `crates/actrader/src/market/warmup.rs` for data-model.md (`WarmUp.required`, `WarmUp.remaining`, `WarmUp.estimate`, `WarmUp.complete`): 40×1h/10×4h → 160/190/760 h; countdown drops by one per close; completes at zero and never reverts; `1d` single series (US2-3…5)
- [X] T047 [US2] Extend `crates/actrader/tests/market_start.rs` with process tests: full history → summary `Warm-up: complete (1h: 200, 4h: 200 closed candles)` within 15 s; 40-candle history → runs with countdown line; stub rate-limiting >60 s → exit 1, record Failed (quickstart §5, SC-002, FR-014)
- [X] T048 [P] [US2] Unit tests in `crates/actrader/src/exchange/binance/rest.rs` for kline mapping: duplicated, out-of-order, and still-open candle in a response yields only closed, ordered, unique candles; open-vs-closed decided with exchange time (US2-6, research M11)

### Implementation for User Story 2

- [X] T049 [US2] Implement SMA/EMA/RSI(Wilder)/ATR(Wilder)/average volume in `crates/actrader/src/market/indicators.rs` over `Decimal` for data-model.md (`IndicatorSet.sma20`, `IndicatorSet.sma50`, `IndicatorSet.sma200`, `IndicatorSet.ema12`, `IndicatorSet.ema26`, `IndicatorSet.rsi14`, `IndicatorSet.atr14`, `IndicatorSet.avg_volume20`) with `IndicatorValue` (data-model.md `IndicatorValue`: 8 dp half-even, `Unavailable` below minimum candles, RSI edge cases per spec Clarifications)
- [X] T050 [US2] Implement MACD 12/26/9 and Bollinger 20/2 plus deterministic Newton decimal square root (≤100 iterations, fixed start) in `crates/actrader/src/market/indicators.rs` for data-model.md (`IndicatorSet.macd`, `IndicatorSet.bollinger`); recompute-from-scratch entry point `IndicatorSet::compute(&[Candle])` over the last 1,000 closed candles; zero-deviation bands equal middle (research M12)
- [X] T051 [P] [US2] Implement warm-up tracking in `crates/actrader/src/market/warmup.rs` per data-model.md (`WarmUp.required`, `WarmUp.remaining`, `WarmUp.estimate`, `WarmUp.complete`) using `Interval::next_longer()`
- [X] T052 [US2] Implement kline REST fetch and mapping (`Latest{count}`/`From{start,count}`, string→`Decimal`, data-model.md `Candle.closed` decided by exchange time) and `BinanceAdapter::candles` in `crates/actrader/src/exchange/binance/rest.rs` and `crates/actrader/src/exchange/binance/mod.rs`; invalid candles dropped as `Malformed` (contracts/exchange-adapter.md rules 3, 6)
- [X] T053 [US2] Create `MarketState` skeleton in `crates/actrader/src/market/state.rs` (`apply(input, now) -> Vec<Action>`, `view(now) -> MarketView`) handling `MarketInput::History`/`Rules`: loads series, drops open candle, recomputes indicators, updates warm-up, emits `Persist`; unit tests with `ManualClock` (research M9)
- [X] T054 [US2] Extend `crates/actrader/src/market/driver.rs` to run warm-up (201 klines per required series, rate-limit pauses included) under a 60 s overall bound and feed `MarketState`; extend `crates/actrader/src/instance.rs` so `start` reaches Running only after warm-up completes or is found insufficient, and ends the record Failed with the contracts/cli.md step 6 message on timeout (FR-014)
- [X] T055 [US2] Surface warm-up and indicators: `Warm-up:` summary line (complete / `insufficient history — … entries possible in about 760h`) in `crates/actrader/src/output.rs`; `Warm-up` row in the `status` Market section and `warm_up` / `indicators` in `MarketView` in `crates/actrader/src/market/snapshot.rs` (FR-017, FR-027)

**Checkpoint**: US1 + US2 work independently; indicators proven against oracle.

---

## Phase 5: User Story 3 - Keep live candles, bid/ask, and volume current (Priority: P1)

**Goal**: From the live feed (polling where no real-time capability), keep forming/closed candles, bid/ask, spread, and volume current; record last-received time per kind; show in `status` and dashboard header.

**Independent Test**: Scripted feed ticks and a candle close → status shows latest bid/ask, spread, volume, appended candle, recomputed indicators, last-data time equal to last tick (within 1 s); dashboard header shows last-received and fresh/stale.

### Tests for User Story 3 ⚠️ write first

- [X] T056 [P] [US3] Extend the loopback stub in `crates/actrader/tests/common/fake_binance.rs` with the combined-stream WebSocket (scriptable kline/book/ticker frames, forced disconnect, open-connection counter) and REST `bookTicker` / `24hr` / paged klines; add recorded frames under `crates/actrader/tests/fixtures/binance/`
- [X] T057 [P] [US3] `MarketState` unit tests in `crates/actrader/src/market/state.rs`: book event updates bid/ask/spread and `Freshness.last_received_*`; closed candle appended exactly once and indicators recomputed; forming candle never alters indicators; volume updates current-candle and 24 h; invalid book (zero, bid ≥ ask) rejected and does not refresh freshness; quiet-market probe requests bid/ask after 5 s without an update (US3-1…3, FR-018, FR-019, FR-021)
- [X] T058 [US3] Process tests in `crates/actrader/tests/market_live.rs`: scripted ticks appear in `status --json` `market` within 1 s and validate against contracts/market-status.schema.json required keys; dashboard header `data-field` values (`pair`, `last-received`, `data-state`, `feed`, `warm-up`) per contracts/dashboard.md and no exchange symbol/URL in page; `realtime=false` adapter polls from start (US3-4, US3-5, SC-007)

### Implementation for User Story 3

- [X] T059 [US3] Implement `BinanceAdapter::book_top` and `volume_24h` (REST bookTicker / 24hr, base volume) in `crates/actrader/src/exchange/binance/rest.rs` and `crates/actrader/src/exchange/binance/mod.rs`, validated via `BookTop::new` for data-model.md (`BookTop.bid`, `BookTop.ask`, `BookTop.spread`)
- [X] T060 [US3] Implement the combined stream (kline at both intervals, bookTicker, 24 h ticker), frame→`MarketEvent` mapping, 30 s no-frame = dropped, and `subscribe()` returning `LiveFeed` whose `close()`/drop ends the socket in `crates/actrader/src/exchange/binance/stream.rs` and `crates/actrader/src/exchange/binance/mod.rs` (research M4; reconnect loop is US4)
- [X] T061 [US3] Implement freshness tracking in `crates/actrader/src/market/health.rs` per data-model.md (`Freshness.last_received_wall`, `Freshness.last_received_mono`) for `BidAsk`/`Candles`/`Volume`, age on monotonic clock, wall time for display (FR-019)
- [X] T062 [US3] Extend `crates/actrader/src/market/state.rs` to apply `Event(Candle|Book|Volume24h)`, `PollBook`, `PollCandles`, `PollVolume`: closed-candle append + indicator recompute, forming replace, book/volume update, 5 s quiet-market probe action `RequestBook` (FR-018, FR-019)
- [X] T063 [US3] Extend `crates/actrader/src/market/driver.rs`: subscribe when `capabilities().realtime`, otherwise `StartPolling` from the start; execute `RequestBook`; persist snapshot on change coalesced to ≤ 5/s and at least once per second (heartbeat) via `crates/actrader/src/market/snapshot.rs` (FR-027, research M19)
- [X] T064 [US3] Add bid/ask, spread, volume, feed, last-data per kind, and `Data:` rows to the `status` Market section and `market` JSON in `crates/actrader/src/output.rs` and `crates/actrader/src/market/snapshot.rs` (FR-027)
- [X] T065 [US3] Add the `<header class="market">` with `data-field` elements, `<meta http-equiv="refresh" content="5">`, and `stale`/`fresh` class rendered from the in-process market view in `crates/actrader/src/dashboard.rs` (FR-028, contracts/dashboard.md)

**Checkpoint**: US1–US3 work; live data visible in status and dashboard.

---

## Phase 6: User Story 4 - Survive a dropped connection, flag staleness, backfill on recovery (Priority: P2)

**Goal**: Reconnect with capped backoff, poll meanwhile, flag stale with reasons, backfill gaps on recovery, clear stale only when fresh and gapless; stop releases everything.

**Independent Test**: Cut the feed for 3 candle intervals: reconnecting/polling → stale after 10 s without bid/ask → backfill → fresh and gapless; failed backfill stays stale; `stop` leaves zero open stream connections.

### Tests for User Story 4 ⚠️ write first

- [X] T066 [P] [US4] `MarketState` unit tests (`ManualClock`) in `crates/actrader/src/market/health.rs`/`state.rs` for data-model.md (`Staleness.reasons`, `FeedState`): bid/ask > 10 s stale within 1 s of crossing; polling every 5 s keeps fresh; candle missed at expected close + 10 s; reconnect delays 1,2,4…60 s; reconnect emits paged `Backfill`; stale clears only when fresh and gapless; failed backfill stays stale and retries with backoff; exchange-confirmed hole recorded as `exchange_gaps` and not stale; wall-clock jump does not change freshness; `PairNotTrading` error triggers `RecheckPairStatus` and stale reason (US4-1…6, SC-004, SC-005)
- [X] T067 [US4] Process tests in `crates/actrader/tests/market_live.rs`: forced stream disconnect → status `Feed: reconnecting …, polling` and `STALE — bid/ask older than 10 seconds` while last-data time stays unchanged; recovery backfills gapless series; `stop` closes the stream (stub reports zero open connections) and frees the dashboard port (`market_live::stop_releases_feed`, US4-7)

### Implementation for User Story 4

- [X] T068 [US4] Implement staleness evaluation in `crates/actrader/src/market/health.rs` per data-model.md (`Staleness.reasons`, `Staleness.stale`): `BidAskOlderThan10s`, `CandleMissed`, `SeriesGap`, `PairNotTrading`, `NoDataYet`, each set/cleared independently on every evaluation; plus `FeedState` transitions per data-model.md `FeedState` (FR-020, FR-022)
- [X] T069 [US4] Implement reconnect loop in `crates/actrader/src/exchange/binance/stream.rs` (emits `Disconnected`/`Connected`, delays `min(2^(n-1), 60)` s without jitter, retries end when the feed is closed) and 24 h forced-disconnect handling; the adapter never backfills (contracts/exchange-adapter.md; research M15)
- [X] T070 [US4] Extend `crates/actrader/src/market/state.rs` for `Event(Disconnected|Connected)`, `Backfill{interval,range,result}`, `Tick`: `StartPolling`/`StopPolling`, `ScheduleReconnect`, paged `Backfill` actions from the last closed open time, gap bookkeeping, `exchange_gaps` rule (research M11), `RecheckPairStatus` on `PairNotTrading` (FR-022, FR-023)
- [X] T071 [US4] Extend `crates/actrader/src/market/driver.rs`: 250 ms evaluation tick, 5 s polling of bid/ask + latest kline + 24 h volume while disconnected, backfill execution with retry backoff, cancellation of feed/timers/retries on stop (FR-022, FR-023)
- [X] T072 [US4] On `stop`, close the live feed and release connections and timers before the Stopped transition in `crates/actrader/src/instance.rs` (US4-7)
- [X] T073 [US4] Render stale reasons, reconnect attempt/next-try, and `Entries: will be blocked — …` (data-model.md `BlockingConditions.entries_blocked`) in the `status` Market section / JSON in `crates/actrader/src/output.rs` and `crates/actrader/src/market/snapshot.rs`, and the stale/disconnected indicator in `crates/actrader/src/dashboard.rs` (FR-024, FR-028)

**Checkpoint**: US1–US4 work; resilient to drops.

---

## Phase 7: User Story 5 - Detect machine clock drift against exchange time (Priority: P2)

**Goal**: Measure offset at start and every 5 minutes, flag |offset| > 1000 ms (unknown = blocking), always report it.

**Independent Test**: Fake exchange time +1.5 s → flagged and entries-blocked; +0.9 s and exactly 1.0 s → OK; later 0.4 s clears; fetch failure → "unknown", blocking, retried next period.

### Tests for User Story 5 ⚠️ write first

- [X] T074 [P] [US5] Unit tests in `crates/actrader/src/market/health.rs` for data-model.md (`ClockCheck.offset_ms`, `ClockCheck.blocking`): 1500 ms flagged, 1000 ms not, 900 ms ok, flag clears at 400 ms, fetch failure → `None` and blocking, offset = exchange time − midpoint of send/receive on `ManualClock`, retried at next 5-minute period; plus `MarketDriver` unit tests in `crates/actrader/src/market/driver.rs` (`FakeExchange`, `ManualClock`, tokio paused time): pair trading status re-read via `pair_trading` on every 5-minute tick and on every rules refresh, a not-trading answer sets the `PairNotTrading` stale reason and a later trading answer clears it; no real time source or network used (US5-1…5, SC-006, FR-020)
- [X] T075 [P] [US5] Process test in `crates/actrader/tests/market_live.rs`: stub time skewed +1.5 s → `status` shows `Clock offset: +1500 ms (BEYOND 1 s TOLERANCE)` and `Entries: will be blocked`; dashboard `data-field="clock"` text matches contracts/dashboard.md

### Implementation for User Story 5

- [X] T076 [US5] Implement clock-offset computation and `ClockCheck` (data-model.md `ClockCheck.offset_ms`, `ClockCheck.checked_at`, `ClockCheck.blocking`) and `BlockingConditions` (data-model.md `BlockingConditions.entries_blocked`: stale ∨ clock blocking ∨ warm-up incomplete) in `crates/actrader/src/market/health.rs`; handle `ClockChecked` in `crates/actrader/src/market/state.rs` (FR-024, FR-025)
- [X] T077 [US5] Run the clock check at start and every 5 minutes in `crates/actrader/src/market/driver.rs` (same tick re-reads pair trading status via `pair_trading`; any rules refresh does too); failures leave offset unknown; makes T074's driver cases pass (FR-020, FR-025, research M16)
- [X] T078 [US5] Show clock offset with its flag in `status` human/JSON (`crates/actrader/src/output.rs`, `crates/actrader/src/market/snapshot.rs`) and the `data-field="clock"` text in `crates/actrader/src/dashboard.rs`

**Checkpoint**: US1–US5 work; clock condition exposed.

---

## Phase 8: User Story 6 - Exchange neutrality and normalized errors (Priority: P2)

**Goal**: Prove the adapter contract: conformance suite passes for fake and recorded Binance, six error categories surfaced exactly, rate-limit behaviour, and no exchange-specific text outside the adapter.

**Independent Test**: `fake_conforms` and `binance_recorded_conforms` pass every check id in contracts/conformance.md; `neutrality` test finds no leakage.

### Tests for User Story 6 ⚠️ write first

- [X] T079 [P] [US6] Neutrality source scan in `crates/actrader/tests/neutrality.rs` per research M18 (hosts, `/api/v3`, stream suffixes, `X-MBX`, concatenated symbol literals, numeric error codes; excludes `src/exchange/binance/`; allows `Exchange::Binance` identity) with a self-test that a seeded violation is caught (SC-008)

### Implementation for User Story 6

- [X] T080 [US6] Implement `exchange::conformance::run<A: ExchangeAdapter>(&A, &ConformanceFixture) -> ConformanceReport` with checks `CAP-1 PAIR-1 PAIR-2 RULE-1 RULE-2 TIME-1 HIST-1 HIST-2 HIST-3 BOOK-1 VOL-1 LIVE-1 LIVE-2 ERR-1 ERR-2 RATE-1 RATE-2 NEUT-1` exactly as in contracts/conformance.md in `crates/actrader/src/exchange/conformance.rs`; rule checks cite data-model.md (`TradingRules.min_order_size`, `TradingRules.max_order_size`, `TradingRules.min_order_value`, `FeeSchedule.source`) and candle checks cite data-model.md (`Candle.open_time`, `Candle.close_time`)
- [X] T081 [US6] Conformance tests in `crates/actrader/tests/conformance.rs`: `fake_conforms` (FakeExchange) and `binance_recorded_conforms` (real `BinanceAdapter` against the loopback stub with recorded responses incl. scripted six-category failures and 80 % budget); fix any adapter divergence found (FR-009, SC-008)
- [X] T082 [P] [US6] Opt-in real-endpoint conformance in `crates/actrader/tests/live_binance.rs` marked `#[ignore]` (skips `ERR-1`/`RATE-1` live; "present and positive" rule values), run by `mise run test-live` (FR-030, quickstart §8)

**Checkpoint**: All six stories independently functional; adapter contract proven.

---

## Phase 9: Polish & Cross-Cutting Concerns

- [X] T083 [P] Add `tracing` events per research M21 (info: connect/disconnect/reconnect, backfill, warm-up; warn: rules refresh failure, stale transition, clock flag, rate-limit pause) across `crates/actrader/src/market/driver.rs` and `crates/actrader/src/exchange/binance/`; canonical pairs only, symbols at `trace` inside the adapter
- [X] T084 [P] Verify the 001 suites (`crates/actrader/tests/lifecycle.rs`, `crates/actrader/tests/start.rs`, `crates/actrader/tests/validation.rs`, `crates/actrader/tests/packaging.rs`) still pass and that 001 `status --json` fields are unchanged (additive `market` only); fix regressions in `crates/actrader/src/output.rs` / `crates/actrader/tests/common/mod.rs`
- [X] T085 Run quickstart.md §1–§7 end to end via mise (`mise run check`, `mise run deny`, `binary(conformance)`, `binary(indicators)`, `binary(market_start)`, `binary(market_live)`, neutrality); confirm the default suite passes with no network (SC-009) and record any deviation in `specs/002-exchange-market-data/quickstart.md`
- [X] T086 [P] Update user-facing docs for the new `Market` status section, env overrides, and `mise run test-live` / `mise run fixtures` in `README.md` (or the existing docs location)

---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (Phase 1)**: no dependencies.
- **Foundational (Phase 2)**: needs Phase 1; blocks all stories.
- **US1 (Phase 3)**: needs Phase 2. MVP.
- **US2 (Phase 4)**: needs Phase 2; integrates with US1's start flow (T038/T039/T040) so schedule after US1.
- **US3 (Phase 5)**: needs US2 (`MarketState`, driver, indicators).
- **US4 (Phase 6)**: needs US3 (feed, freshness, driver).
- **US5 (Phase 7)**: needs US2 (`MarketState`) and the driver; independent of US3/US4 logic except shared files (`health.rs`, `state.rs`, `driver.rs`), so serialise edits after US4 or merge carefully.
- **US6 (Phase 8)**: conformance against the fake needs only Phase 2 + T018/T019; the recorded-Binance run needs US1–US3 adapter methods (T037, T052, T059, T060). The adapter error-mapping and request-budget tests (T028, T029) live in US1, ahead of their implementations (T034, T035).
- **Polish (Phase 9)**: after the stories in scope.

### Within Each Story

Tests first (must fail) → types/pure logic → adapter → state machine → driver → CLI/dashboard output. Tasks touching the same file (`state.rs`, `driver.rs`, `health.rs`, `output.rs`, `dashboard.rs`, `market_live.rs`, `market_start.rs`) are not marked [P] and run in listed order.

### Parallel Opportunities

- Phase 1: T002 ∥ T003.
- Phase 2 tests: T005 ∥ T006 ∥ T007 ∥ T008 ∥ T009 ∥ T010 ∥ T011 ∥ T012 (all written and seen failing first).
- Phase 2 implementation: T013 ∥ T014 ∥ T015 ∥ T020 ∥ T021 ∥ T022 (then T016→T017→T018→T019; T023 after T016/T022).
- US1: T024 ∥ T025 ∥ T026 ∥ T027 ∥ T028 ∥ T029; then T032 ∥ T033 ∥ T034 ∥ T035.
- US2: T042 ∥ T043 ∥ T045 ∥ T046 ∥ T048; T051 parallel with T049/T050.
- US3: T056 ∥ T057.
- US6: T079 ∥ T082 (US6 tests can be written any time after Phase 2).
- Polish: T083 ∥ T084 ∥ T086.

### Parallel Example: User Story 1

```text
Task: "Record public-endpoint fixtures in crates/actrader/tests/fixtures/binance/*.json"      (T024)
Task: "Loopback REST stub in crates/actrader/tests/common/fake_binance.rs"                    (T025)
Task: "Close-match ranking unit tests in crates/actrader/src/market/matching.rs"             (T026)
Task: "symbols.rs / errors.rs / budget.rs unit tests"                                      (T027, T028, T029)
# then
Task: "symbols.rs" (T033) ∥ "errors.rs" (T034) ∥ "budget.rs" (T035) ∥ "matching.rs" (T032)
```

---

## Implementation Strategy

### MVP First (User Story 1 only)

1. Phase 1 → Phase 2 → Phase 3 (US1).
2. **Stop and validate**: quickstart §5 rows for rejection cases and valid start; `mise run check`.
3. Demo: an Operator can no longer start on a mistyped/delisted pair and sees the pair's trading rules.

### Incremental Delivery

1. Setup + Foundational → contract, fake, series, snapshot ready.
2. US1 (validated start) → US2 (history + indicators, start waits for warm-up) → US3 (live data) — the three P1 stories form the first usable "sees its market" release.
3. US4 (resilience) → US5 (clock) → US6 (conformance/neutrality gate) as P2 increments; US6 conformance for the fake can start earlier and gate the Binance adapter as it grows.
4. Polish: logging, 001 regression, docs, full quickstart.

### Notes

- Scope guard (FR-031): no account, balance, order, withdrawal, or credential code anywhere; the neutrality and conformance tests are the enforcement.
- All market values are `rust_decimal::Decimal`; no `f32`/`f64` for market data. All time through the injected `Clock`.
- Commit after each task or logical group; stop at any checkpoint to validate a story independently.
