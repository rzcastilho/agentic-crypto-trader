# Research: Instance Kill Switch, Resume, and Manual Position Control

Phase 0 output for [plan.md](./plan.md). The spec's Clarifications already fix behaviour; this file
records the *implementation* decisions. Every open technical question is resolved below.

## R1 — Where the kill is serialized with the Executor

- **Decision**: A new single-writer `ControlDesk` actor per Instance (`src/control/desk.rs`), fed by
  an `mpsc` channel, owns every Operator control (kill, resume, close, cancel, tighten, request
  cycle). It talks to the existing execution task (`execution/task.rs`) and the cycle runner
  (`audit/cycle.rs`) through their existing command channels, adding commands `Kill`, `ManualExit`,
  `CancelEntry`, `TightenStop`, `RequestCycle`. The execution task already processes commands one
  at a time, so "kill acknowledged → no entry order" is enforced inside that task: once it has
  handled `Kill`, its `killed` flag makes `PlaceEntry` an error (`EntryRefused::Killed`) before any
  order request is built.
- **Rationale**: one place decides order of arrival (spec "one at a time, in the order they reach
  it"); reuses 009's `ApprovalDesk` pattern; the Executor's own task is the only place that can
  guarantee no entry slips past the acknowledgement (FR-009).
- **Alternatives**: a shared `AtomicBool killed` checked by the cycle runner — rejected, races with
  an entry already handed to the Executor; extending `ApprovalDesk` — rejected, mixes two object
  lifecycles (one control per object, spec clarify).

## R2 — How CLI requests reach the running Instance

- **Decision**: Generalise 005's `<id>.resume.json` into a request inbox: the CLI writes
  `<instances>/<id>.control/<request_id>.json` (mode 0600, written to a temp name then renamed) with
  a `ControlRequest` (`deny_unknown_fields`); the Instance's existing 100 ms `STOP_POLL` tick
  (`instance.rs`) reads the directory in name order (request ids are UUID v7 → time order), forwards
  each to the `ControlDesk`, and writes the answer to `<id>.control/<request_id>.answer.json` before
  deleting the request. The CLI polls for the answer up to 10 s (spec clarify). The legacy
  `<id>.resume.json` is still read and translated to a drawdown `Resume` request, so a 005 CLI keeps
  working.
- **Rationale**: same mechanism as `actrader stop` (spec FR-029: "same request path"); no socket,
  no new crate; request id makes a re-run idempotent (FR-026) and lets a late answer be found.
- **Alternatives**: loopback HTTP call to the dashboard — rejected, the dashboard may be closed and
  the CLI would need the session secret; a Unix socket — rejected, new lifecycle to manage and not
  needed for ≤ 10 Hz control traffic.

## R3 — Policy Engine path for Operator and kill actions

- **Decision**: Add `Phase::OperatorAction` and `Phase::KillSwitch` to `policy::input::Phase`, and
  Position Actions `ManualClose`, `CancelEntry`, `TightenStop { new_stop }` plus `KillCancel`,
  `KillSell` to the action enum evaluated by `policy::evaluate`. Risk-reducing actions (close,
  cancel, kill cancel/sell) go through the existing exit path (RP-1.4: missing data passes exits)
  and skip the autonomy gate and activity limits (RP-6.5). Tighten stop runs the existing RP-3.4
  stop-direction rule and the 005 exchange-constraint rule ("stop not at or above best bid"), plus a
  new pure precheck in `control/validate.rs` for "unchanged" and "off increment" (no evaluation
  needed, spec clarify). Each evaluation is appended, then `Approval::issue` binds it; the Executor
  checks the binding as today. A new risk-reducing exit-path action `RestoreProtection { stop,
  target, qty }` covers re-placing the stop and target after a failed kill or close sale (same
  stop/target prices as before, `qty` = remaining quantity, never larger); it skips the autonomy
  gate and activity limits like the other exits.
- **Retries and re-protection**: an Approval is single-use and covers exactly one order command.
  Every flatten/close sale attempt (`KillSell`/`ManualClose`, quantity = remaining quantity at that
  attempt) and every `RestoreProtection` is evaluated afresh at the time it is made, the evaluation
  appended, and a new `Approval` issued for it under the **same control cycle id** as the kill or
  close (R4), with phase `KillSwitch` for a kill and `OperatorAction` for a close. No Approval is
  reused across attempts; an attempt whose evaluation is refused is not sent and is retried at the
  next scheduled time.
- **Rationale**: Constitution I and FR-006/FR-021: no shortcut; one rule set.
- **Alternatives**: a dedicated "operator override" path — rejected, an override is exactly what
  RP-1.1 forbids.

## R4 — Cycle id for actions outside a candle cycle

- **Decision**: Each Operator control that leads to an evaluation allocates a **control cycle id**
  (UUID v7 from the injected `IdGenerator`) and writes a Decision Record with
  `trigger = operator` (manual close/cancel/tighten) or `trigger = kill_switch`, `initiator`
  field, no agent outputs, the evaluation, and caused orders. A requested cycle uses
  `trigger = requested` and is otherwise a normal cycle. The control cycle stays open for the
  kill's or close's whole life: retried sells and `RestoreProtection` evaluations are added to it
  (R3), so their orders trace to the same Decision Record. Control-cycle approvals are not dropped
  at candle close; each is single-use and issued just before its order command.
- **Rationale**: `Approval` binds to `(cycle_id, action_digest, evaluation_id, phase)`; giving
  the control its own record keeps "every order traces to a Decision Record" (SM-4) without
  inventing a parallel binding.
- **Alternatives**: attach manual actions to the last scheduled cycle — rejected, approvals are
  dropped at the next candle close and the record would mix agent and Operator authorship.

## R5 — Records format and migration

- **Decision**: `RECORD_FORMAT_VERSION` 6 → 7. New envelope `EntryKind::OperatorAction` (body v1),
  Decision Record v7 adds `initiator: agents | operator | kill_switch` and `Trigger::{Requested,
  Operator, KillSwitch}`, `AbandonReason::Kill`, `ApprovalReason::KillSwitch`, and execution entry
  `residual` (dust). Readers accept v1–v7; v1–v6 records read with `initiator = agents`. A committed
  refuse-to-overwrite fixture `tests/fixtures/audit/trail-v1-…-v7/` is generated like the earlier
  ones and the `fixtures-audit` mise task is extended.
- **Rationale**: NFR-10.5, Constitution VIII; matches the 003–009 precedent.
- **Alternatives**: reuse 009's `approval.operator_action` body — rejected by spec clarify (009
  records stay unchanged).

## R6 — Kill state persistence and the Killed state

- **Decision**: `InstanceState::can_transition_to` gains Running→Killed, Halted→Killed,
  Killed→Running, Killed→Halted (resume while a halt is active), Killed→Stopping, Killed→Failed.
  The kill's detail (choice, origin, time, flatten status) is folded from the trail
  (`control/fold.rs`) and mirrored into the Instance record's transition reason for `status`/`list`.
  Halts keep being measured while Killed (risk state is independent of the label).
- **Rationale**: spec FR-008 and clarify; "resume to Halted" needs Killed→Halted (spec only lists
  Killed→Running but also says a resume with a halt active yields Halted — the transition table must
  allow it).
- **Alternatives**: a separate `killed` flag beside `Halted` — rejected, two sources of truth for
  "may it trade".

## R7 — Flatten algorithm and retry schedule

- **Decision**: `control/flatten.rs` holds a pure state machine
  `FlattenState { Pending, Selling{attempt}, Restoring, WaitingPrice{next_at}, Confirmed{residual},
  Unconfirmed }` driven by the execution task: cancel stop+target and place market sell as one
  command; on failure re-place stop+target for the remaining quantity (`RestoreProtection`, own
  evaluation and Approval, R3), then schedule the next try at
  `1,2,4,8,16,30,30…` s using the injected clock compared at the execution task's existing tick
  (no new `Clock::sleep`, same as 009 R5). Confirmation reads the position from attributed fills;
  `qty == 0` or `qty < min_quantity` → confirmed (dust recorded as `residual`). Each `Selling{attempt}`
  re-evaluates `KillSell` for the remaining quantity and gets a fresh Approval (R3). A manual close
  uses the same state machine with `ManualClose` in place of `KillSell` (spec FR-022).
- **Rationale**: Constitution II (never unprotected longer than one step), VI (injected clock).
- **Alternatives**: tokio `sleep` with real time — rejected, non-deterministic tests.

## R8 — Unwritable trail during a control

- **Decision**: Append the Operator Action (and evaluation) before any order command; retry the
  append twice immediately (3 total); on failure reply `Refused::TrailUnwritable` with the NFR-7.4
  triple and change nothing. Recorded as a Complexity Tracking item for live mode.
- **Rationale**: spec FR-010; paper-mode precedent of 006.

## R9 — Dashboard routes and confirmation

- **Decision**: New guarded `POST` routes: `/api/control/kill/preview`, `/api/control/kill`,
  `/api/control/resume/preview`, `/api/control/resume`, `/api/control/close/preview`,
  `/api/control/close`, `/api/control/cancel-entry/preview`, `/api/control/cancel-entry`,
  `/api/control/tighten-stop/preview`, `/api/control/tighten-stop`, `/api/control/request-cycle/preview`,
  `/api/control/request-cycle`. Each `preview` returns the server-built confirmation text plus a
  single-use confirm token (5 min, from 009's `TokenSource`); the action route requires the token
  and records the exact text bound to it. All behind the 007 guard (Host, Origin/Referer, session
  token). The kill routes stay enabled when the SSE stream is disconnected (front end only disables
  the others), per FR-030.
- **Rationale**: reuse 009 R9 (server-issued token proves the Operator saw *this* text); recorded
  confirmation text must be what was shown (DM-21).
- **Alternatives**: browser `confirm()` only — rejected, bypassable by a hand-made request.

## R10 — Halt banner live update

- **Decision**: Extend `dashboard/view.rs` state with `banner: Option<BannerView>` built by a pure
  `control/banner.rs` from the risk state + fold; it rides the existing SSE `state` event, so the
  measured value updates without reload. Text is HTML-escaped by `html.rs` (plain text only).
- **Rationale**: FR-018 with no new transport.

## R11 — Confirmation figures and estimates

- **Decision**: `control/confirm.rs` (pure) builds every confirmation text from a
  `ConfirmFigures` snapshot (position, avg entry, stop, target, best bid, taker fee rate, limits,
  threshold). Estimated proceeds = `qty × best_bid × (1 − taker_fee)`, result = proceeds −
  cost basis, both `Decimal`, labelled "estimate"; no bid → "estimate unavailable — no current
  price". New max loss at tightened stop = `(avg_entry − new_stop) × qty + exit fee estimate`.
- **Rationale**: FR-027, Constitution IV, RP-1.2 (system-computed values only).

## R12 — Idempotency and repeats

- **Decision**: Every control request carries a client `request_id` (dashboard: confirm token id;
  CLI: UUID v7 file name). The desk keeps the outcome per request id for the Instance lifetime (and
  it is in the trail), so a repeat returns the recorded outcome and places nothing. Kill on Killed
  → `NoChange` with status; close during flatten → refused "flatten under way".
- **Rationale**: FR-007, FR-026, SC-004.

## R13 — Stack confirmation

- **Decision**: Rust 1.100.1, edition 2024, single `actrader` binary, existing crates only
  (axum, tokio, rust_decimal, serde, uuid, sha2, time/jiff, clap, thiserror, tracing); rustls via
  reqwest/tokio-tungstenite unchanged; `mise run check` and `mise run deny` gates. **No new crate.**
- **Rationale**: user input and Constitution V; every need is met by existing dependencies.
