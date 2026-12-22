# Data Model: Instance Dashboard and Decision Record Pages (007)

This feature adds **no stored record kind and no schema change**. Every entity below is an
in-memory, derived view built from existing sources (001 Instance record, 002 market store and
`MarketView`, 003 trail, 004–006 Decision Records v1–v4 and `execution` entries, 005
`risk_state.json`, 006 `paper_account.json`). Money and price fields are **strings copied from
stored/`status` formatting** (exact decimals; the dashboard computes no money figure, FR-010).
Position valuation figures (FR-007: current value, unrealized %, distance to stop/target in price
and %) are computed in exact `Decimal` by the shared `output::PaperView` valuation (the same code
path as `status`, extended in T021) and copied as strings by the dashboard.
Times are UTC (`OffsetDateTime`, rendered `YYYY-MM-DD HH:MM:SS UTC`).

Rust module paths are under `crates/actrader/src/dashboard/`.

## 1. DashboardSource (`source.rs`)

Where a dashboard process reads from. An enum, not a trait (Constitution IX).

| Variant | Fields | Notes |
|---|---|---|
| `Live` | `record: SharedRecord`, `market: SharedMarket`, `audit: SharedAudit`, `records_dir: PathBuf`, `activity: ActivityLog`, `state: watch::Receiver<Arc<InstanceViewState>>`, `clock: Arc<dyn Clock>` | Served by `actrader start`; refresher task publishes `state` |
| `Stored` | `record: Record`, `liveness: Liveness`, `state: Arc<InstanceViewState>` (built once), `records: RecordIndex`, `records_dir: PathBuf`, `as_of: OffsetDateTime` | Served by `actrader dashboard`; never changes after build |

`Liveness = Alive | NotAlive` — the `status` liveness test, evaluated without writing (`Store::peek`).

## 2. InstanceViewState (`view.rs`)

Everything the Instance view shows at one instant. Serialized as the `state` SSE event and
`GET /api/state` (contracts/view-state.md).

| Field | Type | Rule / source |
|---|---|---|
| `version` | `u64` | +1 on every content change (refresher); constant for `Stored` |
| `generated_at` | time | injected clock |
| `mode_label` | `final` \| `live` | `final` for `Stored` |
| `header` | `Header` | §2.1 |
| `connection` | `ConnectionState` | §2.2 (server side: market freshness only; "disconnected" is client-derived) |
| `integrity` | `Integrity` | `Ok` \| `Failed { first_seq, command: "actrader verify <id>" }` (D13) |
| `halts` | `Vec<HaltBanner>` | from `InstanceRiskState.active_halts` (005) |
| `first_cycle` | `Option<FirstCycle>` | present until the first Decision Record exists (§2.6) |
| `no_action_note` | `Option<RecordLink>` | ≥ 1 cycle and zero trades → latest record link (FR-022) |
| `position` | `PositionPanel` | §2.3 |
| `orders` | `Vec<OpenOrderRow>` | §2.4 |
| `capital` | `CapitalPanel` | §2.5 |
| `risk` | `Vec<RiskPanelEntry>` | §5 |
| `chart` | `ChartModel` | §3 |
| `trades` | `TradesPage` | §4 |
| `final_state` | `Option<FinalState>` | `Stored` only: stop reason, as-of time, "no longer monitored" statement (FR-025) |

Validation: `version` monotonic; `Stored` ⇒ `mode_label = final` and `final_state` present;
no field holds a secret (FR-031).

### 2.1 Header
`exchange`, `pair`, `interval`, `mode`, `simulated_label` (`"SIMULATED — paper trading"` for
paper; backtest label reserved), `state` (lifecycle state text; for a `Stored` record in a live
state with a dead process: `"Running (last recorded) — process no longer alive"`), `state_reason`,
`instance_id`.

### 2.2 ConnectionState
`last_market_data_at: Option<time>` (max of `MarketView.last_received.*`), `stale: bool`,
`stale_reasons: Vec<String>` (002 `stale_reason` text), `feed: String`. Client-only extension:
`disconnected_since: Option<time>` set when no SSE message for 5 s or the server ended (§7).

State machine (client): `Connected ↔ StaleData` (server flag) and orthogonally
`Live → Disconnected (5 s silence) → Live (any message)`. `Stored` pages are always `Final` and
never enter `Disconnected`.

### 2.3 PositionPanel
`None` (`"no open position"`) or `Open { quantity, average_entry, current_value,
unrealized, unrealized_pct, stop: Option<String>, target: Option<String>, distance_to_stop,
distance_to_stop_pct, distance_to_target, distance_to_target_pct, valued_at: "valued at best bid",
entry_record: RecordLink }`. With no best bid every valuation field is the literal
`"not available — no price received yet"` (never `"0"`). `Stored`: values from the last stored
valuation labelled `"final stored state, as of <time>"`; statement "simulated position remains
open and is no longer monitored" when open.

### 2.4 OpenOrderRow
`purpose` (entry/stop/target/exit), `side`, `price`, `quantity`, `filled_quantity`, `status`,
`order_id`. Empty list renders "no open orders".

### 2.5 CapitalPanel
`allocation`, `free_cash`, `reserved_cash`, `equity`, `result_today` (realized + unrealized since
00:00 UTC — identical to `status`'s paper block strings, FR-010/SC-009).

### 2.6 FirstCycle
`at` (close of the current candle of the Instance interval from the injected clock),
`server_now`, `warm_up: Option<String>` (002 warm-up progress text when warm-up still pending —
then `at` is not promised), `what_happens` (fixed sentence: "the agent team looks at the market and
decides to enter or take no action").

## 3. ChartModel (`chart.rs`)

Pure output of `layout(candles, lines, markers, width=960, height=360)`.

| Field | Type | Notes |
|---|---|---|
| `window` | `{from, to, interval, count ≤ 200}` | most recent 200 candles ending at the forming candle (live) or at stop time (stored) |
| `candles` | `Vec<CandleGlyph { x, w, open_y, close_y, high_y, low_y, up: bool, time }>` | integer px |
| `gaps` | `Vec<Gap { x0, x1, text }>` | `"no candles stored from HH:MM to HH:MM UTC"`; never interpolated |
| `lines` | `Vec<PriceLine { kind: entry\|stop\|target, y, price, label }>` | only for an open position; stop/target only when set |
| `markers` | `Vec<MarkerGroup>` | one per candle; see §3.1 |
| `outside_window` | `u32` | markers older than the window (still in the trades list) |
| `axis` | price ticks and time ticks with text labels | |

### 3.1 ChartMarker / MarkerGroup
`MarkerGroup { x, y, items: Vec<ChartMarker> }`; `ChartMarker { kind: entry|exit, position_id,
fill_time, price, record_id, highlight: Option<ExitHighlight { rule }>, label }`.
Mapping rule (D6): entry → record of the approving cycle; exit decided by an agent → its cycle's
record; exit by a system rule → entry record + `highlight.rule`.

## 4. TradesPage

`page` (1-based), `per_page = 50`, `total`, `rows: Vec<TradeRow { position_id, entry_time,
exit_time: Option, result: Option<String>, status: open|closed, entry_record, exit_record:
Option<RecordLink> }>`, `older: Option<u32>`, `newer: Option<u32>`. Newest first. Source:
`audit::trades::fold_trail`.

## 5. RiskPanelEntry (`risk_panel.rs`)

| Field | Type | Rule |
|---|---|---|
| `key` | `LimitKey` key or halt rule | every `LimitKey::ALL` entry always present (never hidden) |
| `name` | plain-language name | glossary-backed |
| `limit` | string | limit in force (005 settings) |
| `measured` | `Option<String>` | `None` ⇒ `status = NotMeasured` |
| `kind` | `Maximum` \| `Minimum` \| `TimeBased` \| `Count` | |
| `fraction_pct` | `u8` 0–100 | bar width only; minimum: v vs 2M capped |
| `status` | `WellInside` \| `Close` \| `Tripped { detail }` \| `NotMeasured { reason }` | text always rendered |
| `scope` | `PerAction { at, record }` \| `InstanceLevel` | per-action: latest evaluation time + link; before any: reason "measured when a trade is proposed" |

Closeness (exact `Decimal`):
- Maximum L, value v: `Tripped` iff 005 rule result is fail; else `Close` iff v/L ≥ 0.80; else `WellInside`.
- Minimum M: `Tripped` iff v < M; `Close` iff v < 1.25·M; else `WellInside`.
- TimeBased: `Tripped { remaining }` while active; else `WellInside`.
- Count: as Maximum on counts.

## 6. ActivityEvent (`activity.rs`)

`seq: u64` (per process), `at`, `cycle_id`, `kind`, `summary: String` (≤ 280 chars, from typed
fields), `record: Option<RecordLink>`.
`kind ∈ { CycleStarted, AgentWorking{role}, AgentFinished{role, state: ok|failed|no_data|skipped},
Proposal, Verdict{verdict}, PolicyResult{passed, failed_rules}, Outcome{outcome}, Fill,
PositionChanged, Halt, FeedSkipped{n} }`.
### 6.1 ActivityLog

`ActivityLog`: ring buffer capacity 200 + `broadcast` (capacity 256). Not persisted.
Emission never blocks or fails the emitter.

## 7. DecisionRecordView (`record_view.rs`)

Narrative of one stored record (v1–v4 upgraded to the v4 view). Sections in fixed order; a
section with no data shows its state in words; approval/Trade Review never emitted.

| # | Section | Content |
|---|---|---|
| 1 | `summary` | `outcome`, `why` (one sentence from outcome reason / approved proposal rationale summary), `max_loss` (§7.1), `integrity_warning: Option` |
| 2 | `snapshot` | candle close time, last price, bid/ask, freshness, warm-up, indicators present |
| 3 | `agents` | per report: role, view, confidence, reasoning (+ truncation marker `"[truncated N chars]"`), invalidation ("would change its mind"), state + reason when no output, discrepancies beside it |
| 4 | `proposal` | entry method/price, stop, target, quantity, order value, max loss, reward-to-risk (system figures) or "no trade proposed" |
| 5 | `objections` | Risk Manager verdict, reasons, concerns |
| 6 | `policy` | every `RuleResult`: name, limit, measured, PASS/FAILED text, explanation; failed first |
| 7 | `orders_fills` | orders and fills of the cycle's trade: price, qty, fee, slippage, time; or "none occurred" |
| 8 | `result` | realized net of fees, or "position still open" + live unrealized (`data-field` updated by SSE), exit highlight + rule name |

### 7.1 MaxLoss
`Taken { amount, share }` | `NotTaken { amount, share }` ("would have risked … — not taken") |
`NothingAtRisk` ("no trade proposed — nothing at risk") | `SeeEntry { result, entry_record }`.
`amount`/`share` come only from the stored `risk_per_trade` `RuleResult.measured` map of that
cycle's evaluation.

All agent/announcement text fields are `PlainText(String)` — a newtype whose only renderer
escapes it (D2); no API turns it into markup or a link.

## 8. RecordIndex (`audit/records.rs`, shared with `record show`)

`by_record: HashMap<record_id, Entry { seq, offset, cycle_id, kind_version }>`,
`by_cycle: HashMap<cycle_id, record_id>`, `latest: Option<record_id>`, `scanned_to: u64` (byte
offset; running Instances extend incrementally). Read-only file access.

## 9. SessionSecret and Guard (`guard.rs`)

`SessionSecret([u8; 32])` → 64 hex chars; created once per dashboard process from an injected
`SecretSource`; `Debug`/`Display` print `"[redacted]"`; compared in constant time.
`Guard { port: u16, secret: SessionSecret }` — allowed hosts `127.0.0.1:<port>`,
`localhost:<port>`; allowed origins `http://127.0.0.1:<port>`, `http://localhost:<port>`.

## 10. Relationships

```text
Record (001) ─┬─> Header
MarketView ───┼─> ConnectionState, PositionPanel valuation (best bid), FirstCycle, Chart forming candle
paper_account.json (006) ─> PositionPanel, OpenOrderRow, CapitalPanel  (same path as `status`)
risk_state.json (005) ─> RiskPanelEntry (instance-level), HaltBanner
trail.jsonl (003/004/006) ─> RecordIndex ─> DecisionRecordView, latest PolicyEvaluation (per-action risk),
                             fold_trail ─> TradesPage, ChartMarker
market store candles (002) ─> ChartModel
CycleRunner/ExecutionTask ─emit─> ActivityLog ─SSE─> page feed
```
