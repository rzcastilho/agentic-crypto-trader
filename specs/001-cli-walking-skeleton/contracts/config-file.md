# Contract: configuration files

Feature `001-cli-walking-skeleton`. Requirements: FR-011, FR-011a, FR-012–FR-015, RP-9.

## Locations

| File | Path (default) | With `ACTRADER_HOME=<h>` | Required |
|---|---|---|---|
| Account configuration | `<config_dir>/actrader/config.toml` (Linux `~/.config/actrader/config.toml`) | `<h>/config/config.toml` | no |
| Named profile `<name>` | `<config_dir>/actrader/profiles/<name>.toml` | `<h>/config/profiles/<name>.toml` | only when `--profile <name>` is given |

Absence of the account file or the `profiles/` directory is normal. The Operator writes these
files; the program never rewrites them. Directories the program creates are mode 0700.

## Schema (identical for account configuration and profiles)

TOML. Every key is optional. **Any other key, at any level, is rejected** naming the key and
file. `pair` and `interval` are not accepted in files (command line only).

```toml
mode = "paper"            # "paper" | "backtest" | "live" (only "paper" starts)
exchange = "binance"      # "binance"
allocation = "1000"       # string or integer; positive; ≤ 8 fractional digits; no TOML floats
port = 8080               # integer 1024–65535; omit for an OS-assigned port

[limits]
risk_per_trade = "1%"         # 0.1% – 2%
position_value_cap = "100%"   # 10% – 100%
min_reward_to_risk = "1.5"    # 1.0 – 3.0
liquidity_fraction = "1%"     # 0.1% – 5%
pair_exposure = "50%"         # 10% – 100%
placement_window = "60s"      # 10s – 120s   (integer = seconds)
entries_per_day = 4           # 1 – 12, integer
instance_daily_loss = "3%"    # 1% – 5%
instance_drawdown = "8%"      # 3% – 15%
account_daily_loss = "5%"     # 1% – 8%
account_drawdown = "10%"      # 3% – 20%
spread_limit = "0.2%"         # 0.05% – 1%
approval_expiry = "30m"       # 1m – one interval (integer = minutes)
```

## Value syntax

| Unit | Accepted | Rejected |
|---|---|---|
| percent | `"1%"`, `"0.05%"`, `"1"` (percent implied), integer `1` | TOML float `1.0`, `"1 %"`, negative |
| ratio | `"1.5"`, integer `2` | TOML float `1.5` |
| seconds | `"60s"`, integer `60` | `"1m"`, `"60 s"` |
| minutes | `"30m"`, integer `30` | `"1h"`, `"30 m"` |
| count | integer `4` | `"4"`, `4.0` |
| allocation | `"1000"`, `"0.5"`, integer `1000` | `0`, `"-5"`, `"1e3"`, 9+ fractional digits, TOML float |

The same syntax applies to `--limit <key>=<value>` on the command line (values are taken as
strings, so `--limit entries_per_day=4` is accepted there).

## Resolution and provenance

`built-in default → config.toml → profile → command line`; per key, the last layer that sets it
wins. Each resolved value is printed with its source (see [cli.md](./cli.md)). Validation errors
name the setting and the source that supplied the offending value; for the
`approval_expiry`/`interval` consistency rule both are named.
