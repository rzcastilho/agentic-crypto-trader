# Data Model: Append-Only Audit Trail (003)

All stored times are UTC RFC 3339 with `Z` (FR-018). All decimals are JSON strings (no floats,
Constitution IV). Research ids (A1…A20) explain each choice.

## 1. Files on disk (per Instance)

| Path (under `Paths::state_dir()`) | Mode | Written by | Purpose |
|---|---|---|---|
| `instances/<id>.json` | 0600 | 001 (unchanged schema) | lifecycle record; now may hold `Halted` |
| `instances/<id>.checkpoint.json` | 0600 | Instance, atomic replace | Trail Checkpoint (§5) |
| `records/<id>/` | 0700 | start | per-Instance record store (A13) |
| `records/<id>/trail.jsonl` | 0600 | Instance, append-only, exclusive lock | Audit Trail (§2) |
| `records/<id>/oplog.jsonl` | 0600 | tracing JSON layer | Operational Log (§7) |
| `records/<id>/market/candles-<interval>.jsonl` | 0600 | Instance, append | Raw candles (§8) |
| `records/<id>/market/book/YYYY-MM-DD.jsonl` | 0600 | Instance, append | Raw bid/ask (§8) |
| `records/<id>/market/book/YYYY-MM-DD.summary.jsonl` | 0600 | compaction | Compacted bid/ask (§8) |

## 2. Trail Envelope (one line of `trail.jsonl`)

| Field | Type | Rule |
|---|---|---|
| `v` | u32 | record-format version; `1` in this feature (A7) |
| `seq` | u64 | 1-based position; strictly `previous + 1` |
| `kind` | `"decision"` \| `"correction"` | selects the `entry` schema |
| `prev` | hex(64) | previous envelope's `hash`; 64 × `0` for `seq` 1 |
| `entry` | object | Decision Record (§3) or Correction (§4); hashed as exact stored bytes |
| `hash` | hex(64) | `SHA256("actrader-trail\n" ‖ v ‖ "\n" ‖ seq ‖ "\n" ‖ kind ‖ "\n" ‖ prev ‖ "\n" ‖ entry_bytes)` (A2) |

Invariants: line ends with `\n`; one writer (exclusive lock, FR-009); never rewritten (FR-006).
Schema: [contracts/trail-entry.schema.json](./contracts/trail-entry.schema.json).

## 3. Decision Record (`kind = "decision"`, DM-5)

| Field | Type | Notes |
|---|---|---|
| `record_id` | UUID v7 string | from injected `IdGenerator` (FR-020); unique, never reused |
| `instance_id` | UUID string | owning Instance |
| `cycle_time` | UTC time | handling start (candle close confirmed); `candle_close_time` when the machine clock reads earlier |
| `trigger` | `"scheduled"` | only value in this feature |
| `candle_close_time` | UTC time | close time of the candle this cycle is for (dedup key) |
| `written_at` | UTC time | time the record was assembled for writing |
| `written_late` | bool | `true` ⇔ confirmed > 10 s after `candle_close_time` |
| `outcome` | enum | `no_action` \| `skipped` (vocabulary reserves `entry_proposed`, `position_action`, `abandoned`) |
| `skip_reason` | string \| null | `"candle_close_learned_late"` iff `outcome = skipped` |
| `cycle_duration_ms` | u64 | cycle start → record assembled (excludes write); equals oplog `decision_ms` (FR-027) |
| `snapshot` | Market Snapshot (§3.1) | by value |
| `config` | object | resolved config: `{key: {value, source}}` as in 001 start summary |
| `limits` | object | active limit values (decimal strings / integers) |
| `versions` | object | `{product, record_format: 1, agent_instructions: "none (no agents in this version)", models: "none (no agents in this version)"}` |

Validation: `skip_reason` present ⇔ `outcome = skipped`; `written_late = true` ⇔ `outcome =
skipped` in this feature; `candle_close_time` strictly increasing across decision entries of one
trail; `cycle_time ≥ candle_close_time`.

### 3.1 Market Snapshot (by value, A16)

| Field | Type |
|---|---|
| `pair` | canonical pair (`BTC/USDT`) |
| `series[]` | `{interval, latest_closed: {open_time, close_time, open, high, low, close, volume}, range: {first_open, last_open, count}}` per required series |
| `indicators` | map name → decimal string or `"unavailable"` |
| `best_bid`, `best_ask`, `spread`, `recent_volume` | decimal string or `null`; `recent_volume` is the current candle's volume, not the 24h one |
| `freshness` | `{stale: bool, reasons: [string], bid_ask_age_ms: u64 \| null}` |
| `warm_up` | `{complete: bool, remaining: {interval: count}}` |
| `trading_rules` | `{tick_size, step_size, min_qty, min_notional, …}` decimal strings |
| `clock_offset_ms` | i64 \| null, `clock_flagged: bool` |
| `feed` | `"live"` \| `"polling"` \| `"down"` |

## 4. Correction (`kind = "correction"`, FR-006)

| Field | Type | Rule |
|---|---|---|
| `record_id` | UUID v7 | own id |
| `instance_id` | UUID | |
| `written_at` | UTC time | |
| `corrects_seq` | u64 | must be `< own seq` and refer to an existing entry |
| `corrects_record_id` | UUID | must equal the `record_id` at `corrects_seq` |
| `corrected` | object | corrected content (free-form JSON object of replaced fields) |
| `reason` | string | non-empty |

No Operator action creates one in this feature; library API `Trail::append_correction` exists
and is tested (spec clarification).

## 5. Trail Checkpoint (`instances/<id>.checkpoint.json`, A5)

| Field | Type | Rule |
|---|---|---|
| `schema_version` | u32 | `1` |
| `count` | u64 | entries durably appended |
| `last_hash` | hex(64) \| null | `hash` of entry `count`; `null` iff `count = 0` |
| `updated_at` | UTC time | |

Lifecycle: created `count 0` at store creation (before the Starting record); replaced atomically
after every durable append (trail first, checkpoint second). Never written by verify.

## 6. Verification Report

| Field | Type |
|---|---|
| `instance_id` | UUID |
| `result` | `"pass"` \| `"fail"` |
| `entries_checked` | u64 |
| `first_entry_at`, `last_entry_at` | UTC time \| null |
| `notes[]` | e.g. `{kind: "checkpoint_behind", entries: k}`, permission warnings |
| `failure` | null \| `{kind, position, record_id \| null, entry_time \| null, message}` |

Failure kinds (FR-013): `content_altered`, `entry_missing`, `out_of_order_or_inserted`,
`trail_truncated`, `bad_correction_reference`, `unreadable_entry`, `unsupported_format_version`,
`interrupted_final_write`, `trail_not_found`, `checkpoint_missing`.
Schema: [contracts/verify-report.schema.json](./contracts/verify-report.schema.json).

## 7. Operational Log entry (`OperationalLogEntry`, `oplog.jsonl`, A12)

`{timestamp, level: error|warning|info|debug, component, message, instance_id, …fields}`; one
JSON object per line; written at `info`+. Cycle event fields: `candle_close`, `outcome`,
`decision_ms`, `snapshot_ms`, `write_ms`, `total_ms`. In-memory counter
`oplog_write_failures: u64` surfaced in status. Contract: [contracts/oplog.md](./contracts/oplog.md).

## 8. Raw Market Data Store (A15)

- **Candle line** (`CandleLine`, `candles-<interval>.jsonl`): `{interval, open_time, close_time, open, high,
  low, close, volume}`; appended once per open time; never removed.
- **Book observation** (`BookObservation`, `book/<day>.jsonl`): `{at, bid, ask}`; ≤ 1 per UTC second.
- **Book summary** (`BookSummary`, `book/<day>.summary.jsonl`): `{candle_open_time, interval, bid: {open, high,
  low, close}, ask: {open, high, low, close}, observations}`; one per candle with ≥ 1 observation.
- Compaction state transition per day segment: `raw` → (`raw` + `summary`, transient) →
  `summary`. Condition: segment end ≤ `now − 365 days`. Idempotent.

## 9. Instance lifecycle changes (extends 001 data-model §5)

Allowed transitions added: `Running → Halted`, `Halted → Stopping`, `Halted → Failed`.
`Halted → Running` remains not allowed. Crash detection applies to `Starting | Running |
Stopping | Halted`. Halt reason (persisted in the transition `reason`):
"the audit trail could not be written: <cause> (<path>). No further cycles ran and nothing was
changed. No automatic resume in this version: stop this Instance, fix the cause, and start a new
Instance."

## 10. Cycle runner state (in memory)

| Field | Meaning |
|---|---|
| `running_since` | UTC time the Instance entered Running (closes before it get no record) |
| `last_recorded_close` | newest `candle_close_time` written (dedup) |
| `halted` | bool; once true no cycle runs and no write is attempted |
| `next_seq`, `last_hash` | chain head (loaded from trail tail when reopening a trail) |
