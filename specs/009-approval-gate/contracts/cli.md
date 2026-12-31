# Contract: CLI changes (009)

Base: [007 cli.md](../../007-instance-dashboard/contracts/cli.md). Requirements: FR-003, FR-022,
FR-027, FR-028. No new command, flag, or configuration key (the threshold is set only from the
dashboard).

## `actrader status <id> [--json]`

Human output gains one line in the settings block:

```text
Autonomy threshold: unlimited (default (paper))
Autonomy threshold: 50 USDT (dashboard, 2026-12-27T10:12:04Z)
```

JSON gains `"autonomy_threshold": {"value": "unlimited" | "50", "quote": "USDT",
"source": "default" | "dashboard", "mode": "paper", "changed_at": null | "<UTC>"}`.
When an Approval Request is pending, status also shows
`Approval Request: pending, expires 2026-12-27T10:30:00Z` (JSON `"approval_request": {…} | null`).

## `actrader record show <instance> [--id <record_id>] [--json]`

For a Decision Record with `approval_request_id`, an **Approval** section is printed after the
Policy Engine results and before orders and fills: request figures, status history (time,
event, session), note, approved quantity, re-check rule results, cancellation reason. A request
left pending by an ended process prints `Status: ended without a decision — the Instance stopped
running before anyone decided; nothing was placed`. JSON: `"approval": null | {…}` with
`"display_status": "ended_without_decision"` in that case. Reading appends nothing.

## `actrader stop <id>`

Unchanged interface. A pending request is cancelled with reason `instance_stopped` (appended
before the Instance's Stopped lifecycle record). Exit codes unchanged.
