# Research: Approval Gate and Autonomy Threshold (009)

All Technical Context items were resolvable from the spec, the constitution, and the existing
code in `crates/actrader/src`; no open clarification remains. Each decision below records what
was chosen, why, and what was rejected.

## R1. Where the gate sits in the code

- **Decision**: A new pure module `crates/actrader/src/approval/gate.rs` with
  `fn route(order_value, threshold, pending: bool) -> Route { Execute | Park | DiscardPending }`.
  It is called from the cycle runner (`src/audit/cycle.rs`) at the point where today the first
  approved `PolicyEvaluation` is turned into `self.approval` via `Approval::issue` (around
  `cycle.rs:1119`). For `Park`, the runner does **not** keep the first-pass `Approval`; it creates
  the Approval Request instead. Only entries (`ActionType::Entry`) are routed; every other action
  class bypasses the gate (FR-025).
- **Rationale**: The runner already owns the "policy pass → executor" hand-off; inserting a pure
  function there keeps the gate deterministic and free of I/O (Constitution I, III, VI) and keeps
  exits untouched by construction.
- **Alternatives rejected**: (a) gating inside the Executor — the Executor would then hold
  parked state and need to know thresholds, mixing concerns and making the "Executor is not
  called" guarantee untestable; (b) gating inside the Policy Engine as a rule — a threshold is not
  a risk rule, and a "failed" rule would read as a rejection, not a parking.

## R2. Binding the Executor to the re-check, not the first pass

- **Decision**: `policy::approval::Approval` gains a `phase: Phase` field copied from the
  evaluation. `Phase` gains `ReCheckOnApproval` (serde `re_check_on_approval`).
  `ExecutableAction::Approved` gains `origin: EntryOrigin { Automatic, ApprovalRequest(RequestId) }`.
  `executor::decide_approved` refuses (`RefuseReason::NotBound`) an `ApprovalRequest` entry whose
  approval phase is not `ReCheckOnApproval` or whose evaluation id is `<cycle>:0`. The cycle id
  passed to `accepts` is the **request's** cycle id (spec Clarification "Which cycle…").
- **Rationale**: Constitution I requires a pass bound to the exact action and cycle; the existing
  digest already binds the action (quantity included, so a reduced quantity gets a new digest).
  Adding the phase makes "the first-pass approval is never accepted for a gated entry" a type-level
  check with a failing test.
- **Alternatives rejected**: a separate `RecheckApproval` type — duplicates `Approval` for one
  field; trusting the runner to drop the first-pass approval — not testable at the Executor.

## R3. Re-check evaluation input

- **Decision**: Re-use `policy::evaluate` with a `PolicyInput` built exactly as for the initial
  phase, but with `phase = ReCheckOnApproval`, `evaluation_id = "<cycle_id>:<n>"` (n = next free
  index in that cycle, normally 1), `action.quantity = approved quantity`, the proposal's own
  reference price/method/tolerance/stop/target, and the **current** market view, risk state,
  limits, and halt state at the moment the approval is processed. Missing or stale data fails the
  entry (RP-1.4) through the existing freshness rule.
- **Rationale**: one engine, one rule set; 005 already reserved the phase.
- **Alternatives rejected**: a reduced "re-check subset" of rules — would let a now-failing rule
  pass.

## R4. Serialising concurrent Operator actions (first valid wins)

- **Decision**: An `ApprovalDesk` actor (one tokio task per Instance, `src/approval/desk.rs`) owns
  the pending request and the threshold. Dashboard handlers send `DeskCommand`s on an `mpsc`
  channel with a `oneshot` reply; the cycle runner sends `Park`, `ExpireDue(close_time)`,
  `CancelForHalt`, `CancelForStop` through the same channel. The actor processes commands strictly
  in arrival order, appends to the trail **before** replying or calling the Executor, and answers a
  late action with the recorded outcome (`AlreadyResolved { status, at, action, session }`).
- **Rationale**: a single writer makes FR-023 and SC-006 hold without locks or compare-and-swap,
  and gives a natural place to check expiry with the Instance's clock (FR-021).
- **Alternatives rejected**: `Mutex<Option<ApprovalRequest>>` shared between handlers and runner —
  works, but interleaving trail appends and executor calls under a std mutex across `.await` is
  error-prone; a per-request idempotency key from the browser — still needs serialisation and
  adds a client contract.

## R5. Expiry wake-up on an injected clock

- **Decision**: The `Clock` trait has no sleep. The desk runs a `tokio::time::interval` tick of
  250 ms (the dashboard's existing `REFRESH_EVERY`) and on each tick compares `clock.now()` with the
  stored `expires_at`; when due it appends the `expired` record and publishes an update on the
  existing SSE stream. Every approve/reject is also checked against `expires_at` on arrival, so the
  outcome never depends on tick latency (spec clarify session). At a candle close the runner first
  sends `ExpireDue(close_time)` and awaits it before gating that close (FR-010).
- **Rationale**: 250 ms ≪ the 2 s bound of FR-020/SC-004; tests advance the fake clock and the
  paused tokio time together (dev-dependency `tokio/test-util` already present).
- **Alternatives rejected**: adding `sleep_until` to `Clock` — widens a trait every component
  implements for one caller; computing expiry only at render time — the record would not exist when
  no page is open.

## R6. Expiry time

- **Decision**: `expires_at = min(next_close_after(created_at, interval), created_at + 30 min)`,
  using `domain::interval` boundary arithmetic already used by the cycle scheduler. Stored on the
  request. `EXPIRY_CAP = 30 min` is a constant in `approval::request`.
- **Rationale**: spec Clarification; deterministic and testable with examples 10:15:20→10:30 and
  08:00:20 (4h)→08:30:20.

## R7. Storage: new trail entry kind and decision format v6

- **Decision**: Add `EntryKind::Approval` (`kind = "approval"`, body `v = 1`) for all request and
  threshold events (created, operator_action, re_check, status, threshold_changed,
  control_attempt). Decision Records gain format **v6**: a new outcome reason
  `awaiting_approval` with `approval_request_id`, a new discard reason
  `approval_request_pending`, and a new discard reason `approval_request_not_recorded`.
  `RECORD_FORMAT_VERSION` becomes 6; readers accept 1–6. `Phase::ReCheckOnApproval` appears only in
  `approval` entries, so older decision formats never contain it. A committed fixture
  `tests/fixtures/audit/trail-v1-…-v6/` is written once by the refuse-to-overwrite generator; the
  v1–v5 fixtures must verify unchanged (NFR-10.5, Constitution VIII).
- **Rationale**: the hash chain, `verify`, and the append receipt (`AppendReceipt`) already exist;
  appending a new kind keeps every earlier byte untouched. Status is read by folding `approval`
  entries per request id (latest wins), like `audit::trades::fold_trail` does for orders.
- **Alternatives rejected**: a separate `approvals.jsonl` sidecar — not hash-chained, so not
  tamper-evident; rewriting the decision record's outcome — forbidden (append-only).

## R8. Threshold value type and validation

- **Decision**: `enum AutonomyThreshold { Unlimited, Limit(Decimal) }` with total order
  (`Unlimited` highest). Parse from the form string: trimmed; `"unlimited"` (case-insensitive) →
  `Unlimited`; otherwise `Decimal::from_str_exact`, must be `>= 0`, `scale() <= quote price
  precision` from the loaded `TradingRules`; otherwise a typed `ThresholdError` with an NFR-7.4
  message. `default_for(mode)` → `Unlimited` for paper/backtest, `Limit(0)` for live.
  `is_raise(old, new)` = `new > old`.
- **Rationale**: exact decimals (Constitution IV); comparison `order_value <= limit` is inclusive.
- **Alternatives rejected**: `Option<Decimal>` with `None = unlimited` — reads ambiguously at call
  sites and in JSON.

## R9. Raising confirmation without client-side trust

- **Decision**: Two-step server-side flow. `POST /api/threshold` with `{value}`: if lower or equal
  it applies (or no-ops) at once; if it is a raise, the server stores nothing and answers
  `409 confirmation_required` with the exact confirmation text and a `confirm_token` (HMAC-free
  random nonce held by the desk, bound to `(old, new)`, single use, valid 5 minutes).
  `POST /api/threshold` with `{value, confirm_token}` applies it if the current value is still
  `old`. Dismissing simply never sends the second request.
- **Rationale**: a hand-made request cannot skip the confirmation (FR-004); the text is generated
  server-side so tests can assert it.
- **Alternatives rejected**: client-only `confirm()` dialog — bypassable and untestable from Rust.

## R10. Dashboard routes and protection

- **Decision**: The first state-changing routes of the dashboard: `POST /api/threshold`,
  `POST /api/approval/{request_id}/approve`, `POST /api/approval/{request_id}/reject`. They sit
  behind the existing `dashboard::guard` (Host, Origin/Referer, per-session token on non-GET).
  Bodies are JSON parsed with `deny_unknown_fields`, so a body carrying `price`, `stop`, `target`,
  or `tolerance` is refused `400 unknown_field` (FR-015). Only served by `actrader start`
  (`DashboardSource::Live`); `actrader dashboard` (Stored) answers `409 read_only`. The opaque
  session id is a SHA-256 prefix of the session secret's hex — never the secret itself.
- **Rationale**: reuse 007's tested guard; deny-unknown-fields is the constitution's parsing rule.

## R11. Display and inert text

- **Decision**: Server-rendered HTML in `dashboard/instance_page.rs` and
  `dashboard/record_view.rs` using the existing escaping helpers in `dashboard/html.rs`; the
  embedded `app.js` updates the request panel from the SSE `state` event (new `approval` field in
  the view state) and computes the countdown from `expires_at − instance_now`. Glossary entries
  added to `dashboard/glossary.rs`. Rationale truncation: split on `[.!?]` followed by whitespace or
  end of text; first three sentences.
- **Rationale**: matches 007 (no frontend framework, assets embedded — Constitution V).

## R12. Agent attempts to change the threshold or approve

- **Decision**: Reuse the existing `IgnoredControlAttempt` detection (`warn_of_control_attempts`
  in `cycle.rs`) and extend its vocabulary with threshold/approval phrases; an attempt appends an
  `approval` entry `control_attempt` and shows a note on the cycle. Agents still have no channel
  to the desk (they produce typed outputs only), so the attempt can never act.

## R13. Read-only reopen and "ended without a decision"

- **Decision**: `dashboard::source::Stored` folds `approval` entries; a request whose latest status
  is `pending` and whose Instance lifecycle record is not `Running` in this process is displayed as
  `ended_without_decision` (derived, never stored). `actrader record show` prints the same label.

## R14. Stack confirmation

- **Decision**: No new crate. Rust 1.100.1 / edition 2024 (mise-pinned), axum 0.8, tokio,
  rust_decimal, serde/serde_json, sha2, uuid v7, time/jiff, thiserror, tracing; tests with
  cargo-nextest, proptest, assert_cmd, tempfile; reqwest/tokio-tungstenite already on rustls.
  `cargo deny` unaffected.
