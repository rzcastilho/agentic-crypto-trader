# Research: Restart and Recovery (feature 014)

All Technical Context unknowns are resolved below. Each item: **Decision**, **Rationale**,
**Alternatives considered**. Existing code facts were read from the repository on 2026-12-30
(`crates/actrader/src/store.rs`, `instance.rs`, `audit/trail.rs`, `execution/paper.rs`,
`execution/client_id.rs`, `clock.rs`, `policy/risk_state.rs`, `cli.rs`).

## R1 — Where the "resume" match is decided and how one start wins

**Decision**: A new `recovery::matcher` scans `<state>/instances/*.json` (existing `Store::list`)
for records with the same `(exchange, pair, interval, mode)`, `superseded_by == None`, and
picks the most recent by `created_at`. The scan and the claim run under a short-lived **key
lock** `<state>/instances/keys/<sha256(key)[..16]>.lock` (std `File::try_lock`, as `store.rs`
already uses). Inside the key lock, the start takes the matched Instance's existing lifecycle
lock (`paths.lock_file(id)`); `WouldBlock` = the Instance is running → exit code 1 with the
running address and the `--fresh` hint. The key lock is dropped as soon as the Instance lock
is held (or a new Instance is reserved), so `--fresh` can still start a second Instance on the
same key while the first runs.

**Rationale**: Kernel locks are released on process death however it dies (FR-002 "stale marker
never blocks"); the existing lifecycle lock already encodes "owned by a process". A separate key
lock closes the race between two simultaneous starts that would both find "not running" and both
create (Edge Case "two start commands at once").

**Alternatives considered**: PID files (stale after crash, PID reuse); holding the key lock for
the life of the process (would forbid the spec-allowed second fresh Instance on a key).

## R2 — Instance record changes (schema version 2)

**Decision**: `store::Record` gains `superseded_by: Option<InstanceId>`, `orderly_stop:
Option<OrderlyStop>` (set when `Stopping → Stopped` completes; cleared on the next start),
`last_liveness_at: Option<String>` (written at every state change), and `recovery:
Option<RecoveryPointer>` (latest summary id, dismissed flag). Reader accepts v1 (all fields
default `None`) and v2; refuses newer. The Instance trail stays the source of truth; these
fields are an index, written atomically like today.

**Rationale**: `list`/`status` must derive Failed + offline-since without folding the trail
(FR-018); matching must skip superseded Instances cheaply (FR-003).

**Alternatives considered**: folding every trail at `start` to find superseded markers (slow with
many Instances); a separate index file (a second source to keep consistent).

## R3 — Liveness storage

**Decision**: A per-Instance append-only, hash-chained **liveness log** in daily segments
`records/<id>/liveness/<YYYY-MM-DD>.jsonl`, one line per tick (every 15 s, fixed) and per state
change: `{v, seq, at, mono_ms, run_id, state, prev, hash}`. The first line of a segment chains to
the previous segment's last hash. Recovery reads only the newest segment's last complete line.
`Record.last_liveness_at` mirrors it at state changes. Legacy Instances (no log) use the time of
the trail's last entry (FR-025, clarification "records created before this feature").

**Rationale**: FR-025 requires liveness records to be append-only and tamper-evident; putting
5,760 ticks/day into the audit trail would bloat `verify`, record views, and folds. ~150 B/line →
≈ 0.9 MB/day/Instance, tail-read in O(1).

**Alternatives considered**: atomically replaced `liveness.json` (not append-only, violates
FR-025); ticks in the trail (bloat, slows SC-002); ticks only at state changes (cannot give an
offline-since within 15 s).

## R4 — Sleep/suspend detection while alive

**Decision**: The liveness task keeps `(prev_wall, prev_mono)` from the injected `Clock`
(`now()`, `monotonic()` already exist; `ManualClock::set_wall/set_monotonic/advance` exist for
tests). On each tick: `dw = wall - prev_wall`, `dm = mono - prev_mono`. If `wall <
last_liveness_at` → **unsure: clock moved backwards** (FR-021). Else if `dw > 30 s` or `dw - dm >
30 s` → offline period begins at `prev_wall`, reason `asleep_or_suspended`, and the in-process
recovery runs (R8). The tick loop uses `tokio::time::interval` with
`MissedTickBehavior::Skip`; tests drive `LivenessMonitor::tick(now, mono)` directly.

**Rationale**: Monotonic-vs-wall comparison is the conventional suspend detector and is exactly
the spec's clarified rule (FR-017). A pure `tick` function makes the 10-minute/15-second test
deterministic.

**Alternatives considered**: OS suspend notifications (platform-specific, untestable hermetically).

## R5 — Simulated venue durable record (venue log)

**Decision**: New `execution::venue_log` wraps `PaperVenue` (which is pure and in-memory today,
with `place/cancel/lookup/restore/apply_fill`). Every venue mutation (accept, reject, fill,
cancel, stop/target rest) is appended to `records/<id>/venue.jsonl` (own format `VENUE_FORMAT =
1`, hash-chained, `write_all` + `sync_data`) **before** the venue's answer is returned to the
executor. On open the log is folded to rebuild the `PaperVenue` (`restore`). Placing an existing
client id returns the existing order (`PlaceOutcome::Existing`) — idempotent (FR-007).

**Rationale**: Without a durable venue record separate from the trail, boundary (c) "request
reached venue, outcome not stored" does not exist and US2/SC-003 cannot be tested (clarify-review
Q1). Separate file → four distinct crash points.

**Alternatives considered**: deriving the venue from the trail's execution entries (collapses
boundaries b/c into one); an in-memory venue rebuilt from market data (cannot tell placed from
not placed).

## R6 — Order intent and outcome; persistence boundaries; client id

**Decision**: Trail format 10 adds two `execution` events: `order_intent` (purpose, side,
quantity, price, cycle/position link, `client_id`, `cause_record_id`, `cause_seq`) appended and
fsynced **before** the venue call, and `intent_resolved` (`placed | rejected | not_placed |
filled | cancelled`, venue order snapshot) after. The executor flow becomes: intent → venue
(venue log write) → outcome. `ClientOrderId::derive` (existing SHA-256 `act-…` scheme) is fed
only stored values: Instance id, purpose, causing record id (Decision Record for entry; position
id + stop revision for stops; Operator Action id for manual close / kill flatten), and the stored
`cause_seq`. A `FaultPlan` extension `crash_at(Boundary, OrderPurpose)` aborts the task at
`BeforeIntent | AfterIntent | AfterVenue | AfterOutcome` for tests (FR-026).

**Rationale**: Constitution II ("persisted before and after every order request"), NFR-4.7.
Reusing the existing derivation keeps ids stable across versions.

**Alternatives considered**: random UUID client ids stored in the intent (also stable once
stored, but not re-derivable for verification; spec mandates derivation from stored values).

## R7 — Torn final record (trail, venue log, liveness log)

**Decision**: Replace `TrailWriter`'s "refuse to reopen a trail with a partial last line"
(test `reopening_refuses_a_trail_with_a_partial_last_line`) with: find the end of the last
complete, chain-verified line; copy bytes after it unchanged to
`<file>.quarantine-<UTC compact ts>` (owner-only, fsynced); `set_len` the store to the last
complete line (removing a never-valid tail is not an edit of a record); append
`recovery/partial_record_discarded {quarantine_file, byte_len, last_valid_record_id}`. Same
helper (`audit::quarantine`) for venue and liveness logs. `verify` reports a quarantine as
information, not tampering; a torn line with no quarantine entry keeps today's
`InterruptedFinalWrite` failure.

**Rationale**: Clarify-review Q3; keeps Constitution VIII (no valid record edited) and lets the
Instance resume.

**Alternatives considered**: keep refusing (no resume after a crash mid-write, breaks FR-009);
leaving the torn bytes and appending after them (breaks line framing).

## R8 — Recovery sequence and placement

**Decision**: `recovery::Recovery::run(&RecoveryInputs) -> RecoveryOutcome` is deterministic,
performs no model call, and is used both at start (state `Starting`) and in-process after a
liveness gap or connectivity loss (cycles gated by a `RecoveryGate` the cycle trigger checks).
Steps in fixed order (FR-011): (1) resolve open intents via venue-log lookup; (2) backfill
offline candles (existing REST backfill in `market::driver`) and replay them through the
existing `fill_model` + `monitor` against resting orders, recording fills at simulated
time/price with the 006 stop/target tie-break; (3) place/amend protective stop to full remaining
quantity (RP-3.1 window; on failure market exit + halt, RP-3.5); (4) cancel orphaned entries
(entry window ended or Approval Request gone); (5) compare position, balances, open orders with
the trail fold; explainable differences get appended corrections, others → unsure. Then pending
approvals → Expired/Cancelled "Instance restarted"; a cycle with no closing record → Decision
Record `abandoned / interrupted`; skipped cycles written (R9); interrupted kill/flatten/manual
close verified through their stored client ids (existing `control::flatten`). Every step's
effects are appended entries keyed by deterministic ids (`recovery_run_id` + step + subject), and
a step whose entry already exists is skipped → restartable (FR-015, SC-011).

**Rationale**: J-9 order, Constitution I/II. Idempotency by "record exists" keeps a second
interrupted recovery from duplicating anything.

**Alternatives considered**: a recovery journal with checkpoints (more state); running
reconciliation after the first cycle (violates FR-010).

## R9 — Missed cycles

**Decision**: `recovery::missed::missed_closes(last_cycle_close, until, interval, grace)` (pure)
lists each candle close after the last cycle that ran whose start time + 004 `CANDLE_GRACE`
(`audit::cycle::LATE_AFTER`) < recovery completion. Each → Decision Record, outcome `Skipped`,
reason one of `instance_not_running | asleep_or_suspended | no_connectivity |
recovery_in_progress`, `skipped_cycle_id = derive(instance, close_time)` (idempotent). First 288
individually, then one `skipped_aggregate {count, first, last}`. A close falling during recovery
is skipped `recovery_in_progress` unless its cycle can still start within grace after recovery
completes.

**Rationale**: FR-016, SC-004; deterministic ids make SC-011 hold.

**Alternatives considered**: one record per offline period (loses per-cycle evidence the spec
requires).

## R10 — "Unsure" halt

**Decision**: New `HaltRule::Unreconciled { cause }` in `policy::risk_state` (format 3 → 4,
reader accepts 1..=4). `ClearsBy::OperatorReconcile`: not cleared by 010 resume (refusal text
names `actrader reconcile`), not by the daily reset. Causes: `state_unreadable`,
`integrity_failed`, `intent_unsettled`, `venue_mismatch`, `store_unwritable`, `clock_backwards`,
`unknown_record_kind`, `offline_data_unavailable`. Raises 013 `UnreconciledState`
(Action-required; existing `unreconciled_run` source field).

**Rationale**: Halts are already persisted policy state that survives restart (FR-013); one more
rule reuses every existing display and refusal path.

**Alternatives considered**: a separate unsure flag on the record (second halt mechanism).

## R11 — Start choice and option spelling

**Decision**: `actrader start` gains `--fresh` (paper only; rejected in other modes with exit 2)
and `--on-difference <resume-previous|start-fresh>` (exactly two values). Differences are
computed only for explicitly passed `--allocation`, `--profile`, `--strategy-profile` against
`SettingsInForce` stored at the stop. Interactive when stdin and stderr are terminals
(`std::io::IsTerminal`); otherwise without `--on-difference` → exit 2, nothing written.
`actrader reconcile <ID>` (new) sends a `ControlAction::Reconcile` through the existing control
inbox; dashboard POST `/instances/{id}/reconcile` and `/instances/{id}/recovery/dismiss` (CSRF,
loopback, existing guard). Each choice is an Operator Action (entry version 4).

**Rationale**: Spec leaves spelling to planning; kebab-case values match existing CLI style
(`--reset-peak`, `--keep-peak`).

**Alternatives considered**: `--resume`/`--fresh` pair (a "resume" flag duplicates the default);
a separate `actrader fresh` command (splits start logic).

## R12 — Sibling "stopped unexpectedly" Warning

**Decision**: Each running Instance's liveness tick (15 s) calls `Store::peek` (no-write lock
probe) for other non-terminal, non-superseded records; one whose lock is free, whose
`orderly_stop` is `None`, and whose `last_liveness_at` (or liveness-log tail) is older than 30 s
→ AlertEvaluator raises `InstanceStoppedUnexpectedly` (Warning) with subject = failed Instance id.
013 dedup in the shared account store yields one episode however many siblings run; it clears
when the failed Instance's lock is held again or `superseded_by` is set.

**Rationale**: FR-020, SC-009; reuses the 013 episode model and account-store lock.

**Alternatives considered**: a supervisor process (out of scope: no service manager).

## R13 — Recovery time budget (60 s)

**Decision**: Budget: open + chain-verify trail from checkpoint (streamed SHA-256) ≤ 10 s for a
30-day trail; fold sidecars (paper_account.json, risk_state.json rebuilt only if missing);
backfill ≤ 3 REST pages for 7 days of 5 m candles (1,000 per page); replay O(candles); write ≤
289 skipped records batched in one fsync group. Connectivity failure: backfill/venue steps
retried with a 20 s overall deadline, after which the Instance reaches Running with entries held
and "reconciliation pending, no connectivity", retrying every 15 s (FR-010). Measured by
`recovery_budget.rs` with a generated 30-day/7-day fixture on `ManualClock` plus a wall-clock
bound assertion.

**Rationale**: SC-002 with margin.

**Alternatives considered**: skipping chain verify at start (violates the integrity-check
requirement of "unsure").

## R14 — Fresh start

**Decision**: `--fresh` reserves a new Instance as today (`OwnedInstance::create`), then on the
prior Instance (if any, not running): appends `recovery/superseded {by}` and, if a position is
open, `recovery/abandoned_by_fresh_start {position_id, qty, last_price_display}` to the prior
trail (under the prior Instance's lifecycle lock, taken briefly), sets `superseded_by` in its
record, and records the `start_fresh` Operator Action on both trails. The new Instance has a new
venue log (new simulated account). Prior closed trades keep counting where earlier features count
that Instance.

**Rationale**: FR-003, Constitution VIII.

**Alternatives considered**: renaming/archiving prior records (violates readability).

## R15 — Dependencies

**Decision**: No new crates. Uses `std::fs::File::try_lock`, `std::io::IsTerminal`, existing
`sha2`, `serde_json`, `time`, `tokio`, `rust_decimal`, `uuid`. `cargo deny` unaffected; rustls
unchanged.

**Rationale**: Constitution V/IX.

**Alternatives considered**: `fs4`/`fd-lock` (std now covers it); `dialoguer` for the prompt
(a two-choice line prompt on stderr is enough).
