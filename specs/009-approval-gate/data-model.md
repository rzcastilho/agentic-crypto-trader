# Data Model: Approval Gate and Autonomy Threshold (009)

Types live in `crates/actrader/src/approval/` unless noted. All money is `rust_decimal::Decimal`;
all times are UTC `time::OffsetDateTime` from the injected `Clock`. Stored forms are in
[contracts/trail-entries-v6.md](./contracts/trail-entries-v6.md).

## 1. AutonomyThreshold (`approval/threshold.rs`)

| Field | Type | Rule |
|---|---|---|
| value | `Unlimited` \| `Limit(Decimal)` | `Limit` ≥ 0, scale ≤ quote price precision of the pair's `TradingRules` |

- Order: `Limit(a) < Limit(b)` iff `a < b`; every `Limit < Unlimited`.
- `default_for(Mode)`: Paper → `Unlimited`, Backtest → `Unlimited`, Live → `Limit(0)` (FR-002).
- `admits(order_value)`: `Unlimited` → true; `Limit(t)` → `order_value <= t` (inclusive, FR-001).
- `is_raise(old, new)`: `new > old` (FR-004). `new == old` → no-op, nothing recorded.
- Parse errors (`ThresholdError`): `Negative`, `NotANumber`, `TooManyDecimals { allowed }`,
  `RulesNotLoaded` — each renders a message naming the value that stays in force (FR-005).

### ThresholdState (held by the desk; derived from the trail on reopen)

| Field | Type |
|---|---|
| current | `AutonomyThreshold` |
| source | `Default(Mode)` \| `Dashboard { at }` (shown by `actrader status`) |
| history | `Vec<ThresholdChange>` |

### ThresholdChange (appended, `approval` entry `event = threshold_changed`)

`at`, `previous`, `new`, `initiator = "Operator"`, `session` (opaque id), `confirmed: bool`
(true for raises).

### PendingRaise (in memory only)

`token` (128-bit, hex, drawn from the injected `TokenSource`: production `Uuid::new_v4` (OS RNG, existing uuid `v4` feature), tests deterministic sequence; FR-031), `previous`, `new`, `issued_at`, `valid_until = issued_at + 5 min`.
Single use; void if `current != previous` when presented.

## 2. ApprovalRequest (`approval/request.rs`)

| Field | Type | Source (frozen at creation, FR-009) |
|---|---|---|
| request_id | UUID v7 | from the injected `ids::IdGenerator` (production `UuidV7Generator`, tests `SequenceIdGenerator`); never `Uuid::now_v7` directly (FR-031) |
| instance_id | `InstanceId` | Instance |
| cycle_id | UUID | the cycle whose Decision Record proposed the entry |
| decision_record_id | UUID | that Decision Record |
| first_evaluation_id | `"<cycle_id>:0"` | first-pass `PolicyEvaluation` |
| pair, side (`buy`) | from Trade Proposal | |
| quantity, reference_price, stop_price, target_price \| time_exit_candles, method, tolerance | `Action` of the evaluated entry | |
| order_value | `ProposalFigures.order_value` | quantity × reference |
| entry_bound | `reference × (1 + tolerance)` (006 FR-006) | shown on the approve label |
| max_loss_quote, max_loss_pct_capital | risk-per-trade measured by the Policy Engine | never an agent figure |
| reward_to_risk | `ProposalFigures.reward_to_risk` | decision cycle |
| rationale | Strategist rationale (full, stored unaltered) | display: first 3 sentences |
| concerns | Risk Manager concerns (may be empty → "none raised") | |
| threshold_at_creation | `AutonomyThreshold` | for the record |
| created_at, expires_at | clock | `expires_at = min(next_close(created_at), created_at + 30 min)` |

Constants: `EXPIRY_CAP = 30 min`, `RATIONALE_SENTENCES = 3`, `NOTE_MAX_CHARS = 500`.

### Status (stored; latest appended `status` event wins)

```text
pending ──approve (re-check pass)────────────▶ approved
pending ──approve reduced (re-check pass)────▶ approved_reduced
pending ──approve/approve reduced (re-check fail)▶ cancelled (reason: failing rules)
pending ──reject───────────────────────────────▶ rejected (note?)
pending ──expires_at reached / action at ≥ expires_at▶ expired
pending ──loss halt───────────────────────────▶ cancelled (reason: halt)
pending ──Instance stop────────────────────────▶ cancelled (reason: "Instance stopped")
```

All non-pending states are terminal. Exactly one terminal transition per request (FR-023).
Display-only label `ended_without_decision`: latest stored status is `pending` and the Instance
process is no longer running (read-only reopen, `record show`); never stored (FR-022).

### Invariants

- At most one `pending` request per Instance (FR-010).
- A request exists only if its `created` entry was durably appended (`AppendReceipt`); otherwise
  the cycle records discard `approval_request_not_recorded` (FR-024).
- Threshold changes never touch an existing request (FR-006).

## 3. OperatorDecision (`approval/decision.rs`)

`enum OperatorDecision { Approve, ApproveReduced { quantity: Decimal }, Reject { note: Option<String> } }`
with `session` (opaque id) and `received_at` (Instance clock).

Validation (before the re-check; a failure leaves the request pending and appends nothing —
invalid input is answered with a message, not recorded):

- `ApproveReduced.quantity`: `> 0`, `< proposed`, multiple of `quantity_increment`,
  `>= min_quantity`, `quantity × reference >= min_notional`. Equal to proposed → treated as
  `Approve`. Otherwise `QuantityError { reason, allowed_range }` (FR-014).
- `Reject.note`: plain text, ≤ 500 chars, else `NoteTooLong` (FR-016).
- Received at or after `expires_at` → request is expired (appended if not yet) and the action is
  refused `Expired` (FR-021).
- Request not pending → refused `AlreadyResolved { status, at, action, session }` (FR-023).

## 4. ApprovalRecheck

A `PolicyEvaluation` (005) with `phase = re_check_on_approval`, `evaluation_id =
"<request.cycle_id>:<n>"` (n ≥ 1), the approved quantity, current price/limits/halt/freshness,
and every rule's inputs and result. Stored inside the `approval` entry `event = re_check`.
`Approval::issue` on its `AppendReceipt` yields the only approval the Executor accepts for the
entry (`Approval.phase == ReCheckOnApproval`, `ExecutableAction::Approved.origin =
ApprovalRequest(request_id)`).

Append order on approve: `operator_action` → `re_check` → `status` (approved / approved_reduced /
cancelled) → Executor call (FR-017, FR-018).

## 5. ApprovalOutcome (read model, `approval/fold.rs`)

Folded per request from `approval` entries: final status, resolved_at, action that won, session,
approved_quantity, note, re-check rule results, cancellation reason. Feeds the Decision Record
approval section (FR-027), the Instance view history, and read-only reopen (FR-028).

## 6. Changes to existing types

| Type | Change |
|---|---|
| `policy::input::Phase` | add `ReCheckOnApproval` (`re_check_on_approval`) |
| `policy::approval::Approval` | add `phase` |
| `execution::executor::ExecutableAction::Approved` | add `origin: EntryOrigin` |
| `execution::executor::RefuseReason` | `NotBound` also covers a gated entry without a re-check approval |
| `audit::envelope::EntryKind` | add `Approval` (`"approval"`) |
| `audit::record` | Decision v6: outcome reason `awaiting_approval` + `approval_request_id`; discard reasons `approval_request_pending`, `approval_request_not_recorded` |
| `audit::RECORD_FORMAT_VERSION` | 5 → 6 |
| `dashboard::view::InstanceViewState` | add `approval: Option<RequestView>`, `threshold: ThresholdView`, `approval_history` |
| `output` (`actrader status`) | threshold line with source |

## 7. Relationships

```text
Instance 1──1 ThresholdState 1──* ThresholdChange
Instance 1──0..1 pending ApprovalRequest; 1──* ApprovalRequest (history)
DecisionRecord 1──0..1 ApprovalRequest 1──0..* ApprovalRecheck (normally ≤1)
ApprovalRecheck 1──0..1 Approval ──▶ Executor entry order (006)
```
