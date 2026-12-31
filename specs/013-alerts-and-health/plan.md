# Implementation Plan: Alerts, Notifications, and Health Panel

**Branch**: `feature/013-alerts-and-health` | **Date**: 2026-12-30 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/013-alerts-and-health/spec.md` (breakdown id 005,
alerts-and-health, wave 002-operator-control).

## Summary

The Operator is told when something needs attention without keeping the dashboard open. A new
**account alert store** (`<state_dir>/account/alerts.jsonl`, append-only, hash-chained, format 1)
is shared by every Instance process of a data directory (Q1 option B). Each Instance runs an
off-path **AlertEvaluator** task that reads the `watch` snapshots and stored records earlier
features already publish (approval desk 009, kill/flatten 010, risk-state halts and limits
005/010/012, spend cap 012, market freshness 002, exchange health, ignored agent attempts) and,
under a cross-process file lock, raises / counts / clears **condition episodes** keyed by
`(type, scope, subject)` — so one condition is one alert account-wide. Alert text is
system-written from typed fields only.

Exactly one process — the holder of `sender.lock` (kernel `File::try_lock`, released on death,
retried every 15 s) — runs the **Sender**: minimum-severity filter (account setting, default
Warning), persistent bounded queue (500), backoff 30 s/1/2/5/10 min for ≤ 24 h, 10/min rate
limit with combined overflow, 15-minute reminders (one queued per alert), recovery notices,
channel-failure Warning after 15 min, content **exclusion guard**, the daily summary at HH:05
UTC, and the account-scoped alerts (clock offset, request limit, channel failure). The channel
is a `NotificationChannel` trait with one `WebhookChannel` (HTTPS JSON POST via existing
`reqwest`+rustls, 10 s, no redirects); the destination is read only from `secrets.toml`
`notification_destination` or `ACTRADER_NOTIFICATION_DESTINATION` and shown masked.

The dashboard gains an **alert centre** (`/alerts`, acknowledge/dismiss, filters, counts, since
last visit), a **health panel** on each Instance page (seven deterministic items with symbol,
text, figure, time, three-part guidance), notification settings and "Send test notification" on
the settings page, and `status`/`status --json` gain `alerts`, `health`, `notifications` blocks.
Nothing on the decision path (Policy Engine, Approval Gate, Executor, Position Monitor, Model
Gateway) depends on the new modules.

**Recorded assumptions (headless; no Operator available)**:

1. **Account Operator Actions live in the account store, not an Instance trail** (research R13).
   Acknowledge, dismiss, notification-setting changes and test results are account-wide (Q1), so
   they are recorded once in the account store with the dashboard Instance id. The Instance trail
   stays at format 9 (no migration). Rejected: writing to the trail of the dashboard's Instance
   (an account-wide action would appear in one arbitrary Instance's audit).
2. **Two system-defect types added to the closed list**: `alert_store_unwritable`
   (Action required, FR-034's mandated storage-failure alert) and `content_guard_blocked`
   (Warning, FR-026's mandated defect warning). Both are required by FRs; they are named types so
   they get the same dedup and display. Rejected: unnamed ad-hoc alerts.
3. **Point events** (entry, exit, backtest finished, agent limit-change attempt, daily summary,
   guard blocked) are born resolved and never get recovery notices; they are raised once per
   source record via a stored per-Instance cursor. Rejected: modelling them as conditions.
4. **Evaluation tick 5 s** in production (spec bounds: health ≤ 30 s, stale "not before" 10 min).
   Tests call `evaluate(now)` directly for exact boundaries. Rejected: per-condition timers
   (non-deterministic, lost on restart).
5. **Sender retry interval 15 s** (spec: ≤ 30 s, takeover ≤ 60 s). Rejected: 30 s (no margin).
6. **Webhook HTTP tests** use a test-only loopback constructor that permits `http://127.0.0.1`
   against an axum stub, because no TLS-certificate generation crate is in the workspace; the
   `https://`-only rule is tested on the production constructor. Rejected: adding `rcgen` as a
   dev-dependency for a self-signed TLS stub (new crate for marginal value).

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`).

**Primary Dependencies**: existing workspace crates only — `tokio 1` (evaluator and sender tasks,
`watch`, `spawn_blocking`), `reqwest 0.12` (`rustls-tls-webpki-roots`, JSON; webhook channel,
`redirect::Policy::none()`), `axum 0.8` (alert centre, APIs, settings section), `serde`/
`serde_json` (account store entries), `secrecy 0.10` (destination), `sha2` (hash chain,
destination fingerprint), `rust_decimal 1` (summary figures, limit shares), `time 0.3`
(UTC days, HH:05 schedule), `uuid` v7 (alert/notification ids, always minted through the injected `ids::IdGenerator` — `SequenceIdGenerator` in tests — never a bare `Uuid::now_v7`), `toml` (secrets read),
`tracing`. Cross-process locks via std `File::lock`/`try_lock`. TLS stays rustls; no OpenSSL.
**No new crate** (so `cargo deny` is unaffected).

**Storage**: new account store `<state_dir>/account/` — `alerts.jsonl` (append-only hash-chained
JSON lines, `ACCOUNT_STORE_FORMAT = 1`, refuse-newer reader, committed fixture),
`alerts.lock`, `sender.lock`; owner-only (0700/0600). Per-Instance trail unchanged (format 9),
read only (entry/exit records, trades, spend usage for the summary).

**Testing**: `mise run test` (`cargo nextest run --workspace --all-features --locked`); unit
tests in `src/alerts/*`, `src/notify/*`, `src/health/*` (pure fold, scheduler, guard, rules);
29 integration scenarios in `crates/actrader/tests/{alerts_*,notify_*,health_*,
account_store_fixture}.rs` (listed in [quickstart.md](./quickstart.md)); `FakeChannel`, fake
exchange, fake provider, `ManualClock`; `proptest` for dedup (1–1,000 evaluations) and queue
ordering invariants. Hermetic: no real channel calls.

**Target Platform**: Linux and macOS (x86_64/aarch64), single static binary, dashboard on
loopback.

**Project Type**: CLI + embedded local web dashboard in one binary (Cargo workspace, one crate
`crates/actrader`).

**Performance Goals**: cycle start latency unchanged by delivery (0 ms attributable, SC-002);
account-store critical section < 10 ms for normal tails; fold rebuild of a 30-day store
(≈ 100 k entries) < 1 s at start; alert centre render < 200 ms locally; test notification
result ≤ 15 s; takeover ≤ 60 s.

**Constraints**: no alert/notify/health import from `policy`, `approval`, `execution`,
`gateway`; decision path only publishes to `watch`; no free text in alerts/messages; destination
never logged, recorded, or shown beyond last 4 chars; nothing read from the channel; fixed
thresholds (10 min, 15 min, 80 %, 20 %, 5 s, 60 s, 1 s, 500, 2,000, 10/min, 24 h); UTC times,
monotonic ages; exact decimals; CSRF on every state change; three-part Operator errors.

**Scale/Scope**: one account store per data directory, a handful of Instances, ~22 alert types,
≤ 500 queued notifications; ~40 FRs; three new modules (`alerts/`, `notify/`, `health/`, ~18
files), changes in ~12 existing files, ~17 new test files.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

- [x] **I. Reasoning is separated from authority** — alerts are derived by deterministic code
  from typed snapshots/stored records; no agent output feeds a decision; descriptions are typed,
  agent/news text never inserted; the new modules hold no handle to orders, stops, halts or
  approvals; `alerts_authority.rs` statically checks that `policy`, `approval`, `execution` and
  `gateway` import none of `alerts`/`notify`/`health`.
- [x] **II. Safety survives the process** — delivery runs in separate tasks the decision path
  never awaits; channel loss cannot cause an entry or block an exit (SC-002 test); alert, queue,
  delivery and sender state are persisted and rebuilt by fold after crash/restart/takeover;
  no withdrawal/transfer path is added.
- [x] **III. Operator-owned hard limits, proven by tests** — no risk limit or bound changes
  (FR-036); the Policy Engine is untouched; "limit above 80 %" reads stored risk state only;
  every alert rule, dedup/clear rule, stale boundary (9:59/10:00), severity threshold, retry
  schedule and guard has pass and fail cases (FR-035).
- [x] **IV. Exact money and exchange neutrality** — summary figures and limit shares are
  `Decimal`; no float for money; exchange outcomes reach `health` through a neutral recorder
  (no Binance type outside the adapter); the channel sits behind its own trait
  (`NotificationChannel`); all stored times UTC.
- [x] **V. Single static Rust binary** — pages server-rendered with existing embedded assets;
  no new crate; rustls via existing `reqwest` features; `#![forbid(unsafe_code)]` retained
  (workspace lint); `status --json` extended (NFR-8.4); errors on stderr unchanged.
- [x] **VI. Test-first, hermetic, deterministic** — every scenario in quickstart is written
  first and seen to fail; `FakeChannel`, fake exchange/provider and `ManualClock` injected; the
  webhook wire test uses a loopback axum stub; no network in the default suite.
- [x] **VII. Secrets and least privilege** — destination read only from the secret store/env,
  never written, held as `SecretString`, masked to last 4 chars, never in logs/records/messages;
  exclusion guard blocks credentials, destination, session token, balances, order ids; account
  files owner-only; dashboard links carry no token; all new state-changing routes CSRF-guarded;
  no inbound channel path; no telemetry.
- [x] **VIII. Append-only audit and observability** — account store is append-only and
  hash-chained (verify-able), acknowledgements/dismissals/settings/tests are Operator Action
  entries, state changes are appended never edited; versioned format with refuse-newer reader and
  committed v1 fixture; `tracing` logs separate and redact the destination; every error text is
  three-part (FR-033 test).
- [x] **IX. Simplicity and version-1 scope** — one channel kind, no inbound commands, no
  heartbeat monitor, no remote layouts, no account-level halts (FR-036); the only new trait is the
  spec-mandated notification seam; thresholds fixed; one store, one log, fold-based state reused
  from `control/fold.rs`/`approval/fold.rs` patterns.

**Post-design re-check (after Phase 1)**: all nine still pass. The design adds one account log
with 14 entry kinds, one trait with two implementations (webhook, fake), three pure modules, four
Operator Action kinds and two FR-mandated defect alert types; no deviation needs Complexity
Tracking.

## Project Structure

### Documentation (this feature)

```text
specs/013-alerts-and-health/
├── plan.md              # This file
├── research.md          # Phase 0: R1–R17 decisions
├── data-model.md        # Phase 1: severities, alert types, Alert, Notification, settings, health
├── quickstart.md        # Phase 1: 29 validation scenarios → test files
├── contracts/
│   ├── account-store.md         # account log format 1, entry kinds, lock protocol
│   ├── notification-channel.md  # trait, destination, wire, message format, guard
│   ├── dashboard-alerts-http.md # /alerts, ack/dismiss, notifications status/test, health API
│   └── cli.md                   # status / status --json blocks, startup line
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 (/speckit-tasks; not created here)
```

### Source Code (repository root)

```text
crates/actrader/
├── src/
│   ├── alerts/                   # NEW: alert model and raising (no network)
│   │   ├── mod.rs                #   Severity, AlertType table (severity/scope/clear rule), constants
│   │   ├── describe.rs           #   typed DescriptionFields → system text; escaping
│   │   ├── sources.rs            #   snapshots/records → Observations (approval, halts, limits, stale, …)
│   │   ├── episode.rs            #   ConditionKey, dedup/seen/clear decisions (pure), stale 10-min rule
│   │   ├── store.rs              #   account store: envelope, append under alerts.lock, tail fold, fixture
│   │   ├── fold.rs               #   AccountState fold: alerts, queue, settings, sender, cursors
│   │   └── evaluator.rs          #   per-Instance tokio task (5 s tick), stop clearing (FR-008a)
│   ├── notify/                   # NEW: outbound delivery (sender only)
│   │   ├── mod.rs                #   NotificationSettings, constants (backoff, caps, rate)
│   │   ├── channel.rs            #   NotificationChannel trait, SendFailure, FakeChannel
│   │   ├── webhook.rs            #   WebhookChannel (reqwest, rustls, no redirects, 10 s)
│   │   ├── destination.rs        #   read secrets.toml/env, https check, mask, fingerprint
│   │   ├── compose.rs            #   OutboundMessage from typed fields; 2,000-char cut; link base
│   │   ├── guard.rs              #   exclusion guard (Forbidden set)
│   │   ├── queue.rs              #   pure scheduler: backoff, ordering, overflow, reminders, rate limit
│   │   ├── sender.rs             #   sender.lock, takeover, delivery loop, channel-failure alert
│   │   ├── summary.rs            #   daily summary compute from Instance trails (pure) + schedule
│   │   └── test_send.rs          #   test notification: 3×4 s attempts, ≤ 15 s
│   ├── health/                   # NEW: deterministic health rules
│   │   ├── mod.rs                #   HealthItem, HealthStatus, HealthReading, guidance texts
│   │   ├── window.rs             #   OutcomeWindow (5 min ring; failure share, median latency)
│   │   └── assess.rs             #   seven items; thresholds; NotApplicable in paper
│   ├── exchange/mod.rs, error.rs # neutral request-outcome recorder hook (no exchange types leak)
│   ├── gateway/availability.rs   # expose request outcomes to health window (read-only)
│   ├── paths.rs                  # account_dir(), account_store_file(), sender_lock_file()
│   ├── secrets.rs                # notification_destination key / env name constants
│   ├── instance.rs, main.rs      # spawn evaluator + sender-candidate tasks; startup line; stop hook
│   ├── output.rs                 # status blocks: alerts, health, notifications (+ --json)
│   ├── audit/verify.rs           # verify the account log chain
│   ├── dashboard/mod.rs          # routes per contracts/dashboard-alerts-http.md; SSE events
│   ├── dashboard/alerts_page.rs  # NEW: alert centre, detail, ack/dismiss, notification status
│   ├── dashboard/health_panel.rs # NEW: health section on instance page, /api/health
│   ├── dashboard/{instance_page,settings_page}.rs  # counts; notifications section, test button
│   └── lib.rs                    # mod alerts; mod notify; mod health
└── tests/
    ├── alerts_types.rs, alerts_centre.rs, alerts_dedup.rs, alerts_stale.rs
    ├── alerts_restart.rs, alerts_stop.rs, alerts_errors.rs, alerts_unwritable.rs
    ├── alerts_authority.rs, alerts_security.rs, alerts_status.rs
    ├── notify_severity.rs, notify_retry.rs, notify_backlog.rs, notify_reminders.rs
    ├── notify_limits.rs, notify_guard.rs, notify_content.rs, notify_channel_config.rs
    ├── notify_test.rs, notify_webhook.rs, notify_sender.rs, notify_summary.rs
    ├── health_panel.rs, account_store_fixture.rs
    ├── fixtures/account/v1/alerts.jsonl
    └── common/ (FakeChannel helpers, multi-Instance harness)
```

**Structure Decision**: Single existing Cargo workspace crate `crates/actrader` (one binary
`actrader`). Three new modules `crates/actrader/src/alerts/`, `crates/actrader/src/notify/` and
`crates/actrader/src/health/` sit beside the existing `src/spend/`, `src/control/`,
`src/approval/` and `src/dashboard/`; they read existing modules' published state but are
imported by none of `src/policy/`, `src/approval/`, `src/execution/` or `src/gateway/`. Dashboard
pages are added in `crates/actrader/src/dashboard/`; tests in `crates/actrader/tests/` with
fixtures under `crates/actrader/tests/fixtures/`. No new crate or binary.

## Phase 0 / Phase 1 outputs

- [research.md](./research.md) — R1–R17; every unknown resolved, toolchain confirmed, no new
  crate.
- [data-model.md](./data-model.md) — Severity, AlertType table, ConditionKey, Alert,
  Notification, DeliveryAttempt, NotificationChannel, NotificationSettings, SenderLock,
  DailySummary, HealthReading, account Operator Actions.
- [contracts/](./contracts/) — account store, notification channel, dashboard HTTP, CLI.
- [quickstart.md](./quickstart.md) — gates and 29 validation scenarios mapped to test files.

## Complexity Tracking

No constitution violations. Design choices with a rejected simpler alternative are recorded in
`research.md` (R1 single account log vs per-Instance trails/SQLite, R2 lock-then-append vs
post-hoc dedup, R3 kernel lock vs PID file, R4 off-path tasks vs inline raising, R13 account-store
Operator Actions vs Instance trail) and in the Summary's recorded assumptions.

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| None | — | — |
