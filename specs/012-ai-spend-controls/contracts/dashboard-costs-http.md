# Contract: Dashboard HTTP (012)

All routes on the existing loopback router (`dashboard/mod.rs`). State-changing routes keep the
007 guard: CSRF token, `Origin` check, page-freshness token; failures change nothing and answer
with the 007 explanation.

## GET `/costs` — HTML costs page

Order: (1) active spend pause/halt banner with what the Operator can do; (2) enforcement notice
if not `full`; (3) today vs cap (amount, % of cap, reset time; above 100 % labelled "position
management"); (4) 30 days as % of allocation vs 2 % and 5 % (read-only); (5) per-UTC-day table:
fees, AI spend, requests, unknown count; (6) per-role table; (7) total cost of operation as % of
allocation and of gross result (or why not shown). Read-only and without controls on a reopened
stopped Instance; controls disabled when stale/disconnected.

## GET `/api/costs` — JSON

```json
{
  "mode": "paper",
  "quote": "USDT",
  "enforcement": "full",
  "unpriced_tiers": [],
  "today": {"spend":"2.40","requests":30,"unknown":0,"cap":"3.00","pct_of_cap":"80.00","resets_at":"..."},
  "rolling_30d": {"spend":"12.34","pct":"1.2340","warning_pct":"2","halt_pct":"5","allocation":"1000","requests":412,"unknown":0},
  "since_start": {"spend":"...","requests":0,"unknown":0},
  "days": [{"day":"2026-12-29","fees":"0.84","ai_spend":"2.10","requests":28,"unknown":0}],
  "roles": [{"role":"market_analyst","spend":"...","requests":0,"unknown":0}],
  "trades": [{"trade_id":"...","ai_spend":"0.19"}],
  "not_attributed": {"spend":"...","requests":0},
  "total_cost": {"amount":"...","pct_allocation":"...","pct_gross":"... | null","gross_note":"... | null"},
  "halts": [], "warning": false
}
```

## POST `/api/control/resume_ai_spend/preview`

Response: `{ "text": "...", "rolling_30d": "...", "pct": "...", "threshold_pct": "5",
"allocation": "...", "above": true, "retrip_rule": "...", "token": "..." }`. 409 when no
`ai-spend-30-day` halt is active.

## POST `/api/control/resume_ai_spend`

Body: `{ "acknowledged": true, "token": "<from preview>", "csrf": "...", "freshness": "..." }`.
Effects: records `ResumeAiSpend` Operator Action **before** clearing; clears only the
`ai-spend-30-day` halt; sets `armed = false` if above. Refusals (nothing changes, reason shown):
missing acknowledgement, bad/expired token, stale page, guard failure, halt already cleared
(second concurrent screen).

## Settings page additions (`/settings`, `/api/settings/{key}[/preview]`)

Keys: `ai.daily_spend_cap`, `ai.price.standard.input_per_mtok`,
`ai.price.standard.output_per_mtok`, `ai.price.advanced.input_per_mtok`,
`ai.price.advanced.output_per_mtok`; read-only rows for the 30-day thresholds. Cap raise preview
returns the 011 loosening confirmation (old, new, max per day, % of allocation). Price fields say
"in <quote asset>; convert if your provider bills in another currency".
