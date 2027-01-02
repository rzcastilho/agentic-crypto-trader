# Data Model: Restart and Recovery (feature 014)

Times are UTC RFC 3339. Money and quantities are `rust_decimal::Decimal` (serialised as strings).
"Append-only, hash-chained" means each line carries `prev` (previous line hash, genesis = 64 zeros)
and `hash = sha256(canonical line without hash)`, as in the 003 trail.

## Files per Instance (`<state>/records/<id>/`)

| File | Status | Format | Purpose |
|------|--------|--------|---------|
| `trail.jsonl` | changed | record format **10** | adds `recovery` entry kind, `order_intent`/`intent_resolved` execution events, new skip reasons |
| `venue.jsonl` | **new** | `VENUE_FORMAT = 1` | Simulated Venue Record (§3) |
| `liveness/<YYYY-MM-DD>.jsonl` | **new** | `LIVENESS_FORMAT = 1` | Liveness ticks (§2) |
| `*.quarantine-<ts>` | **new** | raw bytes | Quarantined Partial Record (§10) |
| `risk_state.json` | changed | format **4** | adds `HaltRule::Unreconciled` |
| `paper_account.json` | unchanged | 1 | derived sidecar, rebuilt from trail when missing |

Instance record `<state>/instances/<id>.json`: schema version **2** (§1). Key lock files
`<state>/instances/keys/<hash>.lock` (empty; lock only).

## 1. Prior Instance State (Instance record v2)

Existing fields kept (`id, exchange, pair, interval, mode, state, transitions, settings,
dashboard_address, created_at, …`). Added:

| Field | Type | Rule |
|-------|------|------|
| `schema_version` | u32 | 2; reader accepts 1 and 2 (v1 → new fields `None`), refuses > 2 |
| `superseded_by` | `Option<InstanceId>` | set once by a fresh start; never cleared; excludes from matching |
| `orderly_stop` | `Option<{at, reason}>` | set when `Stopped` is reached by a normal stop; cleared at next `Starting` |
| `last_liveness_at` | `Option<String>` | written at every state change; ticks live in the liveness log |
| `recovery` | `Option<{summary_record_id, dismissed: bool, unresolved: bool}>` | latest recovery summary pointer |

**Resume key** = `(exchange, pair, interval, mode)`. **Match** = most recent `created_at` among
records with the key and `superseded_by == None`.

**Derived Failed** (list/status, no write): state non-terminal **and** lifecycle lock free **and**
`orderly_stop == None` → shown `Failed`, reason "stopped unexpectedly", `offline_since =
last liveness time` (liveness-log tail, else `last_liveness_at`, else last trail entry time).

State transitions added: `Failed → Starting` (reason "stopped unexpectedly", appended at next
start), `Stopped → Starting` (reason "stopped normally"), `Starting → Running | Halted | Killed`
(after recovery), `Running → Running` with recovery gate (in-process recovery after a liveness
gap; no state change, offline period recorded).

## 2. Liveness Time (liveness log line)

`{v:1, seq:u64, at, mono_ms:u64, run_id:Uuid, state, kind: "tick"|"state_change", prev, hash}`

- Written every 15 s (fixed) while the process runs and at every state change.
- First line of a daily segment chains to the previous segment's last `hash`.
- `run_id` changes per process start (lets recovery tell a restart from a gap).
- Validation: `at` must be ≥ previous `at` on write; reading a tail whose `at` is later than the
  current wall clock → unsure `clock_backwards`.

## 3. Simulated Venue Record (`venue.jsonl`)

Line: `{v:1, seq, at, event, prev, hash}`; `event` one of:

| event | fields |
|-------|--------|
| `accepted` | `client_id, purpose, kind (market/limit/stop/target), side, qty, price?, trigger?` |
| `rejected` | `client_id, violation` |
| `filled` | `client_id, qty, price, fee, simulated_at, partial: bool` |
| `cancelled` | `client_id, reason` |
| `amended` | `client_id, new_qty, new_trigger?` |

Rules: written and `sync_data`'d before the venue returns to the executor. A second `accepted`
for an existing `client_id` is never written; the existing order is returned. Fold of the file =
the `PaperVenue` state (orders by client id). Reconciliation reads only this file plus
offline-period candles as "the account".

## 4. Order Intent and Outcome (trail `execution` events, format 10)

**`order_intent`**: `intent_id (uuid v7 via IdGenerator), client_id, purpose (entry | stop_place
| stop_amend | cancel | exit | manual_close | kill_flatten), side, qty, price?, cycle_id?,
position_id?, cause_record_id, cause_seq:u32, at`.

**`intent_resolved`**: `intent_id, client_id, outcome (placed | rejected | not_placed | filled |
cancelled), venue_order?, resolved_by (executor | recovery), at`.

Rules:
- No venue call without a durable `order_intent`; an entry intent requires its Decision Record
  already stored (FR-006).
- Intent write fails → no request, `HaltRule::Unreconciled{store_unwritable}`, existing
  protection kept.
- An intent without a resolution is "open"; recovery resolves it by `client_id` lookup in the
  venue log: found → outcome from venue; absent → `not_placed`, never retried.

**Persistence boundaries** (SC-003): `B0` before intent · `B1` after intent, before venue · `B2`
after venue write, before outcome · `B3` after outcome.

## 5. Client Identifier

`ClientOrderId::derive(instance_id, cause, purpose, cause_seq)` — existing `act-` + 32 hex
SHA-256 scheme (36 chars). `cause` = Decision Record id (entry), `position_id:stop_rev`
(stop_place/stop_amend), Operator Action id (manual_close, kill_flatten), order client id
(cancel), `position_id:exit_seq` (system exit). Same stored inputs → same id; distinct
operations differ in at least one input.

## 6. Offline Period (trail `recovery/offline_period`)

`{period_id, since, until, duration_s, reason (instance_not_running | asleep_or_suspended |
no_connectivity | stopped_normally), missed_cycles:u64, detected_by (start | liveness_gap |
freshness)}`

- Open while offline: held in memory + shown as "offline since"; written closed when
  reconciliation succeeds. `since` = last liveness time; `until` = reconciliation success.
- Combined case: cycles inside a liveness gap use `asleep_or_suspended`; after waking until
  reconciliation succeeds, `no_connectivity`.

## 7. Skipped Cycle (Decision Record, outcome `skipped`)

Existing Decision Record with `outcome = Skipped` and new `skip_reason` values
`instance_not_running | asleep_or_suspended | no_connectivity | recovery_in_progress`, plus
`candle_close`, `record_id = derive(instance, close_time)`. Aggregate (after 288):
`recovery/skipped_aggregate {count, first_close, last_close, reason}`.

Also: `outcome = Abandoned`, reason `interrupted` for a cycle that has a start but no closing
record. The start is a `cycle_in_flight` file in the records directory holding the cycle's close
time: written when a scheduled cycle starts, removed when its Decision Record is stored. Recovery
finds one left behind, writes the abandoned record under `derive(instance, close_time)` (the id a
skipped record for that close would have, so the close is recorded once), counts skipped closes from
after it, and removes the file.

## 8. Reconciliation Result (trail `recovery/reconciliation`)

`{run_id, attempt:u32, status (consistent | corrected | unexplained | pending_no_connectivity),
resolved_intents[], offline_fills[], protection {action: confirmed|placed|amended|sold, client_id},
cancelled_orphans[], corrections[] (appended correction ids), differences[] {field, records,
venue}}`.

Unexplained = qty/stop/fill difference > pair quantity increment not explained by a recorded fill.

`run_id` attributes an attempt only; it changes per process start (§2), so no recovery effect is
keyed by it. Effects are keyed by values stored before recovery began: offline fill = resting
order client id + candle close time; stop/cancel/exit = §5 client id; skipped record = §7
`record_id`; correction = difference field + venue-log `seq`. A rerun finds and skips them (FR-015).

## 9. Recovery Summary (trail `recovery/summary`)

`{summary_id, run_id, how_stopped, offline_period_ref, state_reached, state_reason,
position_change, fills_found[], protection, orders[], approvals {expired[], cancelled[]},
skipped {total, first, last, individually_recorded}, settings {resumed: bool,
not_applied[] {field, requested, in_force}}, reset_while_down: bool, partial_records[],
unreconciled[], pending[], action_needed: Option<String>, part: 1|2}`.

`how_stopped` is `stopped normally`, `stopped unexpectedly`, or, when the process lived through the
gap, `did not stop: connection lost` or `did not stop: computer asleep or suspended`.

- Part 2 is appended when a pending reconciliation later succeeds.
- Printed form: first four lines fixed (SC-012): `offline:`, `position:`, `state:`,
  `action needed:`.
- Contains no credentials and no balances beyond the Instance's allocation.
- Dismissal is an Operator Action; `unresolved == true` parts cannot be dismissed.

## 10. Quarantined Partial Record (trail `recovery/partial_record_discarded`)

`{store (trail|venue|liveness), quarantine_file, byte_len, last_valid_record_id|seq}`.
Quarantine file content = exact torn bytes; mode 0600.

## 11. Start Choice (Operator Action v4, `start_choice`)

`{choice (resume_previous | start_fresh), how_given (prompt | option), differences[] {field
(allocation | config_profile | strategy_profile), previous, requested}, previous_settings,
requested_settings}`. Also new Operator Actions: `start_fresh {prior_instance?}`,
`rerun_reconciliation {result}`, `dismiss_recovery_summary {summary_id}`.

## 12. Superseded Marker (trail `recovery/superseded`)

`{by: InstanceId, at}` on the prior trail + `Record.superseded_by`. With
`recovery/abandoned_by_fresh_start {position_id, qty, avg_entry, last_price_display}` when a
position was open: realises no P&L, excluded from the new Instance's figures, never closed later.

## 13. Unsure halt (risk_state.json format 4)

`HaltRule::Unreconciled { cause }`, `cause ∈ {state_unreadable, integrity_failed,
intent_unsettled, venue_mismatch, store_unwritable, clock_backwards, unknown_record_kind,
offline_data_unavailable}`, `clears_by = OperatorReconcile`. Reader migrates 1..=3 → 4 unchanged
otherwise. Cleared only by a `rerun_reconciliation` whose result is `consistent|corrected`, or
superseded by a fresh start.

## 14. New alert types (013 closed list)

| type | severity | scope/subject | clears when |
|------|----------|---------------|-------------|
| `instance_recovered` | Info (point event) | instance / summary_id | born resolved |
| `instance_stopped_unexpectedly` | Warning | account / failed instance id | that Instance running again or superseded |
| `unreconciled_state` (existing) | Action required | instance | unsure halt cleared |

## Migration

Records migration `v9 → v10` (trail), record schema `1 → 2`, risk state `3 → 4`: readers accept
old formats; writers write the new; committed fixtures `tests/fixtures/audit/v10/*` generated by
the existing `fixtures-audit` mise task (refuse-overwrite). Legacy Instances: liveness = last
trail entry time; open positions without intent history reconciled against the venue log (or, if
no venue log exists, against `paper_account.json` folded from the trail, written as the initial
venue log snapshot `accepted` lines marked `migrated: true`).
