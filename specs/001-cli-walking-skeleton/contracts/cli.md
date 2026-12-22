# Contract: `actrader` command line

Feature `001-cli-walking-skeleton`. Requirements: FR-001…FR-024, NFR-8.4, Constitution V.

## Global rules

- Output never contains ANSI escape codes, whether or not stdout is a terminal.
- stdout carries results only. Errors, warnings, and logs go to stderr.
- `--json` makes stdout a single JSON document (UTF-8, trailing newline) and nothing else;
  errors are still human-readable text on stderr.
- No option accepts a credential, secret, or token (FR-010).
- Environment: `ACTRADER_HOME` (relocates config and state, research R8), `ACTRADER_LOG`
  (log filter, default `warn`).

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Success (including stop of an already Stopped/Failed Instance) |
| 1 | Runtime failure: port in use / none available, storage error, stop not confirmed in time |
| 2 | Invalid input or configuration (usage error, validation error, unknown setting/profile) |
| 3 | Instance identifier not found |

### Error message shape (stderr)

```text
error: <what happened>
  setting: <label> (from <source>)        # when a setting is involved; one block per error
  done: <what the program did>
  fix: <what the Operator should do>
```

Example:

```text
error: interval "2m" is not supported
  setting: interval (from command line)
  done: no Instance was started
  fix: use one of 5m, 15m, 30m, 1h, 4h, 1d
```

Source labels: `default`, `account configuration (<path>)`, `profile <name> (<path>)`,
`command line`.

---

## `actrader start <PAIR> <INTERVAL> [OPTIONS]`

| Argument / option | Required | Values | Default |
|---|---|---|---|
| `PAIR` | yes | `BASE/QUOTE`, e.g. `BTC/USDT` | — |
| `INTERVAL` | yes | `5m` `15m` `30m` `1h` `4h` `1d` | — |
| `--mode <MODE>` | no | `paper` (`backtest`, `live` rejected in this version) | `paper` |
| `--exchange <EXCHANGE>` | no | `binance` | `binance` |
| `--allocation <AMOUNT>` | no | positive decimal, ≤ 8 fractional digits | `1000` |
| `--profile <NAME>` | no | name of `profiles/<NAME>.toml` | none |
| `--port <PORT>` | no | 1024–65535 | OS-assigned free port |
| `--limit <KEY>=<VALUE>` | no, repeatable | keys and syntax in [config-file.md](./config-file.md) | RP-9 defaults |

Behaviour (in order):

1. Parse arguments; load account configuration and profile; resolve and validate everything.
   Any error → exit 2, nothing created.
2. Bind `127.0.0.1:<port>` (or `:0`). Failure → exit 1, nothing created.
3. Create state dirs (0700), acquire the Instance lock, write the record as Starting.
4. Start serving the dashboard; transition to Running ("startup complete").
5. Print the startup summary to stdout and flush; keep running in the foreground.
6. On stop request (`actrader stop`), Ctrl-C, or SIGTERM: Stopping → release port → Stopped;
   print the stop line; exit 0.

Startup summary (stdout; exact labels are part of the contract, column alignment is not):

```text
Instance 0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a is Running (startup complete)
Dashboard: http://127.0.0.1:53817/

Setting                  Value       Source
exchange                 binance     default
pair                     BTC/USDT    command line
interval                 1h          command line
mode                     paper       default
allocation               1000 USDT   account configuration (/home/op/.config/actrader/config.toml)
port                     auto        default

Limit                    Value       Source
risk per trade           1%          default
position value cap       100%        default
minimum reward-to-risk   1.5         default
liquidity fraction       1%          default
pair exposure            50%         default
placement window         60s         default
entries per day          4           default
Instance daily loss      3%          default
Instance drawdown        8%          default
account daily loss       5%          default
account drawdown         10%         default
spread limit             0.2%        profile conservative (/home/op/.config/actrader/profiles/conservative.toml)
approval expiry          30m         default

Limits are shown and validated only; nothing trades in this version.
Press Ctrl-C or run `actrader stop 0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a` to stop.
```

On stop (stdout): `Instance <id> is Stopped (<reason>). No open positions or orders remain.`

---

## `actrader list [--json]`

Lists every Instance record, newest `started_at` first, all states. Performs crash detection
(research R13) and persists Failed transitions it finds. Unreadable records are reported on
stderr (human) or in `errors` (JSON) and do not change the exit code (0).

Human output (no Instances → `No Instances.`):

```text
ID                                    PAIR      INTERVAL  MODE   STATE    DASHBOARD
0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a  BTC/USDT  1h        paper  Running  http://127.0.0.1:53817/
0193f1d0-0a11-7c3e-8e21-44a0b9c3d2e1  ETH/USDT  15m       paper  Failed   -
```

JSON: `ListOutput` in [cli-output.schema.json](./cli-output.schema.json).

---

## `actrader status <ID> [--json]`

Shows one Instance: state, reason and time of latest transition, started/stopped times,
dashboard address (or `-`), and every resolved setting and limit with its source. Performs
crash detection for that Instance. Unknown id → exit 3. JSON: `StatusOutput`.

---

## `actrader stop <ID>`

| Current state | Effect | stdout | Exit |
|---|---|---|---|
| unknown id | none | — (stderr: "no Instance with id …; run `actrader list`") | 3 |
| Starting / Running / Stopping, process alive | write stop request, wait ≤ 10 s for Stopped | `Instance <id> is Stopped (stopped by operator). No open positions or orders remain.` | 0 |
| Starting / Running / Stopping, process gone | persist Failed (crash detection) | `Instance <id> is not running: Failed (process exited without a clean stop).` | 0 |
| Stopping not confirmed within 10 s | none further | — (stderr explains; suggests `actrader status <id>`) | 1 |
| Stopped | none; record unchanged | `Instance <id> is already stopped.` | 0 |
| Failed | none; record unchanged | `Instance <id> is not running: Failed (<reason>).` | 0 |

Stop is idempotent: a second concurrent stop finds the stop request present and waits for the
same outcome.
