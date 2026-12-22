# Quickstart: validating Exchange-Neutral Market Data

Feature: `002-exchange-market-data` · Contracts: [contracts/](./contracts/) · Model: [data-model.md](./data-model.md)

All commands run from the repository root through mise (constitution: Technology Stack).

## Prerequisites

- `mise install` done (Rust 1.100.1, cargo-nextest, cargo-deny from `mise.toml`).
- No exchange credential is needed or read anywhere in this feature.
- Hermetic scenarios (1–7) need no network. Scenario 8 needs internet access to the exchange's
  public endpoints.

## 1. Quality gates (every PR)

```bash
mise run check      # fmt, clippy -D warnings, nextest (hermetic), release build
mise run deny       # licences/advisories; must still ban openssl, native-tls, aws-lc-sys
```

Expected: all pass; `cargo tree -i openssl-sys` and `cargo tree -i aws-lc-sys` report no match.

## 2. Exchange neutrality (SC-008)

```bash
mise exec -- cargo nextest run --locked -E 'binary(neutrality)'
```

Expected: pass — no exchange host, path, stream name, header, symbol literal, or error code
outside `crates/actrader/src/exchange/binance/` ([research M18](./research.md)).

## 3. Conformance (FR-009, US6)

```bash
mise exec -- cargo nextest run --locked -E 'binary(conformance)'
```

Expected: `fake_conforms` and `binance_recorded_conforms` pass every check id in
[contracts/conformance.md](./contracts/conformance.md).

## 4. Indicators are deterministic and match references (US2, SC-003)

```bash
mise exec -- cargo nextest run --locked -E 'binary(indicators)'
```

Expected: every fixture under `crates/actrader/tests/fixtures/indicators/` matches its
`.expected.csv` exactly at 8 dp, 100 repeated computations identical. Regenerating references
(only when a fixture history is added): `mise run fixtures` (runs the ignored rational-oracle
generator), then review the diff.

## 5. Start-time validation, end to end against the loopback stub (US1)

Process tests spawn the real binary with `ACTRADER_BINANCE_REST_URL` /
`ACTRADER_BINANCE_STREAM_URL` pointing at the in-test stub:

```bash
mise exec -- cargo nextest run --locked -E 'binary(market_start)'
```

Expected outcomes (see [contracts/cli.md](./contracts/cli.md)):

| Case | Exit | stderr contains | `list` afterwards |
|---|---|---|---|
| `start BTC/USDX 1h` | 2 | `not listed`, `BTC/USDT` | empty |
| `start <listed-not-tradable> 1h` | 2 | `not tradable on spot` | empty |
| `start BTC/USDT <not-offered>` | 2 | offered intervals list | empty |
| stub stopped (unreachable) | 1 | `cannot reach the exchange`, `no Instance was started` | empty |
| `start BTC/USDT 1h` | runs | — (stdout summary has `Rules:`, `Fees:`, `Warm-up: complete`) | 1 Running |
| 40 × 1h history | runs | summary `1h: 160 remaining, 4h: 190 remaining … 760h` | 1 Running |
| stub rate-limits > 60 s | 1 | `within 60 seconds` | 1 Failed |

## 6. Live data, staleness, backfill, clock (US3–US5)

```bash
mise exec -- cargo nextest run --locked -E 'binary(market_live) | test(market::)'
```

Engine unit tests (pure state machine, injected `ManualClock`) prove: bid/ask age > 10 s → stale
within 1 s; candle missed at close + 10 s; disconnect → reconnecting/polling with delays
1,2,4…60 s; reconnect → gap backfilled (paged), stale clears only when gapless and fresh; failed
backfill stays stale; clock offsets 1500 ms flagged, 1000 ms not, 400 ms clears, unknown blocks;
wall-clock jump does not change freshness. Process test `market_live` drives the stub feed and
asserts `status --json` → `market` validates against
[market-status.schema.json](./contracts/market-status.schema.json) and the dashboard header
`data-field` values from [contracts/dashboard.md](./contracts/dashboard.md).

## 7. Stop releases everything (US4-7)

Covered by `market_live::stop_releases_feed`: after `actrader stop <id>`, the stub reports zero
open stream connections and the dashboard port is free.

## 8. Manual run against real public data (optional, needs network)

```bash
mise run build
./target/release/actrader start BTC/USDT 1h        # terminal 1: summary shows rules + warm-up
./target/release/actrader status <id>              # terminal 2: Market section, Data: fresh
./target/release/actrader status <id> --json | jq .market.stale
./target/release/actrader start BTC/USDX 1h; echo $?   # 2, nearest matches listed
mise run test-live                                  # ignored real-endpoint conformance run
```

Expected: warm-up complete and fresh data within 15 s of start (SC-002); disconnecting the
network for > 10 s shows `STALE — bid/ask older than 10 seconds` and `reconnecting`, reconnecting
clears it after backfill.

## Validation record (Phase 9, T085)

Run 2026-12-20, no exchange network used by the default suite (SC-009; all fakes are loopback).

| Step | Result |
|---|---|
| §1 fmt, clippy `-D warnings`, nextest (462 run, 0 failed, 2 ignored live), release build | pass |
| §1 `cargo deny --locked check` | advisories, bans, licences, sources ok; `cargo tree -i openssl-sys` / `-i aws-lc-sys` match nothing |
| §2 `binary(neutrality)` | 4 passed |
| §3 `binary(conformance)` | 4 passed |
| §4 `binary(indicators)` | 5 passed |
| §5 `binary(market_start)` | 13 passed |
| §6/§7 `binary(market_live) \| test(market::)` | 102 passed (includes `stop_releases_feed`) |

Deviations:

- §2 originally filtered with `test(neutrality)`, which matches no test name (the file is
  `tests/neutrality.rs`); the filter is now `binary(neutrality)`.
- In the headless session `mise run <task>` could not run: `/opt/cargo` and `/opt/mise` are
  read-only for the session user, so mise tried to reinstall Rust and failed. The same commands
  each mise task wraps were run directly with a writable `CARGO_HOME` (`/tmp/cargohome`, a copy
  of the registry cache). Same pinned toolchain (cargo 1.100.1); no tool was installed.
- §8 (real public endpoints, `mise run test-live`) was not run: it is optional and out of scope
  for a hermetic session.
