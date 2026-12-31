# Contract: Dashboard control endpoints

All routes are state-changing `POST` with JSON bodies (`deny_unknown_fields`), behind the 007
guard (Host = own host, Origin/Referer = own origin, `X-Actrader-Session` = session secret). A
guard refusal returns 403 and is **not** an Operator Action. Every error body is
`{ "what": "...", "did": "...", "next": "..." }` (NFR-7.4).

## Two-step confirm

1. `POST /api/control/<action>/preview` with the action's parameters → `200`
   `{ "confirm_token": "…", "text": "<restated effect>", "figures": {…}, "stale_warning": bool }`.
   The token is single-use, valid 5 minutes, bound to (action, parameters, text).
2. `POST /api/control/<action>` with `{ "confirm_token": "…", …same parameters }` → `200`
   `ControlAnswer` ([data-model.md §4](../data-model.md)).

Dismissing the dialog sends nothing; the token expires unused (nothing recorded).

| `<action>` | parameters | available when |
|------------|------------|----------------|
| `kill` | `{ "choice": "keep_positions" \| "flatten" }` | Running, Halted (Killed → `no_change`); **stays enabled on a stale/disconnected page** — preview then sets `stale_warning: true` |
| `resume` | `{ "kind": "killed" }` or `{ "kind": "drawdown", "peak": "reset_peak" \| "keep_peak" }` (no default) | Killed or Halted |
| `close` | `{}` | position ≥ min qty, no flatten under way (also while Killed) |
| `cancel-entry` | `{ "order_id": "…" }` | entry order resting; not Killed |
| `tighten-stop` | `{ "new_stop": "95.00" }` | position open, best bid present; not Killed |
| `request-cycle` | `{}` | Running, or Halted with position; no cycle running |

## Status codes

| Code | Meaning |
|------|---------|
| 200 | answer: `done`, `no_change`, or `refused` (refusal is a recorded outcome, not a transport error) |
| 400 | malformed body / unknown field / bad decimal — nothing recorded |
| 403 | guard refused — nothing recorded |
| 409 | confirm token missing, used, expired, or bound to other parameters |
| 503 | read-only (reopened) dashboard: controls absent |

## View state additions (`GET /api/state`, SSE `state` event)

```json
{
  "banner": {
    "halts": [ { "rule_id": "RP-5.2", "rule_name": "Maximum drawdown", "measured": "9.2", "limit": "8",
                 "tripped_at": "…", "resume_condition": { "kind": "needs_resume_peak_choice" },
                 "exits_allowed": true } ],
    "killed": { "choice": "keep_positions", "origin": "dashboard", "at": "…",
                "flatten": null, "unconfirmed": null, "residual": null }
  },
  "controls": {
    "kill": { "enabled": true },
    "resume": { "enabled": false, "reason": "not halted or killed" },
    "close": { "enabled": true },
    "cancel_entry": { "enabled": false, "reason": "no entry order is resting — use Reject on the approval request" },
    "tighten_stop": { "enabled": true, "price_increment": "0.01", "current_stop": "90.00" },
    "request_cycle": { "enabled": false, "reason": "a cycle is already running" }
  },
  "operator_actions": [ { "at": "…", "action_type": "kill", "outcome": "done", "origin": "dashboard" } ]
}
```

`banner` is `null` when neither Halted nor Killed. All strings are plain text; the page inserts
them with `textContent`. The read-only reopened dashboard returns `banner` and `operator_actions`
with `controls` omitted.
