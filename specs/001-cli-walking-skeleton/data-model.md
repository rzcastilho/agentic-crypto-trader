# Phase 1 Data Model: CLI Walking Skeleton

Feature: `001-cli-walking-skeleton` · Spec: [spec.md](./spec.md) · Research: [research.md](./research.md)

All types live in the `actrader` library crate. Money and percentages use `rust_decimal::Decimal`
(never `f32`/`f64`, Constitution IV). Timestamps are `time::OffsetDateTime` in UTC, serialised
as RFC 3339 with `Z` (NFR-5.4).

---

## 1. Value types (validated on construction)

| Type | Representation | Validation (error names setting) | Source |
|---|---|---|---|
| `Pair` | `{ base: String, quote: String }`, displayed `BASE/QUOTE` | exactly one `/`; each side 2–20 chars of `A–Z0–9`; base ≠ quote; no surrounding whitespace. Error names `pair`, shows `BASE/QUOTE (e.g. BTC/USDT)` | FR-004 |
| `Interval` | enum `M5, M15, M30, H1, H4, D1` ↔ `5m 15m 30m 1h 4h 1d` | exact, case-sensitive match. Error names `interval` and lists `5m, 15m, 30m, 1h, 4h, 1d` in that order. Provides `duration()` | FR-005 |
| `Mode` | enum `Paper, Backtest, Live` ↔ `paper backtest live` | exact lower-case; `backtest`/`live` parse but are rejected at validation: "only paper mode is available in this version" | FR-006 |
| `Exchange` | enum `Binance` ↔ `binance` | exact lower-case; unknown → error listing `binance` | FR-007 |
| `Allocation` | `Decimal` | `> 0`, scale ≤ 8, parsed from string/integer only. Error names `allocation` | FR-011a |
| `DashboardPort` | `u16` | 1024–65535 inclusive. Error names `port` | FR-018 |
| `InstanceId` | `uuid::Uuid` v7, displayed lower-case hyphenated | parse exact; matching is exact full string | FR-017 |
| `ProfileName` | `String` | `[a-z0-9_-]{1,64}`; file `profiles/<name>.toml` must exist | US4-AS5 |

## 2. Limit values (RP-9, display-and-validate only)

`LimitKey` is an enum of exactly 13 keys; `LIMITS: [LimitSpec; 13]` is the single table.
Bounds are inclusive: valid iff `min(tightest, loosest) ≤ value ≤ max(tightest, loosest)`.

| Key (`config` / `--limit`) | Label (output) | Unit | Tightest | Default | Loosest | RP |
|---|---|---|---|---|---|---|
| `risk_per_trade` | risk per trade | percent | 0.1% | 1% | 2% | RP-2.1 |
| `position_value_cap` | position value cap | percent | 10% | 100% | 100% | RP-2.2 |
| `min_reward_to_risk` | minimum reward-to-risk | ratio | 3.0 | 1.5 | 1.0 | RP-2.4 |
| `liquidity_fraction` | liquidity fraction | percent | 0.1% | 1% | 5% | RP-2.7 |
| `pair_exposure` | pair exposure | percent | 10% | 50% | 100% | RP-2.9 |
| `placement_window` | placement window | seconds | 10 s | 60 s | 120 s | RP-3.1 |
| `entries_per_day` | entries per day | count | 1 | 4 | 12 | RP-4.1 |
| `instance_daily_loss` | Instance daily loss | percent | 1% | 3% | 5% | RP-5.1 |
| `instance_drawdown` | Instance drawdown | percent | 3% | 8% | 15% | RP-5.2 |
| `account_daily_loss` | account daily loss | percent | 1% | 5% | 8% | RP-5.3 |
| `account_drawdown` | account drawdown | percent | 3% | 10% | 20% | RP-5.4 |
| `spread_limit` | spread limit | percent | 0.05% | 0.2% | 1% | RP-7.2 |
| `approval_expiry` | approval expiry | minutes | 1 min | min(30 min, 1 interval) | 1 interval | FR-5.7 |

Value syntax per unit (see [contracts/config-file.md](./contracts/config-file.md)): percent
`"1%"` or `"1"`; ratio `"1.5"`; seconds `"60s"` or integer `60`; minutes `"30m"` or integer `30`;
count integer `4`. `entries_per_day` must be an integer.

**Cross-key rule**: `approval_expiry` > `interval.duration()` → reject as inconsistent, naming
`approval expiry` and `interval` and both sources (spec Clarifications, FR-014). Effective
default `approval_expiry` for `5m` is 5 min, for `15m` is 15 min, otherwise 30 min; source
`default`.

## 3. Settings and provenance

```text
enum Source { Default, AccountConfig { path }, Profile { name, path }, CommandLine }

struct Sourced<T> { value: T, source: Source }

struct SettingsLayer          // parsed from one file or from CLI flags; every field optional
  mode?: Mode, exchange?: Exchange, allocation?: Allocation, port?: DashboardPort,
  limits: Map<LimitKey, LimitValue>

struct ResolvedConfig         // every field present
  pair: Sourced<Pair>               // always CommandLine
  interval: Sourced<Interval>       // always CommandLine
  mode: Sourced<Mode>               // default paper
  exchange: Sourced<Exchange>       // default binance
  allocation: Sourced<Allocation>   // default 1000
  port: Option<Sourced<DashboardPort>>  // None = OS-assigned (shown as "auto", source default)
  limits: [Sourced<LimitValue>; 13] // in table order
```

Resolution (FR-011): `defaults ← account config ← profile ← command line`; per key, the last
layer that sets it wins and stamps its `Source`. Validation (FR-013) runs on the resolved set,
collects **all** errors, and each error carries `(setting label, source, problem, fix)`.

Error classes:

| Class | Example | Exit |
|---|---|---|
| Unknown setting in a file | `colour = "red"` in `config.toml` → "unknown setting `colour` in <path>" | 2 |
| Wrong type | `allocation = 1.5` (TOML float) → "write decimal values in quotes" | 2 |
| Out of bounds | `risk_per_trade = "3%"` → "allowed range 0.1%–2%" | 2 |
| Inconsistent | `approval_expiry = "20m"` with interval `15m` | 2 |
| Unknown profile | `--profile fast` → lists found profiles (or "none found") | 2 |
| Unreadable file | permission denied / invalid TOML → names path | 2 |

## 4. Instance

Persisted record (`<state>/instances/<id>.json`, mode 0600, atomic replace; schema in
[contracts/instance-record.schema.json](./contracts/instance-record.schema.json)).

| Field | Type | Notes |
|---|---|---|
| `schema_version` | integer | `1`; readers reject unknown higher versions with a clear message (Constitution VIII) |
| `id` | InstanceId | unique, never reused (`create_new`) |
| `exchange` | Exchange | |
| `pair` | Pair | |
| `interval` | Interval | |
| `mode` | Mode | always `paper` here |
| `allocation` | Decimal string | quote-asset units |
| `settings` | list of `{ key, label, value, source }` | full resolved configuration incl. limits (FR-022) |
| `state` | InstanceState | current |
| `state_reason` | string | reason of latest transition |
| `state_changed_at` | UTC timestamp | |
| `transitions` | list of `{ from, to, reason, at }` | append-only history |
| `dashboard_address` | string or null | `http://127.0.0.1:<port>/`; non-null only in Starting/Running/Stopping |
| `pid` | integer | informational only; liveness uses the lock (research R13) |
| `started_at` | UTC timestamp | |
| `stopped_at` | UTC timestamp or null | set on Stopped/Failed |

DM-2 attributes not used yet (exchange account, autonomy threshold, strategy profile, promotion
override) are omitted; adding them later is a `schema_version` bump with a migration.

Companion files: `<id>.lock` (held exclusively by the owning process for its lifetime) and
`<id>.stop` (transient stop request).

## 5. Instance state machine

`InstanceState = Starting | Running | Halted | Killed | Stopping | Stopped | Failed`
(all seven exist; Halted and Killed are unreachable in this feature — FR-016).

```text
            bind+record ok          stop file / signal          listener dropped
[start] ──► Starting ──────────────► Running ─────────────────► Stopping ─────────► Stopped
              │  "startup complete"            "stop requested by     "stopped by operator"
              │                                 operator" / "signal    / "stopped by signal"
              │ error after record exists       received"
              ▼                                                   
            Failed ◄──── crash detected by list/status/stop (from Starting, Running, Stopping):
                         "process exited without a clean stop"
```

| From | To | Trigger | Reason text |
|---|---|---|---|
| — | Starting | record created | `starting` |
| Starting | Running | dashboard serving | `startup complete` |
| Starting | Failed | error after record exists | `cannot start: <cause>` |
| Starting | Stopping | stop/signal during start | same as Running→Stopping |
| Running | Stopping | stop file / signal | `stop requested by operator` / `signal received` |
| Stopping | Stopped | listener closed, port released | `stopped by operator` / `stopped by signal` |
| Starting/Running/Stopping | Failed | lock acquirable by another process | `process exited without a clean stop` |

Rules: transitions are validated by `InstanceState::can_transition_to`; illegal transitions are
programming errors (tested). Stopped and Failed are terminal in this feature (no resume). Every
transition is persisted before the side effect it announces is considered complete; the owning
process releases the lock only after the terminal state is on disk.

## 6. Views (output models)

- `InstanceSummary` (list row): `id, pair, interval, mode, state, dashboard_address`, sorted by
  `started_at` descending.
- `InstanceStatus` (status): summary fields + `exchange, allocation, state_reason,
  state_changed_at, started_at, stopped_at, settings[]`.
- `StartupSummary` (start stdout): dashboard address, id, exchange, pair, interval, mode,
  allocation, every setting with source label, every limit with value and source.
- `DashboardView`: same data as `InstanceStatus`, read from the in-process shared state on each
  request.

JSON shapes: [contracts/cli-output.schema.json](./contracts/cli-output.schema.json).
