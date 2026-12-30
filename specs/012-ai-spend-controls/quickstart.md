# Quickstart: validating AI spend tracking and caps (012)

Prerequisites: repository checked out, `mise install` done. All commands run via mise; the
default suite is hermetic (fake exchange, fake model provider, injected clock).

```bash
mise run fmt && mise run lint
mise run test                       # full hermetic suite
mise exec -- cargo nextest run -p actrader --locked -E 'binary(/^spend_/)'   # this feature only
mise run build                      # single release binary
mise run deny
```

## Scenarios (each maps to an integration test file under `crates/actrader/tests/`)

| # | Scenario | Test file | Expected |
|---|---|---|---|
| 1 | Cost per request: `standard` 1/4, 20,000 in / 1,000 out | `spend_cost.rs` | cost `0.024`; record carries prices; cycle cost = sum |
| 2 | Unpriced tier | `spend_cost.rs` | cost `unknown`; excluded; "1 request of unknown cost" |
| 3 | Trade attribution 0.10 + 0.04 + 0.05 | `spend_figures.rs` | trade 0.19; others "not attributed" |
| 4 | Price change mid-run | `spend_settings.rs` | old records unchanged; next cycle uses new price |
| 5 | Estimate & proposal: 10,000 / 1 h / 0.10 | `spend_estimate.rs` | 2.40/day, proposal 3.60; on 1,000 → 1.67 + warning |
| 6 | Worst case 1/4 & 5/25 | `spend_estimate.rs` (unit) | 4.36608 |
| 7 | Cap refusals (0, -1, 1.234, > allocation, unpriced API tier) | `spend_start.rs` | start refused, non-zero exit, reason on stderr |
| 8 | Claude Code unpriced / partly priced | `spend_start.rs` | "not enforced" / "partly enforced: tier advanced" notices |
| 9 | Cap reached mid-cycle 2.95 → 3.02 with position | `spend_daily_cap.rs` | Risk Manager not run; Strategist once; outcome "ended: daily AI spend cap reached" |
| 10 | Exactly at cap | `spend_daily_cap.rs` | next invocation not made |
| 11 | Cap reached, no position, next close | `spend_daily_cap.rs` | `ai_spend_skip`, zero cost, status "Entries paused … 00:00 UTC" |
| 12 | 00:00 UTC rollover (injected clock) | `spend_daily_cap.rs` | today = 0; normal cycle |
| 13 | Requested cycle while capped | `spend_daily_cap.rs` | same restrictions |
| 14 | 30-day 19.99/20.00/20.01/50.00/50.01 on 1,000 | `spend_30day.rs` | warning only > 20; halt only > 50; latched |
| 15 | Resume with/without ack, stale page, bad CSRF, double resume | `spend_resume.rs` | only acked, guarded request clears; recorded; second told "already cleared" |
| 16 | Resume while above 5 % | `spend_30day.rs` | no re-trip until ≤ 5 % then > 5 % |
| 17 | Kill resume keeps spend halt | `spend_resume.rs` | halt remains |
| 18 | Reduced cycle quiet / bullish / every non-quiet signal / 7th after 6 / first after start | `spend_reduced.rs` | 1 invocation + "reduced"; escalation; full cycles |
| 19 | Oversize snapshot, 7th invocation | existing `agent_budget.rs` + `spend_bounds.rs` | ≤ 65,536 bytes; "invocation limit reached" |
| 20 | Costs page & `/api/costs`, reopened read-only, stale | `spend_costs_page.rs` | figures match records; no controls when reopened |
| 21 | `status --json` | `spend_status.rs` | `ai_spend` object per `contracts/cli.md` |
| 22 | Restart recomputation; agent text tries to change cap | `spend_restart.rs`, `spend_authority.rs` | identical figures & latched halt; attempt ignored and recorded |
| 23 | Usage record unwritable | `spend_unwritable.rs` | no entry invocations; position managed; three-part message |
| 24 | v8 → v9 trail fixture | `audit_fixture.rs` | verifies; figures recomputed |
| 25 | Boundary: Policy/Executor crates import no gateway | existing `policy_agent_authority.rs`/`neutrality.rs` extended | compile-time/grep check passes |
| 26 | Prices set later on Claude Code (`NotEnforced`/`Partial` → `Full` at promotion, cap `None`) | `spend_start.rs` | proposal in force with source `proposed from interval`; `proposed_cap_in_force` and `enforcement_changed` events; existing cap kept |

## Manual smoke (paper mode; needs a configured provider and prices)

```bash
mise exec -- cargo run --release -- start BTC/USDT 1h --mode paper \
  --allocation 1000 --ai-daily-cap 1.50
# startup summary shows "AI spend" block (contracts/cli.md)
mise exec -- cargo run --release -- status <ID> --json | jq .ai_spend   # <ID> is printed at start
# open http://127.0.0.1:<port>/costs
```

Expected outcomes and shapes: see `contracts/` and `data-model.md`.
