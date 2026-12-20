---

description: "Task list for Append-Only Audit Trail (003)"
---

# Tasks: Append-Only Audit Trail

**Input**: Design documents from `/specs/003-audit-trail/`

**Prerequisites**: plan.md, spec.md, research.md (A1–A20), data-model.md, contracts/, quickstart.md

**Tests**: INCLUDED. Constitution VI (test-first, hermetic, deterministic) and plan.md "Testing" make them mandatory: write each story's tests first and see them fail before the implementation. Default suite is hermetic (`FakeExchange`, `ManualClock`, fixed `IdGenerator`, `FailingSink`, tempdir `ACTRADER_HOME`).

**Organization**: Grouped by user story (US1–US5 from spec.md) so each is implementable and testable independently after Phase 2.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US5; Setup, Foundational and Polish tasks carry no story label
- All paths are relative to the repository root. Crate root: `crates/actrader/`.
- `data-model.md` is the canonical source for field constraints. Tasks cite `data-model.md` `Entity.field`; they do not restate the constraint unless they add to it.
- Run gates through mise only: `mise run fmt && mise run lint && mise run test` (`--locked`).

## Path Conventions

Single package `crates/actrader` (lib + one bin). New module dir `crates/actrader/src/audit/`; integration tests in `crates/actrader/tests/`; fixtures in `crates/actrader/tests/fixtures/audit/`.

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Dependencies, module skeleton, path helpers.

- [X] T001 Add workspace dependencies in `Cargo.toml`: `sha2 = "0.10"`, `jiff = "0.2"` (default features minus bundled tzdb on Unix); enable `serde_json` feature `raw_value` and `tracing-subscriber` feature `json`; update `Cargo.lock` (research A20)
- [X] T002 Add `sha2` and `jiff` to `[dependencies]` and `jiff` with feature `tzdb-bundle-always` to `[dev-dependencies]` (plus `proptest` dev-dependency if absent) in `crates/actrader/Cargo.toml`; run `mise run deny` and adjust `deny.toml` only if a licence is rejected (plan: no widening expected)
- [X] T003 Create module skeleton `crates/actrader/src/audit/{mod,envelope,record,formats,trail,checkpoint,verify,cycle,oplog,market_store,retention,perms}.rs` with doc comments and `RECORD_FORMAT_VERSION = 1` in `audit/mod.rs`; add `pub mod audit;` to `crates/actrader/src/lib.rs` (keeps `#![forbid(unsafe_code)]`)
- [X] T004 [P] Add path helpers `records_dir(id)`, `trail_file(id)`, `oplog_file(id)`, `market_store_dir(id)`, `checkpoint_file(id)` (layout per data-model.md §1, research A13) to `crates/actrader/src/paths.rs` with unit tests in the same file

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Chain primitives, writer, checkpoint, local-time display, permissions, shared test support. No user story can start before this completes.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete

- [X] T005 [P] Write failing unit tests for the envelope hash in `crates/actrader/src/audit/envelope.rs`: fixed known-answer vector for the digest layout in research A2; the field set and rules of `data-model.md` `Envelope.v`, `Envelope.seq`, `Envelope.kind`, `Envelope.prev`, `Envelope.hash`; hash covers exact stored `entry` bytes (re-serialising differently must not change a stored line's verification)
- [X] T006 Implement `Envelope` (parse with `serde_json::value::RawValue`, `deny_unknown_fields`) and `compute_hash` using `sha2` in `crates/actrader/src/audit/envelope.rs` per `data-model.md` `Envelope.v`, `Envelope.seq`, `Envelope.kind`, `Envelope.entry` (exact stored bytes), `Envelope.hash`; genesis `prev` per `Envelope.prev` (depends on T005)
- [X] T007 [P] Write failing serde round-trip tests for the v1 entry types in `crates/actrader/src/audit/record.rs`: `DecisionRecord` (`record_id`, `instance_id`, `cycle_time`, `trigger`, `candle_close_time`, `written_at`, `written_late`, `outcome`, `skip_reason`, `cycle_duration_ms`, `snapshot`, `config`, `limits`, `versions`), `MarketSnapshot` (all fields, decimals as strings, no floats), `Correction`; assert validation rules of `data-model.md` `DecisionRecord.skip_reason`, `DecisionRecord.written_late`, `DecisionRecord.candle_close_time`, `DecisionRecord.cycle_time`, `Correction.corrects_seq`, `Correction.corrects_record_id`, `Correction.reason`
- [X] T008 Implement `DecisionRecord`, `MarketSnapshot`, `Outcome` (vocabulary incl. reserved values per `data-model.md` `DecisionRecord.outcome`), `Correction` with `serde` + `deny_unknown_fields` and constructor-level validation in `crates/actrader/src/audit/record.rs`; validate `DecisionRecord.trigger` and `DecisionRecord.versions` (fixed values: `record_format` 1, `agent_instructions`/`models` = "none (no agents in this version)") and `DecisionRecord.cycle_time` ≥ `DecisionRecord.candle_close_time` per data-model.md §3 (depends on T007)
- [X] T009 [P] Write failing tests for the checkpoint in `crates/actrader/src/audit/checkpoint.rs`: create with count 0, atomic replace (temp 0600 + `sync_all` + rename + dir fsync, reuse 001 helper), read; fields per `data-model.md` `Checkpoint.schema_version`, `Checkpoint.count`, `Checkpoint.last_hash`; matches `contracts/checkpoint.schema.json`
- [X] T010 Implement `Checkpoint::{create_empty, read, replace}` in `crates/actrader/src/audit/checkpoint.rs` per `data-model.md` `Checkpoint.schema_version` (= 1), `Checkpoint.count`, `Checkpoint.last_hash` (`null` iff `count = 0`), `Checkpoint.updated_at` (UTC from the injected `Clock`) (depends on T009)
- [X] T011 [P] Write failing tests for `TrailWriter` in `crates/actrader/src/audit/trail.rs`: creates `trail.jsonl` 0600, takes exclusive `File::try_lock` and a second open is refused with a message naming the trail path (FR-009); append = one `write_all` then `sync_data` (A4); reopen loads `next_seq`/`last_hash` from the tail so the chain continues (data-model.md §10); a real append is readable after drop; no API edits/deletes entries (FR-006)
- [X] T012 Implement `TrailSink` trait (`append(&[u8]) -> io::Result<()>`, `sync()`), `FileSink`, and `TrailWriter` (lock, chain head, `append_decision`, checkpoint replace after durable append — trail first, checkpoint second) in `crates/actrader/src/audit/trail.rs` (depends on T006, T008, T010, T011)
- [X] T013 [P] Write failing tests then implement `audit::perms` in `crates/actrader/src/audit/perms.rs`: `create_dir_owner_only` (0700), `create_file_owner_only` (0600), `inspect(store) -> Vec<PermissionWarning>` that tightens group/other bits and warns naming the path; failure to tighten is a warning only (FR-036, research A14)
- [X] T014 [P] Write failing tests then implement local-time display in `crates/actrader/src/clock.rs`: `local::format(at: OffsetDateTime, tz: &jiff::tz::TimeZone) -> String` rendering `2026-12-20 16:05:00 -03 (America/Sao_Paulo)`, UTC fallback `… UTC (UTC)`; system zone resolved at the display edge only; storage stays `time` UTC (FR-018/019, research A11)
- [X] T015 [P] Add error constructors with `error:`/`done:`/`fix:` wording to `crates/actrader/src/error.rs`: record-store-creation failure (exit 1, `contracts/cli.md` "start — changes"), trail-already-locked (exit 1), verify-finding (exit 1, one phrase per kind from `contracts/cli.md` kind table), with unit tests
- [X] T016 [P] Add shared test support in `crates/actrader/tests/common/mod.rs`: `TrailBuilder` (writes N decision entries into a tempdir via `TrailWriter` with `ManualClock` + fixed id generator), helper to load/modify trail lines, local-zone pinning helper

**Checkpoint**: chain, writer, checkpoint, perms and time display ready; `mise run test` green.

---

## Phase 3: User Story 1 - Every candle close leaves a Decision Record (Priority: P1) 🎯 MVP

**Goal**: Exactly one durable, chained Decision Record per closed candle of the Instance's own interval, written before the cycle completes; store created at start; records survive stop/crash.

**Independent Test**: With `FakeExchange` + `ManualClock`, start an Instance, close three candles → three ordered `no_action` records with snapshots; stop, rerun the product → earlier records still present and unchanged.

### Tests for User Story 1 (write first, see them fail) ⚠️

- [X] T017 [P] [US1] `crates/actrader/tests/audit_cycle.rs`: 3 closes → 3 entries in close-time order with unique `DecisionRecord.record_id`, outcome `no_action`; replayed close → no new entry (SC-001, run ≥ 100 closes, zero gaps/duplicates); incomplete warm-up / stale / feed down / clock flagged still recorded with reasons in the snapshot (FR-005); late close (> 10 s) → `skipped` with `DecisionRecord.skip_reason`, `DecisionRecord.written_late` and both `candle_close_time` and `written_at`, one record per missed candle in order; closes before Running time get no record; earlier Instance's trail still present and `TrailWriter` reopen continues the chain after a "restart"
- [X] T018 [P] [US1] In `crates/actrader/src/market/state.rs` tests module: `Action::CandleClosed { close_time }` emitted exactly once per own-interval candle first appended; not emitted for replay or other intervals' candles
- [X] T019 [P] [US1] `crates/actrader/tests/audit_perms.rs`: after start and after records are written, `records/<id>/` is 0700 and `trail.jsonl`, `oplog.jsonl`, checkpoint are 0600 (SC-007, extended in T060)
- [X] T020 [P] [US1] In `crates/actrader/tests/start.rs` (or new `tests/audit_start.rs`): start creates store + empty trail + checkpoint count 0 before the Starting record; unwritable `ACTRADER_HOME` records dir → exit 1, no Instance record, error names path and cause (FR-023, FR-010); second writer on the same trail refused naming the trail (FR-009); startup summary prints `Records:`

### Implementation for User Story 1

- [X] T021 [US1] Add `Action::CandleClosed { close_time: OffsetDateTime }` in `crates/actrader/src/market/state.rs`, emitted once when a candle of the Instance's own interval is first appended to its series (research A8)
- [X] T022 [US1] Forward `CandleClosed` (and the market view needed for the snapshot) from `crates/actrader/src/market/driver.rs` to the audit runner over a channel; keep exchange-neutral types only
- [X] T023 [US1] Implement snapshot-by-value builder (from 002 `MarketView`, decimals as strings) populating `data-model.md` `MarketSnapshot.pair`, `MarketSnapshot.series`, `MarketSnapshot.indicators`, `MarketSnapshot.best_bid`, `MarketSnapshot.best_ask`, `MarketSnapshot.spread`, `MarketSnapshot.recent_volume`, `MarketSnapshot.freshness`, `MarketSnapshot.warm_up`, `MarketSnapshot.trading_rules`, `MarketSnapshot.clock_offset_ms`, `MarketSnapshot.clock_flagged`, `MarketSnapshot.feed` in `crates/actrader/src/audit/record.rs` or `crates/actrader/src/market/snapshot.rs` (adapter fn), plus `config`/`limits`/`versions` assembly from the resolved config (research A16)
- [X] T024 [US1] Implement the cycle runner in `crates/actrader/src/audit/cycle.rs`: state per data-model.md §10, dedup via `last_recorded_close`, ignore closes before `running_since`, lateness via injected clock (10 s grace constant shared with 002, `DecisionRecord.outcome`/`skip_reason`/`written_late`), `DecisionRecord.cycle_time` = handling start from the injected clock (≥ `DecisionRecord.candle_close_time`), `DecisionRecord.candle_close_time` strictly increasing across decision entries (dedup), `DecisionRecord.cycle_duration_ms` monotonic from handling start to record assembled and reused verbatim as oplog `decision_ms`, `DecisionRecord.versions` fixed values, injected `IdGenerator` for `DecisionRecord.record_id` (FR-020); write through `TrailWriter` and mark the cycle complete only after durable append (FR-002/008); return a typed error on write failure for US3 to act on (depends on T012, T021–T023)
- [X] T025 [US1] In `crates/actrader/src/instance.rs`: create record store (dir 0700, empty trail with exclusive lock, `oplog.jsonl`, `market/`, checkpoint count 0) after exchange checks and port bind but before the Starting record; on failure clean up lock + half-created dir and return the T015 error; spawn the cycle runner when entering Running; print `Records:` line in the startup summary (`contracts/cli.md`)
- [X] T026 [P] [US1] Add the dashboard **Audit** line (`Audit trail: <entries> entries · last <local time (zone)>`) from the writer's in-memory chain head in `crates/actrader/src/dashboard.rs` per `contracts/dashboard.md`; extend an existing dashboard test
- [X] T027 [US1] Extend `crates/actrader/tests/neutrality.rs` to also scan `crates/actrader/src/audit/` for exchange-specific (Binance) types

**Checkpoint**: US1 fully functional and testable alone — MVP.

---

## Phase 4: User Story 2 - Operator verifies the trail and finds tampering (Priority: P1)

**Goal**: `actrader verify <ID> [--json]` streams the trail plus checkpoint and names the first failing entry and kind; `status` gains the Audit section.

**Independent Test**: Ten-record trail verifies; separate copies with an edited entry, a removed entry, and a truncated end each exit non-zero naming the right first failing entry and kind.

### Tests for User Story 2 (write first) ⚠️

- [X] T028 [P] [US2] `crates/actrader/tests/audit_verify.rs`: untouched pass; for edited / removed / inserted / swapped / truncated and bad correction at first, middle and last position → correct first failing position and kind (SC-003, classification order of research A3); correction ok vs bad per `data-model.md` `Correction.corrects_seq` and `Correction.corrects_record_id`; unreadable entry; unterminated tail with no writer → `interrupted_final_write`; unterminated tail while the writer lock is held → pass (FR-014); checkpoint ahead → `trail_truncated`; checkpoint behind → pass + note; fingerprint mismatch → `content_altered`; missing checkpoint → `checkpoint_missing`; missing trail → `trail_not_found`; verify leaves all file bytes/mtimes unchanged (FR-016); 1,000-entry trail passes
- [X] T029 [P] [US2] Add `proptest` in `crates/actrader/tests/audit_verify.rs`: random tamper position/kind → verify names the correct first failing entry
- [X] T030 [P] [US2] `crates/actrader/tests/audit_verify.rs`: `#[ignore]` `verify_100k_entries` (release, asserts < 60 s, SC-002)
- [X] T031 [P] [US2] `crates/actrader/tests/verify_cli.rs`: spawned binary — exit 0 pass / 1 any finding / 2 usage / 3 unknown id; human pass text on stdout, failure on stderr with `error:`/`done:`/`fix:` and the kind phrase table of `contracts/cli.md`; `--json` stdout is one document validating against `contracts/verify-report.schema.json` for pass and fail; progress only on a TTY stderr, never stdout
- [X] T032 [P] [US2] `crates/actrader/tests/audit_time.rs`: with zone pinned to `America/Sao_Paulo`, `Europe/London` (DST) and `Asia/Kolkata`, verify/status output names the zone; JSON/stored times are UTC `Z` (SC-006, FR-018/019)
- [X] T033 [P] [US2] `crates/actrader/tests/audit_status.rs`: `status` human Audit section and JSON `audit` object per `contracts/cli.md` (entries, last entry, checkpoint ok/behind/missing, location, `oplog_write_failures`, `permission_warnings`); widened mode → warning and tightened (SC-007, FR-036/037)

### Implementation for User Story 2

- [X] T034 [US2] Implement streaming verifier in `crates/actrader/src/audit/verify.rs`: 256 KiB `BufReader`, `read_until(b'\n')`, O(1) memory (FR-017), classification order of research A3, checkpoint-first logic of research A5, live-writer probe with `try_lock_shared` (A6), `VerificationReport.failure.kind` restricted to the FailureKind values of `data-model.md` §6, `VerificationReport.result` (`pass` | `fail`), `VerificationReport.entries_checked`, `VerificationReport.first_entry_at`, `VerificationReport.last_entry_at`, `VerificationReport.notes`, `VerificationReport.failure.position`, `VerificationReport.failure.record_id`, `VerificationReport.failure.entry_time`, `VerificationReport.failure.message`; never writes (FR-016); supports a progress callback
- [X] T035 [US2] Add read-side decoders in `crates/actrader/src/audit/formats.rs` (`entry_v1`, `deny_unknown_fields`, newest-supported check before any hash check → `unsupported_format_version`) used by T034 (research A7)
- [X] T036 [US2] Implement `Trail::append_correction` (library API only, no CLI) in `crates/actrader/src/audit/trail.rs` enforcing `data-model.md` `Correction.record_id` (own UUID v7 from the injected `IdGenerator`, FR-020), `Correction.corrects_seq`, `Correction.corrects_record_id`, `Correction.reason`
- [X] T037 [US2] Add `Command::Verify(VerifyArgs { id, json })` in `crates/actrader/src/cli.rs`; dispatch in `crates/actrader/src/main.rs`: exact-id lookup (exit 3 on unknown), run verifier, call `perms::inspect` (warn + tighten, A14), progress to stderr every ≤ 10 s only when stderr is a terminal and not `--json`
- [X] T038 [US2] Render verify human pass/fail and `--json` document in `crates/actrader/src/output.rs` per `contracts/cli.md` and `contracts/verify-report.schema.json` (local time + zone via T014; JSON UTC `Z`); map failures to exit 1 through T015 constructors
- [X] T039 [US2] Add the **Audit** section to `status` (human + additive JSON `audit`) in `crates/actrader/src/output.rs`: reads checkpoint + trail tail (last complete line, ≤ 64 KiB backwards, A18), no full verify
- [X] T040 [P] [US2] Validate `contracts/trail-entry.schema.json`, `contracts/checkpoint.schema.json`, `contracts/verify-report.schema.json` against real output in T028/T031 (schema-check helper in `crates/actrader/tests/common/mod.rs`)

**Checkpoint**: US1 + US2 work independently.

---

## Phase 5: User Story 3 - Instance halts when it cannot write its records (Priority: P1)

**Goal**: Trail write failure → Instance `Halted` with actionable reason; no further cycles or writes; dashboard keeps serving; `stop` works; crash detection covers Halted.

**Independent Test**: With `FailingSink` switched on, close a candle → Instance Halted with a reason naming the audit trail and cause, no further cycles, `list`/`status` show Halted.

### Tests for User Story 3 (write first) ⚠️

- [X] T041 [P] [US3] In `crates/actrader/src/domain/state.rs` tests: `Running→Halted`, `Halted→Stopping`, `Halted→Failed` allowed; `Halted→Running` rejected (data-model.md §9)
- [X] T042 [P] [US3] `crates/actrader/tests/audit_halt.rs`: `FailingSink` on → Halted within the cycle with the reason text of data-model.md §9 (what happened, cause, no automatic resume); zero further cycles/writes after halt (SC-004/005, FR-022); checkpoint write failure also halts; lifecycle record unwritable too → reason on stderr and in the shared record shown by the dashboard (FR-024); `stop` on Halted → Stopping → Stopped, exit 0; killed Halted process → crash detection persists Failed `process exited without a clean stop` keeping the halt reason in history
- [X] T043 [P] [US3] In `crates/actrader/tests/lifecycle.rs`: `list` shows Halted with dashboard address; `status` shows state, `Reason:`; dashboard serves Halted page with reason (spawned binary + loopback Binance stub)

### Implementation for User Story 3

- [X] T044 [US3] Add transitions in `crates/actrader/src/domain/state.rs` per data-model.md §9
- [X] T045 [US3] Implement `FailingSink` (switchable `Arc<AtomicBool>`, chosen error kind `StorageFull` / `PermissionDenied`) in `crates/actrader/src/audit/trail.rs`, plus a checkpoint-writer switch (research A10); not reachable from the CLI
- [X] T046 [US3] Halt handling in `crates/actrader/src/audit/cycle.rs` + `crates/actrader/src/instance.rs`: on append/checkpoint error set `halted`, `persist_transition(Halted, reason)`, on persist failure print `contracts/cli.md` stderr block and keep reason in the shared record; process keeps serving until stop/Ctrl-C/SIGTERM, exit 0 (research A9)
- [X] T047 [US3] In `crates/actrader/src/store.rs`: crash detection covers `Halted`; `list` shows the address for Halted rows; `stop` on live Halted behaves like Running
- [X] T048 [P] [US3] Show the Halted state and full reason (from the in-memory shared record) in `crates/actrader/src/dashboard.rs` per `contracts/dashboard.md`
- [X] T049 [US3] Add halt/state-change error mapping so `output.rs` `status` prints the halt reason on the existing `Reason:` line (`crates/actrader/src/output.rs`)

**Checkpoint**: US1–US3 independently testable; fail-safe write guarantee proven.

---

## Phase 6: User Story 4 - Operational log, separate from the trail, with cycle timing (Priority: P2)

**Goal**: Per-Instance structured JSON log (`oplog.jsonl`), separate from the trail, with per-cycle stage timings; log failure never halts.

**Independent Test**: Run three cycles; each has a `cycle complete` entry with outcome and timings; log and trail contain none of each other's entries; unwritable log → one stderr warning, Instance keeps running.

### Tests for User Story 4 (write first) ⚠️

- [X] T050 [P] [US4] `crates/actrader/tests/oplog.rs`: per-cycle `cycle complete` with `candle_close`, `outcome`, `decision_ms`, `snapshot_ms`, `write_ms`, `total_ms`, `seq`; `decision_ms == DecisionRecord.cycle_duration_ms` and `total_ms = decision_ms + write_ms` (FR-027); every line has the common fields of `contracts/oplog.md` as top-level keys (`timestamp`, `level`, `component`, `message`, `instance_id`; no `target`, no nested `fields`) with level in {error, warning, info, debug} (lowercase, `warning` not `WARN`); with a `ManualClock` set to a fixed instant, every `timestamp` equals that instant in UTC RFC 3339 `Z` (FR-020: no system-clock time); halt logged at error; log and trail disjoint (SC-011); unwritable log → exactly one stderr warning, counter incremented, Decision Record still written, Instance not Halted (FR-025)
- [X] T051 [P] [US4] `crates/actrader/tests/oplog.rs`: scan oplog, trail and market store for credential-like patterns (FR-029)

### Implementation for User Story 4

- [X] T052 [US4] Implement `audit::oplog` in `crates/actrader/src/audit/oplog.rs`: second `tracing-subscriber` `fmt` layer filtered at fixed `info` with a custom `FormatEvent` (not the built-in `json()` formatter) that writes one flat JSON object per line: `timestamp` from a `FormatTime` implementation backed by the injected `Clock` (UTC RFC 3339 `Z`, never the system clock — FR-020), `OperationalLogEntry.level` lowercase mapped to error/warning/info/debug per `data-model.md` `OperationalLogEntry.level`, `OperationalLogEntry.component`, `OperationalLogEntry.message`, `OperationalLogEntry.instance_id`, `component` (from event target), `message` and event fields as top-level keys, `instance_id` (Instance root span); `MakeWriter` that warns once on first I/O error, increments an `AtomicU64`, drops later lines silently (research A12)
- [X] T053 [US4] Wire the per-Instance layer in `crates/actrader/src/main.rs` and `crates/actrader/src/instance.rs`; `ACTRADER_LOG` keeps governing stderr only
- [X] T054 [US4] Emit the event set of `contracts/oplog.md` (`cycle complete` with stage timings measured in `crates/actrader/src/audit/cycle.rs`, `instance state changed`, `instance halted: audit trail could not be written`, market stale/fresh in `crates/actrader/src/market/driver.rs`, `wall clock moved backwards`, `storage warning`)
- [X] T055 [US4] Surface `oplog_write_failures` in the status Audit section and JSON (`crates/actrader/src/output.rs`)

**Checkpoint**: US1–US4 independent.

---

## Phase 7: User Story 5 - Raw market data retention and long-term readability (Priority: P3)

**Goal**: Raw candles + throttled bid/ask kept in a market store; bid/ask older than one year compacted idempotently to per-candle summaries; v1 fixture trail verifies under later versions; newer-version entries reported as version problems.

**Independent Test**: With an injected clock, 13 months of data → compaction summarises > 1 y, leaves recent data and the trail untouched, verify passes; committed fixture verifies.

### Tests for User Story 5 (write first) ⚠️

- [X] T056 [P] [US5] `crates/actrader/tests/retention.rs`: < 1 y untouched; > 1 y bid/ask replaced by one summary per candle (open/high/low/close of bid and ask, observation count — `data-model.md` §8 "Book summary"); candles verbatim; second run is a no-op; crash between summary rename and raw delete recovers (day with both files regenerates); compaction never opens the trail; trail verifies before and after (SC-010)
- [X] T057 [P] [US5] `crates/actrader/tests/audit_fixture.rs`: committed `crates/actrader/tests/fixtures/audit/trail-v1/` (trail + checkpoint) verifies; an entry with `Envelope.v` = 2 → `unsupported_format_version` naming the entry, not tampering (SC-009)
- [X] T058 [P] [US5] Market-store unit tests in `crates/actrader/src/audit/market_store.rs`: candle line written once per open time; book observations throttled to ≤ 1 per UTC second (first kept); write failure reported once, counted, never halts (FR-025/030)

### Implementation for User Story 5

- [X] T059 [US5] Implement `audit::market_store` in `crates/actrader/src/audit/market_store.rs` (`candles-<interval>.jsonl` lines per `data-model.md` `CandleLine.*` appended once per `CandleLine.open_time`; `book/YYYY-MM-DD.jsonl` lines per `BookObservation.at`, `BookObservation.bid`, `BookObservation.ask`, ≤ 1 per UTC second of `BookObservation.at`; owner-only modes) and hook candle/book observations from `crates/actrader/src/market/driver.rs`
- [X] T060 [US5] Implement `audit::retention::compact(dir, now, interval)` in `crates/actrader/src/audit/retention.rs` (cutoff = `now − 365 days`, whole UTC-day segments, atomic summary write of `data-model.md` `BookSummary.candle_open_time`, `BookSummary.interval`, `BookSummary.bid`, `BookSummary.ask`, `BookSummary.observations`, idempotent, research A15); schedule at Instance start and every 24 h on the injected clock in `crates/actrader/src/instance.rs`; log `compaction complete`; extend T019 to assert modes after compaction
- [X] T061 [US5] Add generator `#[ignore]` test writing the v1 fixture and `[tasks.fixtures-audit]` in `mise.toml` (`cargo test -p actrader --test audit_fixture --locked -- --ignored generate_fixtures`); generate and commit `crates/actrader/tests/fixtures/audit/trail-v1/` (never rewrite once committed)
- [X] T062 [US5] Ensure `crates/actrader/src/audit/formats.rs` documents the read-side upgrade path (`v1 → current`) with a unit test using the fixture, satisfying FR-034/FR-035

**Checkpoint**: all five stories independently functional.

---

## Phase 8: Polish & Cross-Cutting Concerns

- [X] T063 [P] Update `README.md` with `verify` usage, record-store layout, Halted behaviour
- [X] T064 [P] Run the quickstart scenarios in `specs/003-audit-trail/quickstart.md` (hermetic table + on-request 100 k test); fix discrepancies
- [X] T065 Manual end-to-end check against public Binance data per quickstart §3 (verify pass, tamper, halt); record results in the PR description — verify pass and tamper done; real halt not inducible here, see `e2e-results.md`
- [X] T066 Review error wording of every new operator-facing error against NFR-7.4 (what happened / what the system did / what to do) in `crates/actrader/src/error.rs` and `crates/actrader/src/audit/`
- [X] T067 Run all gates: `mise run fmt && mise run lint && mise run test && mise run build && mise run deny`; fix findings

---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (1)** → **Foundational (2)** → user stories → **Polish (8)**.
- Phase 2 blocks all stories.

### Story Dependencies

- **US1 (P1)**: after Phase 2. No other story dependency. MVP.
- **US2 (P1)**: after Phase 2; tests can build trails with `TrailBuilder` (T016), so independent of US1. `status` Audit section (T039) reads the store US1 creates, so its end-to-end test needs T025.
- **US3 (P1)**: after Phase 2 and T024/T025 (halt path lives in the runner and instance spawn from US1).
- **US4 (P2)**: after T024 (timings in the runner) and T025; independent of US2/US3.
- **US5 (P3)**: after Phase 2; T059 hooks into the driver (T022). Fixture/compat tasks (T057, T061, T062) need T034/T035 (US2 verifier).

### Within Each Story

Tests first and failing → types/state → services → wiring (CLI, instance, dashboard) → story checkpoint.

### Intra-phase notes

- T006→T005, T008→T007, T010→T009, T012→T006,T008,T010,T011.
- T024 → T012, T021–T023. T025 → T024. T034 → T035. T046 → T044, T045. T052 → T053 → T054.
- Same-file tasks are not [P]: `instance.rs` (T025, T046, T053, T060), `output.rs` (T038, T039, T049, T055), `cycle.rs` (T024, T046, T054), `trail.rs` (T012, T036, T045), `driver.rs` (T022, T054, T059), `dashboard.rs` (T026, T048).

## Parallel Execution Examples

**Phase 2** (after T006/T008 land): T009, T011, T013, T014, T015, T016 run in parallel (separate files).

**US1 tests**: T017, T018, T019, T020 in parallel.

**US2 tests**: T028–T033 in parallel; then T034/T035 in parallel with T036.

**US3 / US4 / US5** can proceed in parallel by different developers once US1's runner (T024, T025) exists.

## Implementation Strategy

**MVP first**: Phase 1 → Phase 2 → US1 (T017–T027) → stop and validate (`audit_cycle`, `audit_perms`, start tests). US1 alone delivers the core promise: one durable chained record per closed candle.

**Incremental delivery**: add US2 (verify — makes the trail trustworthy), then US3 (halt — makes "written before it acts" real; both P1 and required before any later order feature), then US4 (diagnosis), then US5 (long-horizon guarantees). Each increment ends with the gates in T067 green.
