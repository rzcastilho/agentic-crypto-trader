# Quickstart & Validation Guide: CLI Walking Skeleton

Feature `001-cli-walking-skeleton`. Proves the feature end to end. Command shapes and outputs are
defined in [contracts/cli.md](./contracts/cli.md); file format in
[contracts/config-file.md](./contracts/config-file.md); page in
[contracts/dashboard.md](./contracts/dashboard.md); record fields and states in
[data-model.md](./data-model.md).

## Prerequisites

- mise installed; from the repository root run `mise install` (Rust 1.100.1, cargo-nextest,
  cargo-deny as pinned in `mise.toml`).
- Linux or macOS; `curl` for manual page checks (tests use a built-in raw HTTP client).

## 1. Quality gates (what CI runs)

```bash
mise run check      # fmt --check, clippy -D warnings, nextest (hermetic), release build
mise run deny       # licences, advisories, banned openssl/native-tls
```

Expected: all pass; `target/release/actrader` is the only binary produced (SC-008). Verify it
needs no asset directory: copy it alone to an empty directory and run scenario 2 from there.

## 2. Isolated sandbox for manual validation

```bash
export ACTRADER_HOME="$(mktemp -d)"
alias actrader="$PWD/target/release/actrader"
```

## 3. Scenarios

| # | Story / req | Steps | Expected |
|---|---|---|---|
| S1 | US1-AS1, FR-019, SC-001/002 | Terminal A: `actrader start BTC/USDT 1h` | Within 3 s prints summary: address `http://127.0.0.1:<port>/`, id, `binance`, `BTC/USDT`, `1h`, `paper`, `1000 USDT`, 13 limits; every source `default` except pair/interval `command line`. Keeps running. |
| S2 | US1-AS2, FR-025 | `curl -s http://127.0.0.1:<port>/` | HTML with `data-field` id, pair, interval, mode, `Running`, `startup complete`, limits. |
| S3 | FR-026, NFR-3.2 | `curl --interface <non-loopback-ip> http://<lan-ip>:<port>/` or `ss -ltnp \| grep <port>` / `lsof -iTCP:<port> -sTCP:LISTEN` (neither may be installed; `grep :<port-hex> /proc/net/tcp` shows the bound address on Linux) | Listener is `127.0.0.1:<port>` only; LAN request refused. |
| S4 | US3-AS1, SC-004 | Terminal B: `actrader list --json \| python3 -m json.tool` | Valid JSON; instance present, `"state": "Running"`, address set. |
| S5 | US3-AS2, FR-008 | `actrader list \| cat -v` | Plain table, no `^[` escape sequences. |
| S6 | US3-AS6, FR-022 | `actrader status <id>` and `--json` | State, reason, every setting with source. |
| S7 | US1-AS4, FR-020, SC-005 | Start `ETH/USDT 15m` (terminal C), and three more pairs; `kill -9` one start process; `actrader list` | Killed one shows `Failed` (`process exited without a clean stop`); other four `Running`, dashboards respond. Re-run `actrader list`: same Failed record (persisted). |
| S8 | US3-AS3, FR-023 | `actrader stop <id>` | Prints Stopped with `stopped by operator` and "No open positions or orders remain"; terminal A process exits 0; `curl` to port fails; `actrader start BTC/USDT 1h --port <same port>` succeeds immediately. |
| S9 | FR-023 signals | Start an Instance, press Ctrl-C in its terminal (or `kill -TERM <pid>`) | Record ends `Stopped`, reason `stopped by signal`. |
| S10 | US3-AS4 | `actrader stop <stopped-id>`; `actrader stop <failed-id>`; `actrader stop 00000000-0000-7000-8000-000000000000` | `already stopped` exit 0; `not running: Failed (...)` exit 0; unknown → stderr, exit 3. |
| S11 | US1-AS5 | `actrader start BTC/USDT 1h --port 18080` | Address uses `:18080`. |

### Rejections (US2, SC-003) — each: stderr message naming the setting, non-zero exit, `actrader list` shows no new Instance

| # | Command | Exit | Message names |
|---|---|---|---|
| R1 | `actrader start BTC/USDT 2m` | 2 | `interval`, lists `5m, 15m, 30m, 1h, 4h, 1d` |
| R2 | `actrader start BTC/USDT 1h --port 18080` while S11 runs | 1 | port 18080 in use |
| R3 | `actrader start BTCUSDT 1h` / `btc/usdt` / `BTC//USDT` / `BTC/BTC` | 2 | `pair`, `BASE/QUOTE` |
| R4 | `--mode live` / `--mode backtest` | 2 | `mode`, only paper available |
| R5 | `--allocation 0` / `-5` / `abc` / `1.123456789` | 2 | `allocation` |
| R6 | `--limit risk_per_trade=3%` | 2 | `risk per trade`, range `0.1%–2%`, source command line |
| R7 | `actrader start BTC/USDT 15m --limit approval_expiry=20m` | 2 | `approval expiry` and `interval` |
| R8 | `--port 80` / `--port 70000` | 2 | `port`, range 1024–65535 |
| R9 | `--exchange kraken` | 2 | `exchange`, lists `binance` |

## 4. Layered configuration (US4, SC-006)

```bash
mkdir -p "$ACTRADER_HOME/config/profiles"
printf 'allocation = "500"\n' > "$ACTRADER_HOME/config/config.toml"
printf 'allocation = "750"\n[limits]\nspread_limit = "0.1%%"\n' > "$ACTRADER_HOME/config/profiles/careful.toml"
```

| # | Command | Expected allocation (source) |
|---|---|---|
| L1 | `actrader start BTC/USDT 1h` | `500` (account configuration <path>) |
| L2 | `actrader start BTC/USDT 1h --profile careful` | `750` (profile careful <path>); spread limit `0.1%` (profile careful) |
| L3 | `... --profile careful --allocation 900` | `900` (command line) |
| L4 | remove `config.toml`, rerun L1 | `1000` (default) |
| L5 | `--profile nope` | exit 2; names `nope`; lists `careful` |
| L6 | add `colour = "red"` to `config.toml` | exit 2; "unknown setting `colour`" with path |
| L7 | `[limits] risk_per_trade = "5%"` in `config.toml` | exit 2; range and file path |
| L8 | `allocation = 1.5` (TOML float) in `config.toml` | exit 2; "write decimal values in quotes" |

## 5. File permissions (FR-015, NFR-3.9)

```bash
ls -la "$ACTRADER_HOME/state" "$ACTRADER_HOME/state/instances"
```

Expected: directories `drwx------`, record and lock files `-rw-------`.

## 6. Automated coverage map

Every scenario above has an automated counterpart in `crates/actrader/tests/` (process-level,
hermetic, per-test `ACTRADER_HOME`) or in module unit tests (parsing, limits table, resolution,
state machine). S3's LAN check is automated as "listener address is 127.0.0.1"; the manual
remote-reachability check is optional.
