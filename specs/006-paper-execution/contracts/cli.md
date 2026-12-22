# CLI Contract: 006 additions

Conventions inherited from 001 (Constitution V, NFR-8.4): human output readable without colour;
`--json` prints exactly one JSON document on stdout; decimals as strings; times UTC RFC 3339;
errors on stderr in the three-part shape `error: … / done: … / fix: …`; exit 0 success,
1 runtime failure, 2 usage error, unchanged codes from 001–005.

## `actrader start` — new options

```text
actrader start <PAIR> <INTERVAL> [--allocation N] [--slippage PCT] [--event-move PCT] …
```

| Option | Default | Accepts | Refusal (exit 2, stderr) |
|---|---|---|---|
| `--slippage` | `0.1%` | exact decimal percent, `0%` ≤ x < `5%` | `error: slippage "7%" is out of range (0% to below 5%)` |
| `--event-move` | `3%` | exact decimal percent, `1%` ≤ x ≤ `10%` | `error: event_move "0.5%" is out of range (1% to 10%)` |

Also settable as `slippage` / `event_move` in `config.toml` or a profile, and via
`ACTRADER_SLIPPAGE` / `ACTRADER_EVENT_MOVE`. `status` lists both with their source.

## `actrader status <instance> [--json]` — new block

Human (appended after the 005 halts block):

```text
Paper account (simulated — internal simulator, no exchange orders)
  Cash            912.40 USDT free, 0 USDT reserved
  Position        open — 0.00125 BTC @ 70012.00 avg entry
  Stop / target   68500.00 / 73000.00   (stop covers 0.00125)
  Unrealized      +3.21 USDT
  Open orders     2 (protective_stop, profit_target)
  Residual dust   0 BTC
  Last event cycle 2026-12-21T10:42:07Z
  Monitoring      active
```

With the Instance stopped and a position open: `Monitoring  not monitored — Instance stopped;
the simulated position remains open as recorded`.

With `paper_account.json` `unprotected_reason` set (spec FR-014): an extra line after `Stop / target`,
`Protection      UNPROTECTED — trail unwritable — position unprotected; action required: restore
audit-trail writes, then review the open position`.

JSON adds a `paper` object:

```json
"paper": {
  "venue": "internal_simulator",
  "cash_free": "912.40", "cash_reserved": "0", "quote_asset": "USDT",
  "position": { "status": "open", "quantity": "0.00125", "average_entry": "70012.00",
                "stop_price": "68500.00", "target_price": "73000.00",
                "unrealized": "3.21", "opened_at": "2026-12-21T10:05:00Z" } ,
  "open_orders": [ { "client_id": "act-…", "purpose": "protective_stop", "status": "open",
                     "quantity": "0.00125", "stop_price": "68500.00" } ],
  "dust": "0", "last_event_cycle_at": "2026-12-21T10:42:07Z", "monitored": true,
  "unprotected_reason": null
}
```

`position` is `null` when flat.

## `actrader trades <instance> [--json]` — new command

Lists every position of the Instance (newest first), each with its orders and fills, rebuilt
from the audit trail (not the sidecar).

Human:

```text
Position 0194… closed (target) opened 2026-12-21T10:05:00Z closed 2026-12-21T13:20:00Z
  Entry   avg 70012.00   Exit avg 73000.00   Qty 0.00125 BTC
  Gross   +3.735000 USDT  Fees 0.178765 USDT  Net +3.556235 USDT  Gap risk 0
  Decision records: 0194…a1 (entry)
  Orders
    act-3f…  entry           buy  limit 70012.00 (bound 70100.00)  qty 0.00125  filled
             fill 0.00125 @ 70012.00 fee 0.0875150 USDT (maker) slip +0.012500 USDT (+0.0143%) 2026-12-21T10:05:41Z
    act-9b…  protective_stop sell stop 68500.00                    qty 0.00125  cancelled
    act-c0…  profit_target   sell limit 73000.00                   qty 0.00125  filled
             fill 0.00125 @ 73000.00 fee 0.0912500 USDT (maker) slip 0 2026-12-21T13:20:00Z
Refused or discarded actions
  2026-12-21T11:00:00Z  partial_exit 0.002 discarded: exceeds_held (held 0.00125)
```

Shows `No trades yet.` when empty.

JSON: one document

```json
{ "instance": "…", "simulated": true,
  "positions": [ { …Position (data-model §4)…, "orders": [ { …Order…, "fills": [ …Fill… ] } ] } ],
  "discarded_actions": [ { "at": "…", "action": "partial_exit", "reason": "exceeds_held",
                           "requested": "0.002", "held": "0.00125", "cycle_id": "…" } ] }
```

Errors: unknown instance → exit 1, `error: no Instance "x"` / `done: nothing read` /
`fix: run actrader list`. Trail that fails verification → trades are still printed, and a
`warning:` line on stderr names the first bad sequence (same as `record show`).

## `actrader stop <instance>` — message change

When a position is open: stdout adds `The simulated position (0.00125 BTC, stop 68500.00) remains
open and is no longer monitored.`

## `actrader record show` — v4 fields

Shows `Trigger: scheduled|event (reference bid …)`, `Allowed: all|position actions only`, a
`Discarded: <reason> (requested …, held …)` line when the record has a `discard`, and an
`Execution` block joined from `execution` entries with the same `cycle_id`: `order created act-…`,
`entry not filled`, `refused (reason)`, or `discarded at execution (reason)`.
