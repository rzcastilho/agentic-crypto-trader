# Research: Alerts, Notifications, and Health Panel (013)

Phase 0 of `/speckit-plan`. Every open point in the Technical Context is resolved below as
Decision / Rationale / Alternatives considered. The spec's Clarifications (three sessions,
including the Operator answer Q1) already fix the behaviour; this file fixes the *how*.

Grounding in the existing code (read during planning):

- One crate `crates/actrader`; modules `audit/`, `control/`, `approval/`, `dashboard/`, `market/`,
  `gateway/`, `spend/`, `policy/`, `exchange/`; `paths.rs` gives `state_dir()/instances/…`.
- Instance lifecycle lock: `store.rs::reserve` uses std `File::try_lock` (OS-released when the
  holder dies) — the pattern the sender lock reuses.
- Provider seam pattern: `gateway/provider.rs` `ModelProvider` with a boxed `Pin<Box<dyn Future>>`
  (no `async-trait` crate).
- HTTP: `reqwest 0.12` with `rustls-tls-webpki-roots`, already a dependency.
- Trail: `audit::RECORD_FORMAT_VERSION = 9`, hash-chained JSON lines with migration-on-read in
  `audit/formats.rs`.
- Dashboard guard: `dashboard/guard.rs` (Host, Origin/Referer, session token on non-GET).
- Health inputs already collected: `market/health.rs` (`Freshness` per `DataKind`, monotonic
  ages), `exchange/error.rs` adapter health (`weight_used`, `weight_limit`), clock offset in
  `market/state.rs`/`policy_inputs.rs`, `gateway/availability.rs` (AI availability state).

---

## R1. Where alerts are stored (account store, Q1 option B)

**Decision**: A new account-level directory `<state_dir>/account/` holding
`alerts.jsonl` — one append-only, hash-chained JSON-lines log (`account store`) with its own
format number `ACCOUNT_STORE_FORMAT = 1`, sharing the envelope/hash code of `audit::envelope`.
All alert, notification, attempt, summary, setting, account Operator Action and sender events
are entries of this one log. Current state (active conditions, queue, settings) is a **fold**
over the log, rebuilt at start and advanced incrementally.

**Rationale**: Q1 requires one store shared by every Instance process of a data directory;
Constitution VIII requires append-only, tamper-evident records; a single ordered log makes
deduplication, takeover and restart equivalence (SC-007) a pure fold — the same technique used
by `control/fold.rs` and `approval/fold.rs`. Reusing the envelope keeps one verification path
(`verify` can be extended to the account log).

**Alternatives considered**: (a) per-Instance trails with a cross-trail merge — rejected:
deduplication across processes would need a second coordination mechanism anyway; (b) SQLite —
rejected: new native dependency, against Constitution V and the existing file-based store;
(c) separate files per entity (alerts, queue, settings) — rejected: cross-file atomicity on
crash is harder than one ordered log.

## R2. Cross-process serialized appends and account-wide deduplication

**Decision**: Every append takes an exclusive `File::lock()` (std, blocking, OS-released on
process death) on `<state_dir>/account/alerts.lock`, then (1) reads any entries appended by
other processes since this process's last known offset and folds them, (2) decides (raise /
seen / clear / no-op) against the now-current fold, (3) appends and `fsync`s, (4) releases.
The critical section is file-local and short (no network). Condition key =
`(alert_type, scope, subject)`.

**Rationale**: FR-037 "two processes that observe the same condition produce one alert" —
check-then-append under one lock is the minimal correct protocol. `File::lock` is std
(stable since Rust 1.89), so no new crate; it is already used for Instance locks.

**Alternatives considered**: a lock-free append with post-hoc dedup at read — rejected: two
notifications would already have been queued; a lock server in the sender — rejected: the
sender can be absent and Instances must still raise alerts.

## R3. Sender lock and takeover

**Decision**: `<state_dir>/account/sender.lock` held with `File::try_lock()` for the life of the
sending role. Std/OS locks are released when the holder process dies, so "stale lock" (holder
not alive) is handled by the kernel; the lock file is never deleted. Non-holders retry every
**15 s** (≤ 30 s required, so takeover ≤ 60 s holds with margin). On acquiring, the process
appends a `sender_changed` system event (Instance id, time) and rebuilds queue, reminder,
rate-limit and summary state from the fold. On graceful stop it appends `sender_released`.
A send whose `attempt_started` has no matching `attempt_outcome` is retried once (at-least-once,
the one allowed duplicate).

**Rationale**: mirrors the 001 Instance lock exactly (spec "mirrors the 001 Instance lock");
kernel locks make crash takeover correct without PID liveness probing.

**Alternatives considered**: PID file + `kill(pid, 0)` liveness — rejected: PID reuse races;
leases with heartbeats in the log — rejected: more writes, clock-dependent.

## R4. Off-decision-path delivery (FR-017, SC-002)

**Decision**: Two tokio tasks per process, never awaited by the cycle runner, executor, monitor,
approval desk or control desk: (1) `AlertEvaluator` reads `watch` snapshots already published
by the Instance (risk state, approval desk view, control/kill status, market freshness,
exchange health, spend) every **5 s** (and on change notifications), and appends to the account
store via `spawn_blocking`; (2) `Sender` (only in the lock holder) drains the stored queue and
calls the channel. The decision path only *publishes* to `watch` channels (non-blocking,
already the case for the dashboard). Dependency guard: a test in the style of
`policy_agent_authority.rs` asserts `policy`, `approval`, `execution` and `gateway` modules do
not import `alerts`, `notify` or `health`.

**Rationale**: `watch::Sender::send` never blocks; file I/O moves to blocking threads; the
channel is a separate task. Zero coupling is checkable statically.

**Alternatives considered**: raising alerts inline in `audit/cycle.rs` — rejected: puts store
I/O and lock contention on the cycle path, violates FR-004 "not on the path between action
allowed and order sent".

## R5. Stale-data ten-minute rule and evaluation timing

**Decision**: The evaluator keeps a per-Instance `stale_since_mono` (monotonic clock from the
injected `Clock`, as `market/health.rs` does). Stale = existing freshness tolerance exceeded
(same predicate that fails entries). Raise when `now_mono - stale_since_mono >= 600 s` at an
evaluation; any fresh observation resets `stale_since_mono` to `None`. Tests call
`evaluate(now)` directly at 9 min 59 s and 10 min 00 s with `ManualClock`.

**Rationale**: monotonic measurement is immune to wall-clock steps (edge case "clock moves");
direct evaluation calls make the boundary exact (FR-035, SC-001). In production the 5 s tick
means the Warning lands within 5 s after the 10-minute mark — acceptable, the rule is "not
before".

**Alternatives considered**: timers per condition — rejected: non-deterministic in tests and
lost on restart.

## R6. Alert sources from earlier features (009–012)

**Decision**: A pure `alerts::sources` module maps typed snapshots to a list of
`Observation { key, severity, description_fields, link }` each evaluation:

| Type | Source (existing) |
|---|---|
| approval pending | approval desk view (009) |
| unprotected position | execution/position monitor protection state (006) |
| unreconciled state | reconciliation result record (not produced in paper; fixture records) |
| kill not confirmed | 010 flatten verification record, unconfirmed |
| entry halted, insufficient balance | 006/010 halt reason |
| pair trading suspended with position | 006 `execution_rules_suspension` state |
| halt (policy/spend/clock/other) | `policy::risk_state` active `HaltRule`s and 010 halts |
| limit above 80 % | risk state: daily loss and drawdown measured ÷ limit |
| stale data | `market::health` freshness vs tolerance (R5) |
| exchange degraded | R8 request-outcome window |
| spend cap near/reached | `spend::guard` / ledger day total vs cap |
| 30-day spend warning | 012 warning state |
| agent limit-change attempt | `audit::warnings` `IgnoredControlAttempts` (one per attempt record) |
| channel failure, request limit, clock offset | sender-only (R3) |
| entry, exit, backtest finished | trail records, once per record id (cursor) |
| daily summary | R11 |

Alert text is produced by `alerts::describe(type, fields)` from typed fields only (FR-003).

**Rationale**: "alerts are derived from stored records", so restart re-evaluation (FR-009) is the
same function applied to the state found at start.

**Alternatives considered**: event hooks inside each feature — rejected: couples 009–012 to
alerts (FR-005) and loses alerts during restarts.

## R7. Notification channel trait and webhook implementation

**Decision**: `notify::channel::NotificationChannel` trait, object-safe with a boxed future
(same as `ModelProvider`):
`fn send(&self, msg: &OutboundMessage, timeout: Duration) -> ChannelFuture<'_>` →
`Result<Accepted, SendFailure>`. `WebhookChannel` uses the existing `reqwest` client built with
`redirect::Policy::none()`, rustls, JSON body `{"text": m, "content": m}`, per-attempt timeout
(10 s normal, 4 s test). 2xx → `Accepted`; others map to `SendFailure::{CouldNotConnect,
TimedOut, Refused(code), RateLimited}`; the body is dropped unread. `FakeChannel` (tests) scripts
outcomes and records received messages. The destination is held as
`secrecy::SecretString`; `Debug`/`Display` show only `…last4`.

**Rationale**: Constitution IV (own trait), V (rustls), VI (in-process fake), VII (redacting type).
No new crate.

**Alternatives considered**: `ureq`/`hyper` direct — rejected: second HTTP stack; async-trait
crate — rejected: unnecessary dependency.

## R8. Exchange degraded and request-limit measurement

**Decision**: A neutral `health::window::OutcomeWindow` ring (timestamp, ok/fail, latency) of the
last 5 minutes, fed at the exchange-adapter boundary through a neutral recorder (no Binance
type leaves the adapter; the existing adapter health struct already exposes
`weight_used`/`weight_limit`). Degraded = failure share ≥ 20 % or median latency > 5 s over the
window, or real-time feed down with polling in use. Request limit high = `weight_used /
weight_limit ≥ 80 %`. The same `OutcomeWindow` type serves the AI provider (FR-029a: degraded at
≥ 20 % or median > 60 s; unavailable when last 3 failed), fed from gateway request outcomes
already recorded by `gateway/availability.rs` callers.

**Rationale**: one deterministic window type, reproducible from recorded measurements
(FR-030); exchange neutrality preserved (C-2).

**Alternatives considered**: reading Binance headers in the health module — rejected: leaks an
exchange-specific type outside the adapter.

## R9. Retry schedule, queue ordering, bounds, rate limit

**Decision**: Pure `notify::queue` (no I/O, `now` passed in): backoff
`[30 s, 60 s, 120 s, 300 s, then 600 s]`, give-up at 24 h wall-clock since first attempt;
ordering key `(severity desc, created desc)` for backlog (newest Action-required first);
capacity 500 — on overflow drop oldest Info and append a `queue_dropped` entry; one pending
reminder per alert (replace). Rate limiter: sliding 60 s window, 10 sends; excess non-Action
items folded into one combined headline message; Action-required items bypass after ≤ 60 s.
Messages > 2,000 chars truncated with "… see dashboard: <link>".

**Rationale**: all numbers from the spec; a pure scheduler is exhaustively testable with an
injected clock (FR-035).

**Alternatives considered**: per-item timers — rejected (R5 reasoning).

## R10. Exclusion guard (FR-024, FR-026)

**Decision**: Two layers. (1) **Construction**: `OutboundMessage` can only be built by
`notify::compose` from typed fields (severity, type, description fields, Instance label, UTC
time, link, optional `ProposalSummary`); there is no free-text constructor. (2) **Check**:
`notify::guard::check(text, &Forbidden)` before every send, where `Forbidden` holds the current
destination, AI and exchange credentials (exposed via `secrecy` only to the guard), the
dashboard session secret, and the current free balance / total equity / allocation figures
rendered in every display precision, plus a pattern for exchange order identifiers. A hit →
not sent, `guard_blocked` entry + Warning "notification blocked by content guard: <field
class>" (never the value).

**Rationale**: defence in depth; check is deterministic and testable with planted values
(SC-004).

**Alternatives considered**: pattern-only scanning — rejected: cannot recognise balances without
knowing them.

## R11. Daily summary computation

**Decision**: Sender-only, pure `notify::summary::compute(day, instances_trails)` reading every
Instance trail under `instances/` read-only (existing `audit::trades` and `spend::ledger`
replay). Due at `HH:05` UTC for the previous day; the fold records the last produced day, so a
missed day is produced once at next sender start with `late: true`. Equity change =
realized (closed that day, net fees) + Δ unrealized of open position since 00:00 UTC; result =
equity change − AI spend (known); unknown-cost count shown. Instances listed by the inclusion
rule of the Clarifications. No balances.

**Rationale**: reproducible from stored records (Constitution VIII, SC-008).

**Alternatives considered**: per-Instance summaries merged — rejected: Q1 says one per account by
the sender.

## R12. Account-level settings (minimum severity, summary hour, last visit)

**Decision**: Stored as `setting_changed` Operator Action entries in the account store
(previous, new, source dashboard Instance), not in the 011 per-Instance resolution. The 011
settings page gains a "Notifications (account-wide)" section whose change route reuses the 011
handler shape and the CSRF guard but writes the account store. The sender re-reads the fold
every evaluation (≤ 5 s ≪ 30 s). "Last visit" is a plain `last_visit` entry (not an Operator
Action), appended at most once per minute.

**Rationale**: Q1 explicit; arrival order is the log order.

**Alternatives considered**: storing in `config.toml` — rejected: product must not be configured
from files for these values (FR-016).

## R13. Where account Operator Actions are recorded

**Decision**: Acknowledge, dismiss, notification setting changes and test-notification results
are Operator Actions recorded in the **account store** (they are account-wide by Q1). The
Instance trail is **unchanged (stays format 9)**; no trail migration is needed. The account store
starts at format 1 with a reader that refuses newer formats (same `formats.rs` rule) and a
committed fixture `tests/fixtures/account/v1/` so later migrations have a baseline.

**Rationale**: one authoritative place for account-wide actions; avoids duplicating an
acknowledgement into N trails. The spec's "records migration" assumption is satisfied by
the versioned new store (no earlier records change meaning).

**Alternatives considered**: write to the trail of the Instance whose dashboard was used —
rejected: an account-wide action would appear in one arbitrary Instance's audit.

## R14. Seen-count persistence and write volume

**Decision**: In-memory seen count/last seen updated every evaluation; `seen` entry appended at
most once per minute per active alert and always at clearing. Idle evaluations append nothing.

**Rationale**: spec clarify-review; bounds log growth (≈ 1,440 entries/day per long-lived
condition worst case).

## R15. Storage failure (FR-034)

**Decision**: An append failure keeps the alert in an in-memory `unstored` list (shown with
"not yet stored"), still offered to the sender's in-memory queue if severity qualifies, and
flushed on the next successful append; it raises the Action-required type `alert store
unwritable` (added to the closed list as the storage-failure case FR-034 mandates).

**Rationale**: matches Constitution VIII behaviour used by `control_trail_unwritable`.

## R16. Health panel computation and placement

**Decision**: Pure `health::assess(inputs, now) -> HealthReport` with seven items (exchange,
data freshness, reconciliation, AI provider, notification, clock offset, request limit), each
`{status: Healthy|Degraded|Failed|NotApplicable|Unknown, symbol, label, figure, measured_at,
guidance{happening, system_doing, operator_should}}`. Recomputed every 5 s (≤ 30 s) in the
evaluator, published on a `watch` for the instance page (`dashboard/instance_page.rs` new
health section), `/api/health`, `status`/`status --json`. Account items read from the fold
(sender publishes its measurements as `health_measured` entries at most once per minute so
non-sender dashboards show the same figures).

**Rationale**: FR-029/FR-030 deterministic and reproducible; account figures identical across
Instances.

## R17. Dashboard link base

**Decision**: Base = configured dashboard external address if set, else `http://127.0.0.1:<port>`
from the Instance record's dashboard address; links are path-only plus base (`/alerts/<id>`,
`/approval/<id>` …), never a token.

## Toolchain confirmation

Rust 1.100.1 stable, edition 2024, single binary `actrader`, rustls via existing reqwest/
tungstenite features, mise tasks `fmt`, `lint` (clippy), `test` (nextest), `deny`, `build` — all
already defined in `mise.toml`. **No new crate** is needed (`File::lock` is std; HTTP, JSON,
time, decimals, secrecy already present), so `cargo deny` is unaffected.
