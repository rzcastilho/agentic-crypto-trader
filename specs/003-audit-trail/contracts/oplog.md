# Contract: Operational log (`records/<id>/oplog.jsonl`)

Requirements: FR-025–FR-029, NFR-7.1, NFR-7.3. Research A12.

- One JSON object per line, UTF-8, `\n`-terminated. Written at `info` and above (fixed in this
  feature). `ACTRADER_LOG` governs only stderr.
- Separate file from the trail; the trail never contains log lines and vice versa (SC-011).
- Write failure: one warning on stderr (`warning: the operational log <path> could not be written:
  <cause>; the Instance keeps running and the audit trail is unaffected`), counter incremented,
  Instance continues.
- Never contains credentials or secret material.

## Common fields

| Field | Type | Notes |
|---|---|---|
| `timestamp` | string | UTC RFC 3339 `Z` |
| `level` | `error` \| `warning` \| `info` \| `debug` | |
| `component` | string | e.g. `audit::cycle`, `instance`, `market::driver`, `audit::retention` |
| `message` | string | human sentence |
| `instance_id` | string | UUID |

## Events (minimum set)

| message | level | extra fields |
|---|---|---|
| `cycle complete` | info | `candle_close`, `outcome`, `decision_ms`, `snapshot_ms`, `write_ms`, `total_ms`, `seq` |
| `instance state changed` | info (error for Halted/Failed) | `from`, `to`, `reason` |
| `instance halted: audit trail could not be written` | error | `cause`, `path` |
| `market data stale` / `market data fresh` | warning / info | `reasons` |
| `wall clock moved backwards` | warning | `by_ms` |
| `storage warning` | warning | `path`, `cause` (market-store write failure, permission tightened) |
| `compaction complete` | info | `days_compacted`, `cutoff` |

Invariant (FR-027): `decision_ms` == the Decision Record's `cycle_duration_ms` for the same
`candle_close`; `total_ms` = `decision_ms` + `write_ms`.
