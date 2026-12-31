---

description: "Task list for Instance Kill Switch, Resume, and Manual Position Control"
---

# Tasks: Instance Kill Switch, Resume, and Manual Position Control

**Input**: Design documents from `/specs/010-kill-switch-and-manual-control/`

**Prerequisites**: plan.md, spec.md, research.md (R1–R13), data-model.md, contracts/ (cli.md, dashboard-control-http.md, trail-entries-v7.md), quickstart.md

**Tests**: INCLUDED. Constitution VI (test-first, hermetic, deterministic) and plan.md require every story's failing tests before implementation. Tests use `exchange::fake`, `gateway::fake`, the fake clock and paused tokio time; no network.

**Organization**: Tasks grouped by user story (spec.md priorities P1/P1/P1/P2/P2/P3). All paths are relative to the repo root; the crate is `crates/actrader/`.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US6 from spec.md
- Constrained fields cite `data-model.md` as `Entity.field` (the canonical definition); constraints are not restated unless a task narrows them.

## Path Conventions

Single Cargo crate: `crates/actrader/src/`, `crates/actrader/tests/`. New module: `crates/actrader/src/control/` (no `gateway` import, FR-033). Run tests with `mise exec -- cargo nextest run -p actrader --test <name> --locked` (see quickstart.md).

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Module skeleton, paths, and shared test helpers

- [X] T001 Create module skeleton `crates/actrader/src/control/{mod,request,desk,validate,confirm,flatten,banner,fold,inbox}.rs` (empty modules with doc comments, `#![forbid(unsafe_code)]` inherited) and declare `pub mod control;` in `crates/actrader/src/lib.rs`
- [X] T002 [P] Add the `<id>.control/` inbox directory path helper (dir 0700, files 0600 via `audit/perms`) in `crates/actrader/src/paths.rs`
- [X] T003 [P] Create shared test helpers (desk client, position setup, partial-fill setup, inbox driver, fake-clock candle advance) in `crates/actrader/tests/common/control.rs` and register it in `crates/actrader/tests/common/mod.rs`

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Record format v7, state transitions, policy phases/actions, executor commands, desk actor, inbox, and guarded route plumbing that every story needs

**⚠️ CRITICAL**: No user story work can begin until this phase is complete

### Tests first (must fail before implementation)

- [X] T004 [P] Unit tests for the new allowed-pair table (Running→Killed, Halted→Killed, Killed→Running/Halted/Stopping/Failed; every other Killed pair refused; replaces the "Killed is unreachable" test) in `crates/actrader/src/domain/state.rs`
- [X] T005 [P] Format v7 round-trip and v1–v6 compatibility tests (`operator_action` body v1, Decision Record `initiator` default `agents`, new triggers, `AbandonReason::Kill`, `ApprovalReason::KillSwitch`, `residual`, `flatten_attempt`, `protection_restored`) in `crates/actrader/tests/trail_v7.rs`
- [X] T006 [P] Policy tests for phases `operator_action`/`kill_switch` and actions `manual_close`, `cancel_entry`, `tighten_stop`, `kill_cancel`, `kill_sell`: exits pass under halt, threshold 0 and exhausted activity limits (RP-6.5, RP-1.4); RP-3.4 and 005 best-bid refusals; `restore_protection` passing (qty equal to and below the remaining position, under halt, threshold 0 and exhausted limits) and failing (qty above the remaining position, per data-model.md §10 `RestoreProtection.qty`) in `crates/actrader/tests/policy_operator_actions.rs`
- [X] T007 [P] Executor binding tests: new-phase approvals bound to exact action + control cycle id; unbound approval refused; entry after `Kill` refused with `EntryRefused::Killed` in `crates/actrader/tests/control_executor_binding.rs`
- [X] T008 [P] Request/answer type tests: serde round-trip of `ControlRequest`/`ControlAnswer` (data-model.md `ControlRequest.format`, `ControlRequest.request_id`, `ControlRequest.confirmed`, `ControlAnswer.outcome`), unknown field rejected (`deny_unknown_fields`), each `ControlAction` payload rule accepted and violated in `crates/actrader/tests/control_request_types.rs`
- [X] T009 [P] Fold tests: `KillProgress` and Operator Action history rebuilt from a trail fixture (data-model.md §6), including interrupted flatten and restart in `crates/actrader/tests/control_fold.rs`
- [X] T010 [P] Control desk tests: one control at a time (second request queued, not interleaved), repeated `request_id` returns the remembered outcome and acts once (R12), control cycle id taken from `ids::IdGenerator` (R4), Operator Action appended before any order command in `crates/actrader/tests/control_desk.rs`
- [X] T011 [P] Record-before-act tests (FR-010, R8, Constitution II): with a trail that fails every append, kill, close, cancel-entry and tighten-stop are each refused with `Refused::TrailUnwritable` after exactly 3 attempts, no order request reaches `exchange::fake`, and the resting stop and target stay in force unchanged; an append that succeeds on the 3rd attempt proceeds in `crates/actrader/tests/control_trail_unwritable.rs`
- [X] T012 [P] CLI inbox tests: temp name + rename write, name-order UUID v7 reads, answer file written then request deleted, legacy `<id>.resume.json` translated to a drawdown request, dir 0700 / files 0600 in `crates/actrader/tests/control_inbox.rs`
- [X] T013 [P] Guarded route tests: all 12 preview/action routes reachable; confirm token single-use, expires after 5 min on the fake clock, refused when action, parameters or text differ; status codes 200/400/403/409/503 and NFR-7.4 error bodies per contracts/dashboard-control-http.md in `crates/actrader/tests/control_routes.rs`

### Implementation

- [X] T014 Add the state transitions listed in data-model.md §1 with required reason strings in `crates/actrader/src/domain/state.rs` (depends on T004)
- [X] T015 [P] Bump `RECORD_FORMAT_VERSION` to 7 and extend `Trigger` (`Requested`, `Operator`, `KillSwitch`), `AbandonReason::Kill`, `ApprovalReason::KillSwitch`, and Decision Record `initiator` (`agents|operator|kill_switch`, default `agents` for v1–v6) in `crates/actrader/src/audit/record.rs` and `crates/actrader/src/audit/formats.rs`
- [X] T016 [P] Add `EntryKind::OperatorAction` envelope and body types per data-model.md `OperatorAction` (`action_id`, `action_type`, `origin`, `confirmation_text`, `confirmation_given`, `outcome`, `refusal`, `before`/`after`, `kill`, `decision_ref`, `at`) in `crates/actrader/src/audit/envelope.rs`, `crates/actrader/src/audit/trail.rs`, `crates/actrader/src/audit/mod.rs`; session stored only as `Origin.session` (opaque 16-hex per data-model.md `OpaqueSessionId`, never the secret)
- [X] T017 [P] Add execution entries `residual`, `flatten_attempt`, `protection_restored` in `crates/actrader/src/audit/execution_entry.rs` per contracts/trail-entries-v7.md
- [X] T018 Extend `verify` to read v1–v7, including the new kind and entries, in `crates/actrader/src/audit/verify.rs` (depends on T015, T016, T017)
- [X] T019 [P] Add `Phase::OperatorAction`/`Phase::KillSwitch` and policy actions `ManualClose`, `CancelEntry`, `TightenStop { new_stop }`, `KillCancel`, `KillSell`, `RestoreProtection { stop, target, qty }` (data-model.md §10 `RestoreProtection.qty`) in `crates/actrader/src/policy/input.rs` and `crates/actrader/src/policy/mod.rs`
- [X] T020 Implement exit-path evaluation for close/cancel/kill and `RestoreProtection` (refused when data-model.md §10 `RestoreProtection.qty` is above the remaining position; skip autonomy gate and activity limits, missing data passes) and RP-3.4 + 005 best-bid checks for tighten in `crates/actrader/src/policy/rules.rs`; bind approvals in `crates/actrader/src/policy/approval.rs`, one single-use Approval per order command under the control cycle id, so each retried sell and each re-protection gets its own evaluation and Approval (research R3/R4) (depends on T006, T019)
- [X] T021 [P] Define `KillChoice`, `Origin`, `ControlRequest`, `ControlAction`, `ControlAnswer`, `RefusalReason` per data-model.md (`ControlRequest.format`, `ControlRequest.request_id`, `ControlRequest.confirmed`, `ControlAnswer.outcome`, `ControlAction` payload rules), all `deny_unknown_fields`, in `crates/actrader/src/control/request.rs` (depends on T008)
- [X] T022 [P] Implement pure applicability checks and the tighten precheck (unchanged / off price increment, never rounded, with the two nearest valid prices) per data-model.md §9 validation table and `ControlAction.tighten_stop.new_stop` in `crates/actrader/src/control/validate.rs`, with proptest cases for increment validation
- [X] T023 [P] Implement pure confirmation texts and estimates (proceeds = qty × best bid × (1 − taker fee); result vs cost basis; new max loss at tightened stop; "estimate unavailable" with no bid) from `ConfirmFigures` (data-model.md §8) in `crates/actrader/src/control/confirm.rs`, with proptest arithmetic cases
- [X] T024 [P] Implement `KillProgress` and Operator Action history folded from the trail (data-model.md §6) in `crates/actrader/src/control/fold.rs` (depends on T009)
- [X] T025 Add execution commands `Kill`, `ManualExit`, `CancelEntry`, `TightenStop` and effects `ManualExit`, `CancelEntryRemainder`, `KillSell`, `ReplaceProtection` (each checked against its own Approval binding); a `killed` flag making `PlaceEntry` fail with `EntryRefused::Killed` before any order request is built (R1) in `crates/actrader/src/execution/executor.rs` and `crates/actrader/src/execution/task.rs` (depends on T007, T019, T020)
- [X] T026 Implement `ControlDesk` actor: single mpsc consumer, one control at a time, per-`request_id` outcome memory (R12), control cycle id from `ids::IdGenerator` (R4), append-before-act with 3 attempts and `Refused::TrailUnwritable` (R8, FR-010) in `crates/actrader/src/control/desk.rs` (depends on T010, T011, T014, T016, T020, T021, T024, T025)
- [X] T027 [P] Implement CLI request inbox read/write/answer (temp name + rename, name-order UUID v7 reads, answer file then delete request, legacy `<id>.resume.json` translated to a drawdown request) in `crates/actrader/src/control/inbox.rs` and `crates/actrader/src/store.rs` (depends on T012)
- [X] T028 Spawn the desk in the Instance, forward inbox requests on the 100 ms `STOP_POLL` tick, handle Killed lifecycle (stop from Killed, crash → Failed) in `crates/actrader/src/instance.rs` (depends on T026, T027)
- [X] T029 Add the guarded `POST /api/control/<action>/preview` + `/api/control/<action>` route plumbing for all 12 routes: single-use confirm token via 009 `TokenSource` (5 min, bound to action, parameters and text), status codes 200/400/403/409/503, NFR-7.4 error bodies per contracts/dashboard-control-http.md in `crates/actrader/src/dashboard/mod.rs` and `crates/actrader/src/dashboard/source.rs` (depends on T013, T026)

**Checkpoint**: Foundation ready — v7 records, transitions, policy, desk, inbox, and route plumbing exist; story work can begin.

---

## Phase 3: User Story 1 - Operator kills an Instance, keeping positions or flattening (Priority: P1) 🎯 MVP

**Goal**: Confirmed kill cancels pending entries/requests, stops cycles, sets Killed; keep-positions leaves stop+target; flatten sells and verifies zero/dust; repeat kill is `no_change`.

**Independent Test**: Instance with position + pending entry: kill keep-positions → entry/request cancelled, stop+target at full qty, no cycle at next candle, Killed; second run flatten → position sold at market, zero/dust verified; second kill → no change, no order.

### Tests for User Story 1 ⚠️ write first, must fail

- [X] T030 [P] [US1] Kill tests: keep/flatten end states, partial entry, threshold 0 and exhausted limits, second kill `no_change`, other Instance and foreign account orders untouched, dismissed dialog records nothing, cycle abandoned "abandoned by kill", no entry after ack (SC-001), cancel within 2 s (SC-003) in `crates/actrader/tests/control_kill.rs`
- [X] T031 [P] [US1] Flatten tests: cancel stop+target and sell as one step, protection re-placed on sell failure, backoff 1/2/4/8/16 s then 30 s on the fake clock, confirmed at zero or dust with `residual`, unconfirmed shown, crash during flatten → Failed in `crates/actrader/tests/control_flatten.rs`
- [X] T032 [P] [US1] Property tests for the flatten state machine and backoff schedule (`FlattenState` transitions per data-model.md §6) in `crates/actrader/src/control/flatten.rs` (test module)

### Implementation for User Story 1

- [X] T033 [P] [US1] Implement the pure `FlattenState` machine and backoff schedule (Pending, Selling{attempt}, Restoring, WaitingPrice{next_at}, Confirmed{residual}, Unconfirmed) in `crates/actrader/src/control/flatten.rs` (depends on T032)
- [X] T034 [US1] Implement kill handling in the desk: validate state (`Running`/`Halted` only per data-model.md §9), append Operator Action + Decision Record `initiator = kill_switch`, evaluate `kill_cancel`/`kill_sell`, `no_change` when already Killed, in `crates/actrader/src/control/desk.rs` (depends on T026, T033)
- [X] T035 [US1] Execute the kill in the execution task: cancel pending entry orders (resolve in-flight entries by status query, never re-send), cancel stop+target and place market sell for flatten, re-place protection on failure, evaluate and issue a fresh Approval for every sell retry (remaining qty) and every `RestoreProtection` under the kill's control cycle id, drive flatten on the task tick, record `residual`, `flatten_attempt`, `protection_restored` in `crates/actrader/src/execution/task.rs` and `crates/actrader/src/execution/executor.rs` (depends on T033)
- [X] T036 [P] [US1] Cancel pending Approval Requests with reason `kill_switch` and refuse approvals after kill in `crates/actrader/src/approval/desk.rs`
- [X] T037 [P] [US1] Abandon the running cycle with `AbandonReason::Kill` and stop scheduling cycles while Killed in `crates/actrader/src/audit/cycle.rs`
- [X] T038 [US1] Keep Position Monitor verifying stop+target and recording their fills while Killed, never placing entries, in `crates/actrader/src/execution/monitor.rs` (depends on T035)
- [X] T039 [US1] Wire dashboard kill routes (`kill/preview`, `kill`) with `stale_warning`, kill enabled on stale/disconnected page, in `crates/actrader/src/dashboard/mod.rs` and `crates/actrader/src/dashboard/source.rs` (depends on T034, T029)
- [X] T040 [US1] Add kill button, keep/flatten choice dialog and confirmation in `crates/actrader/src/dashboard/assets/app.js`, `crates/actrader/src/dashboard/assets/app.css`, `crates/actrader/src/dashboard/instance_page.rs` (text via `textContent`)
- [X] T041 [US1] Show Killed state, kill detail and flatten status in view state (`killed` object) and SSE in `crates/actrader/src/dashboard/view.rs` and `crates/actrader/src/dashboard/sse.rs` (depends on T034)

**Checkpoint**: US1 independently functional and testable (MVP).

---

## Phase 4: User Story 2 - Killed Instance stays quiet; resume is explicit and informed (Priority: P1)

**Goal**: Killed Instance runs no cycle/entry/order (except stop, target, manual close); resume restates position/orders/limits and moves to Running or Halted.

**Independent Test**: Kill, advance clock across 10 candle closes → nothing; resume confirmation lists position, orders, limits; dismiss → unchanged; confirm → Running (or Halted with halt active), threshold unchanged, nothing placed.

### Tests for User Story 2 ⚠️

- [X] T042 [P] [US2] Killed-quiet test: no cycle, entry, approval request or new order across 10 candle closes; stop/target fills still recorded in `crates/actrader/tests/control_killed_quiet.rs`
- [X] T043 [P] [US2] Resume-from-Killed tests: restated figures, dismissed dialog no-op, → Running, → Halted when halt active, threshold unchanged, flatten-unconfirmed refused, transition reason recorded, peak flag on Killed rejected in `crates/actrader/tests/control_resume_killed.rs`

### Implementation for User Story 2

- [X] T044 [US2] Enforce FR-011 quiet rules (no cycle, entry, approval request, or order amendment except kill's own orders, manual close, resting stop/target) in `crates/actrader/src/instance.rs` and `crates/actrader/src/execution/task.rs` (depends on T035)
- [X] T045 [US2] Implement `resume_killed` in the desk: refuse while flatten unconfirmed, → Running or Halted by active halts, append Operator Action with `before`/`after`, place nothing in `crates/actrader/src/control/desk.rs` (depends on T034)
- [X] T046 [P] [US2] Add resume-from-Killed confirmation text (position, average entry, stop, target, unrealised result, open orders, limits, "resuming does not recover cancelled orders") in `crates/actrader/src/control/confirm.rs`
- [X] T047 [US2] Wire `resume/preview` and `resume` routes for `kind: killed` in `crates/actrader/src/dashboard/mod.rs` and add resume dialog and enabled/disabled reason in `crates/actrader/src/dashboard/assets/app.js` (depends on T045, T046)

**Checkpoint**: US1 + US2 work independently.

---

## Phase 5: User Story 3 - Halted Instance explains itself; resume refused while condition holds (Priority: P1)

**Goal**: Halt banner (rule, measured, limit, tripped time, resume condition, live update); drawdown resume needs explicit peak choice; keep-peak refused while drawdown ≥ limit; daily halt refused until reset.

**Independent Test**: Inject drawdown 9 % vs 8 %: banner shows rule/9 %/8 %/condition; keep-peak refused with values; reset-peak sets peak and resumes; daily halt refused with reset time; audit halt refused.

### Tests for User Story 3 ⚠️

- [X] T048 [P] [US3] Drawdown resume tests: no default peak, keep-peak refused at/over limit with measured and limit, reset-peak sets peak to current equity, daily-only refused with reset time, both halts → stays Halted, audit-write halt refused, Running → error; update 005's accept-and-retrip test in the same change in `crates/actrader/tests/control_resume_drawdown.rs` (and the existing 005 resume test file)
- [X] T049 [P] [US3] Banner tests: fields per rule, live measured update within 2 s over SSE, absent unless Halted/Killed, plain-text escaping, `status`/`risk`/reopened dashboard parity in `crates/actrader/tests/control_banner.rs`

### Implementation for User Story 3

- [X] T050 [P] [US3] Implement pure `HaltNotice`/`KilledBanner` derivation (data-model.md §7, daily reset countdown from UTC midnight on the injected clock) in `crates/actrader/src/control/banner.rs`
- [X] T051 [US3] Implement `resume_drawdown` in the desk: peak choice required (`ControlAction.resume_drawdown.peak`), keep-peak refusal vs measured drawdown, daily/audit refusals with NFR-7.4 text, in `crates/actrader/src/control/desk.rs` (depends on T045, T050)
- [X] T052 [US3] Replace 005's accept-and-retrip with refusal and apply peak reset via the risk state in `crates/actrader/src/policy/risk_state.rs` and `crates/actrader/src/audit/risk_state_file.rs`
- [X] T053 [US3] Add `banner` and `operator_actions` to view state/SSE and omit `controls` in the reopened read-only dashboard in `crates/actrader/src/dashboard/view.rs`, `crates/actrader/src/dashboard/sse.rs`, `crates/actrader/src/dashboard/source.rs` (depends on T050)
- [X] T054 [P] [US3] Render halt/kill banner, resume-peak dialog (no preselected option), and Operator Action history in `crates/actrader/src/dashboard/assets/app.js`, `crates/actrader/src/dashboard/assets/app.css`, `crates/actrader/src/dashboard/instance_page.rs`, `crates/actrader/src/dashboard/risk_panel.rs`, `crates/actrader/src/dashboard/record_view.rs`
- [X] T055 [US3] Extend `status`/`risk` human and `--json` output with kill and halts objects in `crates/actrader/src/output.rs`

**Checkpoint**: US1–US3 (all P1) complete.

---

## Phase 6: User Story 4 - Operator steps in on the position from the dashboard (Priority: P2)

**Goal**: Close at market, cancel pending entry, tighten stop, request cycle — each confirmed, policy-evaluated, recorded as Operator-initiated.

**Independent Test**: Open paper position: close → sold, Decision Record "Operator-initiated", Operator Action exists; tighten higher → stop replaced; lower/off-increment/at-or-above-bid → refused with rule; cancel resting entry; request cycle runs normally and refused while one runs; stale page disables these four.

### Tests for User Story 4 ⚠️

- [X] T056 [P] [US4] Manual close tests: any threshold/halt, cancels stop+target then sells, protection re-placed on sell failure or no price, retried on the flatten schedule with a fresh Approval per attempt, close-under-way refused, residual below min size refused, already closed refused, flatten-under-way refused, repeat request places at most one order in `crates/actrader/tests/control_manual_close.rs`
- [X] T057 [P] [US4] Tighten-stop tests: RP-3.4 refusal with rule/measured/limit, off-increment with two nearest prices, at-or-above best bid refused, unchanged no-op, no bid refused, new max loss in confirmation in `crates/actrader/tests/control_tighten_stop.rs`
- [X] T058 [P] [US4] Cancel-entry tests: resting entry cancelled, none resting → message pointing to Reject, already filled refused in `crates/actrader/tests/control_cancel_entry.rs`
- [X] T059 [P] [US4] Request-cycle tests: same protocol/deadline/autonomy/limits as scheduled, `trigger = requested`, refused when cycle running or state not Running/Halted-with-position in `crates/actrader/tests/control_request_cycle.rs`

### Implementation for User Story 4

- [X] T060 [US4] Implement `close_position`, `cancel_entry`, `tighten_stop` in the desk (precheck via `validate.rs`, evaluate, Decision Record `initiator = operator`, hand `Approval` to the execution task) in `crates/actrader/src/control/desk.rs` (depends on T022, T034)
- [X] T061 [US4] Execute manual exit (driven by the `control/flatten.rs` state machine with `ManualClose`: re-place protection on failure, retry on the flatten schedule, fresh Approval per attempt), entry cancel, and stop replacement (new stop only after validation; quantity never increased) in `crates/actrader/src/execution/task.rs` and `crates/actrader/src/execution/executor.rs` (depends on T035)
- [X] T062 [US4] Implement `request_cycle` through the cycle runner with `trigger = requested` in `crates/actrader/src/audit/cycle.rs` and `crates/actrader/src/control/desk.rs` (depends on T060)
- [X] T063 [P] [US4] Add confirmation texts for close, cancel, tighten, request-cycle (estimates labelled, old/new stop, new max loss) in `crates/actrader/src/control/confirm.rs`
- [X] T064 [US4] Wire `close`, `cancel-entry`, `tighten-stop`, `request-cycle` preview/action routes and `controls` view state with disabled reasons in `crates/actrader/src/dashboard/mod.rs`, `crates/actrader/src/dashboard/view.rs` (depends on T060, T062, T063)
- [X] T065 [P] [US4] Add manual-control buttons, dialogs, stale-page disabling, and "Operator-initiated"/"Kill switch" marks in trades list and record page in `crates/actrader/src/dashboard/assets/app.js`, `crates/actrader/src/dashboard/record_view.rs`, `crates/actrader/src/dashboard/activity.rs`

**Checkpoint**: US4 independently testable.

---

## Phase 7: User Story 5 - Loss halt during a partly filled entry leaves filled part protected (Priority: P2)

**Goal**: Loss halt mid-fill cancels remainder, resizes stop to filled qty, cancels pending approval request, manages filled part.

**Independent Test**: Entry fills in parts; trip daily-loss after first part → remainder cancelled, stop = filled qty, banner shows rule/values, no further entry order.

### Tests for User Story 5 ⚠️

- [X] T066 [P] [US5] Halt-on-partial test in `crates/actrader/tests/control_halt_partial.rs`

### Implementation for User Story 5

- [X] T067 [US5] On a loss halt with a partly filled entry, cancel the remainder (`CancelEntryRemainder`), resize the stop to the filled quantity, cancel any pending approval request, in `crates/actrader/src/execution/task.rs`, `crates/actrader/src/execution/monitor.rs`, `crates/actrader/src/approval/desk.rs` (depends on T066, T035)

**Checkpoint**: US5 independently testable.

---

## Phase 8: User Story 6 - Kill and resume from the command line (Priority: P3)

**Goal**: `actrader kill` and extended `actrader resume` over the inbox, with exit codes 0/1/2/3 per contracts/cli.md.

**Independent Test**: Start paper Instance with position; `actrader kill <id> --flatten --yes` gives same end state as dashboard; missing/both flags exit 2 with no change; no-TTY without `--yes` refused; not-running refused; no answer in 10 s exits 3.

### Tests for User Story 6 ⚠️

- [X] T068 [P] [US6] CLI tests with assert_cmd: flags, no-TTY refusal, typed-`yes` confirmation, `--json` single document, not-running message, `no_change` exit 0, 10 s timeout exit 3, resume on Killed with/without peak flag, legacy `resume.json` still honoured in `crates/actrader/tests/control_cli.rs`

### Implementation for User Story 6

- [X] T069 [US6] Add `kill` subcommand (`--keep-positions | --flatten`, `--yes`, `--json`) and extend `resume` flags (`--acknowledge`, `--reset-peak | --keep-peak`) with usage errors → exit 2 in `crates/actrader/src/cli.rs`
- [X] T070 [US6] Implement kill/resume client flow: restated effect, TTY prompt, inbox write, answer poll up to 10 s, exit codes and stderr texts per contracts/cli.md in `crates/actrader/src/main.rs` and `crates/actrader/src/output.rs` (depends on T069, T027)

**Checkpoint**: All six stories independently functional.

---

## Phase 9: Polish & Cross-Cutting Concerns

- [X] T071 [P] Hostile-request security test (20 requests: bad Host/Origin/session, replayed/expired/mismatched tokens, unknown fields; nothing changes; SC-011) in `crates/actrader/tests/control_security.rs`
- [X] T072 [P] Concurrency test (20 concurrent kills → exactly one applied; ordered controls) in `crates/actrader/tests/control_concurrency.rs`
- [X] T073 [P] Dependency-boundary test forbidding `gateway`/provider imports in `crates/actrader/src/control/` in `crates/actrader/tests/control_boundaries.rs`
- [X] T074 Add the v7 refuse-to-overwrite fixture generator, commit `crates/actrader/tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7/`, verify v1–v6 fixtures unchanged in `crates/actrader/tests/audit_fixture.rs` and extend the `fixtures-audit` task in `mise.toml`
- [X] T075 [P] Add inline plain-language help for "Killed", "keep positions", "flatten", "dust", "peak", "drawdown", "resume condition", "Operator-initiated", "Kill switch" in `crates/actrader/src/dashboard/glossary.rs`
- [X] T076 [P] Audit every refusal path for the NFR-7.4 what/did/next triple, and route skipped flatten attempts (no price) to `tracing` not the trail, in `crates/actrader/src/control/desk.rs` and `crates/actrader/src/control/flatten.rs`
- [X] T077 Verify every new `InstanceState` and `FlattenState` transition and every refusal reason has a test (Constitution VI); add missing cases in the files above
- [X] T078 Run `mise run check` and `mise run deny`; confirm no new crate in `Cargo.lock`
- [X] T079 Run quickstart.md per-story commands and the manual paper run end to end
  - Per-story commands re-run 2026-12-29: 98/98 pass (`cargo nextest run -p actrader --locked` over the 16 quickstart test binaries; `mise exec` could not install the toolchain in the sandbox, so `cargo`/`cargo-nextest` 1.100.1/0.9.154 were used directly).
  - Manual paper run (release binary, real Binance public data, `actrader start BTC/USDT 5m --mode paper --allocation 1000`): steps 3–8 executed live and matched the quickstart: kill `--keep-positions` → `done`, Killed; repeat kill `--flatten` → `already Killed … nothing was changed`, exit 0; `resume --keep-peak` on Killed → exit 2; `resume --acknowledge` → Running; `kill --flatten --yes --json` → `outcome: done`, `kill.flatten: confirmed`, `position.quantity: "0"`; `stop`; `verify` → chain intact; `dashboard` reopened read-only.
  - Steps 1–2 (open a position, dashboard Tighten stop) cannot run live: the start banner states "nothing trades in this version", and a 6-minute run spanning a candle close opened no position. They stay covered hermetically by `control_tighten_stop`, `control_manual_close`, `control_request_cycle` (all pass). Steps 3–7 therefore ran with no open position (position: none).
---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (1)** → **Foundational (2)** blocks all stories → **US1..US6** → **Polish (9)**.

### User Story Dependencies

- **US1 (P1)**: after Phase 2. MVP.
- **US2 (P1)**: after Phase 2; shares `desk.rs`/execution task with US1, so implement after US1 (T044 depends on T035; T045 on T034).
- **US3 (P1)**: after Phase 2; T051 builds on T045 (same desk file).
- **US4 (P2)**: after Phase 2; T060/T061 build on US1's desk and execution work.
- **US5 (P2)**: after US1 (T035).
- **US6 (P3)**: needs only Phase 2 inbox plus the desk handlers from US1–US3 for end-to-end tests.

### Within Each Story

Tests first and failing → pure modules → desk → execution → dashboard routes → front end.

### Parallel Opportunities

- Phase 2 tests T004–T013 together; T015, T016, T017, T019, T021–T024, T027 touch different files and run in parallel.
- Per story, all test tasks are [P]; T036/T037 (US1), T046 (US2), T050/T054 (US3), T063/T065 (US4) run beside the desk work.
- Polish T071–T073, T075, T076 are independent.
- `desk.rs`, `execution/task.rs`, and `dashboard/mod.rs` are shared files: their tasks are sequential, not [P].

---

## Parallel Example: Foundational Phase

```bash
Task: "Unit tests for Killed transitions in crates/actrader/src/domain/state.rs"        # T004
Task: "Format v7 tests in crates/actrader/tests/trail_v7.rs"                             # T005
Task: "Policy tests in crates/actrader/tests/policy_operator_actions.rs"                # T006
Task: "Executor binding tests in crates/actrader/tests/control_executor_binding.rs"     # T007
Task: "Desk tests in crates/actrader/tests/control_desk.rs"                             # T010
Task: "Record-before-act tests in crates/actrader/tests/control_trail_unwritable.rs"     # T011
# then, in parallel:
Task: "Operator Action envelope in crates/actrader/src/audit/envelope.rs"               # T016
Task: "Request/answer types in crates/actrader/src/control/request.rs"                  # T021
Task: "Pure validate in crates/actrader/src/control/validate.rs"                        # T022
Task: "Pure confirm in crates/actrader/src/control/confirm.rs"                          # T023
```

## Parallel Example: User Story 1

```bash
Task: "Kill tests in crates/actrader/tests/control_kill.rs"          # T030
Task: "Flatten tests in crates/actrader/tests/control_flatten.rs"    # T031
Task: "Approval cancel in crates/actrader/src/approval/desk.rs"      # T036
Task: "Cycle abandon in crates/actrader/src/audit/cycle.rs"          # T037
```

---

## Implementation Strategy

### MVP First (User Story 1)

1. Phase 1 Setup → Phase 2 Foundational (blocks everything).
2. Phase 3 US1; **stop and validate** with `control_kill` and `control_flatten`.
3. The emergency control then works from the dashboard.

### Incremental Delivery

1. Setup + Foundational.
2. US1 (kill) → validate → MVP.
3. US2 (quiet + resume) → US3 (halt banner + drawdown resume): completes the P1 safety set.
4. US4 (manual controls) → US5 (halt on partial) → US6 (CLI).
5. Polish: fixture, security, concurrency, boundaries, gates.

### Parallel Team Strategy

After Phase 2, one developer takes US1 (desk and execution core); others take pure/UI work in parallel (US3 banner T050/T054, US4 confirm T063/T065, US6 CLI T069) and merge into the shared files once US1 lands.

---

## Notes

- [P] = different files, no dependency on an incomplete task.
- Verify tests fail before implementing; commit per task or logical group.
- Constitution gates to prove in tests: no entry after kill ack (SC-001), protection never absent beyond the one sell step, no order without a durable append (T011), Executor refuses unbound approvals for new phases.
- Assumptions in plan.md (Killed→Halted, Killed→Failed, exit codes 0/1/2/3, inbox transport) are carried into T014, T028, T069/T070.
