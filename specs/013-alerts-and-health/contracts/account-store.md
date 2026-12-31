# Contract: Account Alert Store (format 1)

Location: `<state_dir>/account/` (beside `instances/`), directory mode `0700`, files `0600`.

| File | Purpose |
|---|---|
| `alerts.jsonl` | append-only, hash-chained log of every entry below |
| `alerts.lock` | exclusive `File::lock()` held for each read-tail + decide + append |
| `sender.lock` | `File::try_lock()` held by the single sending process (never deleted) |

## Envelope

One JSON object per line, same chaining as the Instance trail (`audit::envelope`):

```json
{"v":1,"seq":42,"at":"2026-12-30T10:00:05Z","prev":"<sha256 hex of previous line>",
 "writer":"<instance id>","kind":"alert_raised","body":{...}}
```

- `v` > 1 → reader refuses with the three-part error ("written by a newer version … nothing was
  changed … upgrade the program"). Future versions migrate on read (Constitution VIII).
- `seq` strictly increasing; a gap or hash mismatch is reported by `actrader verify`.
- No body field ever contains a credential, the destination, a session token, a balance, an
  order identifier, or agent/external free text.

## Entry kinds

| `kind` | Body (fields) | Written by |
|---|---|---|
| `alert_raised` | `alert_id, alert_type, severity, scope, subject, description (typed), instance_label?, link, source_record?` | any Instance (own scope) / sender (account scope) |
| `alert_seen` | `alert_id, seen_count, last_seen_at` (≤ 1/min/alert) | raiser |
| `alert_cleared` | `alert_id, reason, duration_s, seen_count` | raiser / sender / stopping Instance |
| `operator_action` | `action_id, action: alert_acknowledged·alert_dismissed·notification_setting_changed·test_notification, …, dashboard_instance_id, outcome` | dashboard route |
| `last_visit` | `at` (≤ 1/min) | dashboard |
| `notification_queued` | `notification_id, kind, alert_id?, severity, body` | sender |
| `notification_attempt_started` | `notification_id, attempt_no` | sender |
| `notification_attempt_outcome` | `notification_id, attempt_no, outcome, next_attempt_at?` | sender |
| `notification_final` | `notification_id, state: delivered·not_delivered·withdrawn·dropped·blocked, reason` | sender |
| `sender_changed` / `sender_released` | `instance_id, reason?` | lock holder |
| `channel_changed` | `change: configured·changed·removed·invalid` (no value) | sender at re-read |
| `health_measured` | account items (clock offset, request limit, notification) ≤ 1/min | sender |
| `summary_produced` | `date, late, summary (typed DailySummary)` | sender |
| `source_cursor` | `instance_id, trail_seq` (point-event cursor for entry/exit/backtest) | raiser |

## Protocol guarantees

1. **Dedup**: under `alerts.lock`, a raiser folds unseen tail entries, then appends
   `alert_raised` only if no active alert has the same `(alert_type, scope, subject)`.
2. **Ordering**: log order = arrival order for acknowledgements, dismissals, settings.
3. **Takeover**: fold of the log fully reconstructs queue, attempts, reminder times, rate-limit
   window, last summary date. A `notification_attempt_started` with no outcome is retried once.
4. **Restart**: the same fold plus re-evaluation (FR-009) — no duplicate `alert_raised`, no new
   `notification_queued` for a continuing alert.
5. **Fixture**: `crates/actrader/tests/fixtures/account/v1/alerts.jsonl` committed; later
   formats must read it.
