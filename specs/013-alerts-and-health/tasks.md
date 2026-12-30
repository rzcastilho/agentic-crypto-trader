---

description: "Task list for Alerts, Notifications, and Health Panel (013)"
---

# Tasks: Alerts, Notifications, and Health Panel

**Input**: Design documents from `/specs/013-alerts-and-health/`

**Prerequisites**: plan.md, spec.md, research.md (R1–R17), data-model.md, contracts/ (account-store, notification-channel, dashboard-alerts-http, cli), quickstart.md

**Tests**: INCLUDED. Constitution VI (test-first, hermetic, deterministic) and FR-035 require them; every quickstart scenario (1–29) is a test file written first and seen to fail before the implementation task it covers.

**Organization**: Grouped by user story. Stories US1/US2 (P1) first, then US3, US4, US6, US7 (P2, in spec order), then US5 (P3).

## Format: `[ID] [P?] [Story] Description`

- **[P]**: parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US7 from spec.md
- Citations like `data-model.md` `Alert.seen_count` name the canonical constraint; do not restate it, implement it as defined there.

## Path Conventions

Single crate `crates/actrader/`; sources under `crates/actrader/src/`, tests under `crates/actrader/tests/` (abbreviated `src/` and `tests/` below). Spec docs under `specs/013-alerts-and-health/` (abbreviated `contracts/`, `data-model.md`).

Environment note: if `~/.cargo` is read-only, copy the registry to `/tmp` and set `CARGO_HOME` (project memory); `market_start` has one known unrelated failing test.

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Module skeletons and shared test scaffolding. No new crate (plan: `cargo deny` unaffected).

- [X] T001 Create empty module skeletons `src/alerts/mod.rs`, `src/notify/mod.rs`, `src/health/mod.rs` and register `mod alerts; mod notify; mod health;` in `src/lib.rs` (layout per plan.md Project Structure)
- [X] T002 [P] Add `account_dir()`, `account_store_file()`, `account_lock_file()`, `sender_lock_file()` helpers (`<state_dir>/account/{alerts.jsonl,alerts.lock,sender.lock}`) to `src/paths.rs`
- [X] T003 [P] Add `notification_destination` secrets key and `ACTRADER_NOTIFICATION_DESTINATION` env-name constants to `src/secrets.rs` (contracts/notification-channel.md "Destination"); the product never writes this key
- [X] T004 [P] Create shared test helpers in `tests/common/mod.rs`: multi-Instance harness over one temp data directory, `ManualClock` wiring, fake exchange/provider reuse, helper to read the account log (used by every scenario test below)

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Account store, severity/type tables, typed descriptions, fold. Every story reads or writes this.

**⚠️ CRITICAL**: No user story work can begin until this phase is complete.

- [X] T005 [P] Write `tests/account_store_fixture.rs` + commit `tests/fixtures/account/v1/alerts.jsonl` (quickstart #29): v1 fixture readable; `v` > 1 refused with the three-part error; hash-chain and `seq` gap detected by the reader and by `actrader verify` (contracts/account-store.md Envelope)
- [X] T006 [P] Write `tests/alerts_authority.rs` (quickstart #26, FR-004/FR-005, SC-011): static check that `src/policy/`, `src/approval/`, `src/execution/`, `src/gateway/` import none of `alerts`/`notify`/`health`; behavioural check that agent/news text changes no alert, setting, halt or approval. Static half must pass now and keep passing; behavioural half fails until US1
- [X] T007 [P] Write `tests/alerts_model.rs` (must fail before T008–T011): `Severity` ordering and symbol+text display; every `AlertType` row's serde name, severity, scope, subject, clear rule and link target per data-model.md §2; `describe()` has one typed variant per `AlertType` and escapes planted markup/control text (FR-003); `AlertId`/`NotificationId` built from an injected `SequenceIdGenerator` are deterministic and time-ordered; fold: state rebuilt from log equals state advanced incrementally, Active → Acknowledged/Dismissed → Resolved, recurrence after Resolved = new `alert_id`, 30-day (~100 k entries) rebuild < 1 s (plan Performance Goals)
- [X] T008 Implement `Severity` (ordering and symbol+text display per data-model.md `Severity`), the closed `AlertType` table (serde name, severity, scope, subject, clear rule, link target per data-model.md §2 `AlertType`), fixed-threshold constants (10 min, 15 min, 80 %, 20 %, 5 s, 60 s, 1 s, 500, 2,000, 10/min, 24 h), and `AlertId`/`NotificationId` newtypes created only via `generate(&dyn IdGenerator)` (pattern of `RequestId::generate` in `src/approval/request.rs`; never a bare `Uuid::now_v7`) in `src/alerts/mod.rs` (makes the type/id half of T007 pass)
- [X] T009 [P] Implement typed `DescriptionFields` (one variant per `AlertType`, no free-text variant) and `describe()` with output escaping in `src/alerts/describe.rs` (FR-003; data-model.md `Alert.description`; makes the describe half of T007 pass)
- [X] T010 Implement the account store in `src/alerts/store.rs`: `ACCOUNT_STORE_FORMAT = 1`, envelope reusing `src/audit/envelope.rs`, 14 entry kinds (contracts/account-store.md), exclusive `alerts.lock` around read-tail + decide + append + fsync, refuse-newer reader, owner-only 0700/0600 via `src/audit/perms.rs` (makes T005 pass)
- [X] T011 Implement the `AccountState` fold in `src/alerts/fold.rs`: alerts by `ConditionKey` (data-model.md `Alert.alert_id`, `Alert.seq`, `Alert.seen_count`, `Alert.acknowledged_at`, `Alert.dismissed_at`, `Alert.cleared_at`), notifications and queue (`Notification.state`, `Notification.attempts`), `NotificationSettings.min_severity`/`summary_hour`/`last_visit_at`, sender state, `source_cursor`s; incremental tail advance; pattern from `src/control/fold.rs` (makes the fold half of T007 pass)
- [X] T012 Extend `src/audit/verify.rs` so `actrader verify` also checks the account log chain (contracts/account-store.md "Protocol guarantees"; the chain-break case in T005 must fail before this)

**Checkpoint**: Account store and fold ready — user stories can begin.

---

## Phase 3: User Story 1 — See what needs attention in one place (Priority: P1) 🎯 MVP

**Goal**: Alert centre lists every alert from every Instance with time, Instance, severity, description, link; Action-required pinned until acknowledged/resolved; acknowledgement/dismissal recorded as Operator Actions.

**Independent Test**: Scripted Instance with a pending approval, an unprotected position, a halt, an entry and an exit → each appears once in `/alerts` with correct severity, Instance, time, description, link; acknowledge removes from "needs attention" and is recorded; deciding the approval auto-resolves it.

### Tests for User Story 1 (write first, must fail)

- [X] T013 [P] [US1] `tests/alerts_types.rs` (quickstart #1, FR-001/FR-003): one alert of every type in data-model.md §2 raised once with its fixed `AlertType` severity (passing case) and, for every type, a failing case where the condition is not met or sits just inside its threshold so no alert is raised (FR-035); external text never in a description
- [X] T014 [P] [US1] `tests/alerts_centre.rs` (quickstart #2–#3, US1 1–4, FR-011–FR-013): approval pending → one ActionRequired with link; acknowledge recorded as account Operator Action (data-model.md §13); auto-resolve on decision; filters `instance`/`severity`/`state`; counts per severity; active ActionRequired/Warning counts and `/alerts` link on every Instance page, including a reopened stopped Instance (FR-013, covers T024); since-last-visit; Warning/Info dismiss; 409 on ack of non-ActionRequired and dismiss of ActionRequired (data-model.md `Alert.acknowledged_at`, `Alert.dismissed_at`); "already acknowledged"/"already resolved" replies
- [X] T015 [P] [US1] `tests/alerts_security.rs` (quickstart #27, FR-012, NFR-3.3): ack/dismiss/settings/test routes return 403 without the session token or with bad Origin; read-only (no controls) on a reopened stopped Instance
- [X] T016 [P] [US1] `tests/alerts_status.rs` (quickstart #28, FR-032): `status` and `status --json` `alerts` block per contracts/cli.md (health block added in T064, notifications block in T046); `status` reads the account store read-only and never appends

### Implementation for User Story 1

- [X] T017 [P] [US1] Implement `Observation` extraction in `src/alerts/sources.rs` from the `watch` snapshots and stored records of 009/010/012/005/002 (approval desk, kill/flatten, risk-state halts and limits, spend cap and 30-day warning, unprotected position, unreconciled state, pair suspended with position, ignored agent limit-change attempt) with no imports of decision-path write APIs
- [X] T018 [P] [US1] Implement pure ConditionKey decision (raise / seen / clear / no-op, at most one active alert per key; data-model.md `ConditionKey`, `Alert.seen_count`) in `src/alerts/episode.rs`
- [X] T019 [US1] Implement the per-Instance `AlertEvaluator` tokio task (5 s tick, `evaluate(now)` callable directly by tests; injected `Clock` and `Arc<dyn IdGenerator>` for `AlertId`) in `src/alerts/evaluator.rs`: fold unseen tail under `alerts.lock`, apply `episode.rs` decisions, append `alert_raised`/`alert_seen`/`alert_cleared`; point events (entry, exit, backtest finished) born resolved, once per source record via `source_cursor` (FR-010; data-model.md `AlertType`)
- [X] T020 [US1] Spawn the evaluator from `src/instance.rs` and `src/main.rs`; evaluator holds no handle to orders, stops, halts or approvals (FR-004)
- [X] T021 [P] [US1] Implement account Operator Actions `alert_acknowledged`, `alert_dismissed` (fields per data-model.md §13; validation per `Alert.acknowledged_at`/`Alert.dismissed_at`) and `last_visit` (≤ 1/min) in `src/alerts/store.rs` helpers
- [X] T022 [US1] Implement the alert centre in `src/dashboard/alerts_page.rs`: `GET /alerts`, `GET /alerts/{alert_id}`, `GET /api/alerts`, `POST /api/alerts/{alert_id}/acknowledge`, `POST /api/alerts/{alert_id}/dismiss` per contracts/dashboard-alerts-http.md; severity symbol+text (never colour alone), keyboard operable, UTC times, external text escaped (FR-011–FR-014)
- [X] T023 [US1] Register the routes in `src/dashboard/mod.rs` behind `src/dashboard/guard.rs` (Host, Origin/Referer, session token on non-GET); add `alerts` SSE event to `src/dashboard/sse.rs`
- [X] T024 [P] [US1] (after T014 is seen failing) Show active ActionRequired/Warning counts and a link to `/alerts` on `src/dashboard/instance_page.rs` (FR-013)
- [X] T025 [US1] Add the `alerts` block (human + `--json`) to `src/output.rs` per contracts/cli.md; read-only shared lock

**Checkpoint**: US1 independently testable — MVP (alerts visible, no outbound channel yet).

---

## Phase 4: User Story 2 — Be told when the dashboard is closed (Priority: P1)

**Goal**: One outbound HTTPS webhook channel with minimum-severity filter, async delivery, retry/backoff, bounded queue, rate limit, reminders, exclusion guard, single sender process.

**Independent Test**: With `FakeChannel`, one alert per severity at default minimum sends only Warning+ActionRequired; channel down → failure shown, retries on schedule, trading unaffected; recovery sends backlog newest ActionRequired first; no secrets in any message.

### Tests for User Story 2 (write first, must fail)

- [X] T026 [P] [US2] `tests/notify_severity.rs` (quickstart #8, FR-016): default `NotificationSettings.min_severity` (data-model.md) filters Info; lowering is an account Operator Action `notification_setting_changed`
- [X] T027 [P] [US2] `tests/notify_retry.rs` (quickstart #9, SC-002, FR-018): channel down 1 h, cycles start with 0 ms added, retries at 30 s/1/2/5/10 min, `NotDelivered` after 24 h (data-model.md `Notification.state`, `Notification.next_attempt_at`); `channel_failure` (FR-019): unreachable 14 min 59 s → no alert, unreachable more than 15 min → exactly one Warning, channel works again → that alert cleared and exactly one channel-recovery notice queued
- [X] T028 [P] [US2] `tests/notify_backlog.rs` (quickstart #10, FR-007): backlog order `(severity desc, created_at desc)` per data-model.md `Notification` queue invariants; channel-recovery notice first; `proptest` over the pure scheduler (`notify::queue`) for ordering and queue-bound/overflow invariants (must fail before T042)
- [X] T029 [P] [US2] `tests/notify_reminders.rs` (quickstart #11, FR-020): reminder every 15 min, ≤ 1 queued Reminder per alert, stops on ack/resolve
- [X] T030 [P] [US2] `tests/notify_limits.rs` (quickstart #12, FR-023): queue cap and Info-first overflow drop; 10/min rate with combined message; ActionRequired delayed ≤ 1 min; `Notification.body` length cut with "… see dashboard: <link>"
- [X] T031 [P] [US2] `tests/notify_guard.rs` (quickstart #13, FR-024–FR-026, SC-004): planted credential, destination, balance, order id → `Blocked`, `content_guard_blocked` Warning naming only the field class
- [X] T032 [P] [US2] `tests/notify_content.rs` (quickstart #14, FR-025/FR-027): approval message has proposal summary + tokenless link, no action path; nothing read from the channel
- [X] T033 [P] [US2] `tests/notify_channel_config.rs` (quickstart #15–#16, FR-015): no channel → dashboard-only text, no warning; non-https problem text with file and key; destination changed/removed at re-read; `NotificationChannel.masked` shows only last 4 chars; with a captured `tracing` subscriber (pattern of `tests/dashboard_security.rs`) the planted destination value appears in no log line and in no `alerts.jsonl` entry, across configure, change, remove, send success and send failure (only mask and fingerprint; T038); startup `Notifications:` line text per contracts/cli.md for configured, not configured and invalid destination (covers T044); settings page lists the notification channel under the NFR-3.10 dependencies with what is sent to it (FR-028, covers T045)
- [X] T034 [P] [US2] `tests/notify_webhook.rs` (quickstart #18): JSON body `{"text","content"}`, no redirects, 2xx accepted, 429/other/connect/timeout mapped to `DeliveryAttempt.outcome` values, via loopback axum stub and test-only `WebhookChannel::for_loopback_test` (plan assumption 6); production constructor rejects non-https
- [X] T035 [P] [US2] `tests/notify_sender.rs` (quickstart #19–#20, FR-037–FR-039, SC-012): two Instances → one alert per condition, one sender; kill sender → takeover ≤ 60 s; in-flight attempt repeated once; nothing sent while no Instance runs; 24 h limit in wall-clock

### Implementation for User Story 2

- [X] T036 [P] [US2] `NotificationSettings` and constants (backoff 30 s/1/2/5/10 min, queue 500, rate 10/min; `NotificationSettings.min_severity` default per data-model.md) in `src/notify/mod.rs`
- [X] T037 [P] [US2] `NotificationChannel` trait, `SendFailure`, `OutboundMessage`, `FakeChannel` (scripted outcomes, captured messages, optional delay) in `src/notify/channel.rs` per contracts/notification-channel.md
- [X] T038 [P] [US2] Destination read (`secrets.toml` key then env), `https://` check, `SecretString`, mask (`NotificationChannel.masked`), SHA-256 fingerprint (`NotificationChannel.destination_fingerprint`) in `src/notify/destination.rs`; value never logged or recorded
- [X] T039 [US2] `WebhookChannel` (reqwest + rustls, `redirect::Policy::none()`, 10 s, response body never read into a record) and `for_loopback_test` in `src/notify/webhook.rs`
- [X] T040 [P] [US2] Exclusion guard (forbidden set per contracts/notification-channel.md) in `src/notify/guard.rs`
- [X] T041 [P] [US2] Message composition from typed fields only (alert, `[Reminder]`, `[Recovered]` with duration, channel-recovery, combined, `[TEST]`), 2,000-char cut, dashboard link base (R17) in `src/notify/compose.rs` (`Notification.kind`, `Notification.body`)
- [X] T042 [US2] Pure scheduler in `src/notify/queue.rs`: backoff, ordering, overflow, reminders, rate limit, withdraw-on-clear (makes the T028 `proptest` and T029/T030 pass)
- [X] T043 [US2] `Sender` in `src/notify/sender.rs`: `sender.lock` via `File::try_lock` retried every 15 s, `sender_changed`/`sender_released`, delivery loop (injected `Clock` and `Arc<dyn IdGenerator>` for `NotificationId`) appending `notification_queued`/`attempt_started`/`attempt_outcome`/`final`, `channel_changed`, channel-failure Warning after 15 min (`channel_failure` alert), recovery notices; takes no handle on the decision path (FR-017, FR-038)
- [X] T044 [US2] (after T033 is seen failing) Spawn sender-candidate task in `src/instance.rs`/`src/main.rs`; add startup `Notifications:` line (contracts/cli.md)
- [X] T045 [US2] (after T026 and T033 are seen failing) Notifications section on `src/dashboard/settings_page.rs` (masked destination or "not configured" + file/key, minimum-severity control, NFR-3.10 dependency listing — FR-028); routes `POST /api/settings/notify.min_severity` (with `NotificationSettings.min_severity` validation) and `GET /api/notifications/status` in `src/dashboard/mod.rs`
- [X] T046 [US2] Show per-alert `DeliveryStatus` (data-model.md §6) and attempts on `src/dashboard/alerts_page.rs`; add `notifications` block to `status`/`status --json` in `src/output.rs`

**Checkpoint**: US1 + US2 deliver the headline value.

---

## Phase 5: User Story 3 — Check the channel works with a test (Priority: P2)

**Goal**: "Send test notification" shows delivered / failed (reason, what to do) within 15 s, bypassing the minimum, creating no alert.

**Independent Test**: With `FakeChannel` working, refusing, timing out: result shown ≤ 15 s each time, no alert created, result recorded as Operator Action.

- [X] T047 [P] [US3] `tests/notify_test.rs` (quickstart #17, SC-003, US3 1–4): delivered/refused/timeout ≤ 15 s; bypasses minimum; no alert; `test_notification` Operator Action recorded (data-model.md §13)
- [X] T048 [US3] Implement `src/notify/test_send.rs`: re-read destination, up to 3 attempts × 4 s, ≤ 15 s total, bypasses queue and minimum, result `delivered`/`failed`/`still_trying` with `reason`/`system_did`/`what_to_do`
- [X] T049 [US3] Add `POST /api/notifications/test` route (blocks ≤ 15 s) in `src/dashboard/mod.rs` and the "Send test notification" button plus last result beside the channel setting in `src/dashboard/settings_page.rs`

---

## Phase 6: User Story 4 — No alert storm: one alert per condition + recovery notice (Priority: P2)

**Goal**: Exactly one alert and ≤ 1 recovery notice per episode; 10-minute stale rule at its exact boundary; restart and stop semantics.

**Independent Test**: Stale 20 min → exactly one Warning + one recovery; stale 9 min 59 s → none; recurrence is a new alert.

- [X] T050 [P] [US4] `tests/alerts_dedup.rs` (quickstart #4, SC-005): `proptest` 1–1,000 evaluations → exactly 1 alert, ≤ 1 recovery per episode; recurrence = new episode; two Instance processes → one alert (FR-006, FR-037)
- [X] T051 [P] [US4] `tests/alerts_stale.rs` (quickstart #5, SC-001, FR-008): 9 min 59 s → none; 10 min 00 s → one Warning + one recovery, counts exact, monotonic ages
- [X] T052 [P] [US4] `tests/alerts_restart.rs` (quickstart #6, SC-007, FR-009): restart mid-condition → same alert, no new `notification_queued`; no-longer-true conditions cleared with recovery
- [X] T053 [P] [US4] `tests/alerts_stop.rs` (quickstart #7, FR-008a): graceful stop clears stale/degraded with `Alert.clear_reason` = `InstanceStopped`; stored-state alerts kept; account-scope `NoInstanceRunning` rule
- [X] T054 [US4] Add the continuous-10-minute stale rule (`stale_data`, clears on fresh data) to `src/alerts/episode.rs`/`src/alerts/sources.rs`
- [X] T055 [US4] Record clear time and `duration` (data-model.md `Alert.duration`) and enqueue exactly one recovery notice per cleared episode (none for point events) in `src/alerts/evaluator.rs` and `src/notify/queue.rs`
- [X] T056 [US4] Start-time re-evaluation from stored state (FR-009) in `src/alerts/evaluator.rs`; `alert_seen` writes throttled ≤ 1/min/alert (R14)
- [X] T057 [US4] Graceful-stop hook calling the evaluator's stop clearing, wired in `src/instance.rs`

---

## Phase 7: User Story 6 — See the health of everything the Instance depends on (Priority: P2)

**Goal**: Deterministic health panel (seven items) with symbol, text, figure, time and three-part guidance; degraded/exceeded conditions raise their Warning once.

**Independent Test**: With fakes, set each dependency healthy/degraded/failed and check status, figure, time, guidance; exchange at 30 % failures raises one Warning; clock 1.4 s → clock-offset Warning.

- [X] T058 [P] [US6] `tests/health_panel.rs` (quickstart #22–#23, FR-029–FR-031, FR-029a): statuses per data-model.md `HealthReading.status`, fixed thresholds (≥ 20 % / median > 5 s exchange, ≥ 20 % / > 60 s AI, 1 s clock, 80 % request limit); NotApplicable in paper; AI thresholds raise no alert; `clock_offset` and request-limit `limit_above_80` raised only by the sender, never by a non-sender Instance's evaluator (FR-038); stale marking on disconnect (US6 5)
- [X] T059 [US6] (after T058 is seen failing) Neutral request-outcome recorder (no Binance type outside the adapter) in `src/exchange/mod.rs` and `src/exchange/error.rs`; read-only exposure of AI outcomes in `src/gateway/availability.rs`
- [X] T060 [US6] (after T058 is seen failing) `OutcomeWindow` (5-minute ring `{at_mono, ok, latency}`, failure share, median latency; data-model.md §12) in `src/health/window.rs`
- [X] T061 [US6] `HealthItem`/`HealthReading` types, guidance texts (happening / system doing / Operator should) in `src/health/mod.rs`, and seven-item deterministic assessment in `src/health/assess.rs` (`HealthReading.status`, `HealthReading.figure`, `HealthReading.measured_at`)
- [X] T062 [US6] Raise the Instance-scoped `exchange_degraded` once per episode from health readings in `src/alerts/sources.rs` (per-Instance evaluator); raise the account-scoped `clock_offset` and `limit_above_80` (subject `exchange_request_limit`) once per episode only from the sender in `src/notify/sender.rs` (FR-038, spec Q1), which also writes account items as `health_measured` (≤ 1/min)
- [X] T063 [US6] Health panel section on the Instance page and `GET /api/health` in `src/dashboard/health_panel.rs`; wire into `src/dashboard/instance_page.rs`, `src/dashboard/mod.rs`; `health` SSE event in `src/dashboard/sse.rs`; notification item shows failure, last success, pending retries
- [X] T064 [US6] Add the `health` block (human + `--json`) to `src/output.rs` per contracts/cli.md and extend `tests/alerts_status.rs` assertions

---

## Phase 8: User Story 7 — Errors that explain themselves (Priority: P2)

**Goal**: Every Operator-facing error from this feature states what happened, what the system did, what to do, with no secret; alert-store failure keeps alerts in memory.

**Independent Test**: Trigger each alert type and channel failure; every error text has all three parts and no credential/destination/balance.

- [X] T065 [P] [US7] `tests/alerts_errors.rs` (quickstart #24, SC-010, FR-033): every Operator-facing text (alert descriptions, health guidance, channel results, failed actions) has three parts; no credential, destination or balance
- [X] T066 [P] [US7] `tests/alerts_unwritable.rs` (quickstart #25, FR-034): store unwritable → alert kept in memory with notice (`Alert.stored` = false), still sent, flushed when writable, `alert_store_unwritable` ActionRequired raised
- [X] T067 [US7] Introduce a shared three-part error type (`what_happened`, `what_system_did`, `what_to_do`) in `src/alerts/mod.rs` and use it for dashboard errors in `src/dashboard/alerts_page.rs`, `src/dashboard/health_panel.rs`, `src/notify/test_send.rs`, `src/notify/sender.rs` and alert texts in `src/alerts/describe.rs`
- [X] T068 [US7] In-memory fallback, notice and later flush on append failure in `src/alerts/store.rs`/`src/alerts/evaluator.rs`; the notification path still sends in-memory alerts in `src/notify/sender.rs`

---

## Phase 9: User Story 5 — Daily summary for the daily review (Priority: P3)

**Goal**: One Info summary per UTC day per account at HH:05 UTC (configurable hour), exact figures, late summary after downtime.

**Independent Test**: Scripted day with two trades, one halt, known AI and fee costs and a pending approval → summary figures equal hand-computed values.

- [X] T069 [P] [US5] `tests/notify_summary.rs` (quickstart #21, SC-008, US5 1–4): exact decimals; no-activity day still produced; one late summary after downtime; no balance or credential; `POST /api/settings/notify.summary_hour` (covers T072): recorded as account Operator Action `notification_setting_changed`, 403 without session token or with bad Origin, out-of-range hour rejected, value persisted across restart and applied by the sender within 30 s (FR-021)
- [X] T070 [US5] Pure `DailySummary` computation from Instance trails (read-only) in `src/notify/summary.rs` (`DailySummary.instances`, `InstanceDay.equity_change`, `InstanceDay.result`, `InstanceDay.ai_spend_known`, `InstanceDay.fees`, `InstanceDay.halts`, `InstanceDay.pending`; `result = equity_change − ai_spend_known`; exact `Decimal`, quote asset)
- [X] T071 [US5] HH:05 UTC scheduler (`NotificationSettings.summary_hour`), `summary_produced` entry, late flag, `daily_summary` Info alert raised by the sender in `src/notify/summary.rs` and `src/notify/sender.rs`
- [X] T072 [US5] (after T069 is seen failing) `POST /api/settings/notify.summary_hour` route and control in `src/dashboard/mod.rs` and `src/dashboard/settings_page.rs`; summary visible in the alert centre via `src/dashboard/alerts_page.rs`

---

## Phase 10: Polish & Cross-Cutting Concerns

- [X] T073 [P] Verify FR-036 negative scope (no inbound command path, no second channel, no heartbeat, no account-level halt) with a grep-style assertion added to `tests/alerts_authority.rs`
- [X] T074 [P] Confirm no new dependency in `crates/actrader/Cargo.toml` and run `mise run deny`
- [X] T075 Run quality gates `mise run fmt && mise run lint && mise run test && mise run build && mise run deny` (known unrelated `market_start` failure noted) and fix findings
- [X] T076 Run the quickstart manual smoke (loopback only) and confirm startup line, `/alerts`, test notification failure text within 15 s, `status --json | jq '.alerts, .health, .notifications'`
- [X] T077 Validate all 29 quickstart scenarios map to a passing test file; update `specs/013-alerts-and-health/checklists/` if any gap is found

---

## Dependencies & Execution Order

### Phase dependencies

- **Setup (1)** → **Foundational (2)** → all stories. Foundational blocks everything.
- **US1 (3)** needs Phase 2 only.
- **US2 (4)** needs Phase 2 and US1's evaluator (T019) so alerts exist to send; T046 needs T022.
- **US3 (5)** needs US2 (channel, destination, settings page).
- **US4 (6)** needs US1 (episode/evaluator) and US2 (recovery notice queue, T055).
- **US6 (7)** needs US1 (alert sources) and US2 (sender for `health_measured`); T064 needs T025/T046.
- **US7 (8)** needs US1, US2 (touches their files; do after them to avoid conflicts).
- **US5 (9)** needs US2 (sender) and Phase 2.
- **Polish (10)** last.

### Within each story

Tests first (must fail) → pure modules → tasks/services → dashboard/CLI wiring. Tasks touching the same file are not `[P]`: `src/dashboard/mod.rs` (T023, T045, T049, T063, T072), `src/dashboard/settings_page.rs` (T045, T049, T072), `src/notify/sender.rs` (T043, T062, T068, T071), `src/output.rs` (T025, T046, T064), `src/alerts/evaluator.rs` (T019, T055, T056, T068).

### Story completion order

US1 → US2 → (US3 ∥ US4 ∥ US6 after US2, mind shared files) → US7 → US5.

## Parallel Examples

- Setup: T002, T003, T004 together.
- Foundational tests: T005, T006, T007 together; then T008 and T009 together once T007 fails.
- US1 tests: T013–T016 together; then T017, T018, T021, T024 together.
- US2 tests: T026–T035 together; then T036–T038, T040, T041 together.
- US4 tests T050–T053 and US6 test T058 can run in parallel with each other by different developers.

## Implementation Strategy

**MVP first**: Phases 1–3 (US1) give a working alert centre with deduplicated, acknowledgeable alerts from earlier features; stop and validate with quickstart #1–#3, #27, #28.

**Incremental delivery**: add US2 (outbound channel, P1) → validate #8–#16, #18–#20; then US3, US4, US6, US7 (P2), then US5 (P3). Each story keeps decision-path independence (`tests/alerts_authority.rs` stays green throughout).

## Notes

- Total: 77 tasks. Per story: Setup 4, Foundational 8, US1 13, US2 21, US3 3, US4 8, US6 7, US7 4, US5 4, Polish 5.
- Time and state are injected (`ManualClock`); no real network in the default suite.
- Commit after each task or logical group; stop at any checkpoint to validate a story independently.
