# Contract: `actrader` command line — changes in feature 002

Base contract: [`specs/001-cli-walking-skeleton/contracts/cli.md`](../../001-cli-walking-skeleton/contracts/cli.md).
Everything there still holds (global rules, exit codes, error shape). This file lists only
additions. Requirements: FR-010–FR-014, FR-017, FR-024, FR-027, FR-029, NFR-7.4, NFR-8.4.

## `actrader start <PAIR> <INTERVAL> [OPTIONS]`

No new arguments or options. No credential is read or required (FR-013).

### Behaviour (in order)

1. 001 argument and configuration validation (unchanged; exit 2 on failure).
2. Connect to the selected exchange's public endpoints and read capabilities and the pair list.
   Unreachable → exit **1**, no record:
   ```text
   error: cannot reach the exchange (binance): <neutral cause, e.g. connection timed out>
     done: no Instance was started
     fix: check the network connection and try again in a minute
   ```
3. Interval not offered → exit **2**, no record:
   ```text
   error: interval "4h" is not offered by the exchange for spot
     setting: interval (from command line)
     done: no Instance was started
     fix: use one of 5m, 15m, 30m, 1h, 1d
   ```
4. Pair not listed → exit **2**, no record (≤ 5 matches, ranking in research M17):
   ```text
   error: pair BTC/USDX is not listed on the exchange
     setting: pair (from command line)
     done: no Instance was started
     fix: did you mean one of: BTC/USDT, BTC/USDC
   ```
   Listed but not tradable on spot → `error: pair XYZ/USDT is listed but not tradable on spot`
   with the same `done`/`fix` shape (tradable matches only). No match →
   `fix: no close matches found; check the pair on the exchange`.
5. Bind port, create the Instance record (Starting) — 001 behaviour.
6. Load rules, exchange time (clock check), and history for the required series; up to 60 s.
   Timeout or unrecoverable failure → record ends **Failed** with the reason, exit **1**:
   ```text
   error: market history could not be loaded within 60 seconds (exchange is rate limiting requests)
     done: the Instance was stopped and marked Failed
     fix: wait a minute and start again; if other Instances are running, stop one first
   ```
7. Running → stdout startup summary. 001 lines unchanged, followed by:
   ```text
   Market:     BTC/USDT on binance
   Rules:      price step 0.01 · quantity step 0.00001 · order size 0.00001–9000 · min value 5 USDT
   Fees:       maker 0.1% · taker 0.1% (exchange default tier)
   Warm-up:    complete (1h: 200, 4h: 200 closed candles)
   ```
   or, with insufficient history:
   ```text
   Warm-up:    insufficient history — 1h: 160 remaining, 4h: 190 remaining; entries possible in about 760h
   ```

## `actrader status <ID> [--json]`

### Human output

001 output unchanged, followed by a `Market` section (omitted if the Instance never reached the
market stage, i.e. no snapshot file exists):

```text
Market (as of 2026-12-20T16:31:07Z)
  Pair:          BTC/USDT on binance
  Rules:         price step 0.01 · quantity step 0.00001 · order size 0.00001–9000 · min value 5 · fetched 12m ago
  Fees:          maker 0.1% · taker 0.1% (exchange default tier)
  Warm-up:       complete
  Feed:          live
  Bid / ask:     97012.10 / 97012.11 · spread 0.00000010
  Volume:        current candle 12.5321 · 24h 18234.01020000
  Last data:     bid/ask 2026-12-20T16:31:06.912Z · candles 2026-12-20T16:31:05Z · volume 2026-12-20T16:31:06Z
  Data:          fresh
  Clock offset:  +42 ms (ok)
  Entries:       allowed by market data
```

Stale / blocked example lines:

```text
  Feed:          reconnecting (attempt 3, next try 16:31:15Z), polling
  Data:          STALE — bid/ask older than 10 seconds; candle missed
  Clock offset:  +1500 ms (BEYOND 1 s TOLERANCE)
  Entries:       will be blocked — data stale; clock offset beyond tolerance
```

If the snapshot is older than 5 s while the record says Running, or the owner process is dead:
`Market (not current — last written <time>)`.

### JSON output

Top-level document gains one sibling key; `instance` is unchanged:

```json
{ "instance": { …001 fields… }, "market": { … } | null }
```

`market` follows [market-status.schema.json](./market-status.schema.json). Decimals are strings,
times RFC 3339 UTC, durations in seconds (integers), offsets in signed milliseconds.

## `actrader list` / `actrader stop`

Unchanged. `stop` additionally closes the live feed, cancels retries and timers, and releases all
connections before the Stopped transition (US4-7).

## Environment (test support)

| Variable | Effect |
|---|---|
| `ACTRADER_BINANCE_REST_URL` | override the exchange REST base URL; `http://` only for loopback hosts |
| `ACTRADER_BINANCE_STREAM_URL` | override the exchange stream base URL; `ws://` only for loopback hosts |

Invalid override (non-loopback cleartext, unparsable URL) → exit 2, no record.
