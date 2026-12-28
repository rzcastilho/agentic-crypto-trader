# Implementation Plan: Approval Gate and Autonomy Threshold

**Branch**: `feature/009-approval-gate` | **Date**: 2026-12-27 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/009-approval-gate/spec.md` (breakdown id 001,
approval-gate, wave 002-operator-control).

## Summary

Each Instance gets an **autonomy threshold** ("unlimited" or an exact quote-currency amount;
default unlimited in paper/backtest, zero in live). After the Policy Engine's first pass, a pure
gate routes an entry: order value ≤ threshold → Executor as today; above → an **Approval Request**
is durably appended and the Executor is not called. The Operator approves, approves with a reduced
quantity, or rejects from the dashboard through the first state-changing, guard-protected routes.
Approving triggers a Policy Engine **re-check** (new phase `re_check_on_approval`, evaluation
`<cycle_id>:<n>` in the request's own cycle) against current price and limits; the Executor accepts
only the approval that re-check issues. Requests expire at the earlier of the next candle close
and creation + 30 min, are cancelled on halt or stop, and a single-writer `ApprovalDesk` actor per
Instance guarantees exactly one resolution. Every threshold change and request event is an
append-only `approval` trail entry; Decision Records move to format v6. Risk-reducing actions
bypass the gate entirely.

**Assumptions recorded** (headless; no Operator questions): (1) The expiry wake-up is a 250 ms
desk tick comparing the injected clock with the stored expiry, rather than a new `Clock::sleep`
method (research R5) — rejected alternative widens a core trait for one caller. (2) Raise
confirmation is a server-issued single-use token (research R9) — rejected alternative, a browser
`confirm()` only, is bypassable by a hand-made request. (3) Approval events live in the main
hash-chained trail as a new entry kind (research R7) — rejected alternative, a sidecar file, is not
tamper-evident. (4) Raise-confirmation tokens are valid 5 minutes; a default of this plan, not an
Operator setting.

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`)

**Primary Dependencies**: existing workspace crates only — axum 0.8 (dashboard routes), tokio
(desk actor, mpsc/oneshot, interval), rust_decimal (threshold, quantities), serde/serde_json
(`deny_unknown_fields` bodies, trail entries), sha2 (action digest, opaque session id), uuid v7
(request ids, drawn only from the injected `ids::IdGenerator`; confirm tokens from an injected
`TokenSource` — no direct `Uuid::now_v7`/OS RNG in approval code, FR-031), time/jiff (UTC, interval boundaries), thiserror, tracing. TLS stays rustls via
reqwest/tokio-tungstenite. No new crate.

**Storage**: the Instance's append-only hash-chained audit trail (`records/<id>/`, feature 003):
new `approval` entry kind (body v1) and Decision Record format v6; readers accept v1–v6. No
sidecar file for approvals. Threshold and pending request are folded from the trail on read-only
reopen.

**Testing**: cargo-nextest via `mise run test`; hermetic integration tests in
`crates/actrader/tests/` with `exchange::fake`, `gateway::fake`, scripted Strategist, fake clock
plus paused tokio time (`tokio/test-util`); proptest for threshold routing and quantity validation;
assert_cmd for `status`/`record show`/`stop`; committed refuse-to-overwrite trail fixture for v6.

**Target Platform**: single static `actrader` binary (Linux and macOS), dashboard on loopback.

**Project Type**: CLI + embedded local web dashboard (single Cargo binary target).

**Performance Goals**: expiry recorded within 2 s of `expires_at` (SC-004; desk tick 250 ms); an
open page shows status changes within 2 s via the existing SSE stream; gate routing adds no
measurable time to a cycle (pure comparison).

**Constraints**: no AI call or Model Gateway dependency in `approval/` (Constitution I, FR-031);
all time from the injected clock; exact decimals; append before reply/execute; dashboard only on
loopback with the 007 guard; first valid action wins.

**Scale/Scope**: one Instance, one pair, at most one pending request per Instance; ~6 new source
files, edits to ~12 existing ones, ~10 new integration test files.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

### I. Reasoning Is Separated from Authority (NON-NEGOTIABLE)

- [x] No AI call between "allowed" and "order sent" — `approval/` depends only on `policy`,
  `execution`, `audit`, `clock`; a `tests/agent_boundaries.rs`-style dependency test is extended to
  forbid `gateway` imports in `approval/`.
- [x] Agent output stays typed and inert — agents have no channel to the `ApprovalDesk`; threshold
  or approval phrases in agent/announcement text are recorded as `control_attempt` and never act
  (research R12).
- [x] Executor accepts only a pass bound to the exact action and cycle — `Approval` carries
  `phase`; a gated entry is accepted only with the `re_check_on_approval` approval of the request's
  cycle, and the digest covers the approved quantity (research R2).
- [x] Only the Operator changes limits — threshold changes only via guarded `POST /api/threshold`;
  no CLI/config/agent path.

### II. Safety Survives the Process (NON-NEGOTIABLE)

- [x] Protective stop for every position — unchanged 006 path; approved entries get the same
  stop placement (US1 scenario 3 test asserts it).
- [x] Persist before acting — request `created`, `operator_action`, `re_check`, `status` are
  appended (with `AppendReceipt`) before replying or calling the Executor; a failed append places
  nothing (FR-024). Idempotent client order ids unchanged (006).
- [x] Missing data fails entries, passes exits — the re-check runs the freshness rule; exits bypass
  the gate and are never delayed by a pending request (FR-025).
- [x] No withdrawal/transfer path — N/A to touch: the feature adds no exchange call beyond 006's
  Executor.

### III. Operator-Owned Hard Limits, Proven by Tests

- [x] No rule changes; the new phase reuses every existing rule — each rule's pass/fail tests are
  extended with a re-check-phase case for tolerance, freshness, halt, and entry-limit rules.
- [x] Values computed by the system — max loss on a request is the Policy Engine's measured
  risk-per-trade; order value is quantity × reference (RP-1.2).
- [x] Pure engine, no clock read — the gate and the re-check input builder take time as a value;
  proptest covers threshold routing and reduced-quantity rounding.

### IV. Exact Money and Exchange Neutrality

- [x] `Decimal` for threshold, quantities, order values; decimal places bounded by the quote
  precision from `TradingRules`; reduced quantity off the increment is refused (FR-014), never rounded, never above proposed.
- [x] No exchange-specific type outside the adapter — the desk uses `exchange::types::TradingRules`
  only.
- [x] Timestamps UTC — all `approval` entry times from the injected UTC clock.

### V. Single Static Rust Binary

- [x] One binary, assets embedded — UI additions go into the existing embedded `app.js`/`app.css`.
- [x] rustls only — no new dependency.
- [x] `forbid(unsafe_code)` — workspace lint unchanged; new modules contain no `unsafe`.
- [x] CLI contract — `status --json` and `record show --json` gain fields; human output readable
  without colour; errors on stderr ([contracts/cli.md](./contracts/cli.md)).

### VI. Test-First, Hermetic, and Deterministic

- [x] Tests first — tasks will order each story's failing tests before implementation.
- [x] Hermetic — fakes for exchange and AI; dashboard tests on loopback in-process.
- [x] Injected time — expiry, countdown, and late-action checks use the fake clock (research R5).
- [x] Coverage of state transitions — every request status transition and the Executor's new
  refusal have tests.

### VII. Secrets and Least Privilege

- [x] CSRF protection for state-changing actions — all three new routes behind the 007 guard
  (Host, Origin/Referer, session token); SC-008 hostile-request test.
- [x] Session secret never stored — the recorded session id is a SHA-256 prefix of the secret, not
  the secret (FR-023).
- [x] Loopback default unchanged; remote access N/A (out of scope for this feature).
- [x] File permissions — no new file; the trail keeps its 0600/0700 permissions.

### VIII. Append-Only Audit and Observability

- [x] Append-only — status read from the latest appended `status` event; nothing edited in place.
- [x] Every order traces to a complete Decision Record — the request links its Decision Record;
  the Approval section is shown after Policy Engine results (FR-027).
- [x] NFR-7.4 messages — every error body carries what / did / next
  ([contracts/dashboard-approval-http.md](./contracts/dashboard-approval-http.md)).
- [x] Schema change ships with a migration — Decision Record v6 + `approval` v1, readers accept
  v1–v6, v1–v5 fixtures verified unchanged, new committed v6 fixture
  ([contracts/trail-entries-v6.md](./contracts/trail-entries-v6.md)).

### IX. Simplicity and Version-1 Scope

- [x] Spot, long-only, one pair — entries are buys only; no new mode.
- [x] No speculative seams — the desk is a concrete actor; no trait added. Live/backtest defaults
  exist only as a `default_for(Mode)` rule that the spec requires.
- [x] Out-of-scope items not built — Account-view/phone approval, alerts, restart/resume, Reviewer
  delivery are excluded.

### Workflow gates

- [x] `mise run check` (fmt, clippy `-D warnings`, nextest, release build) and `mise run deny`
  required before merge.
- [x] Changes touch Policy Engine (`Phase`), Executor (binding), and record storage — tests proving
  NON-NEGOTIABLE guarantees are planned (Executor refuses first-pass approval for gated entry; no
  order without durable append; exits never gated).

**Result**: PASS before Phase 0. **Post-design re-check**: PASS — the Phase 1 design
([data-model.md](./data-model.md), [contracts/](./contracts/)) introduces no violation; no
Complexity Tracking entry is required.

## Project Structure

### Documentation (this feature)

```text
specs/009-approval-gate/
├── plan.md              # This file
├── research.md          # Phase 0 output
├── data-model.md        # Phase 1 output
├── quickstart.md        # Phase 1 output
├── contracts/
│   ├── dashboard-approval-http.md
│   ├── trail-entries-v6.md
│   └── cli.md
├── checklists/requirements.md
└── tasks.md             # Phase 2 output (/speckit-tasks, not created here)
```

### Source Code (repository root)

```text
crates/actrader/src/
├── approval/                  # NEW module (no gateway dependency)
│   ├── mod.rs
│   ├── threshold.rs           # AutonomyThreshold, parse, order, default_for(Mode), confirmation text
│   ├── gate.rs                # pure route(order_value, threshold, pending) -> Route
│   ├── request.rs             # ApprovalRequest, expiry, rationale truncation, constants
│   ├── decision.rs            # OperatorDecision validation (reduced quantity, note)
│   ├── desk.rs                # ApprovalDesk actor: commands, expiry tick, re-check, executor call
│   └── fold.rs                # ApprovalOutcome / ThresholdState folded from trail entries
├── lib.rs                     # + pub mod approval
├── policy/input.rs            # Phase::ReCheckOnApproval
├── policy/approval.rs         # Approval.phase
├── policy/mod.rs              # evaluate() accepts phase + evaluation index
├── execution/executor.rs      # EntryOrigin, refuse gated entry without re-check approval
├── audit/envelope.rs          # EntryKind::Approval
├── audit/record.rs            # Decision v6 reasons, approval entry bodies
├── audit/trail.rs             # append_approval(), append_decision_v6()
├── audit/mod.rs, formats.rs   # RECORD_FORMAT_VERSION = 6, readers accept v6
├── audit/cycle.rs             # call gate; ExpireDue before gating; CancelForHalt
├── audit/verify.rs            # count/verify approval entries
├── instance.rs                # spawn desk; CancelForStop on stop
├── dashboard/mod.rs           # POST routes
├── dashboard/view.rs, source.rs, sse.rs      # approval + threshold view state, Stored fold
├── dashboard/instance_page.rs, record_view.rs, glossary.rs, html.rs
├── dashboard/assets/app.js, app.css          # request panel, countdown, confirmation dialog
└── output.rs                  # status threshold line, record show Approval section

crates/actrader/tests/
├── approval_gate.rs, approval_approve.rs, approval_threshold.rs, approval_expiry.rs,
├── approval_recheck_fail.rs, approval_exits.rs, approval_concurrency.rs,
├── approval_security.rs, approval_reopen.rs, trail_v6.rs
├── common/approval.rs         # helpers: scripted proposal of given order value, desk client
└── fixtures/audit/trail-v1-v2-v3-v4-v5-v6/   # written once by the generator
```

**Structure Decision**: Keep the existing single-crate Cargo workspace (`crates/actrader`, one
binary target `actrader`). The feature adds one module directory `crates/actrader/src/approval/`
alongside the existing `policy/`, `execution/`, `audit/`, and `dashboard/` modules, edits those
modules at the listed integration points, and adds integration tests under
`crates/actrader/tests/` next to the existing `policy_*`, `execution_*`, and `dashboard_*` suites.
No new crate, binary, or asset directory.

## Phase 0 and Phase 1 outputs

- [research.md](./research.md) — R1–R14: gate placement, re-check binding, desk actor, expiry tick,
  storage format, threshold type, confirmation token, routes, display, control attempts, reopen,
  stack.
- [data-model.md](./data-model.md) — threshold, request and its state machine, operator decision
  validation, re-check, outcome fold, changes to existing types.
- [contracts/](./contracts/) — dashboard HTTP endpoints and view state, trail `approval` entries
  and Decision v6, CLI output changes.
- [quickstart.md](./quickstart.md) — gates, per-story hermetic test commands, manual paper run.

## Complexity Tracking

No constitution violation; nothing to justify.

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| None | — | — |
