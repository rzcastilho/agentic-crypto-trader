# Contract: Trail entries — Decision Record v3 and `risk_event` (005)

Extends 003 `trail-entry` and 004 `trail-entry-v2`. Envelope and hash rule unchanged:
`SHA256("actrader-trail\n" ‖ v ‖ "\n" ‖ seq ‖ "\n" ‖ kind ‖ "\n" ‖ prev ‖ "\n" ‖ entry_bytes)`.

## Envelope kinds

| kind | v | Written by |
|---|---|---|
| `decision` | 1, 2 (read-only), **3** (written from 005) | cycle |
| `correction` | 1 | unchanged |
| **`risk_event`** | 1 | risk assessment, resume |

`verify` accepts all of the above; a trail mixing v1/v2/v3 decisions verifies (fixture
`tests/fixtures/audit/trail-v1-v2-v3/`).

## `decision` v3

All v2 fields (`deny_unknown_fields` kept) plus:

```json
"policy_evaluations": [ /* PolicyEvaluation, contracts/policy-evaluation.md */ ],
"policy_note": "no policy evaluation: nothing to act on" | null,
"risk_state": {"capital": "1000", "equity": "990", "peak_equity": "1000", "drawdown_pct": "1",
               "result_today": "-10", "capital_day_start": "1000", "daily_loss_pct": "1",
               "entries_today": 1, "consecutive_losses": 0, "cooldown_until": null,
               "ai_failure_streak": 0, "active_halts": []} | null
```

Validation: `outcome ∈ {entry_proposed, position_action}` ⇒ `policy_evaluations` non-empty
and `policy_note = null`, `pending_policy = false`; otherwise `policy_evaluations = []` and
`policy_note` set. Read-time upgrade v1/v2 → v3: empty evaluations, nulls.

## `risk_event` v1

```json
{
  "event_id": "0193…", "instance_id": "0193…",
  "at": "2026-12-21T14:05:00Z",
  "event": "halt_tripped" | "halt_cleared" | "daily_reset" | "pending_entry_cancelled"
         | "operator_resume" | "resume_refused",
  "rule": "instance-daily-loss" | "instance-drawdown" | null,
  "measured": "3.1" | null,
  "limit": "3" | null,
  "resume": "daily_reset" | "operator" | null,
  "reason": "plain-language text",
  "operator_action": {"origin": "command_line", "acknowledged": true, "peak": "reset" | "keep"} | null,
  "state_before": "Running", "state_after": "Halted"
}
```

`deny_unknown_fields`. When the append fails the halt still takes effect in memory, entries
stay blocked, and the 003 audit-write halt path surfaces the failure (EC-0).
