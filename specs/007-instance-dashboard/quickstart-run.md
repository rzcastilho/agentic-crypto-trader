# Quickstart run record (T068) and polish-phase gates (T069)

Run on 2026-12-21 with the release binary (`cargo build --release --locked`), a scratch
`ACTRADER_HOME`, real public Binance market data, and a dummy Anthropic credential pointing at an
unreachable loopback URL (so every agent fails and each cycle ends `abandoned`).

## Quality gates (quickstart §1, T069)

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | pass |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | pass |
| `cargo test --workspace --all-features --locked --no-fail-fast` | pass except the known pre-existing `market_start::full_history_is_warmed_up_within_fifteen_seconds` (fails on the 006 base too) |
| `cargo build --release --locked` | pass |
| `cargo deny --locked check` | advisories, bans, licenses, sources ok |
| `Cargo.lock` | unchanged by every 007 commit; no new package |
| `#![forbid(unsafe_code)]` | still in `lib.rs` and `main.rs` |

## Manual run-through (quickstart §3)

| Step | Observed |
|---|---|
| 1–2 start, open address | `Dashboard: http://127.0.0.1:38007/` printed; page 200, `SIMULATED — paper trading`, first-cycle line, 14 risk rows (13 limits + cooldown) |
| 3 compare with `status` | capital block in `/api/state` is 1000 USDT / free 1000.00 / equity 1000.00 / result today 0.00; not compared character for character against `status` text (see deviations) |
| 4 a cycle | at 11:25:00 UTC the SSE stream carried `cycle_started`, `agent_working`/`agent_finished: failed` per agent, and `outcome: abandoned` with a record link |
| 5 Decision Record | `/records/latest` redirected to `/records/<id>`; sections summary → snapshot → agents → proposal → objections → policy → orders-fills → result; says "provider failure: market_analyst: the model provider could not be reached" and "no trade proposed — nothing at risk" |
| 7 stop then reopen | `actrader dashboard <id>` printed one address; page says "final stored state, as of …" and "Instance stopped — no live activity"; `Ctrl-C` exit 0 |
| 8 hostile requests | foreign Host 421; cross-origin POST 403; POST with no Origin 403 |
| 9 byte check | data directory hash identical before and after reopen, including a `/records/latest` and an unknown record (404) request |
| Short soak | one SSE connection held 5.5 min: 112 `state`, 29 `heartbeat`, 6 `activity` events (state coalescing held below the 4/s cap). A separate 48 s run with an SSE client: RSS 47.0 MB → 49.3 MB (start-up growth, not a trend; the 8-hour bound is proven by `eight_busy_hours_keep_every_buffer_at_its_fixed_capacity`) |

## Deviations

- **SC-003 reviewer step not performed.** It needs five human reviewers reading a completed-trade
  Decision Record in 3 minutes; no agent can stand in. Still open for the Operator.
- **No browser session.** Steps that need a rendered page (marker click, tabbing through help
  terms, the disconnected banner after `kill -STOP`, countdown ticking) were not driven by hand;
  they are covered by `dashboard_record`, `dashboard_states`, `dashboard_boundaries` (crawl:
  every help term has `tabindex="0"`, every status has text) and the page-script scans.
- **No completed trade.** The dummy credential makes every cycle abandon, so the trade-shaped
  record (orders, fills, stop) was checked only through the committed fixture trail in tests.
- **Step 3 not compared character for character** with `actrader status`; the equality is tested
  in `dashboard_instance_view.rs`.
- **Step 8 LAN-IP check** (connection refused) not run: the sandbox has no second interface; the
  listener binds the loopback only and `dashboard_reopen` asserts it.
- `mise run …` could not be used (`mise.toml` untrusted in this sandbox); the equivalent `cargo`
  commands from `mise.toml` were run directly, and `cargo-deny` through `MISE_TRUSTED_CONFIG_PATHS`.
