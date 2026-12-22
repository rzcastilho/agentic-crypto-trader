# actrader

Agentic crypto trader. Each Instance trades one pair on one interval; this stage runs it on live
exchange market data (public endpoints only — no credential is read or needed).

## Commands

```bash
actrader start BTC/USDT 1h     # validates the pair, loads rules, fees and warm-up history
actrader list
actrader status <id>           # human output, with a Market section
actrader status <id> --json    # { "instance": {…}, "market": {…} | null }
actrader stop <id>             # closes the live feed and releases every connection
```

`start` refuses a pair the exchange does not list or does not trade on spot (exit 2, with the
closest matches), and an interval the exchange does not offer. It exits 1 when the exchange cannot
be reached or the history cannot be loaded within 60 seconds. Neither case leaves a running
Instance.

## Market status

`status` adds a **Market** section (`market` in `--json`, shaped by
`specs/002-exchange-market-data/contracts/market-status.schema.json`; the 001 `instance` fields
are unchanged):

| Line | Meaning |
|---|---|
| Rules / Fees | price and quantity steps, order size and value limits, maker/taker fees |
| Warm-up | `complete`, or the closed candles still missing per series and an estimate |
| Feed | `live`, `reconnecting (attempt N, next try …), polling`, or `polling` |
| Bid / ask, Volume | latest top of book, current-candle and 24-hour volume |
| Data | `fresh`, or `STALE` with the reasons (bid/ask older than 10 s, candle missed, gap, pair not trading) |
| Clock offset | machine clock against the exchange, checked at start and every 5 minutes; beyond 1 s blocks entries |
| Entries | `allowed by market data`, or `will be blocked` with the reasons |

A Market header reading `not current` means the snapshot is older than 5 s or its owner is gone.
The dashboard shows the same fields.

## Environment

| Variable | Effect |
|---|---|
| `ACTRADER_HOME` | put configuration in `<home>/config` and state in `<home>/state` |
| `ACTRADER_BINANCE_REST_URL` | override the exchange REST base URL; `http://` only for loopback hosts |
| `ACTRADER_BINANCE_STREAM_URL` | override the exchange stream base URL; `ws://` only for loopback hosts |
| `ACTRADER_LOG` | log filter (`tracing` syntax); default `warn` |

An unusable override exits 2 and starts nothing. At `ACTRADER_LOG=info` the log adds connect, reconnect, backfill
and warm-up events; warnings (shown by default) cover stale data, clock drift, rules-refresh
failures and rate-limit pauses.

## Development

Everything runs through [mise](https://mise.jdx.dev) with the pinned toolchain in `mise.toml`.

```bash
mise install
mise run check       # fmt, clippy -D warnings, hermetic tests, release build
mise run deny        # licences and advisories
mise run test-live   # ignored tests against the real public endpoints (needs network)
mise run fixtures    # regenerate the indicator oracle fixtures (ignored generator test)
```

The default test suite needs no network: exchanges are faked on loopback. See
`specs/002-exchange-market-data/quickstart.md` for the full validation walk-through.
