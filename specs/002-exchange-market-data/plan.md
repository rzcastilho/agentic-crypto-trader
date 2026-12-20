# Implementation Plan: Exchange-Neutral Market Data from Binance

**Branch**: `feature/002-exchange-market-data` | **Date**: 2026-12-20 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/002-exchange-market-data/spec.md`

## Summary

A running Instance must see its market through an exchange-neutral adapter contract. On
`actrader start` the program reads the exchange's capabilities and pair list (public endpoints,
no credential), rejects unlisted/untradable pairs with up to 5 ranked close matches and
unoffered intervals with the offered list — all before any Instance record exists — then loads
trading rules, checks clock offset, and warms up 200 closed candles at the Instance interval and
the next longer interval. While running it keeps candles, best bid/ask, spread, and volume
current from the live stream (polling as fallback), computes a fixed indicator set with exact
decimals, flags staleness (bid/ask > 10 s, candle missed, gap, pair not trading) and clock offset
> 1 s as entry-blocking conditions, backfills gaps on reconnect, and exposes all of it in
`status` (human + additive JSON `market` object) and a dashboard header.

Technical approach (details in [research.md](./research.md)): new `exchange` module holding the
neutral `ExchangeAdapter` trait (native async-fn-in-trait, generic dispatch), six-category error
model, an in-process `FakeExchange`, a generic conformance suite, and the private
`exchange::binance` adapter (`reqwest` + `tokio-tungstenite` over `rustls`/`ring` with bundled
`webpki-roots`); new `market` module with a pure, clock-injected state machine
(`MarketState::apply(input, now) -> actions`) plus a thin tokio driver; indicators as pure
`rust_decimal` functions validated against fixtures produced by an independent exact-rational
oracle; cross-process status via an atomically written `<id>.market.json` snapshot.

Assumptions recorded (spec ambiguities resolved without a human):

- **Exchange-side history holes**: a gap the exchange itself confirms has no candles (backfill
  returns nothing for the range while later candles exist) is recorded and does **not** keep data
  stale. Rejected alternative: permanent staleness on such pairs (would block valid pairs
  forever). See research M11.
- **Status JSON placement**: `market` is a top-level sibling of 001's `instance` key (`null` when
  no snapshot exists). Rejected: nesting inside `instance` (mixes lifecycle record with runtime
  market view). See contracts/cli.md.
- **Process-level tests** point the real Binance adapter at a loopback stub via
  `ACTRADER_BINANCE_REST_URL`/`_STREAM_URL` (cleartext allowed only for loopback). Rejected: a
  hidden `--fake-exchange` CLI flag (test hook in the Operator surface). See research M8.
- **"Insufficient history"** is also listed as an entry-blocking condition in status (consistent
  with EC-1.5 and Constitution II), alongside stale data and clock.

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing — `tokio`, `axum` 0.8, `clap` 4, `rust_decimal`, `serde`/
`serde_json`, `time`, `thiserror`, `tracing`; new — `reqwest` 0.12 (no default features; rustls,
`ring` provider, `webpki-roots`), `tokio-tungstenite` (rustls + `webpki-roots`), `futures-util`;
dev-only new — `num-bigint`, `num-rational` (indicator oracle). No OpenSSL, no `aws-lc-sys`
(research M3, M22).

**Storage**: Files under the 001 state directory: unchanged Instance record
`instances/<id>.json`; new runtime snapshot `instances/<id>.market.json` (atomic replace, mode
0600, `schema_version: 1`). Market history kept in memory only (spec Assumptions).

**Testing**: `cargo nextest` via `mise run test` (hermetic: in-process `FakeExchange`,
pure-state-machine unit tests with `ManualClock`, tokio paused time for driver tests, loopback
stub of the public endpoints for spawned-binary tests, recorded JSON fixtures); `proptest` for
series ordering/dedup and decimal rounding invariants; ignored real-endpoint tests via new
`mise run test-live`; fixture regeneration via new `mise run fixtures`.

**Target Platform**: Linux (x86_64, aarch64) and macOS (aarch64, x86_64), as in 001 R20.

**Project Type**: Single-binary CLI with an embedded loopback dashboard (Cargo workspace, one
package `actrader` with lib + one bin).

**Performance Goals**: warm-up complete and fresh data visible within 15 s of start when history
is available (SC-002); staleness flagged within 1 s of crossing a tolerance (SC-004); a live tick
visible in status within 1 s (snapshot written on change, ≥ 1/s heartbeat); indicator recompute
over 1,000 candles per close well under 10 ms.

**Constraints**: public endpoints only, no credential (FR-004); exact decimals only (no `f32`/
`f64` for market values); all time via injected clock (wall + monotonic); stay at ≤ 80 % of the
exchange-reported request budget; warm-up bounded at 60 s; no exchange-specific identifiers
outside `src/exchange/binance/`; no order/account/withdrawal code paths (FR-031).

**Scale/Scope**: one pair per Instance, a handful of Instances per machine (separate processes);
2 candle series per Instance (≤ 1,000 closed candles each), one stream connection per Instance;
~6 user stories, 31 FRs.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

Pre-design evaluation (Phase 0 entry) — all gates pass; no violations.

- [x] **I. Reasoning separated from authority** — N/A for agent code: this feature adds no AI
  model call, no agent, and no order path; the new `exchange`/`market` modules do not depend on
  any AI-provider crate. External text (exchange responses) is parsed into typed `serde` structs
  and never executed.
- [x] **II. Safety survives the process** — no orders are placed (FR-031), so stop/idempotency
  rules are not exercised; missing data fails entries is honoured by exposing stale, unknown
  clock, and insufficient history as blocking conditions (FR-024); no withdrawal/transfer/account
  code path exists.
- [x] **III. Operator-owned hard limits, proven by tests** — N/A: the Policy Engine is not built
  or changed here; staleness/clock values are computed from exchange data by the system (not by
  an agent), ready for RP-7.1/RP-7.3 enforcement in 005.
- [x] **IV. Exact money and exchange neutrality** — all prices, sizes, fees, volumes, spreads,
  and indicators use `rust_decimal` parsed from exchange strings; all access via the
  `ExchangeAdapter` trait; Binance internals private to `src/exchange/binance/`, enforced by the
  neutrality test (M18) and conformance suite run against both adapters (INT-1.4); timestamps UTC.
- [x] **V. Single static Rust binary** — still one workspace, one package, one `[[bin]]`; TLS is
  `rustls` with `ring` and bundled roots, `deny.toml` keeps banning OpenSSL/native-tls and adds
  `aws-lc-sys`; dashboard remains embedded; `#![forbid(unsafe_code)]` stays; status keeps
  colour-free human output, `--json`, stderr errors, non-zero exits.
- [x] **VI. Test-first, hermetic, deterministic** — default suite uses `FakeExchange` and a
  loopback stub only; real-endpoint tests are `#[ignore]` (`mise run test-live`); `Clock` gains a
  monotonic reading and `ManualClock`; engine is a pure state machine; no randomness introduced
  (backoff has no jitter); adapter covered by the conformance suite.
- [x] **VII. Secrets and least privilege** — no credential is read, stored, or accepted; snapshot
  file written 0600 like 001 records; dashboard stays loopback-only; no telemetry; endpoint
  overrides refuse cleartext to non-loopback hosts.
- [x] **VIII. Append-only audit and observability** — N/A for audit: this feature creates no
  trading or Decision Records (audit trail is 003); the snapshot is runtime state, not a record.
  Operational logs use `tracing` with levelled events (M21); errors follow the three-part
  what/done/fix shape; the 001 record schema is unchanged, so no migration is needed.
- [x] **IX. Simplicity and version-1 scope** — spot, long-only data, one pair, Binance only; the
  only new seam is the spec-mandated exchange trait; no second adapter, no extra crates in the
  workspace, no Operator-selectable indicators.
- [x] **Technology stack & toolchain** — tools via mise only; new tasks `test-live` and
  `fixtures` added to `mise.toml`; new crates added to `Cargo.toml` + `Cargo.lock` in the PR that
  uses them; builds `--locked`.
- [x] **Quality gates** — fmt, clippy `-D warnings`, nextest (hermetic), release build, and
  `cargo deny` remain the PR gates; no CRITICAL deviations recorded.

Post-design re-check (after Phase 1): re-evaluated against data-model.md and contracts/ — still
passing. Design decisions that touch principles: generic (not `dyn`) adapter dispatch (IV, IX —
no extra crate); snapshot file instead of record schema change (VIII — no migration); fake
exchange compiled into the library but unreachable from the CLI (VI — no test hook in operator
surface); `ring` licence/`webpki-roots` licence handled by crate-scoped `deny.toml` exceptions
(Dependencies rule), not by widening the allow-list.

## Project Structure

### Documentation (this feature)

```text
specs/002-exchange-market-data/
├── plan.md              # This file
├── research.md          # Phase 0 output (M1–M22)
├── data-model.md        # Phase 1 output
├── quickstart.md        # Phase 1 output (validation guide)
├── contracts/           # Phase 1 output
│   ├── exchange-adapter.md          # neutral adapter trait + behavioural rules
│   ├── conformance.md               # conformance check ids (INT-1.4)
│   ├── cli.md                       # start/status changes vs 001 contract
│   ├── market-status.schema.json    # `market` JSON object + snapshot file body
│   └── dashboard.md                 # dashboard header additions
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 output (/speckit-tasks — not created here)
```

### Source Code (repository root)

```text
Cargo.toml                          # workspace deps: + reqwest, tokio-tungstenite, futures-util, num-bigint/num-rational (dev)
deny.toml                           # + ban aws-lc-sys/aws-lc-rs; crate-scoped licence exceptions (ring, webpki-roots)
mise.toml                           # + tasks test-live, fixtures
crates/actrader/
├── Cargo.toml
├── src/
│   ├── lib.rs                      # + pub mod exchange; pub mod market;
│   ├── main.rs                     # wires BinanceAdapter into start; status reads snapshot
│   ├── clock.rs                    # + monotonic(), ManualClock
│   ├── instance.rs                 # start: exchange validation before record; warm-up; driver lifecycle; stop closes feed
│   ├── output.rs                   # startup summary + status Market section + JSON `market`
│   ├── dashboard.rs                # market header + 5 s auto-refresh
│   ├── error.rs                    # exchange-start error constructors (exit codes unchanged)
│   ├── store.rs                    # read market snapshot alongside record
│   ├── paths.rs                    # market snapshot path
│   ├── domain/interval.rs          # + next_longer()
│   ├── exchange/
│   │   ├── mod.rs                  # ExchangeAdapter trait, Capabilities, connect()
│   │   ├── types.rs                # PairListing, TradingRules, FeeSchedule, Candle, BookTop, RecentVolume, MarketEvent, ExchangeTime
│   │   ├── error.rs                # ErrorCategory (6), ErrorReason, ExchangeError
│   │   ├── fake.rs                 # FakeExchange (in-process, scriptable)
│   │   ├── conformance.rs          # generic conformance suite
│   │   └── binance/                # ONLY place with exchange-specific names
│   │       ├── mod.rs              # BinanceAdapter, endpoint config + loopback-only override
│   │       ├── rest.rs             # exchangeInfo/time/klines/bookTicker/24hr DTOs + mapping
│   │       ├── stream.rs           # combined stream, reconnect loop, frame mapping
│   │       ├── symbols.rs          # symbol <-> canonical pair map
│   │       ├── budget.rs           # request-weight budget, retry-after
│   │       └── errors.rs           # HTTP/code -> ErrorCategory mapping
│   └── market/
│       ├── mod.rs
│       ├── series.rs               # CandleSeries (order, dedup, gaps)
│       ├── indicators.rs           # SMA/EMA/RSI/MACD/ATR/Bollinger/avg volume + decimal sqrt
│       ├── state.rs                # MarketState pure state machine (inputs -> actions)
│       ├── health.rs               # freshness, staleness, feed state, clock check, blocking conditions
│       ├── warmup.rs               # required series, countdown, estimate
│       ├── matching.rs             # close-match ranking + Levenshtein
│       ├── driver.rs               # tokio driver: timers, feed, polling, backfill, persistence
│       └── snapshot.rs             # MarketView serialisation, atomic write/read
└── tests/
    ├── common/mod.rs               # + helpers to start with stub env vars
    ├── common/fake_binance.rs      # loopback REST + stream stub serving recorded fixtures
    ├── support/oracle.rs           # exact-rational indicator oracle (dev-only)
    ├── fixtures/binance/*.json     # recorded public responses
    ├── fixtures/indicators/*.csv   # candle histories + expected values
    ├── conformance.rs              # fake + recorded Binance conformance
    ├── indicators.rs               # fixtures, 100x determinism
    ├── neutrality.rs               # SC-008 source scan
    ├── market_start.rs             # US1/US2 process tests
    ├── market_live.rs              # US3–US5 process tests, stop releases feed
    └── live_binance.rs             # #[ignore] real-endpoint tests
```

**Structure Decision**: Keep the existing single Cargo package at `crates/actrader/` (library +
the one `actrader` binary) established by 001, and add two library modules,
`crates/actrader/src/exchange/` (neutral contract, fake, conformance, private `binance/`
adapter) and `crates/actrader/src/market/` (neutral engine), with integration tests and fixtures
under the existing `crates/actrader/tests/`. No new workspace member is created (research M1).

## Complexity Tracking

No Constitution violations require justification. Recorded design choices that a reviewer might
question:

| Choice | Why Needed | Simpler Alternative Rejected Because |
|--------|------------|--------------------------------------|
| Loopback stub of exchange endpoints in tests (in addition to `FakeExchange`) | Spawned-binary tests (US1, US4-7, status/dashboard) cannot share an in-process fake; also proves the real Binance adapter passes conformance on recorded responses | A hidden `--fake-exchange` CLI flag would put a test hook in the Operator surface |
| `FakeExchange` compiled in the library (not `cfg(test)`) | Integration tests under `tests/` and the conformance suite need it; `cfg(test)` items are invisible to them | A Cargo feature + self dev-dependency adds build-graph complexity for a small, unreachable module |
| Separate market snapshot file | `status` runs in another process and needs ≥ 1/s updates without rewriting the lifecycle record | Embedding in the record forces a schema change/migration and 1/s rewrites of the lifecycle record |
| Dev-only `num-rational`/`num-bigint` oracle | Spec demands reference tables from an independent high-precision computation | A Python generator would add a toolchain to `mise.toml` for a single script |
