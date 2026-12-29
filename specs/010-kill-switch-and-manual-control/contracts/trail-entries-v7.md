# Contract: Trail entries, format v7

`RECORD_FORMAT_VERSION` 6 → 7. Readers accept v1–v7. Earlier fixtures
(`tests/fixtures/audit/trail-v1…v6`) verify unchanged; a new committed fixture
`trail-v1-v2-v3-v4-v5-v6-v7/` is written once by a refuse-to-overwrite generator.

## New envelope kind `operator_action` (body v1)

```json
{ "kind": "operator_action", "v": 1, "prev": "<sha256>", "body": {
  "action_id": "0194…", "action_type": "kill",
  "origin": { "kind": "dashboard", "session": "3f9a…(16 hex)" },
  "confirmation_text": "Cancels the pending entry order …", "confirmation_given": true,
  "outcome": "done", "refusal": null,
  "before": { "state": "Running", "position_qty": "0.5", "stop": "90.00", "peak": "10000", "threshold": "unlimited" },
  "after":  { "state": "Killed",  "position_qty": "0.5", "stop": "90.00", "peak": "10000", "threshold": "unlimited" },
  "kill": { "choice": "keep_positions" }, "decision_ref": { "record_id": "…" },
  "at": "2026-12-28T10:15:03Z" } }
```

`action_type` ∈ `kill, resume_killed, resume_drawdown, close_position, cancel_entry, tighten_stop,
request_cycle`. `outcome` ∈ `done, refused, no_change`. Never contains the session secret.

## Decision Record v7

- New field `initiator`: `agents | operator | kill_switch` (absent in v1–v6 → `agents`).
- `trigger` adds `requested` (Operator-requested cycle), `operator`, `kill_switch`.
- `AbandonReason` adds `kill` ("abandoned by kill").
- Operator/kill records carry no agent outputs, the Policy Engine evaluation (phase
  `operator_action` or `kill_switch`), and the order refs caused.

## Policy evaluation

- `phase` adds `operator_action`, `kill_switch`.
- Action kinds add `manual_close`, `cancel_entry`, `tighten_stop`, `kill_cancel`, `kill_sell`.

## Approval entries (009, body unchanged)

Cancellation reason value `kill_switch` added to the existing `status` event reason enum
(additive; `approval` body stays v1 since readers ignore no fields — the enum gains a value, which
is why the envelope format bumps to 7).

## Execution entries

- `residual { quantity, min_quantity, at }` — dust after flatten/close.
- `flatten_attempt { attempt, outcome: placed | no_price | failed, next_at }` — only for attempts
  that issue an order request; skipped attempts go to the operational log.
- `protection_restored { stop_order, target_order, quantity }`.
