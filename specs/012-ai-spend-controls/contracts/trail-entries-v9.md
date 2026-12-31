# Contract: Trail entries, format v9 (012)

`RECORD_FORMAT_VERSION` 8 → 9. Readers accept v1–v9; v1–v8 entries are migrated on read with the
new fields absent. A committed fixture `tests/fixtures/audit/v8_to_v9/` proves a v8 trail still
verifies and its spend figures are recomputed (old usage with no computable cost ⇒ unknown).

## Decision Record body: new `ai_spend` object (v9 only)

```json
"ai_spend": {
  "cycle_cost": "0.0342", "cycle_unknown": 0, "invocations": 4,
  "cycle_mode": "full | reduced | reduced_escalated | minimum_set | ended_by_spend_cap | skipped_by_spend_cap",
  "day": {"spend":"2.95","requests":30,"unknown":0},
  "cap": "3.00",
  "rolling_30d": {"spend":"12.34","requests":412,"unknown":0}, "rolling_30d_pct": "1.234",
  "enforcement": "full",
  "agents_run": ["market_analyst","news_analyst"], "agents_not_run": ["strategist","risk_manager"],
  "dropped_proposal": {"reason": "daily AI spend cap reached", "proposal_ref": "..."},
  "precheck": { "...": "data-model.md §10" },
  "escalation_reason": "the Market Analyst's view was bullish"
}
```
`escalation_reason` is present only when `cycle_mode` is `reduced_escalated`. A quiet reduced cycle
ends `no_action` with reason `quiet_market`.
Outcome text for cap: `ended: daily AI spend cap reached` (figures in `ai_spend`).

## New entry kind `ai_spend_event`

```json
{"kind":"ai_spend_event","v":9,"at":"...","event":"daily_cap_reached | daily_cap_reset | warning_raised | warning_cleared | halt_tripped | halt_resumed | enforcement_changed | proposed_cap_in_force | usage_unwritable | settings_at_start",
 "figures":{"day":"3.02","cap":"3.00","rolling_30d":"50.01","pct":"5.001","allocation":"1000"},
 "detail":"..."}
```
`settings_at_start` (appended at every start before the first cycle) carries in `figures` the resolved
cap and per-tier prices with sources, e.g. `{"cap":"3.00","cap_source":"command line","prices":{"standard":{"input_per_mtok":"1","output_per_mtok":"4","source":"config layer"},"advanced":"unknown"}}`.

## New entry kind `ai_spend_skip`

A cycle skipped by the cap with no position: `{"kind":"ai_spend_skip","v":9,"at":"...","cycle_id":"...","reason":"daily AI spend cap reached","cost":"0"}`.

## Operator Action types (body v3)

`ai_price_change`, `ai_daily_cap_change`, `resume_ai_spend` — fields in data-model.md §12.
