# Contract: Dashboard HTTP — alert centre, notifications, health

All routes go through `dashboard/guard.rs` (Host check; Origin/Referer + session token on
non-GET/HEAD). Server-rendered HTML with assets embedded; JSON APIs mirror the pages. Errors use
the three-part form `{what_happened, what_system_did, what_to_do}`. Severity is shown as symbol
+ text; times UTC in the Operator's locale format; all external-origin text escaped.

## Pages

| Route | Content |
|---|---|
| `GET /alerts` | Alert centre: needs-attention list (Active, unacknowledged ActionRequired pinned), history; filters `?instance=&severity=&state=active\|acknowledged\|resolved\|dismissed`; counts per severity; "since last visit" count; compact health summary; notification status. Opening appends `last_visit` (≤ 1/min). Read-only (no controls) on a reopened stopped Instance. |
| `GET /alerts/{alert_id}` | Alert detail: fields, link to source record, notifications + attempts, recovery notice. |
| Instance page (`/`) | New: active ActionRequired and Warning counts + link to `/alerts`; health panel section (7 items). |
| `GET /settings` | New section "Notifications (account-wide)": channel `configured (…abcd)` / `not configured` + file and key to edit (no input), minimum severity, summary hour, "Send test notification", last test result, dependency listing (NFR-3.10: "notification channel — receives: severity, type, description, Instance label, time, dashboard link, approval proposal summary"). |

## JSON APIs

| Method & route | Request | Response |
|---|---|---|
| `GET /api/alerts` | query as `/alerts` | `{counts:{action_required,warning,info}, since_last_visit, alerts:[AlertView]}` |
| `POST /api/alerts/{alert_id}/acknowledge` | — | `200 {state:"acknowledged", at}`; `200 {state:"already_resolved"\|"already_acknowledged", message}`; `409` for non-ActionRequired |
| `POST /api/alerts/{alert_id}/dismiss` | — | `200 {state:"dismissed", at}`; `409` for ActionRequired |
| `GET /api/notifications/status` | — | `{configured, masked?, problem?, sender_instance?, last_success_at?, failure?:{reason, first_attempt_at, last_attempt_at, attempts, next_retry_at, what_to_do}, pending, not_delivered, dropped}` |
| `POST /api/notifications/test` | — | blocks ≤ 15 s: `{result:"delivered", at}` \| `{result:"failed", reason, system_did, what_to_do}` \| `{result:"still_trying", ...}`; never creates an alert |
| `POST /api/settings/notify.min_severity` | `{value:"info"\|"warning"\|"action_required"}` | `{previous, new, at}` (account store Operator Action) |
| `POST /api/settings/notify.summary_hour` | `{value:0..23}` | `{previous, new, at}` |
| `GET /api/health` | — | `{instance_id, items:[HealthReading], computed_at}` |

`AlertView = {alert_id, seq, severity, symbol, type, description, instance_label?, state,
raised_at, last_seen_at, seen_count, acknowledged_at?, dismissed_at?, cleared_at?, duration?,
link, delivery, stored}`.

SSE: the existing `/events` stream gains `alerts` and `health` events carrying the counts and the
health report, so a stale/disconnected view follows 007 (marked stale with last-known state).

Notification dashboard links point to `/alerts/{id}`, `/approval/{id}`, `/records/{id}` on the
configured base; no token or credential in any link; opening requires normal sign-in.
