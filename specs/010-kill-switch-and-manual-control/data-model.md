# Data Model: Instance Kill Switch, Resume, and Manual Position Control

Phase 1 output for [plan.md](./plan.md). All money fields are `rust_decimal::Decimal`; all times
are UTC RFC 3339 from the injected clock; every serialized struct is `deny_unknown_fields`.

## 1. InstanceState transitions (changed, `src/domain/state.rs`)

```text
Starting ─► Running ◄──────────────┐
              │  ▲                 │ resume (no halt)
     halt     ▼  │ clear           │
           Halted ──kill──► Killed ┤
              ▲                    │ resume (halt still active)
              └────────────────────┘
Running ──kill──► Killed ──stop──► Stopping ──► Stopped
Killed ──crash──► Failed
```

Added: Running→Killed, Halted→Killed, Killed→Running, Killed→Halted, Killed→Stopping,
Killed→Failed. Every transition carries a reason string. The "Killed is unreachable" unit test is
replaced by the new allowed-pair table.

## 2. KillChoice / Origin

| Type | Values |
|------|--------|
| `KillChoice` | `keep_positions`, `flatten` |
| `Origin` | `dashboard { session: OpaqueSessionId }`, `command_line` |
| `Initiator` (Decision Record v7) | `agents` (default for v1–v6), `operator`, `kill_switch` |

`OpaqueSessionId` = first 16 hex of SHA-256 of the session secret (009 rule); never the secret.

## 3. ControlRequest (CLI inbox file and in-process command)

| Field | Type | Rule |
|-------|------|------|
| `format` | u32 | = 1 |
| `request_id` | UUID v7 | unique; repeat returns recorded outcome |
| `origin` | Origin | |
| `requested_at` | UTC | from CLI clock (informational; Instance decides with its own clock) |
| `action` | `ControlAction` | see below |
| `confirmation_text` | String | exact text shown |
| `confirmed` | bool | must be `true`; `false` → rejected unread |

`ControlAction` (tagged enum `kind`):

| kind | payload | origins |
|------|---------|---------|
| `kill` | `choice: KillChoice` | dashboard, CLI |
| `resume_killed` | `acknowledged: true` | dashboard, CLI |
| `resume_drawdown` | `peak: reset_peak \| keep_peak`, `acknowledged: true` | dashboard, CLI |
| `close_position` | — | dashboard |
| `cancel_entry` | `order_id` | dashboard |
| `tighten_stop` | `new_stop: Decimal` | dashboard |
| `request_cycle` | — | dashboard |

## 4. ControlAnswer

| Field | Type |
|-------|------|
| `request_id` | UUID |
| `outcome` | `done` \| `no_change` \| `refused` |
| `reason` | `Option<RefusalReason>` (rule id, measured, limit, what/did/next text) |
| `status` | `ControlStatus` (state, kill detail, position, open orders, halts) |
| `answered_at` | UTC |

## 5. OperatorAction (new trail entry, `EntryKind::OperatorAction`, body v1)

| Field | Type | Notes |
|-------|------|-------|
| `action_id` | UUID v7 | = request_id |
| `action_type` | `kill \| resume_killed \| resume_drawdown \| close_position \| cancel_entry \| tighten_stop \| request_cycle` | DM-21 extended |
| `origin` | Origin | |
| `confirmation_text` | String | as shown |
| `confirmation_given` | bool | always `true` for recorded actions |
| `outcome` | `done \| refused \| no_change` | |
| `refusal` | `Option<{ rule_id, measured, limit, message }>` | |
| `before` / `after` | `ActionValues { state, position_qty, stop, peak, threshold }` | `after` = `before` on refused/no_change |
| `kill` | `Option<{ choice }>` | for `kill` |
| `decision_ref` | `Option<RecordRef>` | Decision Record written for close/cancel/tighten/kill |
| `at` | UTC | |

Rules: appended **before** any order command (record-before-act); 3 attempts total; failure →
nothing done. Refused/no-change actions are also appended. Requests rejected by the 007 guard are
not Operator Actions.

## 6. KillProgress (folded, `control/fold.rs`)

Derived from `OperatorAction{kill, done}` + execution entries after it.

| Field | Type |
|-------|------|
| `choice`, `origin`, `at` | from the kill action |
| `flatten` | `None` (keep) \| `FlattenState` |
| `cancelled` | list of order refs and approval request ids cancelled |

`FlattenState` transitions:

```text
Pending ─► Selling{attempt} ─fill→ verify ─► Confirmed{residual: Option<Decimal>}
              │ fail/no price                         ▲
              ▼                                       │
          Restoring (stop+target re-placed for remaining qty)
              ▼                                       │
          WaitingPrice{next_at} ──timer──► Selling{attempt+1}
```

Each `Selling{attempt}` and each `Restoring` step evaluates its own action (`KillSell` for the
remaining qty; `RestoreProtection` with the prior stop/target prices and the remaining qty) and
is bound by its own single-use `Approval` with the kill's control cycle id and phase `KillSwitch`
(research R3/R4). A manual close drives the same `FlattenState` with `ManualClose` and phase
`OperatorAction` (spec FR-022).

Backoff: 1, 2, 4, 8, 16 s, then 30 s forever. Confirmed when position qty = 0 or
`< min_quantity` (residual recorded as `execution.residual`). Leaves only by confirmation or stop.

## 7. HaltNotice / BannerView (derived, never stored)

| Field | Source |
|-------|--------|
| `rule_id`, `rule_name` | risk state halt record |
| `measured`, `limit` | current Instance Risk State |
| `tripped_at` | halt risk_event |
| `resume_condition` | `daily_reset { at, in }` \| `needs_resume_peak_choice` \| `audit_unwritable` |
| `exits_allowed` | true while a position exists |

`KilledBanner`: choice, origin, at, position, open orders, flatten status / what is unconfirmed,
residual. Absent when state ∉ {Halted, Killed}. All strings rendered as escaped plain text.

## 8. ConfirmFigures (input to pure `control/confirm.rs`)

position qty, base/quote assets, avg entry, stop, target, best bid (`Option`), taker fee rate,
open orders, pending approval request, limits (per-trade risk, daily-loss, drawdown, entries/day),
autonomy threshold, measured daily loss, measured drawdown, peak, current equity, page-stale flag.

## 9. Validation rules

| Action | Rule | Refusal |
|--------|------|---------|
| kill | state ∈ {Running, Halted} | Starting: "still starting — nothing to kill; stop it instead"; Stopping/Stopped/Failed: "not running" |
| kill | state = Killed | `no_change` + status |
| resume_killed | state = Killed; flatten confirmed or keep | "flatten still in progress …"; peak flag given → CLI error |
| resume_drawdown | drawdown halt active; peak chosen; keep_peak ⇒ drawdown < limit | "drawdown 9.2 % is beyond the 8 % limit" |
| resume (daily only) | — | refused with measured, limit, reset time |
| resume (audit halt) | — | refused: trail unwritable; stop and start new |
| resume (Running) | — | error, no change |
| close_position | position qty ≥ min_quantity; no flatten or close in progress; not already closed | "residual below the minimum order size", "flatten under way", "close under way", "position already closed at <t>" |
| cancel_entry | entry order resting | "no entry order is resting — use Reject on the approval request" |
| tighten_stop | position open; best bid present; new ≠ current; new on price increment; new > current (RP-3.4); new < best bid (005 rule) | "unchanged — nothing to do"; increment + two nearest prices; rule id + measured + limit |
| request_cycle | no cycle running; state Running or (Halted with position) | reason text |

## 10. Changes to existing types

- `policy::input::Phase` + `OperatorAction`, `KillSwitch`.
- Policy action enum + `ManualClose`, `CancelEntry`, `TightenStop`, `KillCancel`, `KillSell`,
  `RestoreProtection { stop, target, qty }` (exit path; qty never above the remaining position).
- `audit::record::Trigger` + `Requested`, `Operator`, `KillSwitch`; `AbandonReason::Kill`;
  `ApprovalReason::KillSwitch`; Decision Record v7 `initiator`.
- `execution::executor::Effect` + `ManualExit`, `CancelEntryRemainder`, `KillSell`, `ReplaceProtection`.
- `store::ResumeRequest` kept for legacy file; translated to `ControlRequest`.
- `RECORD_FORMAT_VERSION = 7`.
