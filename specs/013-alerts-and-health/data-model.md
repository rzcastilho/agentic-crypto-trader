# Data Model: Alerts, Notifications, and Health Panel (013)

All times UTC RFC 3339 with `Z` (stored) plus monotonic readings where noted (in memory only).
Money is `rust_decimal::Decimal` as exact decimal strings. Every stored entity below is an
**entry kind** in the account store (`<state_dir>/account/alerts.jsonl`, see
[contracts/account-store.md](./contracts/account-store.md)); current state is a fold.

## 1. Severity

`enum Severity { Info, Warning, ActionRequired }` — ordered `Info < Warning < ActionRequired`.
Display: symbol + text, never colour alone: `ⓘ Info`, `⚠ Warning`, `‼ Action required`.

## 2. AlertType (closed list, fixed severity)

| `alert_type` (serde) | Severity | Scope | Subject | Clears when | Link target |
|---|---|---|---|---|---|
| `approval_pending` | ActionRequired | Instance | approval request id | decided / expired / cancelled | `/approval/<id>` |
| `unprotected_position` | ActionRequired | Instance | position id | stop rests full qty / position closed | position view |
| `unreconciled_state` | ActionRequired | Instance | reconciliation run | reconciliation matches | record |
| `kill_not_confirmed` | ActionRequired | Instance | kill request id | confirmation (incl. dust) recorded | control record |
| `entry_halted_insufficient_balance` | ActionRequired | Instance | halt id | halt lifted | risk panel |
| `pair_suspended_with_position` | ActionRequired | Instance | pair | suspension ends / position closed | instance page |
| `alert_store_unwritable` | ActionRequired | Account | `store` | next append succeeds | alert centre |
| `halt` | Warning | Instance | halt rule (`policy`, `spend-daily`, `spend-30-day`, `clock`, …) | halt lifted | risk panel |
| `limit_above_80` | Warning | Instance or Account | `daily_loss` · `drawdown` · `exchange_request_limit` | share < 80 % | risk panel / health item |
| `stale_data` | Warning | Instance | data kind set | fresh data received / Instance stopped | health item |
| `exchange_degraded` | Warning | Instance | exchange | thresholds no longer exceeded / Instance stopped | health item |
| `clock_offset` | Warning | Account | exchange account | offset ≤ 1 s / no Instance running | health item |
| `spend_cap` | Warning | Instance | `daily_cap` (description phase `near`→`reached`) | daily reset or spend < 80 % | `/costs` |
| `spend_30_day_warning` | Warning | Instance | `30-day` | 012 warning ends | `/costs` |
| `agent_limit_change_attempt` | Warning | Instance | attempt record id | n/a (point event, resolves immediately) | record |
| `channel_failure` | Warning | Account | channel | a send succeeds | notification status |
| `content_guard_blocked` | Warning | Account | notification id | point event | notification status |
| `entry` | Info | Instance | trade id | point event | record |
| `exit` | Info | Instance | trade id | point event | record |
| `backtest_finished` | Info | Instance | backtest id | point event | record |
| `daily_summary` | Info | Account | UTC date | point event | alert centre |

Point events are raised once per source record id and are born **resolved** (no recovery
notice). `alert_store_unwritable` and `content_guard_blocked` are the storage-failure (FR-034)
and defect-warning (FR-026) cases the spec mandates.

## 3. ConditionKey

`(alert_type, scope: Instance(InstanceId) | Account, subject: String)` — the unit of duplicate
suppression (FR-006). At most one **active** Alert per key, account-wide.

## 4. Alert (DM-20) — fold of entries

| Field | Type | Rule |
|---|---|---|
| `alert_id` | UUID v7 | unique; v7 gives time order; minted via injected `IdGenerator` (deterministic in tests) |
| `seq` | u64 | account-store sequence; tie-break for ordering |
| `key` | ConditionKey | |
| `severity` | Severity | fixed by type |
| `description` | `DescriptionFields` (typed enum per type) | rendered by `alerts::describe`; no free text |
| `instance_label` | `{name, mode: paper/live, pair}` | Instance scope only |
| `link` | `RecordLink` (path-only) | |
| `raised_at`, `last_seen_at` | UTC | |
| `seen_count` | u64 | ≥ 1 |
| `acknowledged_at` | UTC? | ActionRequired only |
| `dismissed_at` | UTC? | Warning/Info only |
| `cleared_at`, `clear_reason` | UTC?, `ConditionAbsent / InstanceStopped / NoInstanceRunning / SourceResolved` | |
| `duration` | derived `cleared_at − raised_at` | |
| `delivery` | `DeliveryStatus` | see §6 |
| `stored` | bool (in memory) | false while store unwritable (FR-034) |

**States**: `Active → (Acknowledged | Dismissed)? → Resolved`. Acknowledge/dismiss never clear
and never stop suppression. A recurrence after `Resolved` is a new `alert_id` (new episode).

Validation: acknowledge allowed only for `ActionRequired`; dismiss only for `Warning`/`Info`;
acknowledging a resolved alert is accepted, recorded, and reported "already resolved"; a second
acknowledge reports "already acknowledged".

## 5. Notification

| Field | Type |
|---|---|
| `notification_id` | UUID v7 (minted via injected `IdGenerator`) |
| `kind` | `Alert · Reminder · Recovery · Summary · ChannelRecovery · Combined · Test` |
| `alert_id` | UUID? (none for Test/Combined) |
| `severity` | Severity (Recovery = Info) |
| `created_at` | UTC |
| `body` | composed text ≤ 2,000 chars (stored; already guard-checked) |
| `state` | `Queued · InFlight · Delivered{at} · NotDelivered{reason} · Withdrawn{reason} · Dropped · Blocked` |
| `attempts` | `[DeliveryAttempt]` |
| `next_attempt_at` | UTC? |

Transitions: `Queued → InFlight → Delivered | Queued(retry) | NotDelivered(24 h)`;
`Queued → Withdrawn` (condition cleared before send, reminder superseded, channel removed);
`Queued → Dropped` (overflow, Info only); `Queued → Blocked` (guard). `InFlight` without outcome
at sender start → retried once.

Queue invariants: ≤ 500 queued; ≤ 1 queued Reminder per alert; backlog order
`(severity desc, created_at desc)`; Info below the minimum severity never enqueued (except
Test, which bypasses the queue entirely).

## 6. DeliveryStatus (on Alert, derived)

`NotApplicable (below minimum / no channel) · Pending{attempts, next_at} · Delivered{at} ·
NotDelivered{reason} · Withdrawn · Blocked`.

## 7. DeliveryAttempt

`{attempt_no, started_at, finished_at?, outcome: Accepted | CouldNotConnect | TimedOut |
Refused{http} | RateLimited}` — never the destination, never the response body.

## 8. NotificationChannel (account)

| Field | Source |
|---|---|
| `configured` | destination present and `https://` |
| `masked` | `…` + last 4 chars |
| `config_problem` | e.g. "destination must start with https://" + file/key |
| `source` | `secrets.toml:notification_destination` or env `ACTRADER_NOTIFICATION_DESTINATION` |
| `last_success_at`, `last_failure` | fold |
| `unreachable_since` | first failed attempt of the current failure run |
| `sender_instance` | from latest `sender_changed` |
| `destination_fingerprint` | SHA-256 of the value (to detect change at re-read; never shown) |

## 9. NotificationSettings (account, persisted)

`min_severity: Severity = Warning`, `summary_hour: 0..=23 = 0`, `last_visit_at: UTC?`.
Changed by `setting_changed` Operator Action (previous, new). Not part of 011 resolution.

## 10. SenderLock

File `<state_dir>/account/sender.lock`, kernel advisory lock; events `sender_changed
{instance_id, at}` and `sender_released {instance_id, at, reason}`.

## 11. DailySummary

`{date, late: bool, instances: [InstanceDay]}`; `InstanceDay = {label, equity_change,
realized, unrealized_change, ai_spend_known, ai_unknown_count, fees, result, trades_opened,
trades_closed, halts: [{rule, reason}], pending: {open_positions, pending_approvals,
unacknowledged_action_required, active_halts}, no_activity: bool}`. Exact decimals, quote asset.
`result = equity_change − ai_spend_known`. No balances.

## 12. HealthReading

`{item: Exchange | DataFreshness | Reconciliation | AiProvider | Notification | ClockOffset |
RequestLimit, status: Healthy | Degraded | Failed | NotApplicable | Unknown, figure: String,
measured_at: UTC, guidance?: {happening, system_doing, operator_should}}`.

Fixed thresholds: exchange degraded fail share ≥ 20 % or median > 5 s over 5 min, or feed down
with polling; AI degraded ≥ 20 % or median > 60 s, unavailable last 3 failed; clock tolerance
1 s; request limit high ≥ 80 %. `OutcomeWindow` = ring of `{at_mono, ok, latency}` pruned to
5 min.

## 13. Account Operator Actions (new kinds)

`alert_acknowledged {alert_id}`, `alert_dismissed {alert_id}`, `notification_setting_changed
{key, previous, new}`, `test_notification {result, attempts, reasons}`. Each carries
`{action_id, at, dashboard_instance_id, outcome_message}`, CSRF-guarded at the route.

## 14. Relationships

`Alert 1—* Notification` (alert, reminders, recovery); `Notification 1—* DeliveryAttempt`;
`Alert *—1 source record` (link); `DailySummary 1—1 Alert(daily_summary)`;
`HealthReading` → may raise `exchange_degraded` / `clock_offset` / `limit_above_80` alerts.
