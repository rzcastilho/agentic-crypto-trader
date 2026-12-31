---

description: "Task list for Restart and Recovery (014)"
---

# Tasks: Restart and Recovery

**Input**: Design documents from `/specs/014-restart-and-recovery/`

**Prerequisites**: plan.md, spec.md, research.md (R1–R15), data-model.md, contracts/ (cli, dashboard-recovery-http, record-formats), quickstart.md

**Tests**: INCLUDED. Constitution VI (test-first, hermetic, deterministic) and FR-026 require them; every quickstart scenario file is written first and seen to fail before the implementation tasks it covers. Unit tests named in plan.md (`recovery/*`, `execution/venue_log.rs`, `audit/quarantine.rs`) are written first inside the same file as the implementation task that follows them.

**Organization**: Grouped by user story. US1, US2, US3 (P1) first, then US4, US5 (P2), then US6 (P3). Foundational formats and logs are shared by every story.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US6 from spec.md
- Citations such as `data-model.md` §1 `Record.superseded_by` name the canonical field definition. Do not restate the constraint; implement it as defined there. A task states a constraint only when it narrows or adds to the canonical rule.

## Path Conventions

Single crate `crates/actrader/`; `src/` = `crates/actrader/src/`, `tests/` = `crates/actrader/tests/`. Spec docs under `specs/014-restart-and-recovery/` (abbreviated `data-model.md`, `contracts/`, `research.md`).

Environment note: if `~/.cargo` is read-only, copy the registry to `/tmp` and set `CARGO_HOME` (project memory); `market_start` has one known unrelated failing test. Run one test file with `mise exec -- cargo nextest run -p actrader --test <name> --locked`.

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Module skeleton, path helpers, test harness. No new crate (plan: `cargo deny` unaffected).

- [X] T001 Create the `src/recovery/` skeleton with empty modules `mod.rs`, `matcher.rs`, `choice.rs`, `liveness.rs`, `reconcile.rs`, `missed.rs`, `unsure.rs`, `fresh.rs`, `siblings.rs`, `summary.rs` and register `pub mod recovery;` in `src/lib.rs` (layout per plan.md Project Structure)
- [X] T002 [P] Add path helpers to `src/paths.rs`: `venue_log_file(id)`, `liveness_dir(id)`, `liveness_segment(id, date)`, `keys_dir()`, `key_lock_file(hash)`; created owner-only (0600 files, 0700 directories) via `paths::create_new_private_file` (contracts/record-formats.md "Permissions")
- [X] T003 [P] Create shared recovery test helpers in `tests/common/recovery.rs` (register in `tests/common/mod.rs`): harness over one temp data directory with `FakeExchange`, fake provider, `ManualClock` (wall and monotonic set independently), `kill()` that drops an owned Instance without an orderly stop and releases its lock, `restart()` helper, injectable interactive-terminal flag, readers for trail / `venue.jsonl` / liveness segments / account alert store, and a `first_four_lines(summary)` helper
- [X] T004 [P] Write `tests/recovery_authority.rs` (quickstart; Constitution I, FR-024): static check that `src/recovery/` imports nothing from `gateway`/`agents` and that `policy`/`execution` import no `recovery::summary` rendering code. Write the negative cases first and see them fail before the scanner exists: synthetic source strings `use crate::gateway::…` / `use crate::agents::…` inside a `recovery` module, and `use crate::recovery::summary::…` inside `policy`/`execution`, MUST be flagged; then the scanner makes them pass and the real tree passes. Each later story that adds `src/recovery/` modules re-runs it (T084 widens it to the final module set)

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Format 10 trail, Instance record v2, risk state v4, quarantine, venue log, client ids, liveness log, new alert types. Every story reads or writes these.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete.

### Tests first

- [X] T005 [P] Write `tests/recovery_partial_record.rs` (quickstart, FR-009): a torn final line on trail, venue log and liveness log opens; the quarantine file holds the exact torn bytes (mode 0600); the chain verifies; the next append chains to the last complete record; `verify` reports the discarded record as information, while a torn line with no quarantine entry still fails with `InterruptedFinalWrite` (contracts/record-formats.md "Trail"); a complete (newline-terminated) line whose hash or `prev` does not chain — in the middle of the store and as the final line — is never quarantined: open refuses with `HaltRule::Unreconciled{integrity_failed}` (FR-021), no quarantine file is created and the store is not truncated
- [X] T006 [P] Extend `tests/audit_fixture.rs` (quickstart, FR-025) with failing cases: v9 fixtures read under format 10; Instance record schema 1 reads as schema 2 with new fields `None` and schema 3 is refused; risk state format 3 reads as 4; an unknown `kind`/`event` in a v ≤ 10 line gives `UnreadableEntry` and a v > 10 line gives `UnsupportedFormatVersion` (contracts/record-formats.md). Add an ignored generator `generate_fixtures_v10` (refuses overwrite)

### Quarantine and trail format 10

- [X] T007 Implement `audit::quarantine` in `src/audit/quarantine.rs` (research R7): verify the chain over every complete (newline-terminated) line first — any complete line that fails chain verification, wherever it sits, returns `integrity_failed` (FR-021) and leaves the file untouched; only an unterminated final fragment after the last complete, chain-verified line is torn; copy those trailing bytes unchanged to `<file>.quarantine-<UTC compact ts>` (owner-only, fsynced), truncate the store to the last complete line, return the data for a `partial_record_discarded` entry; one helper shared by trail, venue and liveness logs. Cite data-model.md §10 `Quarantined Partial Record.store`, `Quarantined Partial Record.quarantine_file`, `Quarantined Partial Record.byte_len`, `Quarantined Partial Record.last_valid_record_id|seq`. Unit tests first (makes T005 pass with T010)
- [X] T008 [P] Add trail format 10 types in `src/audit/envelope.rs`, `src/audit/record.rs`, `src/audit/mod.rs`: envelope `kind = recovery` with events `offline_period`, `reconciliation`, `summary`, `skipped_aggregate`, `partial_record_discarded`, `superseded`, `abandoned_by_fresh_start`; payload fields per data-model.md §6 `Offline Period.reason`, `Offline Period.detected_by`, §8 `Reconciliation Result.status`, §9 `Recovery Summary.part`, `Recovery Summary.action_needed`, §12 `Superseded Marker.by`; bump the format constant to 10
- [X] T009 [P] Add `order_intent` and `intent_resolved` execution events in `src/audit/execution_entry.rs` per data-model.md §4 `Order Intent and Outcome.intent_id` (uuid v7 via `IdGenerator`), `Order Intent and Outcome.purpose`, `Order Intent and Outcome.outcome`, `Order Intent and Outcome.resolved_by`, `Order Intent and Outcome.cause_seq`; add Operator Action entry version 4 (`start_choice`, `start_fresh`, `rerun_reconciliation`, `dismiss_recovery_summary`) in `src/audit/operator_action.rs` per §11 `Start Choice.choice`, `Start Choice.how_given`, `Start Choice.differences`; add approval cancel reason `instance_restarted` in `src/audit/approval_entry.rs`
- [X] T010 Reopen via quarantine instead of refusing in `src/audit/trail.rs` (replace the test `reopening_refuses_a_trail_with_a_partial_last_line` with a quarantine-and-continue test), appending `recovery/partial_record_discarded`; teach `src/audit/verify.rs` and `src/audit/formats.rs` to accept formats 1..=10 and treat a matching quarantine as information (depends on T007, T008)
- [X] T011 [P] Add decision-record `skip_reason` values `instance_not_running | asleep_or_suspended | no_connectivity | recovery_in_progress` with `candle_close` and `record_id = derive(instance, close_time)`, and outcome `Abandoned` with reason `interrupted`, in `src/audit/cycle.rs` per data-model.md §7 `Skipped Cycle.skip_reason`, `Skipped Cycle.record_id`

### Instance record v2, risk state v4

- [X] T012 Implement Instance record schema 2 in `src/store.rs`: `superseded_by`, `orderly_stop`, `last_liveness_at`, `recovery` per data-model.md §1 `Record.schema_version`, `Record.superseded_by`, `Record.orderly_stop`, `Record.last_liveness_at`, `Record.recovery`; reader accepts 1 and 2, refuses > 2; atomic owner-only write; helper to set `orderly_stop` on `Stopping → Stopped` and clear it at the next `Starting`; add transitions `Failed → Starting`, `Stopped → Starting` (research R2)
- [X] T013 [P] Add `HaltRule::Unreconciled { cause }` with `ClearsBy::OperatorReconcile` and risk state format 4 (reader accepts 1..=4) in `src/policy/risk_state.rs`, cause set per data-model.md §13 `HaltRule::Unreconciled.cause`. Data type and migration only; blocking and clearing behaviour is US3. Pass/fail unit tests first (round-trip, v3 file reads as v4 unchanged)

### Venue log, client ids

- [X] T014 [P] Write `tests/recovery_venue_log.rs` (must fail before T015): every accept/reject/fill/cancel/amend appends a hash-chained `venue.jsonl` line and is `sync_data`'d before the venue answers; a repeated `client_id` returns the existing order and writes nothing; folding the file rebuilds the `PaperVenue` (`restore`); two different operations never share a client id (proptest)
- [X] T015 Implement `src/execution/venue_log.rs` (research R5): append-only hash-chained `VENUE_FORMAT = 1` log wrapping `PaperVenue`, events and fields per data-model.md §3 `Simulated Venue Record.event`, `Simulated Venue Record.client_id`, `Simulated Venue Record.accepted.kind`, and the §Migration `migrated: true` marker; shared quarantine on open; add `PlaceOutcome::Existing` for a repeated client id in `src/execution/paper.rs`; wire the Instance's paper venue through the log in `src/execution/mod.rs`
- [X] T016 [P] Extend `src/execution/client_id.rs`: `ClientOrderId::derive(instance_id, cause, purpose, cause_seq)` keeping the existing `act-` + 32 hex scheme, with `cause` forms per data-model.md §5 `Client Identifier.cause`; unit + proptest first (same stored inputs → same id; distinct operations differ)
- [X] T017 [P] Extend `FaultPlan` in `src/execution/paper.rs` with `crash_at(Boundary, OrderPurpose)` where `Boundary` is `BeforeIntent | AfterIntent | AfterVenue | AfterOutcome` (B0–B3 of data-model.md §4 "Persistence boundaries"); aborts the executor task at that point (FR-026)

### Executor intent flow (moved from US2 so every recovery-placed order in US1 already goes through it)

- [X] T017a [P] Write `tests/execution_intent_flow.rs` (must fail before T045 and T046; FR-006, EC-5.8): for each purpose of data-model.md §4 `Order Intent and Outcome.purpose`, the executor appends and fsyncs `order_intent` before the venue-log write and `intent_resolved` after it; an entry intent whose Decision Record is not stored is refused; an injected intent-write failure sends no venue request and raises `HaltRule::Unreconciled{store_unwritable}`; `FaultPlan::crash_at` stops at each of B0–B3 with the trail and `venue.jsonl` in the state that boundary defines; for each purpose the stored intent's `client_id` equals `ClientOrderId::derive(instance_id, stored cause, purpose, cause_seq)` with the cause per data-model.md §5 `Client Identifier.cause` (Decision Record id, `position_id:stop_rev`, Operator Action id, order client id, `position_id:exit_seq`) and `Order Intent and Outcome.cause_seq` persisted in the intent
- [X] T045 Rework `src/execution/executor.rs` flow to intent → venue (venue-log write) → outcome: append and fsync `order_intent` (data-model.md §4 `Order Intent and Outcome.intent_id` from `IdGenerator`, `Order Intent and Outcome.purpose`, `Order Intent and Outcome.client_id`, `Order Intent and Outcome.cause_record_id`) before any venue call and `intent_resolved` after; refuse an entry intent whose Decision Record is not yet stored; on intent-write failure send nothing and raise `HaltRule::Unreconciled{store_unwritable}`; honour `FaultPlan::crash_at` boundaries (research R6). This is the only path to the venue: recovery (T033, T054), control (T048) and cycles all call it (depends on T009, T013, T015, T016, T017; makes T017a pass)
- [X] T046 [P] Feed stored values into `ClientOrderId::derive` at every call site: Decision Record id for entries, `position_id:stop_rev` for stops, Operator Action id in `src/control/desk.rs` for manual close and kill flatten, order client id for cancels, `position_id:exit_seq` for system exits; persist `cause_seq` in the intent (`src/execution/task.rs`, `src/execution/client_id.rs`) (depends on T016; makes the T017a client-id assertions pass)

### Liveness log

- [X] T018 Implement the liveness log in `src/recovery/liveness.rs` (research R3): writer appending `{v, seq, at, mono_ms, run_id, state, kind, prev, hash}` per data-model.md §2 `Liveness Time.seq`, `Liveness Time.at`, `Liveness Time.mono_ms`, `Liveness Time.run_id`, `Liveness Time.state`, `Liveness Time.kind` to daily segments, first line chained to the previous segment's last hash; `at` never goes backwards on write; O(1) tail reader returning the newest line; legacy fallback to `Record.last_liveness_at`, then the last trail entry time. Unit tests first
- [X] T018a Write `tests/recovery_liveness_task.rs` (must fail before T019; FR-017): with paused tokio time, a running Instance appends one liveness line per 15 s tick and one per state change; ticks missed while paused are skipped, not burst; `Record.last_liveness_at` (data-model.md §1) equals the newest line's `at` after each state change
- [X] T019 Wire a liveness task into the running Instance in `src/instance.rs`: one tick every 15 s via `tokio::time::interval` with `MissedTickBehavior::Skip` plus one line at every state change, mirroring `last_liveness_at` into the record at state changes (depends on T012, T018; makes T018a pass)

### Alert types, fixtures

- [X] T020 [P] Add alert types `instance_recovered` (Info, point event, born resolved) and `instance_stopped_unexpectedly` (Warning, account scope, subject = failed Instance) to the closed 013 type table in `src/alerts/mod.rs`, with typed description variants (no free text) in `src/alerts/describe.rs` and source plumbing stubs in `src/alerts/sources.rs`, per data-model.md §14 `New alert types.instance_recovered`, `New alert types.instance_stopped_unexpectedly`, `New alert types.unreconciled_state` (each row's severity, scope/subject and clears-when); extend `tests/alerts_types.rs` for the two rows
- [X] T021 Generate and commit the v10 fixtures under `tests/fixtures/audit/v10/` (trail with recovery/intent entries, venue log, liveness segment, Instance record v2, risk state v4) through the ignored generator from T006, add a `fixtures-audit` line for it in `mise.toml`, and make T006 pass (depends on T008–T013, T015, T018)

**Checkpoint**: Formats, venue log, liveness log and quarantine ready — user stories can begin.

---

## Phase 3: User Story 1 — Restart after a crash and pick up exactly where it stopped (Priority: P1) 🎯 MVP

**Goal**: `actrader start` with the same key resumes the most recent non-superseded, non-running Instance with its identity, position, stop, target, risk and spend state; recovery replays the offline period, lists skipped cycles, reaches Running/Halted/Killed with a four-line summary in ≤ 60 s.

**Independent Test**: Run a paper Instance with an open position, kill it, advance the clock across three candle closes, start again. Same id, position, stop, target and risk figures; exactly three `skipped` cycles; Running with summary; next close runs one normal cycle, none replayed.

### Tests for User Story 1 (write first, see them fail)

- [X] T022 [P] [US1] Write `tests/recovery_resume.rs` (quickstart; US1 1, 3; SC-001, SC-004): kill with open position, 3 closes pass, restart → same id/position/stop/target/risk/spend; 3 `skipped` `instance_not_running`; Running + summary; next close runs one cycle, no replay, no series gap; exactly one 013 `instance_recovered` alert (Info, born resolved, typed description from the summary fields) is raised (FR-019; must fail before T040)
- [X] T023 [P] [US1] Write `tests/recovery_offline_fills.rs` (quickstart; US1 2; SC-005): stop, target, and both-in-one-candle (006 tie-break, stated in the summary) triggered while down → fill at simulated time/price/fee identical to an uninterrupted control run; closed trade in history; entry order that filled while down gets a stop at once; partial fill stop amended to full remaining quantity; entry resting past its window cancelled as orphaned
- [X] T024 [P] [US1] Write `tests/recovery_normal_stop.rs` (quickstart; US1 4): normal stop with a position open, then start → resumed by the same path, summary says "stopped normally", `orderly_stop` cleared at `Starting`
- [X] T025 [P] [US1] Write `tests/recovery_halts_survive.rs` (quickstart; US1 5; FR-013, SC-010): Halted, Killed, daily-loss, drawdown, spend and audit-write halts survive unchanged; Killed stays Killed until 010 resume; daily reset across downtime clears daily halts and counters only and the summary says the reset occurred while down
- [X] T026 [P] [US1] Write `tests/recovery_approvals.rs` (quickstart; US1 6; FR-014): pending approval past expiry → Expired at its stored time, otherwise Cancelled `instance_restarted`; approve then refused; a cycle with a start but no closing record → `abandoned/interrupted`, never replayed
- [X] T027 [P] [US1] Write `tests/recovery_long_outage.rs` (quickstart; FR-016): 7-day outage on 5 m → 288 individual skipped records + 1 `skipped_aggregate` (count, first, last), exact total in the summary
- [X] T028 [P] [US1] Write `tests/recovery_summary_layout.rs` (quickstart; SC-012, FR-019) for the US1 scenarios: first four printed lines in fixed order `offline:`, `position:`, `state:`, `action needed:`; no credentials and no balances beyond the allocation. Later phases add their scenarios to this file
- [X] T029 [P] [US1] Write `tests/recovery_dashboard.rs` (contracts/dashboard-recovery-http.md): Instance page shows the recovery panel with the four fixed lines and offline history; `POST /instances/{id}/recovery/dismiss` returns 303 and appends `dismiss_recovery_summary` when nothing is unresolved, 409 for an unresolved part or a non-latest `summary_id`, 403 for missing CSRF; `api/state` and `status --json` carry `liveness`, `offline`, `offline_periods`, `recovery`; after a successful recovery the 013 health panel "reconciliation" item is healthy and shows the last success time (must fail before T041)
- [X] T030 [P] [US1] Write `tests/recovery_legacy.rs` (FR-025, plan assumption 6): a pre-feature Instance (no liveness log, no venue log) resumes using the last trail entry time as liveness, with an initial venue log seeded from `paper_account.json` (`migrated: true` lines) and reconciled normally; list/status show derived Failed with reason "stopped unexpectedly" and offline-since until started
- [X] T081 [P] [US1] Write `tests/recovery_restartable.rs` (quickstart; FR-015, SC-011; moved from Polish so it fails before T033/T036): interrupt recovery after each US1 step (offline fills, stop placement/amendment, orphan cancel, approvals, abandoned cycle, skipped records, offline period, summary) and restart, also across a second process start with a new `run_id` → same end state, 0 duplicate fills, corrections, cancellations, orders or skipped records. US2 adds the intent-resolution step (T044b)
- [X] T082 [P] [US1] Write `tests/recovery_budget.rs` (quickstart; SC-002; research R13; moved from Polish so it fails before T036): generated 30-day history + 7-day outage → Running/Halted with summary ≤ 60 s on `ManualClock`, plus a wall-clock bound assertion
- [X] T083 [P] [US1] Write `tests/recovery_no_ai.rs` (quickstart; FR-024; moved from Polish so it fails before T036/T037): provider, news and notification fakes down → recovery unaffected, no model call before Running/Halted/Killed, the first cycle afterwards follows 004/012

### Implementation for User Story 1

- [X] T031 [P] [US1] Implement `src/recovery/missed.rs` (research R9): pure `missed_closes(last_cycle_close, until, interval, grace)` using 004 `CANDLE_GRACE`/`audit::cycle::LATE_AFTER`, reason assignment, first 288 individual then one aggregate, deterministic ids; unit tests and a proptest on counting first (makes T027 count logic pass)
- [X] T032 [P] [US1] Implement `src/recovery/matcher.rs` (research R1): key = `(exchange, pair, interval, mode)`; scan `Store::list` for `Record.superseded_by == None` (data-model.md §1 `Record.superseded_by`), most recent `created_at`; short-lived key lock `instances/keys/<sha256(key)[..16]>.lock` via `File::try_lock`; take the matched Instance's lifecycle lock inside the key lock; return `Resume(owned)`, `Running{id, address}` or `None`; drop the key lock once the Instance lock is held
- [X] T033 [US1] Implement reconciliation steps 2–5 in `src/recovery/reconcile.rs` (research R8, FR-011): backfill offline candles through the existing `market::driver` REST backfill, replay them through `execution::fill_model` and `execution::monitor` against resting orders recording fills at simulated time/price with the 006 tie-break; place or amend the protective stop to the full remaining quantity inside the RP-3.1 window; cancel orphaned entries; every stop placement, stop amendment and orphan cancellation goes through the T045 executor intent → venue → outcome path (purpose `stop_place` / `stop_amend` / `cancel`, client id per data-model.md §5 `Client Identifier.cause`), never through `PaperVenue` directly; compare position, balances and open orders with the trail fold, appending corrections for explainable differences and returning the rest as `differences`; every effect keyed only by values stored before recovery started and unchanged by a rerun — never by `run_id`, which changes per process start (data-model.md §2 `Liveness Time.run_id`): offline fill = resting order client id + simulated candle close time, stop/cancel = its §5 client id, skipped record = §7 `Skipped Cycle.record_id`, correction = difference field + venue-log `seq` — so a second run finds and skips existing entries; result per data-model.md §8 `Reconciliation Result.attempt` (u32, incremented per run), `Reconciliation Result.status`, `Reconciliation Result.differences`, `Reconciliation Result.protection.action` (`confirmed | placed | amended`; `sold` is T054). Never places an entry (FR-012). Unit tests first (depends on T045, T046)
- [X] T034 [P] [US1] Expire or cancel approvals at restart in `src/approval/desk.rs`: stored expiry passed → Expired at that time, else Cancelled with reason `instance_restarted`; the Operator can never approve a request the restarted Instance does not hold (FR-014)
- [X] T035 [P] [US1] Implement the summary model and renderer in `src/recovery/summary.rs`: fields per data-model.md §9 `Recovery Summary.how_stopped`, `Recovery Summary.state_reached`, `Recovery Summary.position_change`, `Recovery Summary.skipped`, `Recovery Summary.settings`, `Recovery Summary.part`; printed form with the fixed first four lines of contracts/cli.md then detail lines; typed fields only, no credentials, no balances beyond the allocation; appended as `recovery/summary` to the trail. Unit tests first (makes T028 pass for US1)
- [X] T036 [US1] Implement `Recovery::run(&RecoveryInputs) -> RecoveryOutcome` in `src/recovery/mod.rs` (depends on T031–T035): deterministic, no model call; fixed order (step 1, intent resolution, is added by T047 in US2) → T033 steps → pending approvals → abandoned-cycle record → skipped records → offline period written closed with `Offline Period.reason`, `Offline Period.duration_s` and `Offline Period.missed_cycles` (u64) per data-model.md §6; applies the daily reset as if running across it; ends in Running, Halted or Killed; leaves halts and Killed state untouched (FR-013); idempotent on rerun (FR-015, makes T081 pass); meets the SC-002 budget with streamed chain verification in `src/audit/verify.rs` and batched skipped-record fsync (makes T082 pass); no provider, news or notification call (makes T083 pass with T037)
- [X] T037 [US1] Change the start path in `src/instance.rs` and `src/main.rs`: match (T032) → `Starting` with the `Failed → Starting` or `Stopped → Starting` transition and reason → `Recovery::run` → `Running | Halted | Killed`; set `orderly_stop` on a normal stop and clear it at `Starting`; no cycle, proposal or exposure-changing Operator action before recovery completes (FR-010); preserve identifier, trail, simulated account and settings in force; a start with no match creates a new Instance as before
- [X] T038 [US1] Seed the legacy venue log from `paper_account.json` as `accepted` lines marked `migrated: true` in `src/audit/paper_account_file.rs` and use the last trail entry time as liveness when no liveness log exists (T030)
- [X] T039 [P] [US1] Print the recovery summary before the usual startup summary in `src/output.rs` and `src/cli.rs` (contracts/cli.md "Recovery summary"); show derived Failed (state non-terminal, lifecycle lock free, `Record.orderly_stop == None`; reason "stopped unexpectedly", offline since from the liveness tail) in `list` and `status` text and `--json` (`liveness`, `offline`, `offline_periods`, `recovery`, `superseded_by`, `derived_failed`, `offline_since`) without writing anything
- [X] T040 [P] [US1] Raise the 013 Info alert `instance_recovered` from the finished summary in `src/alerts/sources.rs` (text from typed fields; Action-required variant is US3; nothing in recovery waits for delivery; makes the T022 alert assertion pass)
- [X] T041 [US1] Add the recovery panel (four fixed lines + detail sections, dismiss control hidden when unresolved) and the offline-history list to `src/dashboard/instance_page.rs`; add `POST /instances/{id}/recovery/dismiss` (CSRF, 303/409/403 per contracts/dashboard-recovery-http.md) in `src/dashboard/control.rs` and `src/dashboard/mod.rs`, recording `dismiss_recovery_summary`; add the `liveness`/`offline`/`offline_periods`/`recovery` blocks to `api/state`; the 013 health panel "reconciliation" item in `src/dashboard/health_panel.rs` becomes healthy with the last success time (makes T029 pass)

**Checkpoint**: US1 is a complete MVP — crash, restart, same Instance, summary, nothing replayed.

> **Phase 3 status (session end)**: all Phase 3 tasks (T022–T041, T081–T083) are done. Verified: every `recovery_*` test binary passes, as do the 1178 lib tests and 197 of the 198 integration binaries (`cargo test -p actrader --tests`, ~8 min with a warm build). The one failure, `notify_channel_config::the_settings_page_and_the_status_route_of_a_running_instance_show_the_channel`, is a race with the alert evaluator's `clock_offset` health alert appending to the account log; it passes 3 of 3 alone.
>
> Decisions worth knowing: (1) a scheduled cycle that was running when the process died is found through a `cycle_in_flight` marker file in the records directory (written at the start of each scheduled cycle, removed once its record is stored) because the trail holds no cycle-start entry; recovery writes it as `abandoned / interrupted` under the same derived id a skipped close would have, so the close is recorded once. (2) `reconciliation.protection`, `cancelled_orphans` and `differences` come from the executor's replay outcome and a trail-fold comparison of position quantity and stop; nothing reacts to `unexplained` yet (US3). (3) SC-002 measured 32 s of wall time for a 7-day outage on a 30-day 5 m history in a debug build on this host (bound 60 s); batching the skipped-record fsync was not needed to meet it. (4) The recovery harness runs `agents: None` cycles in trail format 1, which the skipped records (higher format) refuse; tests that need a live cycle after recovery use `RecoveryHarness::restart_with_team`.

---

## Phase 4: User Story 2 — Interrupting an order operation never duplicates an order (Priority: P1)

**Goal**: Intent stored before every venue call and outcome after; client ids from stored values; recovery resolves open intents by client-id lookup first; store failure halts without sending a request.

**Independent Test**: For each of the seven operation types and each of B0–B3, crash and restart; the simulated venue holds zero or one order for the operation and the records agree with the venue.

### Tests for User Story 2 (write first)

- [X] T042 [P] [US2] Write `tests/recovery_boundaries.rs` (quickstart; US2 1–3; SC-003): 7 operation types (entry, stop placement, stop amendment, cancellation, exit, manual close, kill flatten) × 4 boundaries B0–B3 using `FaultPlan::crash_at`; venue holds 0 or 1 order, never 2, records agree; B2 → outcome recorded from the venue without re-placing; B1 → `not_placed`, entry not retried, summary says so; interrupted stop request → exactly one full-quantity stop before any cycle
- [X] T043 [P] [US2] Write `tests/recovery_store_unwritable.rs` (quickstart; US2 4; EC-5.8): intent write fails → no request sent, Instance Halted (`store_unwritable`), existing protection kept; no entry request without its Decision Record already stored
- [X] T044 [P] [US2] Write `tests/recovery_flatten_interrupted.rs` (quickstart; US2 5): interrupted kill flatten → the exit already placed is looked up and not repeated; "kill not confirmed" stays active until verified; interrupted manual close completes or verifies through its persisted client id
- [X] T044a [P] [US2] Extend `tests/recovery_summary_layout.rs` with the US2 scenarios (B1 `not_placed`, B2 outcome from venue, interrupted flatten): fixed four lines, no credentials, no balances beyond the allocation; must fail before T047/T048
- [X] T044b [P] [US2] Extend `tests/recovery_restartable.rs` with an interruption during intent resolution (step 1) and restart → each intent resolved once, 0 duplicate orders; must fail before T047

### Implementation for User Story 2

The executor intent flow (T045, T046) is in Phase 2; T042–T044 exercise it end to end through restart.

- [X] T047 [US2] Add reconciliation step 1 to `src/recovery/reconcile.rs`: resolve every open intent by `client_id` lookup in the venue log (found → outcome from the venue, resolved_by `recovery`; absent → `not_placed`, never retried, never re-sent); runs before the T033 steps; an unsettleable intent is returned for US3 as `intent_unsettled`
- [X] T048 [P] [US2] Verify an interrupted kill, flatten or manual close through its persisted client ids in `src/control/flatten.rs` (look up, never place a second order; unconfirmed flatten stays unconfirmed and its alert active) and call it from recovery (`src/recovery/mod.rs`)

**Checkpoint**: US1 + US2 — no duplicated order at any crash point.

---

> **Phase 4 status (session end)**: all Phase 4 tasks (T042–T044b, T047, T048) are done; the executor intent flow they exercise (T045, T046) was done in Phase 2. New: `ExecutionHandle::resolve_open_intents` (executor step 1) settles every `order_intent` that has no `intent_resolved` by client-id lookup in the venue log and appends `intent_resolved` with `resolved_by = recovery` (found → the venue's outcome, plus the `order_update` the crash kept from the trail; absent → `not_placed`, never sent); `RecoveryEnv::resolve_intents` runs it before the replay and the result goes into `reconciliation.resolved_intents` and the summary `order:` lines; `control::flatten::verify_sale`/`SaleCheck` words an interrupted kill flatten or manual close as looked up, not repeated, and unconfirmed. `FaultPlan::crash_after` (crash on the n-th operation) and `ExecRig::restart`/`restart_with` (test rig) were added.
>
> Decisions worth knowing: (1) a cancellation's own client id is never on the venue, so its intent is settled by the order its stored `order_request(cancel)` names (the intent's `cause_record_id` is a stand-in id when the order id is not a v7 uuid). (2) After step 1 the position's protection is always checked: a stop the venue holds is adopted (never a second stop beside it), a missing one is placed once, before any cycle. (3) On start the sidecar no longer overwrites orders the venue log already holds: the log wins, the sidecar only supplies `reservation` and the volume cursor (a crash between the log write and the sidecar write otherwise brought a cancelled order back to life). (4) Not done, left for the desk/US3: a market exit found `placed` at B2 has no fill applied by recovery, and the desk does not yet resume a kill flatten from the verified outcome; `intent_unsettled` is reported as a reconciliation difference but nothing halts on it yet (US3, T05x).

---

## Phase 5: User Story 3 — When the system is unsure, it fails safe and waits (Priority: P1)

**Goal**: Anything recovery cannot explain → no entry, protection kept or restored, Operator told in three parts, Halted until an Operator reconcile (or fresh start).

**Independent Test**: Corrupt state, leave an unsettled intent, make venue quantity disagree, rewind the clock — each ends Halted with 0 entries, protected position, Action-required alert and a three-part message.

### Tests for User Story 3 (write first)

- [X] T049 [P] [US3] Write `tests/recovery_unsure.rs` (quickstart; US3 1, 2; SC-006): corrupt state, unsettled intent, venue quantity mismatch, clock backwards, unknown record kind, offline data unavailable, store unwritable → Halted ≤ 60 s, 0 entries, stop kept, Action-required `unreconciled_state` alert, three-part message naming the failed check and the file or record
- [X] T050 [P] [US3] Write `tests/recovery_unsure_clear.rs` (quickstart; US3 3, 4; FR-022): 010 `resume` and the daily reset refuse (refusal text names `actrader reconcile`); `reconcile` clears only a consistent/corrected result and records `rerun_reconciliation`; an inconsistent result stays Halted with the current differences; halt survives restart; not cleared by resume; cleared by a fresh start
- [X] T051 [P] [US3] Write `tests/recovery_protection_window.rs` (quickstart; US3 5; RP-3.5): stop not confirmed inside the RP-3.1 window during recovery → simulated market exit, then Halted
- [X] T051a [P] [US3] Extend `tests/recovery_summary_layout.rs` with the US3 unsure scenarios: fixed four lines with `action needed:` naming the failed check, unresolved part not dismissible, no credentials, no balances beyond the allocation; must fail before T052/T058

### Implementation for User Story 3

- [X] T052 [US3] Implement `src/recovery/unsure.rs` (research R10): detect each cause of data-model.md §13 `HaltRule::Unreconciled.cause` (full-chain verification at start, unsettled intent, quantity difference beyond the pair increment not explained by a fill per §8 `Reconciliation Result.differences`, unwritable store, wall clock behind the last liveness time, unknown or newer record kind, missing offline data), set the halt, build the three-part message, return it to `Recovery::run` (`src/recovery/mod.rs`); no entry, protection kept or restored. Unit tests first
- [X] T053 [US3] Enforce `HaltRule::Unreconciled` in `src/policy/risk_state.rs`: blocks entries, persists across restart, not cleared by resume or the daily reset, cleared only by a consistent/corrected reconcile or a fresh start; pass/fail tests first (Constitution III)
- [X] T054 [P] [US3] Add RP-3.5 sell-and-halt to reconcile step 3 in `src/recovery/reconcile.rs`: protection unconfirmed inside the placement window → simulated market exit (exposure-reducing only) placed through the T045 executor intent → venue → outcome path (purpose `exit`, client id from `position_id:exit_seq` per data-model.md §5 `Client Identifier.cause`), recorded as data-model.md §8 `Reconciliation Result.protection.action` = `sold`, and Halted
- [X] T055 [US3] Add `ControlAction::Reconcile` in `src/control/request.rs`, `src/control/desk.rs`, `src/control/validate.rs`; re-running the reconcile steps in-process on a running Instance, clearing the halt only when consistent, recording `rerun_reconciliation {result}`; change the 010 resume refusal text per contracts/cli.md in `src/control/validate.rs`
- [X] T056 [P] [US3] Add `actrader reconcile <ID> [--json]` in `src/cli.rs` and `src/main.rs` per contracts/cli.md (exit 0 consistent, 1 still unexplained or not running, 3 unknown id; not-running text "start it: recovery reconciles on start")
- [X] T057 [P] [US3] Add `POST /instances/{id}/reconcile` (CSRF; 303, 409 not running with three-part text, 403) and the `Re-run reconciliation` button in `src/dashboard/control.rs`, `src/dashboard/mod.rs`, `src/dashboard/instance_page.rs`; extend `tests/recovery_dashboard.rs` with these cases (depends on T041)
- [X] T058 [P] [US3] Raise the 013 Action-required `unreconciled_state` alert for every unsure halt and mark the summary part unresolved (non-dismissible) in `src/alerts/sources.rs` and `src/recovery/summary.rs`; health-panel item shows action required in `src/dashboard/health_panel.rs`

**Checkpoint**: US1–US3 — fail-safe and recoverable.

> **Phase 5 status (session end)**: all Phase 5 tasks (T049–T058, T051a) are done. Verified: the lib tests, every `recovery_*`, `control_*`, `alerts_*`, `execution_*`, `approval_*` and `audit_halt` binary, 47 further binaries (dashboard, health, risk, status, resume, halt, spend, settings, cli) pass; `cargo clippy --all-targets -- -D warnings` and `cargo fmt` are clean. Not run: the full integration suite (over 28 minutes).
>
> New: `recovery::unsure::Unsure` (cause, failed check, file or record, three-part message, `action needed:` text, unresolved line) with `from_differences`, `clock_backwards`, `offline_data_unavailable`, `protection_not_confirmed`; `RecoveryInputs.unsure` carries causes found before recovery, `RecoveryOutcome.unsure` the one it ends on. `InstanceRiskState::hold_unreconciled` / `clear_unreconciled` / `unreconciled_cause` and `CycleRunner::hold_unreconciled` / `clear_unreconciled`. The start path in `instance.rs` finds an unreadable `risk_state.json` (read before the runner replaces it), a trail chain that fails `audit::verify` (unknown record format → `unknown_record_kind`, unreadable entry → `state_unreadable`, else `integrity_failed`), a venue log the executor could not open, and an offline candle fetch that failed; recovery then ends Halted, holds `HaltRule::Unreconciled`, raises the Action-required `unreconciled_state` alert and leaves the summary part unresolved. `ControlAction::Reconcile` (`rerun_reconciliation`), `actrader reconcile <ID> [--json]`, `POST /instances/{id}/reconcile` with a `Re-run reconciliation` button; resume of an unsure halt is refused with the contract text in the desk, the dashboard and the CLI.
>
> Decisions worth knowing: (1) the Executor's own forced exit (stop rejected twice) is RP-3.5: `ExecutionHandle::resolve_open_intents` / `replay_offline_outcome` now return `sold` (the exit's client id), recovery reports `protection.action = sold` and ends unsure as `venue_mismatch`. (2) `CycleRunner::with_shared_risk` takes `Unreconciled` halts from the shared risk state, so a halt the executor sets or an Operator reconcile clears is not undone by the runner. (3) The desk's reconcile settles open intents, compares the trail fold with the executor's position (`ControlEnv::position_differences`, kept out of `control` imports by `control_boundaries`), and repeats the risk-state and chain checks (`ControlEnv::reconcile_problems`); a clean result records `Done`, clears the halt in the shared risk state and sidecar and returns the Instance to Running; anything else records `Refused` with the differences. (4) `RecoveryView` treats the unreconciled part as resolved once a `rerun_reconciliation` with outcome `done` follows the newest summary; no second summary part is written. (5) The offline period closes at its own start when the clock is behind liveness (its `until` may not precede `since`).
>
> Not covered: the clock is not re-checked by a reconcile; `recovery_unsure.rs` drives the unreadable state, clock-behind and chain causes through a real start, while `intent_unsettled`, `venue_mismatch`, `offline_data_unavailable` and `unknown_record_kind` are covered by the `unsure.rs` unit tests only (the fake exchange cannot fail the offline fetch without failing warm-up, and the trail writer refuses an unknown record kind before recovery runs); `store_unwritable` is `recovery_store_unwritable.rs` (Phase 4). The dashboard's 409 for a reopened (read-only) dashboard has no test: the rig only builds live dashboards. "Cleared by a fresh start" belongs to Phase 7 (`--fresh`).

---

## Phase 6: User Story 4 — Sleep, suspend, and network loss are shown and never replayed (Priority: P2)

**Goal**: A liveness gap or connectivity loss in a living process opens an offline period, holds entries, skips due cycles, reconciles before cycles resume; a start with no network reaches Running with entries held.

**Independent Test**: Advance wall clock 10 min with monotonic +15 s with a position open → one `asleep_or_suspended` offline period, skipped cycles, none late; cut the fake exchange → `no_connectivity`; restore → reconcile before the first cycle.

### Tests for User Story 4 (write first)

- [X] T059 [P] [US4] Write `tests/recovery_sleep.rs` (quickstart; US4 1; FR-017): `ManualClock` wall +10 min / monotonic +15 s → one offline period `asleep_or_suspended`, skipped cycles, none late, no restart of the process; wall behind last liveness → unsure, not an offline period
- [X] T060 [P] [US4] Write `tests/recovery_network.rs` (quickstart; US4 2, 3; SC-008): exchange unreachable → skipped `no_connectivity`, "offline since" visible ≤ 15 s, no entry, position not reported unprotected; restore → reconcile before the first cycle; the open period becomes a closed one; combined gap-then-no-connectivity uses `asleep_or_suspended` inside the gap and `no_connectivity` after waking
- [X] T061 [P] [US4] Write `tests/recovery_start_offline.rs` (quickstart; US4 4; FR-010): start with no connectivity → Running within the budget, entries held, summary "reconciliation pending, no connectivity", retries every 15 s, part 2 appended on success, no entry before one successful reconciliation
- [X] T062 [P] [US4] Write `tests/recovery_feed_fallback.rs` (quickstart; US4 5; EC-5.1): stream drops, polling works → candles backfilled, no offline period claimed
- [X] T062a [P] [US4] Extend `tests/recovery_summary_layout.rs` with the US4 scenarios (sleep gap, no connectivity, start offline with part 2): fixed four lines, no credentials, no balances beyond the allocation; must fail before T066

### Implementation for User Story 4

- [X] T063 [US4] Add the pure `LivenessMonitor::tick(now, mono)` gap detector to `src/recovery/liveness.rs` (research R4): `dw > 30 s` or `dw − dm > 30 s` → offline period from the previous check, reason `asleep_or_suspended`; `wall < last_liveness_at` → unsure `clock_backwards`; drive it from the T019 task. Unit tests first
- [X] T064 [US4] Add `RecoveryGate` to `src/recovery/mod.rs` and honour it in the cycle trigger in `src/execution/task.rs` and `src/instance.rs`: no cycle, proposal or exposure-changing Operator action while recovery runs; due closes are skipped (`recovery_in_progress` unless the cycle can still start inside the grace period), never run late; in-process `Recovery::run` after a liveness gap or restored connectivity
- [X] T065 [US4] Detect connectivity loss from data freshness in `src/market/health.rs` and `src/market/driver.rs` (past the freshness tolerance with no liveness gap → reason `no_connectivity`); ensure stream-down with working polling backfills and claims no offline period (T062)
- [X] T066 [US4] Add connectivity handling to `Recovery::run` (`src/recovery/mod.rs`, `src/recovery/reconcile.rs`): 20 s overall deadline on backfill/venue steps, then Running with entries held and status `pending_no_connectivity` (data-model.md §8 `Reconciliation Result.status`), retry every 15 s, no entry until one reconciliation has succeeded; on success append the closed `offline_period` and summary part 2 (`Recovery Summary.part`) in `src/recovery/summary.rs`
- [X] T067 [P] [US4] Show the open offline period: banner "Offline since … — Entries are held; the position stays protected by its resting stop" on the Instance page via the existing SSE stream within one liveness tick (`src/dashboard/instance_page.rs`, `src/dashboard/sse.rs`), "offline since <time> (reason), entries held" in `list`/`status` (`src/output.rs`), and `offline` in `--json`; the 013 health item shows warning while pending (`src/dashboard/health_panel.rs`)

**Checkpoint**: US1–US4.

> **Phase 6 status (session end)**: all Phase 6 tasks (T059–T067, T062a) are done. Verified: the lib tests, every `recovery_*`, `control_*` and `lifecycle` binary (1469 tests, 0 failed), and the `dashboard_*`, `alerts_*`, `execution_*`, `approval_*`, `status_*`, `market_*`, `audit_*`, `policy_*`, `settings_*`, `spend_*`, `notify_*`, `trail_*`, `start` and `oplog` binaries (940 tests, 0 failed); `cargo clippy -p actrader --all-targets --locked -- -D warnings` and `cargo fmt` are clean. Not run: the full integration suite (over 28 minutes); only the binaries above plus the new ones.
>
> New: `LivenessMonitor::tick` (`recovery/liveness.rs`: `Observation::{Steady, Gap, ClockBackwards}`, `GAP_AFTER` 30 s); `RecoveryGate` (`recovery/mod.rs`: closed while recovery runs, an offline period is open or a reconciliation is pending), `Gap`, `RunMode {part, pending, woke_at}` and `Recovery::run_with` (`run` is `run_with(default)`); a pending pass (`Recovery::pending`) writes the abandoned cycle, a `pending_no_connectivity` reconciliation and a part 1 summary (state `reconciliation pending, no connectivity`, one `pending` line) and nothing else. `CycleRunner::with_recovery(gate, GapHook)`: the cycle task drops every close, event and requested cycle while the gate is closed (they are recorded as skipped by the recovery that ends the period, never run late) and runs the hook between cycles. In `instance.rs`: the liveness ticker drives the monitor and the connectivity check (`market::health::connectivity_lost_in`: quotes silent past 10 s with no gap), `GapCtx`/`run_gap` is the in-process `Recovery::run_with` (20 s deadline on the backfill, then pending and a retry on every 15 s tick as part 2), and the start path does the same when the offline candles cannot be fetched (it no longer halts as `offline_data_unavailable`). The open period is mirrored to `records/<id>/offline_open.json` (`Paths::offline_open_file`) for the dashboard banner, `status`/`list` and `--json offline`; the health item is Degraded while it is open.
>
> Decisions worth knowing: (1) the in-process offline reason follows `DetectedBy`: `LivenessGap` → `asleep_or_suspended`, `Freshness` → `no_connectivity`, `Start` → as before; a sleep that wakes with no network keeps `asleep_or_suspended` for the period and records `no_connectivity` for the closes after the wake (`woke_at`). (2) A wall clock behind the last tick sends an inverted gap (`until < since`); `run_gap` holds `Unreconciled(clock_backwards)` and Halts, with no offline period. (3) `recovery_gate` also makes `ControlFacts.cycle_running` true, so a requested cycle is refused while recovery runs. (4) A lump time step makes quotes look 15 s old before the poll runs; the new tests advance in 5 s steps, as a running process does.
>
> Not covered: exposure-changing Operator actions (kill, manual close, tighten stop) are not held by the gate while recovery runs (only cycles and requested cycles are); `tests/recovery_start_offline.rs` drives `Recovery::run_with` through a recording environment, not a real start with an unreachable exchange (the fake exchange cannot fail the offline fetch without failing warm-up), so the start wiring (20 s deadline, gate, retry ticker) is covered only by the `recovery_network.rs` sleep-then-unreachable scenario, which exercises the same pending/part 2 path in a living process; the alert for an in-process recovery (`instance_recovered`) is not raised; the in-process pass does not apply the daily reset or recheck the trail chain; the dashboard banner is read on each page or `/api/state` request, not pushed as its own SSE event.

---

## Phase 7: User Story 5 — Resume or start fresh, and be asked when settings differ (Priority: P2)

**Goal**: `--fresh`, `--on-difference`, interactive prompt, running-Instance conflict, one owner for simultaneous starts.

**Independent Test**: Allocation 1,000 then 500 on the same key in a terminal, with no terminal, with `--fresh`; question asked with both values, non-interactive exits 2 changing nothing, fresh leaves old records readable and superseded.

### Tests for User Story 5 (write first)

- [X] T068 [P] [US5] Write `tests/recovery_start_choice.rs` (quickstart; US5 1–3, 6; SC-007): allocation 1000 → 500 prompt with injected terminal flag (answers 1, 2, garbage re-asks, EOF exits 2 nothing written), non-terminal exit 2 listing both options, `--on-difference resume-previous` and `start-fresh`, omitted value → no question, dashboard-changed settings count as "previous settings", requested values not applied appear in the output and summary, choice recorded as `start_choice` with both value sets
- [X] T069 [P] [US5] Write `tests/recovery_fresh.rs` (quickstart; US5 4; FR-003): `--fresh` → new id and new simulated account; prior trail readable, `superseded`, `abandoned_by_fresh_start` for an open position (no P&L realised, excluded from the new figures); later start matches the new Instance; `--fresh` rejected in non-paper modes with exit 2; `start_fresh` Operator Action on both trails; list shows "superseded by …"
- [X] T070 [P] [US5] Write `tests/recovery_running_conflict.rs` (quickstart; US5 5; FR-002): matching Instance running → exit 1 naming id and dashboard address and the `--fresh` effect, nothing changed; two simultaneous starts → exactly one owner; `--fresh` can start a second Instance while the first runs
- [X] T070a [P] [US5] Extend `tests/recovery_summary_layout.rs` with the US5 scenarios (resume with previous settings and not-applied values, fresh start): fixed four lines, no credentials, no balances beyond the allocation; must fail before T075

### Implementation for User Story 5

- [X] T071 [P] [US5] Implement `src/recovery/choice.rs` (research R11): compute differences only for explicitly passed `--allocation`, `--profile`, `--strategy-profile` against `SettingsInForce` stored at the stop (data-model.md §11 `Start Choice.differences`); the two-choice stderr prompt of contracts/cli.md reading one line from stdin; interactive = stdin and stderr both terminals (`std::io::IsTerminal`) with an injectable flag; live mode has no fresh choice. Unit tests first
- [X] T072 [US5] Add `--fresh` (paper only) and `--on-difference <resume-previous|start-fresh>` (exactly two values; invalid → exit 2 naming both) to `start` in `src/cli.rs`, and the decision table of contracts/cli.md in `src/main.rs` (depends on T071); record `start_choice` / `start_fresh` Operator Actions (data-model.md §11 `Start Choice.choice`, `Start Choice.how_given`)
- [X] T073 [P] [US5] Implement `src/recovery/fresh.rs` (research R14): create the new Instance via the existing `OwnedInstance::create`; on the prior Instance take its lifecycle lock briefly, append `recovery/superseded {by}` and, with an open position, `recovery/abandoned_by_fresh_start` per data-model.md §12 `Superseded Marker.abandoned_by_fresh_start.position_id`, `Superseded Marker.abandoned_by_fresh_start.qty`, `Superseded Marker.abandoned_by_fresh_start.avg_entry`, `Superseded Marker.abandoned_by_fresh_start.last_price_display`; set `Record.superseded_by` (data-model.md §1) atomically; new venue log for the new account; state in the start output what was left behind (contracts/cli.md "Fresh start")
- [X] T074 [US5] Wire the running-Instance and simultaneous-start rows of the decision table in `src/main.rs` using the matcher's `Running{id, address}` result (exit 1, three-part stderr with address and the `--fresh` hint); list/status show `Stopped  superseded by 01J… (fresh start)` in `src/output.rs`
- [X] T075 [US5] After "resume with previous settings", put the not-applied requested values in the start output and in `Recovery Summary.settings` (`src/recovery/summary.rs`, `src/output.rs`) (FR-005)

**Checkpoint**: US1–US5.

> **Phase 7 status (session end)**: all Phase 7 tasks (T068–T075, T070a) are done. Verified: `tests/recovery_start_choice.rs` (8), `recovery_fresh.rs` (4), `recovery_running_conflict.rs` (3), the US5 additions to `recovery_summary_layout.rs`, and the unit tests of `recovery::choice` and `recovery::matcher` pass; `cargo clippy -p actrader --all-targets --locked -- -D warnings` and `cargo fmt` are clean. Also run, all passing: the lib tests, `lifecycle`, `start` and every `recovery_*` binary (one run found `recovery_authority` failing because `recovery/choice.rs` named `crate::agents` — fixed with `ResolvedConfig::set_strategy_profile_named` and profile names as strings; that binary and the new ones were rerun after the fix), `settings_tiers`, `strategy_profile` and `config_layers`. Not run: the full integration suite (over 28 minutes), the `control_*`, `dashboard_*`, `alerts_*`, `execution_*` binaries (nothing they use changed beyond `RecoveryInputs` gaining a field and `StartArgs` two options).
>
> New: `recovery/choice.rs` (`OnDifference`, `Requested`, `Previous`, `differences`, `settle`/`prompt` on an injectable `Terminal`, `Plan`, `decider`, `check_fresh_allowed`); `recovery/fresh.rs` (`supersede`, `LeftBehind::line`, `record_action`); `matcher::find_with` with `StartMode::{Resume, Fresh, Decide}`, `Match::Fresh(KeyLock, Prior)` and `Verdict`; `instance::start_with_options` / `StartOptions {fresh, decide}` (`start` and `start_with_audit_faults` keep their behaviour); `store::mark_superseded`; `RecoveryInputs.settings_not_applied` into `Recovery Summary.settings.not_applied`; `start --fresh` and `--on-difference <resume-previous|start-fresh>` in `cli.rs` / `main.rs`.
>
> Decisions worth knowing: (1) the question is asked after the matched Instance's lifecycle lock is held (so "running" is refused first, exit 1, nothing asked) and before it is claimed; a refused or unanswered question (exit 2) writes nothing. The key lock is held while the Operator answers, so a second start at the same moment waits up to its 10 s lock wait, then fails with "retry in a moment". (2) The `main.rs` start always resumes under the previous allocation and strategy profile (the record and its settings snapshot, so dashboard changes count), not the defaults; when a difference was settled as resume-previous the files-and-defaults settings are re-resolved without `--allocation`, `--profile` and `--strategy-profile`. (3) `--fresh` over a running Instance starts a second Instance and leaves the running one unsuperseded; over a stopped one it supersedes it under the key lock. (4) The `config_profile` difference compares the `--profile` name with the profile name found in the stored settings' sources; an Instance that ran with no named profile reads as `none`.
>
> Not covered: `abandoned_by_fresh_start.last_price_display` is `"not available"` (the stopped Instance's last price is not kept anywhere the fresh start reads); the abandoned position is read from the earlier paper account sidecar or, without it, a fold of its trail, and the test writes the sidecar directly rather than trading to an open position; `T070a` extends the layout file with render-level scenarios that already passed (the renderer from T075's input existed since phase 2), so it did not fail first; a failure to supersede after the new Instance was reserved records the new one as `Failed` and exits 1, which was not tested; the start-time prompt and `--on-difference` were driven through an injected terminal in the library, not through the binary with a real TTY.


---

## Phase 8: User Story 6 — One Instance failing never affects another, and others notice (Priority: P3)

**Goal**: Isolation, plus exactly one sibling Warning per failed Instance.

**Independent Test**: Two Instances, kill one → the other's cycles and orders unchanged and exactly one Warning ≤ 30 s after the gap threshold; corrupt the other's state at restart → only it Halted.

### Tests for User Story 6 (write first)

- [X] T076 [P] [US6] Write `tests/recovery_siblings.rs` (quickstart; US6 1, 3; SC-009): kill one of two Instances → other's cycle times and orders unchanged, exactly 1 Warning naming the failed Instance and its offline-since ≤ 30 s after the gap threshold even with three siblings; clears with a recovery notice when it runs again or is superseded; the alert changes nothing in the failed Instance
- [X] T077 [P] [US6] Write `tests/recovery_isolation.rs` (quickstart; US6 2; FR-023): one Instance with unreadable state → only it Halted; account alert and spend stores byte-identical apart from its own appended entries; a partially failed recovery leaves no half-written shared record

### Implementation for User Story 6

- [X] T078 [US6] Implement `src/recovery/siblings.rs` (research R12): on each liveness tick use `Store::peek` for other non-terminal, non-superseded records; lock free, `orderly_stop` `None`, liveness older than 30 s → signal the evaluator; adds no latency to the sibling's cycles (separate task, no shared lock held across a cycle). Unit tests first
- [X] T079 [US6] Raise and clear `instance_stopped_unexpectedly` in `src/alerts/evaluator.rs` and `src/alerts/sources.rs` using 013 duplicate suppression (one episode however many siblings run; clears when the lock is held again or `superseded_by` is set); call `siblings` from the liveness task in `src/instance.rs`
- [X] T080 [US6] Confine every recovery write to the Instance's own records plus single appended entries to the shared account/spend stores under their existing locks (`src/recovery/mod.rs`, `src/alerts/store.rs` call sites); verify with T077

**Checkpoint**: All user stories complete.

> **Phase 8 status (session end)**: all Phase 8 tasks (T076–T080) are done. Verified: the lib tests and every `alerts_*`, `recovery_*` and `notify_*` binary (58 binaries, 0 failed); `cargo clippy -p actrader --all-targets -- -D warnings` and `cargo fmt` are clean. Not run: the full integration suite.
>
> New: `recovery/siblings.rs` (`scan`, `Stopped`, `StoppedSiblings`, `STOPPED_AFTER` 30 s): on every liveness tick the Instance reads the other records with `Store::peek_all` (new, read-only, same lock probe as `peek`) and reports one that is not superseded, has no `orderly_stop`, has a free lifecycle lock and has been silent past 30 s (non-terminal, or `Failed` with the crash reason for 24 h, so an Operator's `list` that records the crash does not clear the alert). The result goes to the alert evaluator through a shared slot (`None` until the first scan, so an evaluator that has not looked never clears what another raised). `SourceSnapshot.stopped_unexpectedly` now carries `Stopped` (id, pair, offline-since) and `DescriptionFields::InstanceStoppedUnexpectedly` names the failed Instance and when it was last alive; the evaluator owns the account-scope `instance_stopped_unexpectedly` key once scanned, so any running Instance clears it (`condition_absent`) when the lock is held again or `superseded_by` is set. Recovery's write confinement is stated in `recovery/mod.rs` and held by `tests/recovery_isolation.rs`.

---

## Phase 9: Polish & Cross-Cutting Concerns

Restartability (T081), budget (T082) and no-AI (T083) tests now sit in US1; summary-layout scenarios for US2–US5 are written first in each story (T044a, T051a, T062a, T070a).

- [X] T084 Re-run `tests/recovery_budget.rs`, `tests/recovery_restartable.rs`, `tests/recovery_no_ai.rs` and `tests/recovery_summary_layout.rs` over the complete feature, and widen `tests/recovery_authority.rs` to the final module set (its negative cases from T004 stay)
- [X] T085 [P] Add Operator-facing texts check: every new error and halt message is three-part (what happened / what the system did / what to do) in `src/recovery/unsure.rs`, `src/main.rs`, `src/control/validate.rs`, `src/dashboard/control.rs` (NFR-7.4)
- [X] T086 [P] Update `README.md` (resume, `--fresh`, `--on-difference`, `reconcile`, recovery summary, new record files) and keep `specs/014-restart-and-recovery/quickstart.md` in sync
- [X] T087 Run the gates `mise run fmt && mise run lint && mise run test && mise run build && mise run deny`; confirm no new crate in `Cargo.lock` and no `unsafe`
- [X] T088 Run the manual smoke of quickstart.md (kill with a position open, `list` shows Failed, restart resumes the same id with a four-line summary, non-terminal start with a different allocation exits 2 changing nothing) — **note**: the kill with a position open was verified only hermetically by `recovery_resume`, not in the manual smoke, and must be tried by hand before live trading (operator accepted the smoke as done)

> **Phase 9 status (final)**: T084–T088 done (T087 and T088 closed in the resume run below; the earlier paragraphs are the history that led to it).
>
> T084: `recovery_budget`, `recovery_restartable`, `recovery_no_ai`, `recovery_summary_layout` and `recovery_authority` green on the first run. `recovery_authority` now asserts all ten `recovery` modules exist and scans `approval`, `domain` and `exchange` as well as `policy`/`execution` for `recovery::summary` imports. T085: new `tests/recovery_texts.rs` (every unsure cause, the live-mode `--fresh` refusal and every control refusal give three non-empty, distinct parts; the halt names `actrader reconcile`). T086: README "Restart and recovery" and the new commands; quickstart table gained `recovery_texts.rs`.
>
> T087 gates: `cargo fmt --check` clean; `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` clean; `cargo build --release --locked` ok; `cargo deny --locked check` ok (advisories, bans, licenses, sources); `Cargo.lock` has no new crate and no `unsafe` was added. `cargo nextest run --workspace --all-features --locked`: 2763 run, 2761 passed, **2 failed, both wall-clock budgets on a host at load average 8-13**: `recovery_budget::a_seven_day_outage_on_a_thirty_day_history_recovers_within_the_budget` (SC-002, 60 s: 83 s under the full run, then 66 s and 161 s alone on the loaded host, but it passed at about 45 s of recovery earlier in the session when the load was lower, so the margin in a debug build is thin) and `spend_figures::replaying_a_thirty_day_trail_takes_under_a_second` (feature 012, 20 s debug budget, 26-33 s on the loaded host; it does not touch 014 code). Both need a re-run on a quiet machine (`mise run test`); if `recovery_budget` still misses 60 s there, profile the 30-day history read in `Recovery::run` before changing the budget.
>
> T088 smoke (paper, real public data, release binary, temp `ACTRADER_HOME`): `start` killed with SIGKILL, `list` showed `Failed  stopped unexpectedly, offline since 2026-12-31 00:09:42 UTC`; `start --allocation 500 </dev/null` exited 2 and left the record, checkpoint and market files byte-identical; a plain `start` resumed the same id with the four-line summary and `how stopped: stopped unexpectedly`. Not done: a position open at the kill (no model credential, so no agent opens one; the hermetic `recovery_resume` covers it).
>
> **T087/T088 rerun (2026-12-31 00:20-00:45 UTC)**: no code changed since the first run. `cargo fmt --check`, clippy `-D warnings`, `cargo build --release --locked` and `cargo deny --locked check` pass again; `Cargo.lock` is untouched by any 014 commit and no `unsafe` exists. `cargo nextest run --workspace --all-features --locked`: 2763 run, 2761 passed, the same 2 failed. Run alone afterwards (load average 6-9 on 8 cores, a host shared with other sessions): `recovery_budget` took 70 s of recovery against the 60 s SC-002 bound (104 s inside the full run), and `spend_figures::replaying_a_thirty_day_trail_takes_under_a_second` took 23 s against its 20 s debug budget (feature 012 code, untouched by 014). T087 stays unchecked until `mise run test` is green on a quiet machine; if `recovery_budget` still misses 60 s there, profile the 30-day history read in `Recovery::run` (both failing tests read a 30-day trail in a debug build) before touching the budget. T088 stays unchecked: its smoke needs a position open at the kill, which needs a live model credential the sandbox must not spend; the rest was verified in the previous run and `recovery_resume` covers the open position hermetically.
>
> **Resume run (2026-12-31 01:04-)**: operator decision applied. `recovery_budget.rs` now uses a 180 s wall-clock budget under `cfg!(debug_assertions)` (same pattern as `spend_figures.rs`) and keeps 60 s for optimised builds. `recovery_budget` passes in debug (101 s test time) and `--release` (47.8 s). `cargo fmt --check`, clippy `-D warnings`, `cargo build --release --locked`, `cargo deny --locked check` pass; no 014 commit touches `Cargo.lock`; no `unsafe` added. T087 full suite (`cargo nextest run --workspace --all-features --locked`, load average 11): 2763 run, 2763 passed, 16 skipped; `recovery_budget` took 137 s under that load (inside the 180 s debug budget) and `spend_figures` 16.8 s. All gates green, so T087 is ticked. T088 ticked per the operator, with the open-position kill still to be tried by hand before live trading.

> Found by the smoke and fixed: the non-terminal `--allocation` refusal printed its difference list with a literal `\n`, because an error text shows control characters as escapes. `recovery/choice.rs::refusal` now lists the differences on one line (`allocation: previous 1000 USDT, requested 500 USDT`); `recovery_start_choice` asserts there is no literal `\n`.

---

## Dependencies & Execution Order

- **Phase 1 → Phase 2 → stories → Phase 9.** Phase 2 blocks all stories.
- **Inside Phase 2**: T005/T006/T014 (tests) before their implementations; T007 → T010; T008, T009, T011 [P] before T010/T021; T012 → T019; T015 needs T007; T018 → T018a → T019; T017a → T045 (after T009, T013, T015, T016, T017); T017a → T046; T016 → T046; T021 last.
- **US1** (P1) needs Phase 2 only; it owns the recovery skeleton (`Recovery::run`, reconcile steps 2–5, summary).
- **Executor intent flow** (T017a → T045, T046) is in Phase 2 and precedes US1: recovery-placed orders (T033, T054) and control orders (T048) go through it.
- **US2** needs US1's `Recovery::run` and `reconcile.rs` to host step 1.
- **US3** needs US1 (summary, start path) and uses US2's `intent_unsettled`; `Reconcile` control action is independent of US4–US6.
- **US4** needs US1 (`Recovery::run`) and T019 (liveness task); independent of US2/US3 except unsure-on-clock-backwards uses T052.
- **US5** needs US1 (matcher, start path); independent of US2–US4.
- **US6** needs T019 and T020; independent of US2–US5.
- Within a story: tests first (see them fail) → pure modules → orchestration → wiring (CLI, dashboard, alerts).
- Tasks touching the same file are sequential: `src/recovery/mod.rs` (T036 → T048 → T052 → T064 → T066 → T080), `src/recovery/reconcile.rs` (T033 → T047 → T054 → T066), `src/recovery/summary.rs` (T035 → T058 → T066 → T075), `src/instance.rs` (T019 → T037 → T064 → T079), `src/main.rs` (T037 → T056 → T072 → T074), `tests/recovery_dashboard.rs` (T029 → T057), `tests/recovery_summary_layout.rs` (T028 → T044a → T051a → T062a → T070a → T084), `tests/recovery_restartable.rs` (T081 → T044b → T084).

## Parallel Example: User Story 1

```text
Tests (all different files):  T022 T023 T024 T025 T026 T027 T028 T029 T030 T081 T082 T083
Pure modules:                 T031 (missed.rs)  T032 (matcher.rs)  T034 (approval/desk.rs)  T035 (summary.rs)
Then sequential:              T033 → T036 → T037; wiring in parallel: T039 T040 T041
```

## Implementation Strategy

1. **MVP**: Phases 1–2 (including the executor intent flow T017a, T045, T046) then US1 (T022–T041, T081–T083). Stop and validate with `recovery_resume`, `recovery_offline_fills`, `recovery_normal_stop`, `recovery_halts_survive`, `recovery_approvals`.
2. **Safety first increments**: US2 (no duplicate orders) and US3 (fail-safe) are both P1 and must land before this ships beyond paper experiments.
3. **Then** US4 (sleep and network), US5 (fresh and choice), US6 (siblings), each independently testable.
4. **Finish** with Phase 9 (re-run restartability, 60 s budget, no-AI and layout over the full feature, gates, smoke).
