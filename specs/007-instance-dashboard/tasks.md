---

description: "Task list for 007 Instance Dashboard and Decision Record Pages"
---

# Tasks: Instance Dashboard and Decision Record Pages

**Input**: Design documents from `/specs/007-instance-dashboard/`

**Prerequisites**: plan.md, spec.md, research.md (D1–D16), data-model.md, contracts/ (`dashboard-http.md`, `view-state.md`, `cli.md`), quickstart.md

**Tests**: INCLUDED. Constitution VI and plan.md D16 require tests per acceptance scenario, written first (they must fail before the implementation task that satisfies them). Hermetic: no network, no browser, injected `Clock` and `SecretSource`, paused tokio time for SSE timing.

**Organization**: Grouped by user story (US1–US5 from spec.md). Each story phase is an independently testable increment.

## Format: `[ID] [P?] [Story] Description`

- **[P]**: Can run in parallel (different files, no dependency on an incomplete task)
- **[Story]**: US1–US5; none for Setup, Foundational, Polish
- Citations `data-model.md Entity.field` point to the canonical constraint; constraints are not restated here except where a task narrows them.

## Path Conventions

Single Cargo workspace package `crates/actrader/` (plan.md "Structure Decision"). `D#` refers to research.md decisions. All paths are relative to the repository root. Run checks through `mise run fmt|lint|test` (never bare `cargo` on a pinned toolchain).

---

## Phase 1: Setup (Shared Infrastructure)

**Purpose**: Turn the 001 placeholder module into the module tree of plan.md without changing behaviour.

- [X] T001 Enable the `v4` feature on the workspace `uuid` dependency in `Cargo.toml` (`features = ["v4", "v7", "serde"]`); confirm `Cargo.lock` gains no package and `mise run deny` still passes (D10, plan.md Technical Context)
- [X] T002 Convert `crates/actrader/src/dashboard.rs` into `crates/actrader/src/dashboard/mod.rs` with `git mv`, keep the existing `router`, `render`, `render_with_audit` and in-file tests compiling unchanged; `crates/actrader/src/lib.rs` and the `dashboard::router` call at `crates/actrader/src/instance.rs:719` need no edit (D1)
- [X] T003 [P] Create empty module files declared from `crates/actrader/src/dashboard/mod.rs`: `guard.rs`, `source.rs`, `view.rs`, `chart.rs`, `risk_panel.rs`, `record_view.rs`, `activity.rs`, `sse.rs`, `glossary.rs`, `html.rs` (each with a module doc comment only); create `crates/actrader/src/dashboard/assets/app.js` and `assets/app.css` containing a one-line header comment each
- [X] T004 [P] Create `crates/actrader/tests/common/dashboard.rs` (and `mod dashboard;` in `crates/actrader/tests/common/mod.rs`): raw-socket HTTP/1.1 client (`get`, `request(method, path, headers)`), SSE line reader with timeout, data-dir SHA-256 hasher, fixture builder that writes an Instance record, `paper_account.json`, `risk_state.json`, candle files and a trail into a tempdir `Paths`

**Checkpoint**: `mise run test` still green; layout matches plan.md.

---

## Phase 2: Foundational (Blocking Prerequisites)

**Purpose**: Guard, security headers, assets, escaping, shared record index, glossary, and the source enum. All routes and all stories sit on these.

**⚠️ CRITICAL**: No user-story work begins until this phase is complete.

### Tests first

- [X] T005 [P] Write unit tests in `crates/actrader/src/dashboard/html.rs` (`#[cfg(test)]`): `esc()` escapes `& < > " '`; `PlainText` renders only escaped; markup-like, `javascript:`-like and `<script>` input stays literal; page shell contains `<meta name="actrader-session">`, `data-mode`, `data-version`, and no absolute URL to another host (FR-005, FR-020, D2)
- [X] T006 [P] Write unit tests in `crates/actrader/src/dashboard/guard.rs`: `SessionSecret` is 64 hex chars from a fixed `SecretSource` and prints `[redacted]` in `Debug` and `Display` (`data-model.md SessionSecret`); constant-time compare accepts equal and rejects unequal/short/long; Host matrix (`127.0.0.1:<port>`, `localhost:<port>` pass; other host, other port, missing, `LOCALHOST:<port>` variants, `127.0.0.1.evil.com` fail with 421 and body `refused: unknown host\n`); GET/HEAD pass guard after Host check; `POST` without Origin and Referer → 403 `refused: cross-origin request\n`; wrong Origin → 403; right Origin but missing/wrong `X-Actrader-Session` → 403 `refused: missing or wrong session token\n`; handler of a `#[cfg(test)]` `POST /probe` route is never invoked on any failure (FR-028, FR-029, contracts/dashboard-http.md §1)
- [X] T007 [P] Write tests in `crates/actrader/tests/dashboard_boundaries.rs`: source scan of `crates/actrader/src/dashboard/**/*.rs` fails on imports of `exchange::binance`, `reqwest`, `tokio_tungstenite`, gateway/provider modules; scan of `crates/actrader/src/dashboard/assets/app.js` fails on `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document.write`, `eval`, `new Function`, string `setTimeout`, `http://`/`https://` URLs, and any non-GET `fetch`/`XMLHttpRequest` (contracts/dashboard-http.md §7, D16)
- [X] T008 [P] Write tests for the shared decoder in `crates/actrader/src/audit/records.rs`: `RecordIndex` build over a fixture trail with v1–v4 records and `execution` entries fills `by_record`, `by_cycle`, `latest` (`data-model.md RecordIndex.by_record`, `RecordIndex.by_cycle`, `RecordIndex.latest`); incremental `scanned_to` extension reads only new bytes; file opened read-only (no write, no create); unknown/invalid id returns typed errors; `record show` text and JSON output unchanged — keep `crates/actrader/tests/record_show.rs` passing byte-for-byte
- [X] T009 [P] Write glossary coverage test in `crates/actrader/src/dashboard/glossary.rs`: every term in the required list (stop, target, slippage, drawdown, reward-to-risk, position, entry, exit, paper trading, closeness, each `LimitKey::ALL` name and each halt rule) has a 1–2 sentence entry; lookup of unknown term is a test failure for page builders (FR-019, D15)
- [X] T009a [P] Write HTTP tests in `crates/actrader/tests/dashboard_http_base.rs` against `router(source, guard)` with a fixture source (before T012): every response (200, 404, 405, 403, 421) carries the five common headers of contracts/dashboard-http.md §2; `Cache-Control: no-store` on every non-asset response and `public, max-age=31536000, immutable` on assets; `GET /assets/app-<sha256-prefix>.js` and `.css` return 200 with `text/javascript; charset=utf-8` / `text/css; charset=utf-8` and the embedded bytes, a wrong hash prefix returns 404; an unknown path returns 404 plain text `not found`; `PUT`/`PATCH`/`DELETE`/`POST` on `/` that pass the guard return 405 (D11)

### Implementation

- [X] T010 [P] Implement `esc()`, `PlainText`, page shell (head with CSP-safe asset links by hashed name, `<meta name="actrader-session">`, `data-mode`/`data-version` on `<html>`), `help_term()` markup (focusable, `aria-describedby`) and the three-part error page helper (what happened / nothing was changed / what to do / link to `/`) in `crates/actrader/src/dashboard/html.rs` (FR-020, FR-026, D2)
- [X] T011 [P] Implement `crates/actrader/src/dashboard/guard.rs`: `SecretSource` trait (OS-random impl using `uuid` v4 bytes, injectable fake), `SessionSecret` (`data-model.md SessionSecret`: `[u8; 32]` → 64 hex chars, `Debug`/`Display` print `"[redacted]"`, constant-time compare), `Guard { port, secret }`, axum `middleware::from_fn_with_state` layer evaluating checks 1–4 of contracts/dashboard-http.md §1 in order, constant-time compare (D10); test-only `POST /probe` router behind `#[cfg(test)]`
- [X] T012 [P] Implement the response-header layer and embedded assets in `crates/actrader/src/dashboard/mod.rs`: the five common headers of contracts/dashboard-http.md §2 on every response, `Cache-Control: no-store` except assets (`public, max-age=31536000, immutable`), `include_str!` assets served at `/assets/app-<sha256-prefix>.js|css` with correct content types, `404` plain text `not found` for other paths, `405` for state-changing methods that pass the guard (D11; T009a must pass)
- [X] T013 [P] Implement `RecordIndex` and the shared trail decoder in `crates/actrader/src/audit/records.rs` (register in `crates/actrader/src/audit/mod.rs`); move the `record show` decoding out of `crates/actrader/src/main.rs` (`record_show`) so both use it; keep output identical (D9, `data-model.md RecordIndex`)
- [X] T014 [P] Implement `crates/actrader/src/dashboard/glossary.rs`: term → 1–2 sentence plain-language help texts, sourced from the product glossary wording referenced in D15, keyed by stable term ids used by `html::help_term` (FR-019)
- [X] T015 Implement `DashboardSource::{Live, Stored}` and `Liveness` in `crates/actrader/src/dashboard/source.rs` per `data-model.md DashboardSource` (enum, not trait); make `router(source, guard)` in `crates/actrader/src/dashboard/mod.rs` take the source and guard, mount the guard and header layers, and keep the 001 placeholder page route working until US1 replaces it; update the call in `crates/actrader/src/instance.rs` `serve()` to build a `Live` source and `Guard` (depends on T011, T012)

**Checkpoint**: Guard, headers, assets, escaping, record index, glossary exist and are tested; `record show` unchanged; foundation ready.

---

## Phase 3: User Story 1 — Watch a paper Instance live from one page (Priority: P1) 🎯 MVP

**Goal**: Live Instance view: header with simulated label, chart with lines and markers, position, open orders, capital, trades list, stale-data indicator, updating within 2 s via SSE.

**Independent Test**: Start an Instance on fake market data with a scripted entry, open the page, confirm every figure equals `actrader status`; script a fill and a price move and confirm the change arrives without reload within 2 s; stop the feed and confirm the stale indicator and last-market-data time.

### Tests for User Story 1 (write first; must fail)

- [X] T016 [P] [US1] Unit tests for `view::build` in `crates/actrader/src/dashboard/view.rs`: header fields and `SIMULATED — paper trading` text (`data-model.md Header.simulated_label`); no position → `no open position`; open position fields and `current_value`, `unrealized`, `unrealized_pct`, `distance_to_stop`/`distance_to_stop_pct`, `distance_to_target`/`distance_to_target_pct` strings equal the `output::PaperView` valuation strings for the same fixture, with `valued at best bid`; the literal `not available — no price received yet` for every valuation field when no best bid, never `0` (`data-model.md PositionPanel`); orders rows (`data-model.md OpenOrderRow.purpose`, `OpenOrderRow.status`); capital strings equal `output::PaperView` strings (`data-model.md CapitalPanel.result_today`); `version` increments only on content change (`data-model.md InstanceViewState.version`); no secret in any serialized field (FR-031)
- [X] T017 [P] [US1] Unit tests for `chart::layout` in `crates/actrader/src/dashboard/chart.rs`: ≤ 200 candles ending at the forming candle (`data-model.md ChartModel.window`), `Decimal` price→pixel scaling with integer px output, entry/stop/target lines only for an open position and stop/target only when set (`data-model.md PriceLine`), gap detection without interpolation (`data-model.md ChartModel.gaps`), marker grouping per candle, `outside_window` count, entry→approving-cycle record and system-rule exit→entry record + `highlight.rule` mapping (`data-model.md ChartMarker`, D6), SVG contains `<title>` text and focusable `<a class="marker">` links
- [X] T018 [P] [US1] Unit tests for trades paging in `crates/actrader/src/dashboard/view.rs`: newest first, `per_page` fixed by `data-model.md TradesPage.per_page`, `older`/`newer` links, open and closed rows, links to entry and exit records (FR-009)
- [X] T019 [P] [US1] HTTP tests in `crates/actrader/tests/dashboard_instance_view.rs`: `GET /` returns the hooks of contracts/dashboard-http.md §4 (`#instance-header` `data-field`s, `#chart` svg, `#position`, `#orders` or "There are no open orders.", `#capital`, `#trades`); `GET /api/state` matches contracts/view-state.md; every money string equals the `actrader status` output for the same fixture (FR-010, SC-009); stale feed shows `data-state="STALE: <reason>"` and last-market-data time (acceptance 5); response headers per §2; `HEAD /` has no body; `?trades_page=2` pages; invalid `trades_page` falls back to 1
- [X] T020 [P] [US1] SSE tests in `crates/actrader/tests/dashboard_live.rs` (paused tokio time): on connect one `state` then `heartbeat` every 1 s with `retry: 1000`; a scripted fill in the paper account sidecar produces a new `state` within the 250 ms refresher + 250 ms coalescing bound; at most one `state` per 250 ms under a burst; `event: stopped` then close when the Instance stops; viewing sends no message to the `ExecutionHandle` (D4, D3, FR-003, SC-002)

### Implementation for User Story 1

- [X] T020a [P] [US1] Unit tests in `crates/actrader/src/output.rs` (`#[cfg(test)]`) for the `PaperView` position valuation: with an open position and a best bid, exact `Decimal` `current_value = quantity × bid`, `unrealized = quantity × (bid − average_entry)`, `unrealized_pct = unrealized ÷ (quantity × average_entry) × 100`, `distance_to_stop = bid − stop` and `distance_to_target = target − bid` with `_pct` relative to bid, each formatted by the same formatter `status` uses; stop/target absent → their distances absent; no bid → all `None`; no `f64` anywhere (FR-007, FR-010, Constitution IV)
- [X] T021 [P] [US1] Implement `InstanceViewState` types with `serde` (contracts/view-state.md `format: 1`) and the pure builder `view::build(inputs, clock)` for header, connection, position, orders, capital, trades in `crates/actrader/src/dashboard/view.rs` (`data-model.md Header.simulated_label` = `SIMULATED — paper trading`, `TradesPage.per_page` = 50, `CapitalPanel.result_today`, `InstanceViewState.version`, `data-model.md PositionPanel` with every valuation field = the literal `not available — no price received yet` when no best bid, never `"0"`); money strings come only from `output::PaperView` (extract a shared formatter in `crates/actrader/src/output.rs` if `status` formats inline). Owner of the FR-007 valuation figures: extend `output::PaperView` in `crates/actrader/src/output.rs` (shared with `status`) with `current_value`, `unrealized_pct`, `distance_to_stop`/`_pct`, `distance_to_target`/`_pct` computed alongside the existing `unrealized` in exact `rust_decimal::Decimal` at the same best bid (no `f64`); the dashboard copies those strings and computes nothing itself (T020a must pass) (D4, FR-007, FR-010)
- [X] T022 [P] [US1] Implement `chart::layout` and SVG rendering in `crates/actrader/src/dashboard/chart.rs`, reading candles with plain `File::open` on `records/<id>/market/candles-<interval>.jsonl` plus the forming candle from `MarketView` (never `MarketStore::open`) (D5, `data-model.md ChartModel.window` ≤ 200 candles ending at the forming candle, `ChartModel.gaps` never interpolated, `ChartModel.lines`, `ChartModel.markers`, `ChartModel.outside_window`)
- [X] T023 [US1] Implement the refresher task in `crates/actrader/src/dashboard/source.rs`: every 250 ms read record/market/audit handles (clone, no lock held across await) and the `paper_account.json` and `risk_state.json` sidecars, build `InstanceViewState`, publish on `watch::Sender<Arc<InstanceViewState>>` only when content changed (depends on T021, T022)
- [X] T024 [US1] Implement `GET /` Instance view HTML (header, chart, position, orders, capital, trades with `help_term` on every trading term) and `GET /api/state`, `trades_page` query in `crates/actrader/src/dashboard/mod.rs`; replace the 001 placeholder render (keep `render`/`render_with_audit` callers compiling or remove with their tests migrated) (depends on T023)
- [X] T025 [US1] Implement `GET /events` in `crates/actrader/src/dashboard/sse.rs` using `axum::response::sse` and `futures_util::stream::unfold`: `state` first (coalesced ≤ 1 per 250 ms), 1 s `heartbeat`, `stopped` + close; per-connection bounded buffer (D3, contracts/dashboard-http.md §6)
- [X] T026 [P] [US1] Write `crates/actrader/src/dashboard/assets/app.js`: `EventSource('/events')`, patch `data-field` nodes with `textContent` only, redraw SVG with `createElementNS`, marker `href` only from `^[0-9a-f-]{36}$` ids, no forbidden sinks (contracts/dashboard-http.md §7; T007 must pass)
- [X] T027 [P] [US1] Write `crates/actrader/src/dashboard/assets/app.css`: layout, panels, non-colour status cues (text/icon beside colour), chart styles, `.marker` focus ring
- [X] T028 [US1] Wire `instance.rs` `serve()` in `crates/actrader/src/instance.rs`: spawn the refresher with the live handles, pass `Live` source with injected `Clock`; no change to Instance behaviour when the page is closed

**Checkpoint**: US1 passes alone — MVP: live read-only Instance view.

---

## Phase 4: User Story 2 — Read a Decision Record as a story (Priority: P1)

**Goal**: `GET /records/{id}` narrates one cycle in fixed order with exact policy rule table, maximum loss, inert agent text, and help terms.

**Independent Test**: Open a stored completed-trade record (entry, stop fill); check section order, every rule with limit/measured/PASS|FAILED, summary + max loss in first screen; markup in agent text appears literally.

### Tests for User Story 2 (write first; must fail)

- [X] T029 [P] [US2] Unit tests for `record_view::build` in `crates/actrader/src/dashboard/record_view.rs`: section order summary → snapshot → agents → proposal → objections → policy → orders_fills → result (`data-model.md DecisionRecordView`); v1–v4 records all upgrade; `MaxLoss` variants `Taken`/`NotTaken`/`NothingAtRisk`/`SeeEntry` taken only from the stored `risk_per_trade` `RuleResult.measured` of that cycle and never from agent text (`data-model.md MaxLoss`); failed rules sorted first; rejected entry says orders/fills "none occurred"; truncation marker `[truncated N chars]` shown (`data-model.md DecisionRecordView.agents`); no approval or Trade Review section emitted
- [X] T030 [P] [US2] HTTP tests in `crates/actrader/tests/dashboard_record.rs`: `#decision-record` hooks and section ids in order (contracts/dashboard-http.md §5); `#policy` rows `data-rule` + `data-result` with text `PASS`/`FAILED`; summary `data-field`s `outcome`, `why`, `max-loss`, `max-loss-share` appear before the snapshot; agent text with `<script>`, `<a href>` and an instruction is escaped inside `<p class="agent-text">` and no `href` derives from stored text (acceptance 6, FR-020); `highlight=exit&rule=` adds class `highlight` and "closed by <rule name>"; open trade shows `data-field="live-unrealized"` and `/api/records/{id}/live` JSON `{unrealized,status,version}`; `/records/latest` 303 → `/records/<id>` and 200 "no Decision Record yet" when none; invalid id 400, unknown id 404, known cycle with unwritten record 200 "record not finished"; every error page has the three-part text and a link to `/`; every limit name and trading term is a `help_term`; no credential from the fixture secret store appears in any response (FR-031)

### Implementation for User Story 2

- [X] T031 [P] [US2] Implement `record_view::build` and `MaxLoss` (`data-model.md MaxLoss`: `Taken`/`NotTaken`/`NothingAtRisk`/`SeeEntry`, `amount`/`share` only from the stored `risk_per_trade` `RuleResult.measured`) in `crates/actrader/src/dashboard/record_view.rs` over `audit::records` (depends on T013); money and price values copied from stored strings, no recomputation
- [X] T032 [US2] Implement `GET /records/{record_id}` and `/records/latest` HTML rendering in `crates/actrader/src/dashboard/mod.rs` (all agent/announcement text through `PlainText` only), with error pages from T010 and `highlight` query handling (D9)
- [X] T033 [US2] Implement `GET /api/records/{record_id}/live` (live mode only) in `crates/actrader/src/dashboard/mod.rs`; extend `app.js` in `crates/actrader/src/dashboard/assets/app.js` to patch `data-field="live-unrealized"` from `state` events
- [X] T034 [US2] Extend chart marker links and trades-list links in `crates/actrader/src/dashboard/chart.rs` and `crates/actrader/src/dashboard/view.rs` to resolve to `/records/<id>[?highlight=exit&rule=…]` through the shared `RecordIndex` (SC-004: every marker of a scripted 7-day run opens a record that lists every rule — add this assertion to `crates/actrader/tests/dashboard_record.rs`)
- [X] T035 [P] [US2] Add Decision Record styles (narrative layout, `PASS`/`FAILED` text cues, `pre-wrap` for `.agent-text`, tooltip/focus help) in `crates/actrader/src/dashboard/assets/app.css`

**Checkpoint**: US1 and US2 both work; markers open records.

---

## Phase 5: User Story 3 — Follow the current cycle and the risk limits (Priority: P2)

**Goal**: Live activity feed, risk panel with closeness, halt banners.

**Independent Test**: Run a scripted cycle with fake agents and see working → outputs → outcome in order within 2 s each; one limit at 85 % shows "close", one tripped shows "tripped"; daily-loss halt banner appears.

### Tests for User Story 3 (write first; must fail)

- [X] T036 [P] [US3] Unit tests for `risk_panel::closeness` in `crates/actrader/src/dashboard/risk_panel.rs`: Maximum at 79 %, 80 % (`Close`), 85 %, exactly-at-max (inclusive bound follows the stored rule result), over-max `Tripped`; Minimum with v < M `Tripped`, v < 1.25·M `Close`; TimeBased active → `Tripped`; Count as Maximum; unmeasured → `NotMeasured { reason }` and never omitted; every `LimitKey::ALL` entry present (`data-model.md RiskPanelEntry.key`, `RiskPanelEntry.status`, `RiskPanelEntry.fraction_pct`); per-action entries carry latest evaluation time + record link or the reason "measured when a trade is proposed" (`data-model.md RiskPanelEntry.scope`)
- [X] T037 [P] [US3] Unit tests in `crates/actrader/src/dashboard/activity.rs`: ring buffer keeps the most recent entries at the capacity of `data-model.md ActivityLog` (200; `broadcast` 256) with strictly increasing `seq`; `summary` clamps to its max length (`data-model.md ActivityEvent.summary`); `emit` never blocks or errors with zero subscribers or a full/lagging broadcast (lag yields a `FeedSkipped{n}` event); dropping the receiver leaves emitter results unchanged
- [X] T038 [P] [US3] Behaviour-preservation tests in `crates/actrader/tests/dashboard_boundaries.rs`: a cycle run with an attached `ActivitySink` produces byte-identical Decision Record and trail bytes, same outcome, and same verify result as a run with `None`; a sink whose receiver is dropped does not fail the cycle; and, for the Executor, a scripted entry → fill → protective stop → exit through `ExecutionTask` (`crates/actrader/src/execution/task.rs`) with the sink attached, with its receiver dropped, and with a lagging (full broadcast) receiver yields, versus a run with `None`, the same persist-before-submit and persist-after-fill ordering of every order, the same idempotency (client order) ids, the same protective stop placement (price, quantity, timing), byte-identical execution trail entries and `paper_account.json`/`risk_state.json` sidecars, and the same verify result (Constitution Workflow gates, D7)
- [X] T039 [P] [US3] HTTP/SSE tests in `crates/actrader/tests/dashboard_live.rs`: on connect the activity backlog follows the first `state` (oldest first, ≤ capacity); scripted cycle yields `CycleStarted`, `AgentWorking{role}`, `AgentFinished`, `Proposal`, `Verdict`, `PolicyResult`, `Outcome` in order each with record link when applicable; `Fill` and `PositionChanged` events from the execution task; `#risk` rows `data-limit` with name, limit, measured, `.bar[data-pct]`, text status (85 % → `close`, tripped → `tripped`, unavailable → `not measured yet` with reason); `#halts` shows cause, measured, limit, since, resume condition and "Exits and protective stops keep working." on both `/` and a record page (acceptance 3.1–3.5, FR-013)

### Implementation for User Story 3

- [X] T040 [P] [US3] Implement `ActivityEvent` (`data-model.md ActivityEvent.seq`, `ActivityEvent.kind`, `ActivityEvent.summary` clamped to ≤ 280 chars, `ActivityEvent.record`), `ActivityLog` (ring buffer + `broadcast`, capacities from `data-model.md ActivityLog`: ring buffer 200, `broadcast` 256) and the fire-and-forget `ActivitySink` in `crates/actrader/src/dashboard/activity.rs` (D7)
- [X] T041 [P] [US3] Implement `risk_panel::closeness` and the `RiskPanelEntry` list in `crates/actrader/src/dashboard/risk_panel.rs` from `InstanceRiskState`/005 settings, using exact `Decimal` (D8); fields per `data-model.md RiskPanelEntry.key`, `RiskPanelEntry.status`, `RiskPanelEntry.scope` and `RiskPanelEntry.fraction_pct` (`u8` 0–100, bar width only; minimum: v vs 2M capped)
- [X] T042 [US3] Add `Option<ActivitySink>` emissions (cycle start, agent working/finished, proposal, verdict, policy result, outcome) to `CycleRunner` in `crates/actrader/src/audit/cycle.rs`; emission after the fact, never awaited on a bound channel, never failing the cycle (depends on T040)
- [X] T043 [US3] Add `Option<ActivitySink>` emissions for fills and position changes in `crates/actrader/src/execution/task.rs`; and halt events from the halt path in `crates/actrader/src/instance.rs`; no new messages to the ordered execution channel; persist-before/after-order, idempotency ids, protective stops and trail entries unchanged as proven by T038 (depends on T040)
- [X] T044 [US3] Extend `view::build` in `crates/actrader/src/dashboard/view.rs` with `risk` (T041) and `halts` from `InstanceRiskState.active_halts` (`data-model.md InstanceViewState.halts`); render `#risk`, `#halts` and `#activity` sections in `crates/actrader/src/dashboard/mod.rs` with `help_term` on each limit name
- [X] T045 [US3] Stream backlog + `activity` events in `crates/actrader/src/dashboard/sse.rs`, pass the `ActivityLog` in `Live` source, and construct and hand the sink to `CycleRunner` and `ExecutionTask` in `crates/actrader/src/instance.rs`
- [X] T046 [US3] Extend `app.js` and `app.css` in `crates/actrader/src/dashboard/assets/` for the feed list (`aria-live="polite"`, pause/resume button, bounded to the backlog capacity in the DOM), risk bars (`data-pct` → width, text status always shown) and halt banners

**Checkpoint**: US1–US3 work; feed and risk visible.

---

## Phase 6: User Story 4 — Never a blank, misleading, or silently outdated page (Priority: P2)

**Goal**: First-cycle countdown, no-action note, skeleton, disconnected banner, integrity warning, stopped-state labelling.

**Independent Test**: Inject clock at 10:07 for a 15 m Instance → "10:15 UTC" and countdown; cycles with no trade → note + link; blocked responses → skeleton, then banner after 5 s; stopped → read-only final state.

### Tests for User Story 4 (write first; must fail)

- [X] T047 [P] [US4] Unit tests in `crates/actrader/src/dashboard/view.rs`: `FirstCycle.at` equals the close of the current candle for 1 m/5 m/15 m/1 h with injected clock (SC-006); warm-up pending → `warm_up` text and no promised time (`data-model.md FirstCycle.warm_up`); `no_action_note` present iff ≥ 1 cycle and zero trades and links the latest record; `first_cycle` absent once a record exists; integrity `Failed { first_seq, command }` (`data-model.md InstanceViewState.integrity`)
- [X] T048 [P] [US4] HTTP tests in `crates/actrader/tests/dashboard_states.rs`: `#first-cycle` shows `data-field="first-cycle-at"`, `data-countdown-to`, `data-server-now`, the "what happens" sentence; `#no-action-note` text and `/records/latest` link; pre-data page contains `div.skeleton[aria-busy=true]` with "last data at <time|unknown>" and never an empty body; failed integrity shows `#integrity-warning` "record integrity check failed at entry <n> — run: actrader verify <id>" on `/` and record pages and the data is not repaired or hidden (FR-032, D13); stopped Instance page shows `#final-state` with stop reason, "final stored state, as of <UTC>" and "simulated position remains open and is no longer monitored" when open (FR-025)
- [X] T049 [P] [US4] Client-state test in `crates/actrader/tests/dashboard_states.rs`: with `heartbeat` suppressed, the contract's 5 s silence rule is encoded in `app.js` (assert the constant and banner text `stale since` via source scan) and the `#disconnected` element exists `hidden` in HTML; server `stopped` event path covered

### Implementation for User Story 4

- [X] T050 [US4] Implement `FirstCycle`, `no_action_note`, `final_state` and `integrity` in `view::build` in `crates/actrader/src/dashboard/view.rs`, countdown target from the injected `Clock` (D14), warm-up text from the 002 market state (`data-model.md FirstCycle.at`, `FirstCycle.warm_up` — when pending, `at` is not promised)
- [X] T051 [US4] Implement integrity verification in `crates/actrader/src/dashboard/source.rs`: verify on start and re-verify no more often than every 60 s and only when the trail grew (D13); read-only, reuse `audit::verify`; result into `InstanceViewState.integrity`
- [X] T052 [US4] Render `#first-cycle`, `#no-action-note`, `#integrity-warning`, `#final-state` and skeleton panels (`div.skeleton[aria-busy=true]`) in `crates/actrader/src/dashboard/mod.rs`; skeleton shown for any panel whose source has not produced data (FR-023)
- [X] T053 [US4] Extend `app.js` in `crates/actrader/src/dashboard/assets/app.js`: countdown from `data-countdown-to` using server-now offset, 5 s no-message → show `#disconnected` "stale since <time of last message>", label figures "last known", disable `button`s and marker selection, keep links; any message clears and replaces state; `stopped` event shows the read-only banner
- [X] T054 [P] [US4] Extend `app.css` in `crates/actrader/src/dashboard/assets/app.css`: skeleton shimmer disabled under `prefers-reduced-motion`, banner styles with text labels, disabled-control styles

**Checkpoint**: US1–US4 work; no blank or silently stale states.

---

## Phase 7: User Story 5 — Reopen a stopped Instance read-only and keep the dashboard private (Priority: P2)

**Goal**: `actrader dashboard <ID> [--port]` serving stored records read-only; hostile-request matrix proves privacy.

**Independent Test**: Stop an Instance holding a position, run the command, verify pages match final state, data dir hash identical, zero exchange requests; foreign Host / Origin / token requests refused.

### Tests for User Story 5 (write first; must fail)

- [X] T055 [P] [US5] Spawned-binary tests in `crates/actrader/tests/dashboard_reopen.rs`: stdout is exactly one line `http://127.0.0.1:<port>/`; pages and records served; SIGINT exits 0; malformed id exit 2; unknown id exit 3 with `no Instance "<id>"`; running Instance (Starting/Running/Halted/Stopping and process alive) exit 1 with `Instance <id> is running; its dashboard is <address>`; `--port` 80/70000/abc exit 2 with the existing `DashboardPort` message; busy port exit 1 `cannot listen on 127.0.0.1:<port>: …`; corrupt record/trail exit 1 `cannot read <file>: …`; live state with dead process is reopened and header says `Running (last recorded) — process no longer alive`; stderr never contains the session secret (contracts/cli.md)
- [X] T056 [P] [US5] No-write/no-network tests in `crates/actrader/tests/dashboard_reopen.rs`: SHA-256 of every file under the data directory (and the set of paths, permissions, mtimes) identical before and after serving and requesting every route (SC-008); fake exchange/provider HTTP stub receives zero requests; no lock file created; stored Instance view labels figures "final stored state, as of <time>" and exposes no control (acceptance 5.6)
- [X] T057 [P] [US5] Hostile-request matrix in `crates/actrader/tests/dashboard_security.rs`: ≥ 20 requests (foreign Host on GET/HEAD/POST, `Host` missing, IP-literal other than 127.0.0.1, `localhost.evil`, port mismatch; cross-origin `POST`/`PUT`/`PATCH`/`DELETE` with each of: no Origin, `Origin: null`, other origin, other port, Referer only foreign; correct Origin + missing/wrong token) against live and stored servers — each returns 421/403 (or 405 only after a passing guard), changes nothing, returns no record content, and handler is not invoked; listener binds `127.0.0.1` only (SC-007, FR-027–FR-029)
- [X] T058 [P] [US5] Unit tests for `Store::peek` in `crates/actrader/src/store.rs`: same liveness verdict as `Store::get` for alive/dead/stopped Instances, never writes (including crash detection) (D12)

### Implementation for User Story 5

- [X] T059 [P] [US5] Implement `Store::peek` (liveness test of `Store::get` without any write) in `crates/actrader/src/store.rs` and return `Liveness`
- [X] T060 [P] [US5] Add `Command::Dashboard(DashboardArgs { instance_id, port })` to `crates/actrader/src/cli.rs` reusing the existing `DashboardPort` validation (range 1024–65535); update CLI help snapshot tests if any
- [X] T061 [US5] Implement the `Stored` builder in `crates/actrader/src/dashboard/source.rs`: read Instance record, sidecars, candles, trail via `RecordIndex`, build the single `InstanceViewState` with `mode_label = final` and `final_state` present (`data-model.md InstanceViewState.final_state`); `/events` returns 404 plain text for `Stored`; `/api/records/{id}/live` 404 (depends on T015, T059)
- [X] T062 [US5] Implement the `dashboard` action in `crates/actrader/src/main.rs`: validate id (exit 2), peek (exit 3 unknown, exit 1 running with its address), bind `127.0.0.1` (OS-assigned port when omitted; busy → exit 1), print exactly one stdout line, serve until SIGINT/SIGTERM, three-part stderr errors; construct no exchange adapter, gateway, news client or execution task, take no lock, create no file (contracts/cli.md)
- [X] T063 [US5] Ensure every Stored page labels figures as the final stored state and renders no state-changing control (`button` for feed pause only in live mode) in `crates/actrader/src/dashboard/mod.rs`

**Checkpoint**: All five stories independently functional.

---

## Phase 8: Polish & Cross-Cutting Concerns

- [X] T064 [P] Bounded-memory test in `crates/actrader/tests/dashboard_live.rs` (paused time): simulate 8 hours of busy updates; server per-connection buffers and activity log stay at their fixed capacities (SC-010); `app.js` source scan asserts the DOM feed trimmed to the same capacity
- [X] T065 [P] Accessibility/no-network pass on `crates/actrader/src/dashboard/html.rs`: every status has text beside colour, every `help_term` reachable by keyboard focus, no response contains an external absolute URL (add crawl of all routes to `crates/actrader/tests/dashboard_boundaries.rs`) (FR-005, FR-019)
- [X] T066 [P] Request logging in `crates/actrader/src/dashboard/mod.rs`: `tracing` with method + route template only, never query strings, tokens, agent text or the secret; add a test capturing logs for a hostile matrix run
- [X] T067 [P] Update the product docs: replace the 001 placeholder description in `README.md` (or the CLI docs listing commands) with the `actrader dashboard` command and the Instance/Decision Record pages
- [X] T068 Run through `specs/007-instance-dashboard/quickstart.md` manually (including the SC-003 reviewer step and the 8-hour page check on a short soak) and record deviations in the PR description
- [X] T069 Run `mise run fmt`, `mise run lint` (clippy `-D warnings`), `mise run test` (nextest `--locked`), `mise run build` release `--locked`, `mise run deny`; fix findings; confirm `Cargo.lock` gained no package and `#![forbid(unsafe_code)]` still holds (Constitution Toolchain)

---

## Dependencies & Execution Order

### Phase Dependencies

- **Setup (1)** → **Foundational (2)** → user stories → **Polish (8)**.
- Foundational blocks all stories (guard, headers, assets, escaping, record index, glossary, source enum).

### User Story Dependencies

- **US1 (P1)**: after Foundational. No other story needed. Owns the page, refresher and SSE.
- **US2 (P1)**: after Foundational (needs `RecordIndex`, `html`, glossary). Independent of US1 for the record page; T034 links markers from US1's chart (do after T022/T024).
- **US3 (P2)**: after US1 (extends `view::build`, `/events`, `mod.rs` page).
- **US4 (P2)**: after US1 (extends view, page, `app.js`); T050–T053 touch the same files as US3 — sequence US3 then US4 or coordinate edits.
- **US5 (P2)**: Stored builder needs `view::build` from US1 and record routes from US2; guard matrix (T057) needs only Foundational plus a live server.

### Within Each Story

Tests (fail first) → pure builders → routes/HTML → client script/CSS → wiring.

### Parallel Opportunities

- Setup: T003, T004.
- Foundational: tests T005–T009 and T009a together; then T010, T011, T012, T013, T014 together (distinct files); T015 last.
- US1: tests T016–T020 and T020a together; T021, T022, T026, T027 together; then T023 → T024 → T025 → T028.
- US2: T029, T030 together; T031 and T035 together.
- US3: T036–T039 together; T040, T041 together; T042 and T043 together after T040.
- US4: T047–T049 together; T054 anywhere.
- US5: T055–T058 together; T059, T060 together.
- Polish: T064–T067 together.

### Parallel Example: User Story 1

```text
Task: "T016 view::build unit tests in crates/actrader/src/dashboard/view.rs"
Task: "T017 chart::layout unit tests in crates/actrader/src/dashboard/chart.rs"
Task: "T019 HTTP tests in crates/actrader/tests/dashboard_instance_view.rs"
Task: "T020 SSE tests in crates/actrader/tests/dashboard_live.rs"
# then
Task: "T021 view::build in view.rs"      Task: "T022 chart::layout in chart.rs"
Task: "T026 app.js"                      Task: "T027 app.css"
```

---

## Implementation Strategy

### MVP First (US1 only)

1. Phase 1 Setup → Phase 2 Foundational (guard and escaping ship with the MVP: no page is served unguarded).
2. Phase 3 US1 → validate: figures equal `actrader status`, update ≤ 2 s, stale indicator.
3. Stop and demo: live read-only Instance view.

### Incremental Delivery

1. + US2 → the explainability promise (markers open Decision Records). P1 pair complete.
2. + US3 → feed, risk panel, halts (touches 004/006 code via `ActivitySink` — gated by T038).
3. + US4 → blank/stale/first-cycle states.
4. + US5 → reopen command and proven privacy matrix.
5. Polish.

### Notes

- Tests are written and seen failing before their implementation tasks.
- Commit after each task or logical group; never edit trail, state, or sidecar writers — the only edits to 004/006 code are the optional sink (T042, T043) and the decoder move (T013).
- The dashboard computes no money: any new figure is a stored/`PaperView` string (FR-010); FR-007 valuation figures are computed once, in `Decimal`, by the shared `output::PaperView` (T020a, T021).
