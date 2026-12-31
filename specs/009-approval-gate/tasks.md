---

description: "Task list for Approval Gate and Autonomy Threshold (009)"
---

# Tasks: Approval Gate and Autonomy Threshold

**Input**: Design documents from `/specs/009-approval-gate/`

**Prerequisites**: plan.md, spec.md, research.md (R1–R14), data-model.md, contracts/ (`dashboard-approval-http.md`, `trail-entries-v6.md`, `cli.md`), quickstart.md

**Tests**: INCLUDED. Constitution VI (test-first, hermetic, deterministic) and the plan require each story's failing tests before its implementation, and the NON-NEGOTIABLE guarantees (Executor refuses first-pass approval for a gated entry; no order without durable append; exits never gated) need proving tests.

**Organization**: Tasks are grouped by user story. Stories US1 and US2 are both P1; US1 is the MVP.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US6 (spec.md user stories)
- Data-model citations use `data-model.md` + `Entity.field`; constraints are not restated unless a task narrows them.

## Path Conventions

Single Cargo workspace, one binary crate. Source: `crates/actrader/src/`. Tests: `crates/actrader/tests/`. New module: `crates/actrader/src/approval/`. If `~/.cargo` is read-only, use the writable `CARGO_HOME` copy (see project memory).

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Module skeleton and test scaffolding. No behaviour.

- [X] T001 Create module skeleton `crates/actrader/src/approval/{mod.rs,threshold.rs,gate.rs,request.rs,decision.rs,desk.rs,fold.rs}` with empty documented modules and add `pub mod approval;` to `crates/actrader/src/lib.rs`
- [X] T002 [P] Create test helper module `crates/actrader/tests/common/approval.rs` (scripted Strategist proposal of a given order value, fake-clock + paused-tokio-time setup, in-process dashboard client sending the 007 session token, desk client) and register it in `crates/actrader/tests/common/mod.rs`
- [X] T003 [P] Extend `crates/actrader/tests/agent_boundaries.rs` (and `crates/actrader/tests/dashboard_boundaries.rs` if it owns dependency checks) with a failing test that `crates/actrader/src/approval/**` imports nothing from `gateway`, `agents`, or any AI-provider client (FR-031, Constitution I)

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Types, binding, and storage that every story needs. Includes the Executor binding and record format v6.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete.

### Tests first (must fail before implementation)

- [X] T004 [P] Unit tests in `crates/actrader/src/approval/threshold.rs` for `AutonomyThreshold.value`: ordering (`Unlimited` highest), `admits` inclusive at equality, `default_for(Mode)` (Paper/Backtest unlimited, Live zero), `is_raise`, parse of `"unlimited"`/decimals, and `ThresholdError` variants incl. scale bound by quote price precision (data-model.md `AutonomyThreshold.value`); and for `ThresholdState`/`PendingRaise`: initial `ThresholdState.current` = `default_for(mode)` with `ThresholdState.source = Default(Mode)`, an applied change sets `ThresholdState.source = Dashboard { at }`, `PendingRaise.token` is single-use, refused at or after `PendingRaise.valid_until` (issued_at + 5 min), bound to `(PendingRaise.previous, PendingRaise.new)`, and void when `ThresholdState.current != PendingRaise.previous` (data-model.md `ThresholdState.current`, `ThresholdState.source`, `PendingRaise.token`, `PendingRaise.valid_until`)
- [X] T005 [P] Unit tests in `crates/actrader/src/approval/gate.rs` for `route(order_value, threshold, pending) -> Route` covering the SC-002 table (zero, 50, 500, unlimited × at/just-below/just-above), exits bypass, and the injected-pending `DiscardPending` guard (FR-001, FR-010); add a proptest for threshold routing
- [X] T006 [P] Test in `crates/actrader/tests/policy_approval.rs` (extend) that `Approval.phase` is copied from the evaluation and that `Phase::ReCheckOnApproval` serialises as `re_check_on_approval`
- [X] T007 [P] Test in `crates/actrader/tests/execution_invariants.rs` (extend) that the Executor refuses (`RefuseReason::NotBound`) an `EntryOrigin::ApprovalRequest` entry given a first-pass approval (evaluation id `<cycle>:0`, phase not `ReCheckOnApproval`) and accepts only the re-check approval of the request's cycle bound to the same action digest including quantity (research R2) — NON-NEGOTIABLE guarantee
- [X] T008 [P] Create `crates/actrader/tests/trail_v6.rs`: a v6 Decision Record with `awaiting_approval` + `approval_request_id`, discard reasons `approval_request_pending` / `approval_request_not_recorded`, and `approval` entries (all six events) append, verify, and fold; readers accept formats 1–6; a higher `approval` body version is `unsupported_format_version`; v1–v5 fixtures verify unchanged (contracts/trail-entries-v6.md)
- [X] T009 [P] Unit tests in `crates/actrader/src/approval/request.rs` for `ApprovalRequest.expires_at = min(next_close, created_at + 30 min)` — 10:15:20 on 15m → 10:30:00, 08:00:20 on 4h → 08:30:20 — and for rationale truncation to `RATIONALE_SENTENCES` (split on terminal punctuation + whitespace/end) while `ApprovalRequest.rationale` is stored unaltered; `ApprovalRequest.side` is always `buy` (data-model.md `ApprovalRequest.expires_at`, `ApprovalRequest.rationale`, `ApprovalRequest.side`)
- [X] T010 [P] Unit tests in `crates/actrader/src/approval/decision.rs` for `OperatorDecision.ApproveReduced.quantity` validation: 0, negative, > proposed, off-increment, below min quantity, below min notional → `QuantityError { reason, allowed_range }`; equal to proposed → plain `Approve`; and `OperatorDecision.Reject.note` of 500 chars accepted, 501 → `NoteTooLong` (data-model.md `OperatorDecision.ApproveReduced.quantity`, `OperatorDecision.Reject.note`)
- [X] T011 [P] Unit tests in `crates/actrader/src/approval/fold.rs`: `ApprovalOutcome` final status = latest `status` event (`pending` when none), resolved_at, winning action, session, approved_quantity, note, cancellation reason; `ended_without_decision` derived only when latest status is `pending` and the Instance is not running, and never appended; `ThresholdState.current` and `ThresholdState.source` folded from `threshold_changed` entries (`Default(Mode)` when none) (data-model.md §5, `ThresholdState.current`, `ThresholdState.source`)
- [X] T012 [P] Test in `crates/actrader/tests/dashboard_security.rs` (extend) for the state-changing route scaffolding: `POST /api/threshold`, `/api/approval/{request_id}/approve`, `/api/approval/{request_id}/reject` refused by the 007 guard (`403`, nothing changes) without the session token or from a foreign Origin/Host; unknown body field → `400 unknown_field`; read-only `DashboardSource::Stored` → `409 read_only` with `{error, what, did, next}`; the opaque session id is the SHA-256 prefix of the session secret and never contains the secret (contracts/dashboard-approval-http.md; research R10)

### Implementation

- [X] T013 Add `Phase::ReCheckOnApproval` in `crates/actrader/src/policy/input.rs` and an `evaluation index` parameter so `evaluate()` in `crates/actrader/src/policy/mod.rs` accepts phase and `<cycle_id>:<n>` (research R3)
- [X] T014 Add `phase: Phase` to `Approval` and copy it in `Approval::issue` in `crates/actrader/src/policy/approval.rs` (data-model.md §6; research R2)
- [X] T015 Add `EntryOrigin { Automatic, ApprovalRequest(RequestId) }` to `ExecutableAction::Approved` and make `decide_approved` refuse a gated entry whose approval is not the `ReCheckOnApproval` approval of the request's cycle in `crates/actrader/src/execution/executor.rs` (depends on T013, T014); update existing call sites with `EntryOrigin::Automatic`
- [X] T016 [P] Implement `AutonomyThreshold` (`Unlimited | Limit(Decimal)`), `default_for(Mode)`, `admits`, `is_raise`, parse + `ThresholdError` with NFR-7.4 messages, and confirmation-text builder in `crates/actrader/src/approval/threshold.rs` per data-model.md `AutonomyThreshold.value` (quote precision from `exchange::types::TradingRules`; `RulesNotLoaded` when absent)
- [X] T017 [P] Implement `ThresholdState`, `ThresholdChange`, and `PendingRaise` in `crates/actrader/src/approval/threshold.rs` per data-model.md `ThresholdState.current`, `ThresholdState.source`, `ThresholdState.history`, `ThresholdChange.at`, `ThresholdChange.previous`, `ThresholdChange.new`, `ThresholdChange.initiator`, `ThresholdChange.session`, `ThresholdChange.confirmed`, `PendingRaise.token`, `PendingRaise.valid_until`, `PendingRaise.previous`, `PendingRaise.new` (token single-use, drawn from an injected `TokenSource` trait defined here — production `Uuid::new_v4`, tests a deterministic sequence; never generated inline (FR-031); 5-minute validity is a plan default, not an Operator setting; makes the T004 state/token cases pass)
- [X] T018 [P] Implement `route()` and `Route` in `crates/actrader/src/approval/gate.rs` (pure; no clock, no I/O) (research R1)
- [X] T019 [P] Implement `ApprovalRequest`, `Status`, constants `EXPIRY_CAP`, `RATIONALE_SENTENCES`, `NOTE_MAX_CHARS`, `expires_at = min(next_close, created_at + 30 min)` using `domain::interval` arithmetic, and rationale truncation (split on terminal punctuation + whitespace/end) in `crates/actrader/src/approval/request.rs` per data-model.md `ApprovalRequest.request_id`, `ApprovalRequest.cycle_id`, `ApprovalRequest.side`, `ApprovalRequest.decision_record_id`, `ApprovalRequest.first_evaluation_id`, `ApprovalRequest.quantity`, `ApprovalRequest.order_value`, `ApprovalRequest.entry_bound`, `ApprovalRequest.max_loss_quote`, `ApprovalRequest.max_loss_pct_capital`, `ApprovalRequest.reward_to_risk`, `ApprovalRequest.rationale`, `ApprovalRequest.concerns`, `ApprovalRequest.threshold_at_creation`, `ApprovalRequest.created_at`, `ApprovalRequest.expires_at`; `request_id` taken from the injected `ids::IdGenerator` (tests `SequenceIdGenerator`), never `Uuid::now_v7` directly (FR-031) (makes T009 pass)
- [X] T020 [P] Implement `OperatorDecision` and validation (`QuantityError { reason, allowed_range }`, `NoteTooLong`, equal-to-proposed → `Approve`) in `crates/actrader/src/approval/decision.rs` per data-model.md `OperatorDecision.ApproveReduced.quantity` and `OperatorDecision.Reject.note` (makes T010 pass)
- [X] T021 Add `EntryKind::Approval` (`"approval"`) in `crates/actrader/src/audit/envelope.rs` and `approval` entry body v1 types (`threshold_changed`, `created`, `operator_action`, `re_check`, `status`, `control_attempt`) in `crates/actrader/src/audit/record.rs` per contracts/trail-entries-v6.md
- [X] T022 Bump `RECORD_FORMAT_VERSION` 5 → 6, add Decision v6 outcome reason `awaiting_approval` + `approval_request_id` and discard reasons `approval_request_pending` / `approval_request_not_recorded` in `crates/actrader/src/audit/record.rs`, `crates/actrader/src/audit/mod.rs`, `crates/actrader/src/audit/formats.rs`; readers accept 1–6 and reject a v6 → older ordering (depends on T021)
- [X] T023 Add `append_approval()` and `append_decision_v6()` returning `AppendReceipt` in `crates/actrader/src/audit/trail.rs` (depends on T021, T022)
- [X] T024 Implement `ApprovalOutcome` fold (final status = latest `status` event, resolved_at, winning action, session, approved_quantity, note, re-check rule results, cancellation reason) and `ThresholdState` fold from `approval` entries (data-model.md `ThresholdState.current`, `ThresholdState.source`) in `crates/actrader/src/approval/fold.rs`; derive the display-only `ended_without_decision` label when latest status is `pending` and the Instance is not running (never stored) (makes T011 pass; depends on T019, T021)
- [X] T025 Add a generator step for the committed fixture `crates/actrader/tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6/` (including `approval` entries) to the refuse-to-overwrite generator wired to `mise run fixtures-audit` in `mise.toml`, run it once, and commit the output (depends on T023)
- [X] T026 Implement the `ApprovalDesk` actor skeleton in `crates/actrader/src/approval/desk.rs`: one tokio task per Instance, `mpsc` `DeskCommand` (`Park`, `ExpireDue(close_time)`, `CancelForHalt`, `CancelForStop`, `Decide`, `ChangeThreshold`, `Snapshot`) with `oneshot` replies, strict arrival-order processing, append-before-reply, 250 ms `tokio::time::interval` tick comparing the injected `Clock` with the stored expiry (research R4, R5); constructed with the injected `Clock`, `Arc<dyn ids::IdGenerator>` (request ids) and `Arc<dyn TokenSource>` (confirm tokens) — no system clock, `Uuid::now_v7`, or OS RNG inside the desk (FR-031); holds `ThresholdState` initialised from `default_for(mode)`
- [X] T027 Spawn the desk and expose its handle on the Instance in `crates/actrader/src/instance.rs` and wire the handle into the dashboard state in `crates/actrader/src/dashboard/mod.rs` (depends on T026)
- [X] T028 Add the state-changing route scaffolding in `crates/actrader/src/dashboard/mod.rs`: `POST /api/threshold`, `POST /api/approval/{request_id}/approve`, `POST /api/approval/{request_id}/reject` behind `dashboard::guard`, JSON bodies with `deny_unknown_fields`, uniform error body `{error, what, did, next}`, `409 read_only` from `DashboardSource::Stored`, opaque session id = SHA-256 prefix of the session secret (never the secret) (research R10; handlers return `not_implemented` until their story; makes T012 pass)
- [X] T029 [P] Add glossary entries for "autonomy threshold", "order value", "Approval Request", "reduced quantity", "expired" in `crates/actrader/src/dashboard/glossary.rs` (FR-029)

**Checkpoint**: Foundation ready; T004–T012 now pass. User stories can start.

---

## Phase 3: User Story 1 - An entry above the threshold waits for the Operator, who approves it (Priority: P1) 🎯 MVP

**Goal**: Entries above the threshold become a stored pending Approval Request with no order; approving triggers a `re_check_on_approval` evaluation and, if it passes, the Executor places the entry with its protective stop.

**Independent Test**: Threshold 50 USDT (set directly on the desk), scripted 120 USDT proposal: one pending request, no order, all screen fields; approve → re-check `<cycle>:1`, one entry order bound to it, stop after fill; 50.00 executes with no request, 50.01 parks.

### Tests for User Story 1 (write first, must fail)

- [X] T030 [P] [US1] `crates/actrader/tests/approval_gate.rs`: scenarios US1.1, 1.4, 1.5 — 120 vs 50 parks with no order and cycle outcome "awaiting approval"; exactly 50 executes, 50.01 parks; threshold zero parks everything; unlimited parks nothing; the ≥ 50-proposal SC-002 routing table
- [X] T031 [P] [US1] `crates/actrader/tests/approval_approve.rs`: scenario US1.3 — approve with unchanged price → `operator_action`, `re_check` (phase `re_check_on_approval`, id `<cycle>:1`), `status approved`, one entry order bound to the re-check approval, protective stop placed after fill, Decision Record order of sections; the Executor refuses a first-pass approval for the gated entry (SC-001); append failure on `created` → no request, no order, discard `approval_request_not_recorded` (FR-024)
- [X] T032 [P] [US1] Test in `crates/actrader/tests/dashboard_instance_view.rs` (extend): scenarios US1.2, 1.6, 1.7 — request at top of Instance view with every FR-008 field, three-sentence truncation with link while stored rationale unchanged, markup/"approve this request" text rendered inert, no status change
- [X] T033 [P] [US1] Test in `crates/actrader/tests/dashboard_record.rs` (extend) and `crates/actrader/tests/audit_status.rs` (extend): Decision Record approval section positioned after Policy Engine results and before orders/fills (FR-027); records without a request omit it

### Implementation for User Story 1

- [X] T034 [US1] Call `gate::route` in `crates/actrader/src/audit/cycle.rs` where the first approved evaluation becomes `self.approval` (around `Approval::issue`): `Execute` keeps today's path with `EntryOrigin::Automatic`; `Park` does not keep the first-pass approval and sends `Park` to the desk; `DiscardPending` records `approval_request_pending`; only `ActionType::Entry` is routed (research R1; depends on T018, T026)
- [X] T035 [US1] Implement desk `Park` in `crates/actrader/src/approval/desk.rs`: build the request from the evaluated entry and Policy Engine measured figures (frozen; `ApprovalRequest.side` is `buy`; `ApprovalRequest.max_loss_quote` and `ApprovalRequest.max_loss_pct_capital` are the measured risk-per-trade, never an agent figure), compute `expires_at`, append `created` and await its `AppendReceipt` before the request exists; on append failure return `NotRecorded` so the cycle records `approval_request_not_recorded` and nothing is placed (FR-007, FR-009, FR-024)
- [X] T036 [US1] Write the Decision Record v6 outcome `awaiting_approval` + `approval_request_id` for parked entries in `crates/actrader/src/audit/cycle.rs` and `crates/actrader/src/audit/trail.rs` call sites (depends on T034, T035)
- [X] T037 [US1] Implement desk `Decide(Approve)` in `crates/actrader/src/approval/desk.rs`: append `operator_action`; build the re-check `PolicyInput` as for the initial phase with `phase = ReCheckOnApproval`, `evaluation_id = <cycle_id>:<next index>`, the proposal's own reference/method/tolerance/stop/target and current market view, risk state, limits, halt state (research R3); append `re_check`; on pass append `status approved`, issue `Approval` from the append receipt, and call the Executor with `EntryOrigin::ApprovalRequest`; on executor failure leave status approved, no retry (FR-017) (depends on T015, T035)
- [X] T038 [US1] Implement the `POST /api/approval/{request_id}/approve` handler for plain approval (`{}`) in `crates/actrader/src/dashboard/mod.rs` with responses per contracts/dashboard-approval-http.md (200 approved with `evaluation_id`, 404 unknown id, 503 `not_recorded`) (depends on T028, T037)
- [X] T039 [P] [US1] Add `RequestView`, `approval` and `approval_history` to `InstanceViewState` in `crates/actrader/src/dashboard/view.rs` and fold them from the trail in `crates/actrader/src/dashboard/source.rs`; publish changes on the existing stream in `crates/actrader/src/dashboard/sse.rs`; include `instance_now` and current price/distance/tolerance (FR-008)
- [X] T040 [P] [US1] Render the request panel at the top of the Instance view (all FR-008 fields, effect-stating approve label "Approve: buy up to <quantity> <base> at no more than <entry_bound>", Decision Record link, inert escaped text) in `crates/actrader/src/dashboard/instance_page.rs` and `crates/actrader/src/dashboard/html.rs`; update from the SSE `state` event with `textContent` and a countdown computed from `expires_at − instance_now` in `crates/actrader/src/dashboard/assets/app.js` and `crates/actrader/src/dashboard/assets/app.css`; disable controls with the 007 banner when disconnected/stale (FR-011, FR-013, FR-019)
- [X] T041 [P] [US1] Render the Approval section in the Decision Record page (`crates/actrader/src/dashboard/record_view.rs`) and in `actrader record show` (`crates/actrader/src/output.rs`) with request figures, status history, re-check rule results; add `approval` to `--json` (contracts/cli.md; FR-027) (depends on T024)
- [X] T042 [US1] Count and verify `approval` entries in `crates/actrader/src/audit/verify.rs` and the `actrader verify` report in `crates/actrader/src/output.rs`

**Checkpoint**: US1 independently works end to end (threshold set via desk/test only). MVP.

---

## Phase 4: User Story 2 - The Operator sets the threshold, and raising it is a deliberate act (Priority: P1)

**Goal**: Operator sets the threshold from the dashboard; raises require a server-side confirmation; every change is recorded; `actrader status` shows value and source.

**Independent Test**: New paper Instance shows "unlimited"; lower to 50 applies at once and records previous/new; raise to 500 returns `confirmation_required` with exact text, dismiss changes nothing, confirm with token stores it; missing session secret changes nothing.

### Tests for User Story 2 (write first, must fail)

- [X] T043 [P] [US2] `crates/actrader/tests/approval_threshold.rs`: scenarios US2.1–2.5 and 2.7 — default unlimited for paper; lower applies without confirmation and appends `threshold_changed`; same value records nothing; raise (finite and to unlimited) → `409 confirmation_required` with exact contract text and `confirm_token`; token single-use, expiry after 5 minutes, bound to `(old,new)`, void if current changed → `confirmation_stale`; dismissing appends nothing; invalid values (negative, not a number, too many decimals, rules not loaded → `data_unavailable`) return NFR-7.4 bodies with the value in force; pending request unchanged by a threshold change either direction
- [X] T044 [P] [US2] `crates/actrader/tests/approval_security.rs` (threshold part): scenario US2.6 — no session token or foreign Origin/Host → refused by the 007 guard (`403`), threshold unchanged, nothing appended; agent/announcement text attempting a threshold change → threshold unchanged and attempt recorded as `control_attempt`; read-only dashboard answers `409 read_only`
- [X] T045 [P] [US2] Test in `crates/actrader/tests/audit_status.rs` (extend): `actrader status` human line `Autonomy threshold: unlimited (default (paper))` and `Autonomy threshold: 50 USDT (dashboard, <UTC>)`, plus JSON `autonomy_threshold` object (contracts/cli.md; FR-003)
- [X] T046 [P] [US2] Test in `crates/actrader/tests/dashboard_states.rs` (extend): threshold control disabled with a reason when the Instance is stopped, disconnected, or trading rules are not loaded (US2.8)

### Implementation for User Story 2

- [X] T047 [US2] Implement desk `ChangeThreshold` in `crates/actrader/src/approval/desk.rs`: same-value no-op; lower applies and appends `threshold_changed` (`ThresholdChange.previous`, `ThresholdChange.new`, `ThresholdChange.initiator`, `ThresholdChange.session`, `ThresholdChange.confirmed = false`); raise issues a `PendingRaise` and returns the server-generated confirmation text; presenting a valid token applies it with `ThresholdChange.confirmed = true` and consumes the token; changes never touch a pending request (FR-003–FR-006, research R9)
- [X] T048 [US2] Implement `POST /api/threshold` in `crates/actrader/src/dashboard/mod.rs` per contracts/dashboard-approval-http.md (200 applied/not applied, 409 `confirmation_required` / `confirmation_stale` / `data_unavailable` / `instance_not_running`, 400 `invalid_threshold` with `allowed_decimals` and `in_force`) (depends on T047)
- [X] T049 [P] [US2] Add `ThresholdView` (value from data-model.md `ThresholdState.current`, source and changed_at from `ThresholdState.source`, quote, allowed_decimals, enabled, disabled_reason) to `crates/actrader/src/dashboard/view.rs` and fold it from the trail in `crates/actrader/src/dashboard/source.rs` (shown read-only with change history on `actrader dashboard`)
- [X] T050 [P] [US2] Render the threshold control with inline help and the confirmation dialog (shows server text; Confirm re-sends with `confirm_token`; Dismiss sends nothing) in `crates/actrader/src/dashboard/instance_page.rs`, `crates/actrader/src/dashboard/assets/app.js`, `crates/actrader/src/dashboard/assets/app.css`; disabled with explanation per T046
- [X] T051 [P] [US2] Add the `Autonomy threshold` line (data-model.md `ThresholdState.current`; source from `ThresholdState.source`: `default (<mode>)` or `dashboard, <UTC>`) and JSON `autonomy_threshold` to `actrader status` in `crates/actrader/src/output.rs` (depends on T024)
- [X] T052 [US2] Extend `warn_of_control_attempts` in `crates/actrader/src/audit/cycle.rs` with threshold/approval phrases and append an `approval` `control_attempt` entry (`source`, `role?`, ≤ 200-char inert `excerpt`) plus a dashboard-visible note on the cycle (research R12; FR-006)

**Checkpoint**: US1 + US2 both work; the 50 USDT scenario is reachable from the dashboard.

---

## Phase 5: User Story 3 - Reject a request, or approve it at a smaller size (Priority: P2)

**Goal**: Reduced-quantity approval (never larger, nothing else editable) and rejection with an optional note.

**Independent Test**: Request for 6: approve with 4 → order for 4 and re-check ran with 4; 7, 0, negative, off-increment, below-minimum refused with request still pending; reject with note → rejected, no order, note stored and shown.

### Tests for User Story 3 (write first, must fail)

- [X] T053 [P] [US3] Extend `crates/actrader/tests/approval_approve.rs`: reduced approval of 4 of 6 (re-check input quantity 4, unchanged stop/target, status `approved_reduced`, `approved_quantity` 4, order of 4); quantity equal to proposed handled as plain approval; each invalid quantity → `400 invalid_quantity` with `allowed` range and request stays pending with nothing appended
- [X] T054 [P] [US3] `crates/actrader/tests/approval_reject.rs`: reject with note "too large for a Friday" → `rejected`, no order, note shown on history entry and Decision Record; reject without note; note of 501 chars → `400 note_too_long` and still pending; markup in note shown inert
- [X] T055 [P] [US3] Extend `crates/actrader/tests/approval_security.rs` (quantity/price part): bodies carrying `price`, `reference_price`, `stop`, `target`, `tolerance`, or a quantity above proposed → `400 unknown_field`/`invalid_quantity`, nothing changes, controls offer no such inputs (FR-015, US3.6)

### Implementation for User Story 3

- [X] T056 [US3] Implement desk `Decide(ApproveReduced)` in `crates/actrader/src/approval/desk.rs`: validate with `OperatorDecision.ApproveReduced.quantity` rules against the pair's `TradingRules` before appending anything; re-check with the reduced quantity (a new digest); status `approved_reduced` with approved quantity; the threshold is not re-applied (FR-014, FR-017) (depends on T020, T037)
- [X] T057 [US3] Implement desk `Decide(Reject)` in `crates/actrader/src/approval/desk.rs`: validate `OperatorDecision.Reject.note` (≤ `NOTE_MAX_CHARS`), append `operator_action` then `status rejected` with the note, place nothing (FR-016)
- [X] T058 [US3] Extend the approve handler for `{"quantity": "..."}` and add `POST /api/approval/{request_id}/reject` in `crates/actrader/src/dashboard/mod.rs` per contracts (400 `invalid_quantity` with `allowed {min,max_exclusive,increment}`, 400 `note_too_long`, 400 `unknown_field`) (depends on T056, T057)
- [X] T059 [P] [US3] Add the reduced-quantity field (max below proposed, step = quantity increment, no price/stop/target inputs), reject button with optional note, and effect-stating labels to the request panel in `crates/actrader/src/dashboard/instance_page.rs` and `crates/actrader/src/dashboard/assets/app.js`; show the note and reduced quantity in `crates/actrader/src/dashboard/record_view.rs` and `crates/actrader/src/output.rs`

**Checkpoint**: US1–US3 independently functional.

---

## Phase 6: User Story 4 - A request that can no longer be acted on never places an order (Priority: P2)

**Goal**: Expiry (≤ next close / 30 min), failing re-check, halt/stop cancellation, fail-closed storage, and read-only "ended without a decision".

**Independent Test**: 15m Instance request at 10:15:20 expires at 10:30 with an open page showing no controls; price beyond tolerance + approve → cancelled naming rule, measured value, limit; halt/stop cancel; killed process reopens read-only as "ended without a decision" with nothing appended.

### Tests for User Story 4 (write first, must fail)

- [X] T060 [P] [US4] `crates/actrader/tests/approval_expiry.rs`: scenarios US4.1, 4.2, 4.6, 4.8 — 15m 10:15:20 → expired at 10:30 within 2 s with fake clock + paused tokio time; 4h 08:00:20 → 08:30:20; late approve/reject at or after `expires_at` refused `409 expired` and recorded; expire-before-gate at a candle close then the new entry gated normally; open page shows "expired" without reload via SSE; defensive guard discards a second entry with `approval_request_pending` and leaves the pending request unchanged
- [X] T061 [P] [US4] `crates/actrader/tests/approval_recheck_fail.rs`: scenarios US4.3, 4.4 — tolerance exceeded, entry limit reached, cooldown, halt active, stale data (RP-1.4), price below stop: append order `operator_action` → `re_check` → `status cancelled`, request never shows approved, no order, response lists `failed_rules` with rule/measured/limit/explanation and `did`/`next` (SC-005)
- [X] T062 [P] [US4] `crates/actrader/tests/approval_reopen.rs`: scenarios US4.5, 4.7 — loss halt and `actrader stop` cancel with reasons `halt` / `instance_stopped` appended before the Stopped lifecycle record; a process ended without a stop reopens read-only (`actrader dashboard`, `record show`) as "ended without a decision" with no controls and zero appended entries; ≥ 20 randomised kill points for SC-010
- [X] T063 [P] [US4] Extend `crates/actrader/tests/audit_cycle.rs` or `crates/actrader/tests/audit_halt.rs`: approval trail ordering for halt cancellation, and a resolution that cannot be appended places no order and returns `503 not_recorded` (US4.9, FR-024)

### Implementation for User Story 4

- [X] T064 [US4] Implement desk expiry in `crates/actrader/src/approval/desk.rs`: the 250 ms tick compares the injected clock with `ApprovalRequest.expires_at` and appends `status expired` then publishes on the SSE stream; every `Decide` is checked against `expires_at` on arrival (appending `expired` if not yet written) and answered `Expired` (FR-020, FR-021, research R5)
- [X] T065 [US4] Implement desk `ExpireDue(close_time)` and have `crates/actrader/src/audit/cycle.rs` send it and await it at each candle close before gating that close (FR-010)
- [X] T066 [US4] Implement the failing-re-check path in `crates/actrader/src/approval/desk.rs`: map failing `PolicyEvaluation` rules to `failed_rules` (rule, measured, limit, plain-language explanation using `policy/explain.rs`), append `status cancelled` with `reason = re_check_failed`, never call the Executor (FR-018)
- [X] T067 [US4] Implement `CancelForHalt` (called from the halt path in `crates/actrader/src/audit/cycle.rs`) and `CancelForStop` (called from the stop path in `crates/actrader/src/instance.rs`, appended before the Stopped lifecycle record) in `crates/actrader/src/approval/desk.rs` (FR-022, RP-5.5, EC-4.1)
- [X] T068 [P] [US4] Show `ended_without_decision` (derived at read time, appends nothing, no controls) in `crates/actrader/src/dashboard/source.rs`, `crates/actrader/src/dashboard/instance_page.rs`, `crates/actrader/src/dashboard/record_view.rs`, and `crates/actrader/src/output.rs` with the exact label "ended without a decision — the Instance stopped running before anyone decided; nothing was placed" (FR-022, FR-028; depends on T024)
- [X] T069 [P] [US4] Show cancelled-with-reason (rule, measured, limit, what the system did, what to do next) and expired states in the request panel and history in `crates/actrader/src/dashboard/instance_page.rs` and `crates/actrader/src/dashboard/assets/app.js` (FR-030)

**Checkpoint**: US1–US4 independently functional.

---

## Phase 7: User Story 5 - Risk-reducing actions never wait for approval (Priority: P2)

**Goal**: Guard that exits, stop tightening, and entry cancellation are never gated; loosening a stop is never approvable.

**Independent Test**: Threshold zero + open position: tighten stop, partial exit, full exit, cancel entry each execute with no request; looser stop rejected by the Policy Engine and no request exists.

### Tests for User Story 5 (write first)

- [X] T070 [P] [US5] `crates/actrader/tests/approval_exits.rs`: scenarios US5.1–5.4 — with threshold zero, tighten stop / partial exit / full exit / cancel pending entry execute immediately at any size with no request and are not delayed by a pending request; loosened stop rejected by the Policy Engine (RP-3.4) with no request and no approve control; protective stop/target placement after an approved fill is not re-gated (SC-007)

### Implementation for User Story 5

- [X] T071 [US5] Make the bypass explicit and tested at the type level: ensure `gate::route` in `crates/actrader/src/approval/gate.rs` takes the action class and returns `Execute` for every non-`Entry` action, and that the post-fill protective placement path in `crates/actrader/src/execution/monitor.rs` / `crates/actrader/src/execution/task.rs` never calls the gate; fix any call-site that fails T070 (FR-025, FR-026)

**Checkpoint**: US5 guarantee proven.

---

## Phase 8: User Story 6 - Two browser sessions act on the same request (Priority: P3)

**Goal**: First valid action wins once; losers see the recorded outcome; read-only history shows every request.

**Independent Test**: Two sessions approve/reject simultaneously, approve twice, and double-click: one resolution, at most one order, loser sees "approved at <time>" from the winning session.

### Tests for User Story 6 (write first)

- [X] T072 [P] [US6] `crates/actrader/tests/approval_concurrency.rs`: ≥ 100 scripted pairs (approve+reject, approve+approve, double-click) → exactly one resolution entry, ≤ 1 order, loser gets `409 already_resolved` with status, time, winning action, and opaque session id (never the secret); a stale page acting on a resolved request shows the outcome and removes controls (SC-006, FR-023)
- [X] T073 [P] [US6] Extend `crates/actrader/tests/dashboard_reopen.rs`: a stopped Instance reopened read-only shows every request in its history with its outcome and no controls; figures equal stored records to the last decimal (US6.4, FR-028, SC-009)

### Implementation for User Story 6

- [X] T074 [US6] Implement `AlreadyResolved { status, at, action, session }` handling in desk `Decide` in `crates/actrader/src/approval/desk.rs` and the `409 already_resolved` mapping (`at` formatted like "10:15:03 UTC") in `crates/actrader/src/dashboard/mod.rs` (FR-023)
- [X] T075 [P] [US6] Show the outcome message on a page whose action lost (remove controls, "nothing further was done") in `crates/actrader/src/dashboard/assets/app.js` and render the request history list read-only in `crates/actrader/src/dashboard/instance_page.rs` (US6.3, US6.4)

**Checkpoint**: All six stories independently functional.

---

## Phase 9: Polish & Cross-Cutting Concerns

- [X] T076 [P] Extend each existing Policy Engine rule's pass/fail tests (tolerance, freshness, halt, entry limits) in `crates/actrader/tests/policy_*.rs` with a `re_check_on_approval`-phase case (Constitution III)
- [X] T077 [P] Add the hostile-request suite of ≥ 20 cases (no token, foreign origin/host, unknown fields, oversize quantity, agent text, replayed confirm token) to `crates/actrader/tests/approval_security.rs` and assert each is refused or recorded with a message (SC-008)
- [X] T078 [P] Add an NFR-7.4 message audit test (every error body from the three routes has what / did / next) in `crates/actrader/tests/approval_security.rs` (FR-030)
- [X] T079 [P] Update `crates/actrader/tests/neutrality.rs` / `crates/actrader/tests/conformance.rs` if the Executor signature change (T015) or `Phase` addition affects them
- [X] T080 Run quickstart.md validation: every `mise exec -- cargo nextest run -p actrader --test <name>` command in its §2 table passes (never bare `cargo`), including `trail_v6`
- [X] T081 Run `mise run check` (fmt, clippy `-D warnings`, nextest, release build) and `mise run deny`; confirm no new crate in `Cargo.lock` and the v1–v5 fixtures verify unchanged (see project memory for the read-only `CARGO_HOME` workaround and the known failing `market_start` test)
- [X] T082 Manual paper run per quickstart.md §3 via `mise exec -- cargo run --release -- start BTC/USDT 15m` (threshold 0 → request → approve/reject → `actrader status` → `actrader stop` → read-only `actrader dashboard`)
  - Done 2026-12-28 on `BTC/USDT 5m` with real public market data and a **scripted loopback model** (`ACTRADER_ANTHROPIC_URL`), in an isolated `ACTRADER_HOME`; the real Strategist had proposed nothing in the earlier 15m session. Exercised: threshold 0, raise to 500 dismissed, request card, reduced approval (re-check passed, order placed), reject with note, stop with a request pending, `status`, `verify`, read-only `dashboard`. Not exercised: approval of a proposal from a real model.
  - Found and fixed two label bugs in the reduced-approval control (asset and price bound missing); test in `tests/dashboard_states.rs`.

---

## Dependencies & Execution Order

### Phase dependencies

- **Setup (1)** → **Foundational (2)** → all user stories. Stories start only after Phase 2.
- **US1 (P1)**: after Phase 2. MVP. Uses the desk threshold state set in tests; no dependency on US2.
- **US2 (P1)**: after Phase 2; independent of US1 code except sharing `desk.rs` and `dashboard/mod.rs` (sequence edits, or use T047/T048 after T035 to avoid conflicts).
- **US3**: after US1 (extends `Decide` and the approve handler, T037/T038).
- **US4**: after US1 (needs `Park`, `Decide`, re-check). T066 extends T037; T065 extends T034.
- **US5**: after Phase 2 and T034 (verifies the gate call site).
- **US6**: after US1 (concurrency of `Decide`); T074 refines T037.
- **Polish (9)**: after all desired stories.

### Within a story

Tests first and failing → types/desk logic → HTTP handlers → UI/CLI display. Tasks touching `desk.rs`, `dashboard/mod.rs`, or `cycle.rs` are NOT parallel with each other.

### Key task chains

- T013 → T014 → T015 (Executor binding) → T037 (approved entry).
- T021 → T022 → T023 → T024, T025 (storage) → T035 (append `created`) → T037.
- T026 → T027, T028 → T038/T048/T058.

## Parallel Opportunities

- Phase 1: T002, T003 in parallel.
- Phase 2 tests T004–T012 together; then T016, T017, T018, T019, T020 (separate files) together; T029 any time.
- US1: tests T030–T033 together; then T039, T040, T041 in parallel (different files) after T035/T037.
- US2: tests T043–T046 together; T049, T050, T051 in parallel after T047.
- US3: tests T053–T055 together; T059 parallel with T058.
- US4: tests T060–T063 together; T068, T069 in parallel.
- US5 and US6 tests (T070, T072, T073) can be written in parallel with US3/US4 work once Phase 2 is done.
- Polish T076–T079 in parallel.

### Parallel example: User Story 1

```text
Task: "approval_gate.rs routing scenarios"          (T030)
Task: "approval_approve.rs re-check scenarios"       (T031)
Task: "dashboard_instance_view.rs request panel"     (T032)
Task: "dashboard_record.rs approval section"         (T033)
```

## Implementation Strategy

### MVP first (US1)

1. Phase 1 + Phase 2 (including the Executor binding and v6 storage; verify T004–T012 pass).
2. Phase 3 (US1) — stop and validate: 120 USDT vs 50 parks, approve places one bound order.
3. Demo with the threshold injected through the desk; the real control arrives with US2.

### Incremental delivery

1. US1 → gate and approve (MVP).
2. US2 → threshold control and confirmation (completes both P1 stories; first usable release).
3. US3 → reduce / reject.
4. US4 → expiry, failing re-check, halt/stop, reopen (needed before relying on it with live money).
5. US5 / US6 → regression guards for exits and concurrency.
6. Polish → full quality gates.

## Notes

- Constrained fields are cited as `data-model.md` `Entity.field`; the canonical rules (bounds, precision, nullability) live there and are not restated.
- Commit after each task or logical group; each checkpoint is a safe stop.
- The live-mode default (zero) and backtest default (unlimited) are verified only by the `default_for(Mode)` test (T004).
