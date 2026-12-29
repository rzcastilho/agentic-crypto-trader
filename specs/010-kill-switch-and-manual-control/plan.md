# Implementation Plan: Instance Kill Switch, Resume, and Manual Position Control

**Branch**: `feature/010-kill-switch-and-manual-control` | **Date**: 2026-12-28 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/010-kill-switch-and-manual-control/spec.md`
(breakdown id 002, kill-switch-and-manual-control, wave 002-operator-control).

## Summary

The Operator gets an **Instance Kill Switch** (keep positions / flatten), an explicit **resume**
from Killed and from a drawdown halt (peak choice, keep-peak refused while drawdown ≥ limit), a
**halt/kill banner** on the Instance view, and four dashboard **manual controls** (close at market,
cancel pending entry, tighten stop, request a cycle now). A new single-writer `ControlDesk` actor
per Instance (module `crates/actrader/src/control/`) receives every control from the dashboard and
from a CLI request inbox (`<id>.control/`, generalising 005's `<id>.resume.json` and 001's stop
path), appends an **Operator Action** trail entry *before* acting, runs each action through the
Policy Engine (new phases `operator_action` and `kill_switch`; risk-reducing exits bypass autonomy
and activity limits but are still evaluated), and hands the bound `Approval` to the existing
execution task, which becomes the serialization point: once it has processed `Kill`, no entry
order can be built. Flatten is a pure, clock-driven state machine (cancel stop+target and sell at
market as one step; on failure re-place protection; retry 1/2/4/8/16 s then every 30 s; confirmed
at zero or dust). The state machine gains Running/Halted→Killed and Killed→Running/Halted/
Stopping/Failed. Records move to format v7 (`operator_action` entry kind, Decision Record
`initiator`, new triggers and reasons) with a committed fixture. New CLI `actrader kill`; `actrader
resume` extended to Killed; `status`/`risk` show kill and halt detail. No new crate.

**Assumptions recorded** (headless; no Operator questions):
1. **Killed → Halted transition is added** although spec FR-008 lists only Killed → Running and
   Killed → Stopping: FR-013 and US2-6 require a resume with an active halt to land in Halted.
   Rejected alternative: Killed → Running then immediately Running → Halted — writes a misleading
   "Running" transition and briefly allows a cycle.
2. **Killed → Failed is added** so crash detection (001) works for a Killed Instance (spec edge
   case "Instance process ends during a flatten"). Rejected: leaving it out would make a crashed
   Killed Instance unrepresentable.
3. **CLI ↔ Instance transport is a request inbox directory** with per-request answer files
   (research R2). Rejected: loopback HTTP (dashboard may be closed, CLI would need the secret);
   Unix socket (new lifecycle, not needed).
4. **Dashboard confirmation is a server-issued single-use token** bound to the exact text shown
   (research R9, reusing 009's `TokenSource`, 5 min validity). Rejected: browser-only `confirm()`.
5. **Exit codes**: 0 = done or kill-on-Killed `no_change`; 1 = refused/not running/not
   confirmed; 2 = usage error (flags); 3 = no answer within 10 s. The spec only requires
   "non-zero on failure"; distinct codes help scripts. Rejected: a single non-zero code.
6. **Record-before-act on an unwritable trail** is the paper-mode default the spec asks to be
   carried as a live-mode deviation (see Complexity Tracking).

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`)

**Primary Dependencies**: existing workspace crates only — axum 0.8 (guarded control routes),
tokio (desk actor, mpsc/oneshot, interval tick), rust_decimal (prices, quantities, estimates),
serde/serde_json (`deny_unknown_fields` request/answer/trail bodies), sha2 (action digest, opaque
session id), uuid v7 (request ids via injected `ids::IdGenerator`), time/jiff (UTC, daily reset
countdown), clap (new `kill` subcommand, resume flags), thiserror, tracing. TLS stays rustls via
reqwest/tokio-tungstenite. **No new crate.**

**Storage**: the Instance's append-only hash-chained audit trail (`records/<id>/`, 003): new
`operator_action` entry kind (body v1), Decision Record v7, execution entries `residual`,
`flatten_attempt`, `protection_restored`; readers accept v1–v7. CLI request inbox
`<instances>/<id>.control/` (0600 files, transient, not a record). Kill progress folded from the
trail.

**Testing**: cargo-nextest via `mise run test`; hermetic integration tests in
`crates/actrader/tests/control_*.rs` using `exchange::fake`, `gateway::fake`, scripted agents, the
fake clock and paused tokio time; proptest for tighten-stop validation (increment, nearest prices)
and estimate arithmetic; assert_cmd for `kill`/`resume`/`status`/`risk`; committed
refuse-to-overwrite trail fixture for v7; dependency-boundary test forbidding `gateway` in
`control/`.

**Target Platform**: single static `actrader` binary (Linux and macOS), dashboard on loopback.

**Project Type**: CLI + embedded local web dashboard (single Cargo binary target).

**Performance Goals**: kill acknowledged and pending entries/requests cancelled within 2 s of the
request reaching the Instance, even mid-cycle (SC-003); CLI inbox polled every 100 ms (existing
`STOP_POLL`); banner measured value updates over the existing SSE stream within 2 s.

**Constraints**: no AI call or Model Gateway dependency in `control/` (FR-033); all time from the
injected clock; exact decimals, no rounding of Operator prices; append before act (3 attempts);
dashboard routes behind the 007 guard; one control at a time per Instance; kill never blocked by
autonomy threshold, activity limits, stale page, or missing price.

**Scale/Scope**: one Instance, one pair; ~9 new source files, edits to ~18 existing ones, ~14 new
integration test files.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

### I. Reasoning Is Separated from Authority (NON-NEGOTIABLE)

- [x] No AI call between "allowed" and "order sent" — `control/` depends on `policy`, `execution`,
  `audit`, `clock`, `store` only; `tests/control_boundaries.rs` forbids `gateway`/provider imports.
- [x] Agent and external text stay inert — no agent has a handle to the `ControlDesk`; Operator
  notes and banner text are plain text, never parsed as commands (FR-030); requested cycles go
  through the normal typed protocol.
- [x] Executor accepts only a pass bound to the exact action and cycle — every manual and kill
  order carries an `Approval` from a `operator_action`/`kill_switch` evaluation in its own control
  cycle id (research R3, R4); no direct Executor call.
- [x] Only the Operator changes limits — resume reset-peak is an Operator action only; threshold
  untouched by resume; no agent path to any control.

### II. Safety Survives the Process (NON-NEGOTIABLE)

- [x] Protective stop for every position — keep-positions leaves stop+target at full quantity and
  the Position Monitor keeps verifying; flatten and manual close re-place protection if the sale fails (research R7);
  cancel-entry/halt-on-partial resizes the stop to the filled quantity.
- [x] Persist before acting — Operator Action and evaluation appended (3 attempts) before any order
  command; order requests keep 006's before/after records and idempotent client ids; in-flight
  entry resolved by status query, never re-sent (FR-009).
- [x] Missing data fails entries, passes exits — close/cancel/kill use the exit path; no price only
  delays the flatten sale (protection restored meanwhile); tighten refused without a bid.
- [x] No withdrawal/transfer/account-settings path — the feature only cancels and places spot
  orders for the Instance's own position through 006's Executor.

### III. Operator-Owned Hard Limits, Proven by Tests

- [x] Rule changes ship with tests — new phases and actions get pass/fail cases for RP-3.4 (stop
  direction), the 005 best-bid rule, exit-path rules under halt/threshold 0, and drawdown
  keep-peak refusal (supersedes 005's accept-and-retrip; 005's test updated in the same PR).
- [x] System-computed values — estimates, max loss, drawdown, dust all from Instance records and
  best bid (RP-1.2); confirmation figures never from an agent.
- [x] Pure engine, no clock read — new rule inputs carry time; `control/validate.rs`,
  `confirm.rs`, `flatten.rs`, `banner.rs` are pure; proptest covers increment validation.

### IV. Exact Money and Exchange Neutrality

- [x] `Decimal` for all prices, quantities, estimates, residual; off-increment stops refused, never
  rounded; nothing can increase a quantity.
- [x] No exchange-specific type outside the adapter — uses `exchange::types::TradingRules` and the
  006 simulated exchange through the adapter trait.
- [x] Timestamps UTC — all from the injected clock; reset countdown computed from UTC midnight.

### V. Single Static Rust Binary

- [x] One binary, assets embedded — banner and control UI added to the embedded `app.js`/`app.css`.
- [x] rustls only — no new dependency.
- [x] `forbid(unsafe_code)` — workspace lint unchanged; no `unsafe` in new modules.
- [x] CLI contract — `kill`/`resume` human output without colour, `--json` one document, errors on
  stderr, non-zero exits ([contracts/cli.md](./contracts/cli.md)).

### VI. Test-First, Hermetic, and Deterministic

- [x] Tests first — tasks will order each story's failing tests before implementation.
- [x] Hermetic — fake exchange, fake gateway, in-process loopback dashboard, temp-dir inbox.
- [x] Injected time — flatten backoff, daily reset, 10 s CLI wait (CLI side uses the real clock
  only in the binary; tests drive the desk directly), confirm-token expiry use the fake clock.
- [x] Coverage of transitions — every new InstanceState transition, FlattenState transition, and
  refusal reason has a test.

### VII. Secrets and Least Privilege

- [x] CSRF protection — all 12 new routes behind the 007 guard; SC-011 hostile-request test.
- [x] Session secret never stored — Operator Action stores the opaque 16-hex SHA-256 prefix only.
- [x] Loopback default unchanged; remote access N/A (out of scope for this feature).
- [x] File permissions — inbox directory 0700, request/answer files 0600 via existing `audit/perms`.

### VIII. Append-Only Audit and Observability

- [x] Append-only — Operator Actions (including refused and no-change) and kill progress are new
  entries; nothing edited in place.
- [x] Every order traces to a Decision Record — kill, close, cancel, tighten each write a Decision
  Record with `initiator` operator/kill_switch; trades list and record page mark it.
- [x] NFR-7.4 messages — every refusal carries what / did / next
  ([contracts/dashboard-control-http.md](./contracts/dashboard-control-http.md)).
- [x] Schema change ships with a migration — format v7, readers accept v1–v7, v1–v6 fixtures
  verified unchanged, new committed v7 fixture ([contracts/trail-entries-v7.md](./contracts/trail-entries-v7.md)).
- [x] Structured logs separate — skipped flatten attempts (no price) go to `tracing`, not the trail.

### IX. Simplicity and Version-1 Scope

- [x] Spot, long-only, one pair — close and flatten are sells of the Instance's own position only.
- [x] No speculative seams — `ControlDesk` is a concrete actor; no trait added; global kill and
  account state not built (FR-034).
- [x] Out-of-scope items not built — global kill, alerts push, RP-5.6 setting, CLI manual
  position control, live/backtest.

### Workflow gates

- [x] `mise run check` (fmt, clippy `-D warnings`, nextest, release build) and `mise run deny`
  required before merge.
- [x] Changes touch Policy Engine, Executor, Position Monitor, and record storage — tests proving
  NON-NEGOTIABLE guarantees are planned: no entry after kill ack (SC-001), protection never absent
  beyond the one sell step, no order without durable append, Executor refuses unbound approvals for
  new phases.

**Result**: PASS before Phase 0. **Post-design re-check**: PASS — the Phase 1 design
([data-model.md](./data-model.md), [contracts/](./contracts/)) introduces no violation of a MUST;
the one paper-mode default the spec flags for live mode is tracked below.

## Project Structure

### Documentation (this feature)

```text
specs/010-kill-switch-and-manual-control/
├── plan.md              # This file
├── research.md          # Phase 0 output (R1–R13)
├── data-model.md        # Phase 1 output
├── quickstart.md        # Phase 1 output
├── contracts/
│   ├── cli.md
│   ├── dashboard-control-http.md
│   └── trail-entries-v7.md
├── checklists/          # requirements checklist from specify/clarify
└── tasks.md             # Phase 2 output (/speckit-tasks, not created here)
```

### Source Code (repository root)

```text
crates/actrader/src/
├── control/                   # NEW module (no gateway dependency)
│   ├── mod.rs
│   ├── request.rs             # ControlRequest/ControlAction/ControlAnswer, Origin, KillChoice
│   ├── desk.rs                # ControlDesk actor: one-at-a-time, idempotency, append-before-act
│   ├── validate.rs            # pure state/applicability checks, tighten precheck (unchanged, increment)
│   ├── confirm.rs             # pure confirmation texts + estimates from ConfirmFigures
│   ├── flatten.rs             # pure FlattenState machine + backoff schedule
│   ├── banner.rs              # pure HaltNotice/KilledBanner from risk state + fold
│   ├── fold.rs                # KillProgress, OperatorAction history folded from the trail
│   └── inbox.rs               # CLI request inbox read/write/answer (0600, rename)
├── domain/state.rs            # new transitions to/from Killed
├── store.rs                   # inbox paths; legacy resume.json → ControlRequest
├── paths.rs                   # <id>.control/ directory
├── instance.rs                # spawn desk; forward inbox on STOP_POLL tick; Killed lifecycle
├── cli.rs, main.rs            # `kill` subcommand; `resume` on Killed; exit codes
├── output.rs                  # status/risk kill + halt lines, JSON fields
├── policy/input.rs, mod.rs, rules.rs, approval.rs   # phases operator_action/kill_switch, new actions
├── execution/executor.rs, task.rs, monitor.rs       # Kill/ManualExit/CancelEntry/Tighten commands, killed flag, residual
├── approval/desk.rs           # CancelForKill; refuse approvals after kill
├── audit/envelope.rs, record.rs, trail.rs, formats.rs, mod.rs, verify.rs, cycle.rs, execution_entry.rs
│                              # EntryKind::OperatorAction, v7, initiator, triggers, abandon-by-kill
├── dashboard/mod.rs           # 12 guarded /api/control/* routes
├── dashboard/view.rs, source.rs, sse.rs, instance_page.rs, record_view.rs, risk_panel.rs, glossary.rs
└── dashboard/assets/app.js, app.css   # banner, controls, confirm dialogs, disabled reasons

crates/actrader/tests/
├── control_kill.rs, control_flatten.rs, control_killed_quiet.rs, control_resume_killed.rs,
├── control_resume_drawdown.rs, control_banner.rs, control_manual_close.rs,
├── control_tighten_stop.rs, control_cancel_entry.rs, control_request_cycle.rs,
├── control_halt_partial.rs, control_cli.rs, control_security.rs, control_concurrency.rs,
├── control_boundaries.rs, trail_v7.rs
├── common/control.rs          # helpers: desk client, position setup, inbox driver
└── fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7/   # written once by the generator
```

**Structure Decision**: Keep the existing single-crate Cargo workspace (`crates/actrader`, one
binary target `actrader`). The feature adds one module directory `crates/actrader/src/control/`
beside the existing `approval/`, `policy/`, `execution/`, `audit/`, and `dashboard/` modules, edits
those at the listed integration points, and adds integration tests under `crates/actrader/tests/`
next to the existing `approval_*`, `policy_*`, and `execution_*` suites, with a new fixture under
`crates/actrader/tests/fixtures/audit/`. No new crate, binary, or asset directory.

## Phase 0 and Phase 1 outputs

- [research.md](./research.md) — R1–R13: serialization point, CLI inbox, policy path, control
  cycle ids, format v7, state transitions, flatten machine, unwritable trail, routes and confirm
  tokens, banner, estimates, idempotency, stack.
- [data-model.md](./data-model.md) — state transitions, request/answer, Operator Action, kill
  progress and flatten states, banner, confirmation figures, validation table, changed types.
- [contracts/](./contracts/) — CLI (`kill`, `resume`, `status`, `risk`, inbox), dashboard control
  endpoints and view state, trail v7 entries.
- [quickstart.md](./quickstart.md) — gates, per-story hermetic test commands, fixture, manual paper
  run.

## Complexity Tracking

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| Record-before-act on an unwritable trail refuses a kill/close (paper-mode default; spec FR-010 asks to carry it to live) | Constitution II/VIII: no order without a durable record; in paper mode nothing real is at risk | "Act even if unrecorded" is deferred to the live-mode feature, where an unrecorded exit may beat no exit; deciding it now would build live behaviour out of scope (IX) |
| Drawdown keep-peak resume refused while drawdown ≥ limit (supersedes 005's accept-and-retrip) | EC-4.6 / spec FR-015 | Keeping 005's behaviour lets the Operator wave away a live loss condition; 005 tests are updated in the same PR (Constitution III) |
| Killed → Halted and Killed → Failed transitions beyond spec FR-008's list | FR-013 (resume with active halt → Halted) and 001 crash detection | Routing through Running would record a false Running state and briefly permit a cycle |
