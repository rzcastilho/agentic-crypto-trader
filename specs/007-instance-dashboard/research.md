# Research: Instance Dashboard and Decision Record Pages (007)

All Technical Context unknowns are resolved below (D1–D16). Each entry: Decision, Rationale,
Alternatives considered. Existing code referenced: `crates/actrader/src/dashboard.rs` (001
placeholder), `instance.rs` (`serve`, `bind`), `store.rs` (`Store::get` with crash detection,
`Store::require_known` without), `output.rs` (`status_text_paper`, `PaperView::read`,
`record_show_*`), `audit/trades.rs` (`fold_trail`), `audit/verify.rs`, `audit/market_store.rs`,
`audit/risk_state_file.rs`, `audit/paper_account_file.rs`, `execution/task.rs`
(`ExecutionHandle`, `RiskStateHandle`), `audit/cycle.rs` (`CycleRunner`, `SharedAudit`),
`market/driver.rs` (`SharedMarket`).

## D1 — Module layout: `dashboard.rs` becomes `dashboard/` inside the existing crate

- **Decision**: Replace `crates/actrader/src/dashboard.rs` with the module tree
  `crates/actrader/src/dashboard/` (router, guard, source, view, record_view, risk_panel, chart,
  activity, glossary, html, assets). No new workspace crate.
- **Rationale**: Matches 006's choice (execution module inside the crate, boundary enforced by a
  source-scan test). One binary target (Constitution V); the dashboard needs `store`, `audit`,
  `output`, `policy` types already in the crate.
- **Alternatives**: separate `actrader-dashboard` crate — more structure for the same guarantee
  (IX); keeping one 2 000-line file — untestable sections and merge conflicts.

## D2 — Rendering: server-rendered HTML first, progressive live updates second

- **Decision**: Every `GET` page is fully rendered in Rust (hand-written `write!` with the existing
  `esc()` discipline, now centralised in `dashboard/html.rs`). A small embedded vanilla script
  (`assets/app.js`, no framework, no build step) subscribes to live updates and patches elements
  marked `data-field="…"` with `textContent` only, and redraws the chart from server-computed
  primitives (D5).
- **Rationale**: The first response already contains every panel, so a page is never blank
  (FR-023, SC-001) and HTTP-level integration tests can assert content without a browser (VI). Using
  `textContent`/`setAttribute` exclusively makes agent text inert by construction (FR-020,
  Constitution I); the script contains no `innerHTML`, `eval`, `Function`, or
  `insertAdjacentHTML` (checked by a source-scan test over the embedded asset).
- **Alternatives**: SPA with a JS framework (needs npm toolchain, bundling, and vendored code in
  the binary — violates IX and mise-only toolchain); `<meta refresh>` as in 001 (reload every
  5 s cannot meet the 2 s bound without flashing and loses scroll); htmx-style HTML fragments
  swapped with `innerHTML` (puts server HTML through an HTML parser on the client; safe only as
  long as every escape is right — rejected to keep a single, structural inertness rule).

## D3 — Live transport: Server-Sent Events with a 1 s heartbeat

- **Decision**: `GET /events` returns `text/event-stream` via `axum::response::sse` (axum 0.8,
  default `tokio` feature; stream built with `futures_util::stream::unfold` — both already
  dependencies). Event types: `state` (full Instance View State JSON, sent on connect and on
  every version change, coalesced to at most one per 250 ms), `activity` (one Activity Event),
  `heartbeat` (every 1 s, carries server UTC time and the state version). The client declares
  "disconnected" after 5 s with no message of any type (FR-024, SC-005) and reconnects with
  `EventSource`'s built-in retry (`retry: 1000`); on reconnect it receives a fresh `state` and the
  activity backlog, so the banner clears without reload.
- **Rationale**: One-way server→browser push is all this feature needs (no state-changing action,
  FR-029). SSE works through `EventSource`, needs no extra crate (WebSocket server support would
  need axum's `ws` feature and `tokio-tungstenite` server paths), and reconnect is native.
- **Alternatives**: WebSocket (bidirectional, unused direction, extra feature); polling
  `/api/state` every second (doubles request handling, no backlog semantics, still needs a
  heartbeat concept). Long-poll — more code for the same effect.

## D4 — Where live figures come from: one view builder, fed by the same sources as `status`

- **Decision**: A pure function `view::build(inputs: &ViewInputs, now) -> InstanceViewState`
  builds every figure. For a running Instance a **refresher task** (spawned beside the axum
  server in `instance.rs`) every 250 ms collects `ViewInputs` from: the in-memory `SharedRecord`,
  `SharedMarket` (`MarketView`, best bid, stale flag, last-received times), `SharedAudit`
  (chain head), the `paper_account.json` and `risk_state.json` sidecars (re-read only when their
  modification time or length changed), the Activity Log (D7), and the candle window (D5). If the
  built state differs from the last one, it bumps a version and publishes it through a
  `tokio::sync::watch::Sender<Arc<InstanceViewState>>`; every SSE connection and every `GET /`
  reads the latest `Arc`. Money figures are produced by the existing `output::PaperView`
  formatting path, so the page and `actrader status` print identical strings (FR-010, SC-009).
- **Rationale**: 250 ms polling of in-memory locks plus two small sidecar `stat` calls bounds the
  delay at ≈ 250 ms + sidecar write latency, well inside 2 s (NFR-1.5, SC-002) without
  instrumenting every producer. Reusing `status`'s source (the sidecar written after every
  execution change by `Core::write_sidecar`) is the only way to guarantee "equal to `status` at the
  same instant". Viewing never takes a lock the trading path waits on for longer than a clone
  (no `ExecutionHandle::snapshot` round-trip on the order path), so tabs cannot change Instance
  behaviour.
- **Alternatives**: query `ExecutionHandle::snapshot()` each tick (adds messages to the
  execution task's ordered channel — viewing would perturb execution timing); push-only
  instrumentation of every state change (many touch points in 004–006, easy to miss one);
  computing money figures in the dashboard (forbidden by FR-010).

## D5 — Chart: geometry computed in Rust, drawn as inline SVG

- **Decision**: `chart::layout(candles, position_lines, markers, size) -> ChartModel` (pure) maps
  the 200-candle window to integer pixel primitives: candle bodies/wicks, gap spans with text
  ("no candles stored from 10:15 to 11:00 UTC"), horizontal lines (entry, stop, target, each
  labelled in text), and markers grouped per candle (each group carries a list of
  `{kind, record_id, label}`). The server renders `ChartModel` as inline `<svg>` with markers as
  `<a href="/records/{id}">` elements (keyboard-focusable, `<title>` text); `app.js` redraws the
  same primitives with `createElementNS` when a `state` event carries a new `chart` version.
  Price-to-pixel mapping uses `Decimal` arithmetic and rounds only pixel coordinates.
- **Candle sources**: closed candles from `records/<id>/market/candles-<interval>.jsonl` (002
  market store; tail-read the last 200 lines ending at or before the cut-off) plus the forming
  candle from `MarketView` when running. Reopened: last 200 closed candles ending at or before
  `stopped_at` (or the last record time), no forming candle.
- **Rationale**: No JS charting library to vendor (V, IX); geometry is unit-testable; the
  trades list remains the non-graphical equivalent (FR-009).
- **Alternatives**: client-side canvas drawing (not accessible, markers not focusable);
  vendoring a chart library (licence review, bundle size, third-party code in the binary);
  `<img src=chart.svg>` (markers not clickable).

## D6 — Marker → Decision Record mapping and trades list

- **Decision**: Built from `audit::trades::fold_trail` (006), which already joins execution
  entries to positions and orders by `cycle_id`/origin. Entry marker → record of the cycle whose
  approved proposal created the entry order (`Order.origin = Decision { cycle_id }` → record id
  indexed by cycle). Exit marker → record of the exit's deciding cycle when the exit order's
  origin is `Decision`; when origin is `SystemRule { rule, entry_order_id }` → the entry's record,
  with `?highlight=exit&rule=<rule>` so the Result section highlights the exit and names the
  rule. Markers on one candle are grouped. The trades list (50 per page, newest first,
  `/?trades_page=N`) is the same fold.
- **Rationale**: Uses stored joins only; no new record kind; exactly the Clarifications rule.
- **Alternatives**: storing a marker table (new derived file, nothing gained).

## D7 — Activity feed: in-memory ring buffer fed by the cycle runner

- **Decision**: New `dashboard::activity::ActivityLog` = `Arc<Mutex<VecDeque<ActivityEvent>>>`
  capped at 200 plus a `tokio::sync::broadcast::Sender<ActivityEvent>` (capacity 256).
  `CycleRunner` (004) and `ExecutionTask` (006) receive an optional `ActivitySink` handle and call
  `sink.emit(event)` at: agent started, agent finished (summary + state), proposal, verdict,
  Policy Engine result, outcome (with record id), and fills/position changes. `emit` never blocks
  and never fails the caller (lagging subscribers drop to a "feed skipped N events — reload"
  notice). On SSE connect the backlog is sent first, then live events; a backlog that starts
  mid-cycle is prefixed by "this cycle started before you opened the page" when its first event
  is not a cycle start. Events carry only typed fields and short summaries copied from typed
  outputs — never raw model text beyond the stored summary.
- **Rationale**: Spec clarifies the backlog is not a stored record. An observer sink is not on
  the authority path (Constitution I): it is fire-and-forget, after the fact, and cannot fail or
  delay a cycle (test: a sink whose receiver is gone leaves cycle results byte-identical).
- **Alternatives**: tailing the trail file for events (agent "working" is not in the trail;
  latency depends on cycle completion); a stored activity log (spec says not a stored record).

## D8 — Risk panel and closeness

- **Decision**: `risk_panel::entries(limits, risk_state, last_evaluation, now)` (pure) emits one
  `RiskPanelEntry` per limit in `LimitKey::ALL` (005, 13 keys) plus active halts. Per-action rules
  (risk per trade, position value, reward-to-risk, stop band/distance, fee viability, spread,
  liquidity, market-entry slippage) take measured values from the latest `PolicyEvaluation`
  (`audit::latest::latest_evaluation`) with its time and record link; Instance-level rules
  (entries per day, loss cooldown, consecutive losses, daily loss, drawdown, exit gap) take the
  current value from `InstanceRiskState`. `closeness(kind, measured, limit)` implements the
  clarify rule exactly with `Decimal`: maximum → fraction v/L, `close` at ≥ 0.80, `tripped` only
  when the rule fails (inclusive bound passes); minimum → `tripped` v < M, `close` M ≤ v < 1.25M,
  bar against 2M capped; time-based → `tripped` while active with remaining time; counts → maximum
  rule. Bar width is an integer percentage (display only, not money).
- **Rationale**: Pure, table-testable (85 % → close; exactly at max → close; one tick over →
  tripped; reward-to-risk 1.49/1.5/1.87/1.88).
- **Alternatives**: deriving "tripped" from the bar fraction (disagrees with 005 inclusive
  bounds at the edge).

## D9 — Decision Record page: read path and narrative order

- **Decision**: `dashboard::records::RecordIndex` scans `trail.jsonl` with
  `audit::formats::decode_envelope`, keeping `record_id → (seq, byte offset, cycle_id)` and
  `cycle_id → record_id`; for a running Instance it extends incrementally from the last offset
  when the file grew. A page load decodes one entry, upgrades v1–v3 to the v4 view with the
  existing read-time upgrade used by `record show`, and joins execution entries for that cycle
  (orders, fills, refusals). `record_view::build` produces the narrative sections in FR-014 order;
  approval and Trade Review do not exist and are never emitted. Maximum loss and share come only
  from the stored `risk_per_trade` rule result (`measured` map) of that cycle's evaluation
  (FR-015), never from agent text. The existing `main.rs::record_show` trail-reading loop is
  moved into `audit::records` so CLI and dashboard share one decoder.
- **Rationale**: One decoder for CLI and pages avoids drift; index keeps a page load O(1) seeks
  after the first scan.
- **Alternatives**: re-scan the trail on every request (fine for small trails, linear in a
  7-day trail); a SQLite index (new native dependency, V).

## D10 — Request guard: Host, Origin, session secret

- **Decision**: An `axum::middleware::from_fn_with_state` layer wraps every route:
  1. `Host` must equal `127.0.0.1:<port>` or `localhost:<port>` (the bound port) — else **421
     Misdirected Request**, plain text, no record content, for every method.
  2. For methods other than `GET`/`HEAD`: `Origin` (or, absent, `Referer`'s origin) must equal one
     of `http://127.0.0.1:<port>` / `http://localhost:<port>`, **and** header
     `X-Actrader-Session` must equal the session secret (constant-time comparison) — else **403**,
     handler not invoked.
  The secret is 256 bits from two `Uuid::new_v4()` values (enable the `v4` feature of the existing
  `uuid` crate; its `getrandom 0.4` is already in `Cargo.lock`), hex-encoded, created once per
  dashboard process through an injected `SecretSource` (tests pass a fixed value — VI). It is
  emitted only in `<meta name="actrader-session">` of the dashboard's own pages, never logged
  (request logging records method and path template only) and never written to disk.
  FR-029's proof uses a unit-test-only router (`#[cfg(test)]`) that mounts `POST /probe`
  flipping an `AtomicBool` behind the same guard; production has no state-changing route.
- **Rationale**: Exactly the clarified rule; DNS-rebinding defence on reads via Host check;
  the layer is reusable by 008+ actions unchanged.
- **Alternatives**: SameSite cookie token (needs cookie handling and still needs Origin checks);
  `rand` crate (new dependency for a value uuid already provides).

## D11 — Security headers and embedded assets

- **Decision**: Every response keeps 001's headers (`Cache-Control: no-store`, `nosniff`,
  `Referrer-Policy: no-referrer`) with CSP widened only to self-hosted script/style:
  `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self';
  base-uri 'none'; form-action 'none'; frame-ancestors 'none'`, plus `X-Frame-Options: DENY`.
  Assets `app.js`, `app.css` live in `crates/actrader/src/dashboard/assets/` and are embedded with
  `include_str!`, served at `/assets/app-<sha256-prefix>.js|css` (`Cache-Control: immutable` with
  the hash in the name). No fonts (system font stack), no images, no external URL anywhere — a
  test scans every served body for `http://`/`https://` other than the dashboard's own origin and
  for `src=`/`href=` with a scheme. Inline `style=` attributes are not used (CSP).
- **Rationale**: FR-005, Constitution V (assets embedded), clickjacking protection.
- **Alternatives**: `rust-embed` crate (unneeded for two files).

## D12 — Reopen command `actrader dashboard <ID> [--port]`

- **Decision**: New `Command::Dashboard(DashboardArgs { instance, port: Option<String> })`
  parsed with the existing `DashboardPort` validator (1024–65535). Flow: `Store::require_known`
  (exit 3, no write) → new `Store::peek(id) -> (Record, Liveness)` that reads the record with
  `store::read_record` and applies the same liveness test as crash detection **without writing**
  → if live: stderr "Instance <id> is running; its dashboard is <address>", exit 1 → build
  `StoredSource` (record, sidecars, trail index, trades fold, candle window, verification report)
  → `bind(port)` reused from `instance.rs` (busy `--port` → existing three-part error, exit 1) →
  print exactly `http://127.0.0.1:<port>/` on stdout → serve until SIGINT/SIGTERM → exit 0. A
  record left Running by a dead process shows header state "Running (last recorded) — process no
  longer alive". No tokio task other than the server and signal handler; no exchange adapter,
  HTTP client, AI gateway, lock file, checkpoint write, or oplog write is constructed. Records it
  cannot read → three-part error naming the file, exit 1.
- **Rationale**: Spec clarify session; byte-for-byte unchanged data dir (SC-008) follows from a
  code path that opens files read-only only; asserted by hashing the whole data directory before
  and after in an integration test and by a source-scan test (dashboard module imports no
  `reqwest`, `tokio_tungstenite`, `exchange::binance`, `gateway`, `news`).
- **Alternatives**: reuse `Store::get` (runs crash detection = a write); reuse the start-time
  port (could collide, spec says no).

## D13 — Integrity check on the pages

- **Decision**: `audit::verify::verify` runs once when the dashboard source is built (blocking
  task) and, for a running Instance, again whenever the trail has grown and ≥ 60 s passed since the
  last run; the result (`first failing seq` or ok) is part of `InstanceViewState` and of every
  Decision Record page (records with `seq ≥ first failing` carry the warning). Records are still
  shown. The running writer's in-memory head (`SharedAudit`) keeps 003's incremental behaviour.
- **Rationale**: FR-032; bounded cost (a 7-day 5 m trail ≈ 2 k records verifies in well under a
  second).
- **Alternatives**: verify per request (CPU per page view grows with the trail).

## D14 — Time display, countdown, injected clock

- **Decision**: The server computes the first-cycle time as the close of the current candle of
  the Instance interval from the injected `Clock` (004 boundary rule) and sends it with the
  server's `now`; the client counts down with its own monotonic timer anchored to the server time
  (skew-free within the 1 s heartbeat; SC-006 ±2 s). All times are written `YYYY-MM-DD HH:MM:SS
  UTC` with relative wording added client-side and server-side at render.
- **Alternatives**: client clock only (wrong if the browser clock is skewed).

## D15 — Help text (glossary)

- **Decision**: `dashboard::glossary` holds a `const` table `term → one-to-two-sentence text`
  sourced from `macro-spec/agentic-crypto-trader/10-glossary.md` for every term and every limit
  name that appears on the two pages. Markup: `<span class="term" tabindex="0"
  aria-describedby="help-<key>">label</span><span role="tooltip" id="help-<key>"
  class="help">…</span>` shown on `:hover`/`:focus` by CSS, read by screen readers via
  `aria-describedby`; works without JavaScript. A test asserts every `LimitKey` and every term
  used by the renderers has an entry.
- **Alternatives**: `title=` attributes (not keyboard reachable).

## D16 — Testing strategy

- **Decision**: (a) pure unit tests for `view::build`, `chart::layout`, `risk_panel::closeness`,
  `record_view::build`, glossary coverage, guard; (b) HTTP integration tests over a real loopback
  socket with raw requests (as in 001's tests) for routes, headers, Host/Origin/secret refusal
  matrix (≥ 20 hostile requests, SC-007), inertness of markup-like agent text, SSE framing
  (`state` then backlog then heartbeats; latency of a scripted fill < 2 s using paused tokio time
  where possible); (c) spawned-binary tests for `actrader dashboard` (address line, unknown id
  exit 3, running refusal, busy port, byte-for-byte data dir hash, no outbound connection — the
  fake-exchange HTTP stub records zero requests); (d) a source-scan test over `app.js` for
  forbidden sinks and over `src/dashboard/` for forbidden imports; (e) the SC-003 human review is
  a manual quickstart step, not an automated test. No browser automation in the default suite
  (hermetic, no Node); the client script is kept small enough to verify by the scans plus a
  manual quickstart pass.
- **Alternatives**: Playwright/WebDriver tests in CI (requires a browser and Node toolchain not
  in `mise.toml`).
