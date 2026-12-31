# Quickstart: validating Alerts, Notifications, and Health (013)

## Prerequisites

- mise installed; toolchain from `mise.toml` (Rust 1.100.1, cargo-nextest, cargo-deny).
- If `~/.cargo` is read-only in the sandbox, copy the registry to `/tmp` and set `CARGO_HOME`
  (see project memory); `market_start` has one known unrelated failure.

## Quality gates

```bash
mise run fmt && mise run lint && mise run test && mise run build && mise run deny
```

All tests are hermetic: `FakeChannel`, fake exchange, fake provider, `ManualClock`; no network.

## Validation scenarios → test files (`crates/actrader/tests/`)

| # | Scenario (spec ref) | Test file | Expected |
|---|---|---|---|
| 1 | One alert of every type with fixed severity; descriptions typed (FR-001, FR-003) | `alerts_types.rs` | each type raised once with its severity; external text never in description |
| 2 | Approval pending → alert centre, link, ack, auto-resolve (US1 1–3) | `alerts_centre.rs` | one ActionRequired; ack recorded as Operator Action; resolves on decision |
| 3 | Filters and counts across two Instances (US1 4, FR-011, FR-013) | `alerts_centre.rs` | only matching alerts; counts per severity; since-last-visit |
| 4 | Dedup over 1–1,000 evaluations; recurrence = new episode (US4, SC-005) | `alerts_dedup.rs` (proptest) | exactly 1 alert, ≤ 1 recovery per episode |
| 5 | Stale boundary 9 min 59 s → none; 10 min 00 s → one Warning + one recovery (FR-008, SC-001) | `alerts_stale.rs` | counts exact |
| 6 | Restart mid-condition (US1 5, FR-009, SC-007) | `alerts_restart.rs` | same alert, no new notification; cleared ones get recovery |
| 7 | Graceful stop clearing rules (FR-008a) | `alerts_stop.rs` | stale/degraded cleared "Instance stopped"; stored-state kept |
| 8 | Minimum severity default Warning; lowering to Info (US2 1–2, FR-016) | `notify_severity.rs` | only qualifying sent; setting is account Operator Action |
| 9 | Channel down 1 h: cycles on time, retries follow 30 s/1/2/5/10 min, 24 h give-up (US2 3, SC-002, FR-018) | `notify_retry.rs` | 0 ms added to cycle start; schedule exact; not delivered after 24 h |
| 10 | Recovery: backlog newest ActionRequired first; channel-recovery notice first (US2 4, FR-007) | `notify_backlog.rs` | order exact |
| 11 | Reminders every 15 min; one queued per alert; stop on ack (US2 7, FR-020) | `notify_reminders.rs` | counts exact |
| 12 | Queue 500 overflow drops oldest Info; rate 10/min with combined; ActionRequired ≤ 1 min; 2,000-char cut (FR-023) | `notify_limits.rs` | as stated |
| 13 | Content guard with planted credential, destination, balance, order id (US2 6, FR-024–026, SC-004) | `notify_guard.rs` | blocked, defect Warning without value |
| 14 | Approval notification proposal summary + link, no action path (US2 5, FR-025) | `notify_content.rs` | fields present; no inbound read |
| 15 | No channel configured; non-https destination (US2 8, FR-015) | `notify_channel_config.rs` | dashboard-only message; no warning; problem text with file/key |
| 16 | Destination changed / removed at re-read (edge cases) | `notify_channel_config.rs` | pending go to new; removed → "not sent: channel removed"; system event without value |
| 17 | Test notification delivered / refused / timeout ≤ 15 s, no alert (US3, SC-003) | `notify_test.rs` | result and Operator Action; 0 alerts |
| 18 | Webhook wire: JSON body, no redirects, 2xx accepted, reasons (FR-015) | `notify_webhook.rs` (loopback plain-HTTP axum stub via a test-only `WebhookChannel::for_loopback_test` constructor; https rule tested separately; hermetic) | as contract |
| 19 | Two Instances: one alert per condition, one sender; stop sender → takeover ≤ 60 s; in-flight repeated once (SC-012, FR-037–039) | `notify_sender.rs` | as stated |
| 20 | Nothing sent while no Instance runs; 24 h measured wall-clock (FR-039) | `notify_sender.rs` | as stated |
| 21 | Daily summary figures vs hand-computed; no-activity day; late after downtime (US5, SC-008) | `notify_summary.rs` | exact decimals; one late summary |
| 22 | Health panel: each item healthy/degraded/failed; exchange 30 % failures → one Warning; clock 1.4 s (US6, FR-029–031) | `health_panel.rs` | statuses, guidance, alerts once |
| 23 | AI provider thresholds (FR-029a) | `health_panel.rs` | degraded/unavailable; no alert |
| 24 | Three-part error texts, no secrets (US7, SC-010) | `alerts_errors.rs` | every text has 3 parts |
| 25 | Store unwritable → in-memory alert, sent, flushed later, ActionRequired (FR-034) | `alerts_unwritable.rs` | as stated |
| 26 | Authority: policy/approval/execution/gateway import no alerts/notify/health; agent text changes nothing (FR-004/005, SC-011) | `alerts_authority.rs` | static and behavioural checks pass |
| 27 | Routes CSRF-guarded; ack/dismiss/settings/test reject missing token (FR-012, NFR-3.3) | `alerts_security.rs` | 403 without token |
| 28 | `status` / `status --json` alerts + health blocks (FR-032) | `alerts_status.rs` | schema per contracts/cli.md |
| 29 | Account store fixture readable; newer format refused (Constitution VIII) | `account_store_fixture.rs` | reads v1; refuses v2 |

## Manual smoke (optional, real binary, loopback only)

```bash
export ACTRADER_HOME=$(mktemp -d)
# Point the channel at any local HTTPS receiver you control, or leave unset:
export ACTRADER_NOTIFICATION_DESTINATION=https://example.invalid/hook
mise exec -- cargo run --locked -- start --paper --pair BTCUSDT
# Open the printed dashboard address → /alerts and /settings → "Send test notification".
mise exec -- cargo run --locked -- status --json | jq '.alerts, .health, .notifications'
```

Expected: startup line names the channel state; `/alerts` lists alerts; test shows "failed:
could not connect" for the invalid host within 15 s; no alert created by the test.

References: [data-model.md](./data-model.md), [contracts/](./contracts/).
