# Contract: Dashboard — recovery panel, offline banner, reconcile and dismiss

Loopback by default, existing session guard; every POST requires the 007 CSRF token (403
otherwise) and is recorded as an Operator Action. Server-rendered with embedded assets; no new
asset directory.

## Instance page (`GET /instances/{id}`) additions

- **Offline banner** (when an offline period is open): `Offline since 10:12:00 UTC — no
  connectivity. Entries are held; the position stays protected by its resting stop.` Updates via
  the existing SSE stream within one liveness tick (≤ 15 s, SC-008).
- **Recovery panel** (latest summary, until dismissed): the four fixed lines, then the detail
  sections of the summary. Unresolved parts (unreconciled differences, pending reconciliation)
  carry no dismiss control. Buttons: `Dismiss` (only when nothing unresolved), `Re-run
  reconciliation` (when an unsure halt or pending reconciliation exists).
- **Offline history**: closed offline periods (since, until, duration, reason, missed cycles).
- **Health panel** (013) "reconciliation" item: now `healthy` (last success time), `warning`
  (pending, no connectivity), `action required` (unsure halt).

## `POST /instances/{id}/reconcile`

Form: `csrf`. Enqueues `ControlAction::Reconcile` (same inbox as 010 actions).

| Case | Response |
|------|----------|
| accepted | 303 → instance page; panel shows result when done |
| Instance not running (read-only reopened dashboard) | 409, three-part text |
| bad/missing CSRF | 403 |

## `POST /instances/{id}/recovery/dismiss`

Form: `csrf`, `summary_id`.

| Case | Response |
|------|----------|
| nothing unresolved | 303; Operator Action `dismiss_recovery_summary` appended; panel hidden |
| unresolved part exists | 409 "This summary has an unresolved part (…); it stays until it is resolved." |
| summary_id not latest | 409 |
| bad/missing CSRF | 403 |

## JSON (`GET /instances/{id}/api/state`, existing) additions

Same `liveness`, `offline`, `offline_periods`, `recovery` blocks as `status --json`
([cli.md](./cli.md)).

## Alerts (013)

- `instance_recovered` (Info, point event) — text: "Instance 01J… recovered: <state> — <action
  needed>" with a link to the Instance page.
- `instance_stopped_unexpectedly` (Warning, account scope, subject = failed Instance) — "Instance
  01J… (BTC/USDT 1h paper) stopped unexpectedly; offline since <time>. Start it again to recover,
  or start fresh." Clears with a 013 recovery notice when it runs again or is superseded.
- `unreconciled_state` (Action required, existing type) — raised for every unsure halt.

Alert text is system-written from typed fields only; nothing in recovery waits for delivery.
