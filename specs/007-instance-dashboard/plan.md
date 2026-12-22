# Implementation Plan: Instance Dashboard and Decision Record Pages

**Branch**: `feature/007-instance-dashboard` | **Date**: 2026-12-21 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `specs/007-instance-dashboard/spec.md`

## Summary

The 001 placeholder page becomes a live, read-only **Instance view** (header with the
"SIMULATED — paper trading" label, 200-candle chart with position lines and entry/exit markers,
position, open orders, capital, risk panel with closeness status, halt banners, activity feed,
trades list) and a **Decision Record page** that narrates one cycle in fixed order (summary with
maximum loss → snapshot → agent reports → proposal → objections → every Policy Engine rule →
orders and fills → result). A new `actrader dashboard <ID> [--port]` reopens a stopped
Instance's records read-only on loopback. A request guard refuses foreign `Host` (421) on every
method and cross-origin or token-less state-changing requests (403), ready for later features'
actions; this feature exposes none.

Technical approach (details in [research.md](./research.md) D1–D16): the module
`crates/actrader/src/dashboard.rs` becomes `crates/actrader/src/dashboard/`. Pages are
server-rendered HTML (always complete on first byte, so never blank) progressively enhanced by
one small embedded vanilla script that subscribes to **Server-Sent Events** (`state`,
`activity`, 1 s `heartbeat`) and patches `data-field` nodes with `textContent` only. A refresher
task polls the in-memory record/market/audit handles and the `paper_account.json` /
`risk_state.json` sidecars every 250 ms and publishes a versioned `InstanceViewState` through a
`watch` channel; money strings come from the same `output::PaperView` path as `actrader status`,
so the page and CLI match to the last decimal. Chart geometry is computed in Rust (`Decimal`
price→pixel) and drawn as inline SVG; markers are keyboard-focusable links. The cycle runner
and execution task get a fire-and-forget `ActivitySink` (ring buffer of 200 + broadcast). Trail
reading for `record show` moves into a shared `audit::records` index used by both CLI and pages.
No new crate; one feature flag (`uuid/v4`) for the 256-bit session secret.

Assumptions recorded (spec ambiguities resolved without a human):

- **Transport = SSE** (D3). Rejected: WebSocket (unused client→server direction, extra axum
  feature), `<meta refresh>` (cannot meet 2 s without reload flashes), plain polling.
- **Server-rendered HTML + textContent-only script** (D2). Rejected: JS framework/SPA (npm
  toolchain outside mise, vendored code), `innerHTML` fragment swapping (inertness would depend
  on every escape being right).
- **Live figures via 250 ms refresher over the same sources `status` reads** (D4). Rejected:
  `ExecutionHandle::snapshot()` per tick (viewing would add messages to the execution task's
  ordered channel), per-producer push instrumentation (easy to miss a change).
- **Activity feed via an observer sink in `CycleRunner`/`ExecutionTask`** (D7) — the only
  change to 004/006 code; never blocks, never fails a cycle. Rejected: tailing the trail (no
  "agent working" events there).
- **421 for foreign Host, 403 for Origin/token failures** (D10), session token in header
  `X-Actrader-Session` and `<meta name="actrader-session">`. Rejected: cookie-based token
  (cookies + SameSite handling for no benefit on loopback).
- **Reopen liveness without writes**: new `Store::peek` reusing the crash-detection liveness
  test but never writing (D12). Rejected: `Store::get` (it writes on crash detection, would break
  SC-008).
- **Integrity verification** on dashboard start and every ≥ 60 s when the trail grew (D13).
  Rejected: per-request verify (cost grows with trail).
- **No browser automation in CI** (D16): HTTP-level and pure tests plus source scans of the
  embedded script; SC-003 and visual checks are manual quickstart steps. Rejected: Playwright
  (Node/browser toolchain not in `mise.toml`).

## Technical Context

**Language/Version**: Rust 1.100.1 stable, edition 2024 (pinned in `mise.toml`; workspace
`rust-version = "1.100"`). Client: one hand-written ES2020 script and one CSS file embedded with
`include_str!` (no build step, no Node).

**Primary Dependencies**: existing only — `axum` 0.8 (routes, `middleware::from_fn_with_state`,
`response::sse`), `tokio` (`watch`, `broadcast`, `signal`, `net`), `futures-util`
(`stream::unfold` for the SSE stream), `serde`/`serde_json` (view-state JSON), `rust_decimal`
(chart scaling, closeness), `time` (UTC), `sha2` (asset content hash in file names), `uuid`
(enable existing crate's `v4` feature; `getrandom 0.4` already in `Cargo.lock`) for the session
secret, `clap` 4 (`dashboard` subcommand), `tracing`, `thiserror`. Dev: `tempfile`,
`assert_cmd`, `predicates`, `proptest`, tokio `test-util`. No new crate; no OpenSSL or native
library; `reqwest`/`tokio-tungstenite` (rustls) are never imported by `dashboard/`.

**Storage**: Read-only use of existing files under the state directory (`Paths`):
`instances/<id>.json` (001), `instances/<id>.market.json` and `instances/<id>.checkpoint.json`
(002/003), `records/<id>/trail.jsonl` (003/004/006), `records/<id>/market/
candles-<interval>.jsonl` (002, read with plain `File::open` — never `MarketStore::open`, which
may create the directory), `records/<id>/risk_state.json` (005),
`records/<id>/paper_account.json` (006). No new file, no schema change, no migration. The
activity backlog is in memory only.

**Testing**: `cargo nextest` via `mise run test`, hermetic. Pure unit tests (`view::build`,
`chart::layout`, `risk_panel::closeness`, `record_view::build`, glossary coverage, guard
matrix with a `#[cfg(test)]` `POST /probe` route); raw-socket HTTP integration tests (routes,
headers, CSP, 421/403 matrix ≥ 20 hostile requests, SSE framing/backlog/heartbeat, inert
markup-like agent text, figures equal to `status`); spawned-binary tests for
`actrader dashboard` (address line, exit codes 1/2/3, busy port, data-dir SHA-256 identical,
fake HTTP stub sees zero requests); source scans (`app.js` forbidden sinks and external URLs;
`src/dashboard/` forbidden imports). Injected `Clock` and `SecretSource`; paused tokio time for
SSE timing.

**Target Platform**: Linux (x86_64, aarch64) and macOS (aarch64, x86_64) single static binary;
any modern desktop browser on the same machine.

**Project Type**: Single-binary CLI with embedded loopback web dashboard (Cargo workspace,
package `actrader`, lib + one bin).

**Performance Goals**: first Instance-view response < 200 ms locally (SC-001 < 2 s); state
change → page ≤ 250 ms refresher + coalescing ≤ 250 ms + loopback ≈ < 1 s p100 (SC-002
≤ 2 s 95 %, ≤ 5 s 100 %); heartbeat 1 s; disconnected banner ≤ 6 s after cut (SC-005);
Decision Record page < 300 ms with an indexed trail of a 7-day 5 m run (~2 k records).

**Constraints**: loopback only (`127.0.0.1`), no third-party request, no state-changing route,
no money computed in the dashboard (FR-007 valuation figures computed in `Decimal` by the shared `output::PaperView`, same path as `status`), agent text inert, records never written, reopen makes zero
outbound connections and zero file writes; bounded memory (200-candle window, 200 activity
events, per-connection SSE buffers) for an 8-hour open page (SC-010); viewing never alters
Instance behaviour (no lock held beyond a clone, sink never blocks).

**Scale/Scope**: one Instance per dashboard process, any number of local tabs; ~11 new source
files in `src/dashboard/` (~4–5 k lines incl. tests) + `assets/app.js` (~400 lines) +
`assets/app.css`; 1 new CLI action (`dashboard`); small hooks in `instance.rs`,
`audit/cycle.rs`, `execution/task.rs`, `store.rs`, `main.rs`, `cli.rs`; `record show` decoder
moved to `audit/records.rs`.

All technical unknowns are resolved in research.md D1–D16; none remain open.

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

Pre-research gate: PASS. Post-design re-check (after data-model and contracts): PASS, no
deviations — Complexity Tracking is empty.

- [x] **I. Reasoning separated from authority (NON-NEGOTIABLE)** — The dashboard is read-only
  and sits on no path between approval and order; the `ActivitySink` is fire-and-forget after the
  fact (test: a dropped receiver leaves cycle records byte-identical); agent/announcement text is
  a `PlainText` newtype rendered only escaped server-side and via `textContent` client-side,
  never a link or command (FR-020, scan of `app.js` for `innerHTML`/`eval`); no new path lets
  anyone change limits (changes arrive in a later feature through the guarded route).
- [x] **II. Safety survives the process (NON-NEGOTIABLE)** — No order, stop, or persistence path
  changes; viewing cannot block execution (refresher reads clones and sidecars, no
  `ExecutionHandle` round-trip); halt banner states exits and stops keep working (FR-013); the
  stopped view states an open simulated position is no longer monitored (FR-025); no withdrawal
  or transfer code.
- [x] **III. Operator-owned hard limits, proven by tests** — Policy Engine unchanged; the risk
  panel only displays 005's stored limits, measurements, and results; "tripped" follows the
  stored rule result (inclusive bounds), with closeness table tests at 80 %, 85 %, exactly-at-max
  and minimum edges; maximum loss read from the stored `risk_per_trade` result, never agent text.
- [x] **IV. Exact money and exchange neutrality** — All money/price values are the exact
  decimal strings `status` and the records already hold; chart scaling uses `Decimal`, rounding
  only pixel coordinates; `dashboard/` imports neutral types only (no `exchange::binance`,
  source-scan test); all times UTC with the zone written.
- [x] **V. Single static Rust binary** — Same single bin target; `app.js`/`app.css` embedded with
  `include_str!`, no runtime asset directory, no CDN/font/image fetch; no new crate (only the
  `uuid/v4` feature); rustls unchanged; `#![forbid(unsafe_code)]` kept (workspace lint);
  `dashboard` command follows the CLI contract (plain text, stderr errors, exit codes; JSON not
  required for a non-list/status action).
- [x] **VI. Test-first, hermetic, deterministic** — Tests per acceptance scenario written first
  in tasks; fakes for exchange/provider, injected `Clock` and `SecretSource`, paused tokio time
  for SSE timing; no network, no browser; every route and guard branch covered.
- [x] **VII. Secrets and least privilege** — Binds `127.0.0.1` only (existing `bind`); Host
  allow-list on every request (DNS-rebinding), Origin/Referer + per-process 256-bit token on
  every state-changing request (NFR-3.3) proven by a test-only route; secret redacted in
  `Debug`, never logged/written; no credential or secret-store content reaches any page
  (FR-031, test greps responses for the test credential); the dashboard creates no files, so
  NFR-3.9 permissions are unaffected; no telemetry, no third-party request (NFR-6.2).
- [x] **VIII. Append-only audit and observability** — Records opened read-only; reopen proven
  byte-for-byte unchanged; failed verification shown on every page and on affected records,
  never hidden or repaired (FR-032); `record show` output kept byte-identical after its decoder
  moves to `audit::records`; request logs via `tracing` (method + route template only);
  every page error uses the three-part shape (FR-026).
- [x] **IX. Simplicity and version-1 scope** — Only Instance view, Decision Record page, and
  read-only reopen; no Account view, approvals, kill switches, settings, analytics, remote
  access, phone layout; `DashboardSource` is an enum (live/stored), not a trait; no JS
  framework, chart library, or embedding crate.
- [x] **Toolchain (mise)** — No new tools; `fmt`, `lint` (clippy `-D warnings`), `test`
  (nextest `--locked`), `build --release --locked`, `deny` via `mise run`; `Cargo.lock` gains no
  package.
- [x] **Workflow gates** — Touches record storage reads (shared decoder) and adds a sink to the
  cycle runner/execution task: tests (T038) prove record bytes, verify results, and cycle outcomes are
  unchanged with and without an attached dashboard, and that Executor persist-before/after-order,
  idempotency ids, protective-stop placement and execution trail entries are unchanged with the
  `ExecutionTask` sink attached, dropped or lagging.

## Project Structure

### Documentation (this feature)

```text
specs/007-instance-dashboard/
├── plan.md              # This file
├── research.md          # Phase 0 (D1–D16)
├── data-model.md        # Phase 1: DashboardSource, InstanceViewState, ChartModel, RiskPanelEntry,
│                        #          ActivityEvent, DecisionRecordView, RecordIndex, SessionSecret
├── quickstart.md        # Phase 1 validation guide
├── contracts/
│   ├── dashboard-http.md  # guard, headers, routes, HTML hooks, SSE, client-script rules
│   ├── view-state.md      # InstanceViewState JSON (/api/state and `state` events)
│   └── cli.md             # `actrader dashboard`, unchanged commands
├── checklists/          # from specify/clarify
└── tasks.md             # Phase 2 (/speckit-tasks — not created here)
```

### Source Code (repository root)

```text
crates/actrader/
├── Cargo.toml                    # uuid gains feature "v4" (workspace Cargo.toml)
├── src/
│   ├── dashboard/                # replaces src/dashboard.rs
│   │   ├── mod.rs                # router(source, guard): routes of contracts/dashboard-http.md
│   │   ├── guard.rs              # Host / Origin / session-token layer, SessionSecret, SecretSource
│   │   ├── source.rs             # DashboardSource::{Live, Stored}; refresher task; Stored builder
│   │   ├── view.rs               # pure InstanceViewState builder (header, position, orders, capital, first cycle)
│   │   ├── chart.rs              # pure ChartModel layout + SVG rendering
│   │   ├── risk_panel.rs         # pure RiskPanelEntry list + closeness
│   │   ├── record_view.rs        # pure DecisionRecordView narrative + MaxLoss
│   │   ├── activity.rs           # ActivityLog ring buffer, ActivitySink, ActivityEvent
│   │   ├── sse.rs                # /events stream (state, backlog, heartbeat, stopped)
│   │   ├── glossary.rs           # term → plain-language help (from 10-glossary.md)
│   │   ├── html.rs               # esc(), PlainText, page shell, help-term and error-page helpers
│   │   └── assets/
│   │       ├── app.js            # EventSource, textContent patching, SVG redraw, disconnect banner, countdown
│   │       └── app.css           # layout, skeleton, help tooltips, non-colour status cues
│   ├── audit/records.rs          # RecordIndex + shared decoder (moved from main.rs record_show)
│   ├── audit/cycle.rs            # CycleRunner gains Option<ActivitySink> emissions
│   ├── execution/task.rs         # ExecutionTask gains Option<ActivitySink> (fill, position change)
│   ├── instance.rs               # serve(): build Live source, spawn refresher, pass guard
│   ├── store.rs                  # Store::peek (liveness without writes)
│   ├── cli.rs                    # Command::Dashboard(DashboardArgs)
│   └── main.rs                   # dashboard action; record_show uses audit::records
└── tests/
    ├── common/dashboard.rs       # raw HTTP/SSE client helpers, data-dir hashing
    ├── dashboard_instance_view.rs
    ├── dashboard_live.rs
    ├── dashboard_record.rs
    ├── dashboard_states.rs
    ├── dashboard_security.rs
    ├── dashboard_boundaries.rs
    └── dashboard_reopen.rs
```

**Structure Decision**: Single Cargo workspace package `crates/actrader` (existing). The 001
file `crates/actrader/src/dashboard.rs` is replaced by the directory module
`crates/actrader/src/dashboard/` with embedded assets under
`crates/actrader/src/dashboard/assets/`; shared trail reading moves to
`crates/actrader/src/audit/records.rs`; integration tests go in the existing
`crates/actrader/tests/` with helpers in `crates/actrader/tests/common/`. No new crate,
frontend project, or asset directory outside the source tree.

## Complexity Tracking

No constitution violations; nothing to justify. (Rejected alternatives for each design choice
are recorded in the Summary assumptions and in research.md.)

| Violation | Why Needed | Simpler Alternative Rejected Because |
|-----------|------------|-------------------------------------|
| None | — | — |
