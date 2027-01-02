# Contract: CLI — `status`, startup summary

No new subcommand and no new flag (minimum severity, summary hour and destination are not
CLI-settable, FR-015/FR-016).

## `actrader status [<id>]` (human, readable without colour)

Adds two blocks:

```
Alerts: 1 action required, 2 warnings active (3 since last visit)
  ‼ Action required  approval pending   2026-12-30 10:00:05 UTC  (BTC/USDT paper)
Health:
  ✓ exchange           connected, last contact 10:00:03 UTC
  ⚠ data freshness     candles 12m old (tolerance 5m)
  – reconciliation     not applicable in this mode
  ? AI provider        not available to this command; a running Instance's dashboard shows it
  ✓ notifications      configured (…abcd), last sent 09:58:00 UTC, sender: <id>
  ✓ clock offset       0.12 s (tolerance 1 s)
  ✓ request limit      14 % of window
```

## `actrader status --json`

Adds:

```json
"alerts": {"action_required": 1, "warning": 2, "info": 0, "since_last_visit": 3,
           "needs_attention": [{"alert_id": "...", "type": "approval_pending", "raised_at": "..."}]},
"health": {"computed_at": "...", "items": [{"item": "exchange", "status": "healthy",
           "figure": "...", "measured_at": "..."}]},
"notifications": {"configured": true, "masked": "…abcd", "sender_instance": "...",
                  "pending": 0, "failure": null}
```

`status` reads the account store read-only (shared lock) and never appends.

## Startup summary (`actrader start`)

Adds one line: `Notifications: configured (…abcd), minimum Warning` or
`Notifications: No channel configured; alerts are shown in the dashboard only` or the
`not configured: destination must start with https://` problem with the file and key.
