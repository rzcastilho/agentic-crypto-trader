# Contract: Trail entries, format v8

`RECORD_FORMAT_VERSION` 7 → 8. Readers accept v1–v8. Fixtures `trail-v1…v7` verify unchanged; a
new committed fixture `tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7-v8/` is written once by
a refuse-to-overwrite generator (`mise run fixtures-audit` gains the v8 generator).

## `operator_action` body v1 → v2

New `action_type` values: `limit_change`, `strategy_profile_change`, `model_tier_change`,
`config_profile_saved`, `config_profile_overwritten`, `config_profile_deleted`,
`settings_promoted`. New `outcome` values: `pending`, `cancelled_pending`. New optional field
`settings` (absent on v1 bodies and on 010 action types):

```json
{ "kind": "operator_action", "v": 8, "prev": "<sha256>", "body": {
  "v": 2, "action_id": "0194…", "action_type": "limit_change",
  "origin": { "kind": "dashboard", "session": "3f9a…" },
  "confirmation_text": "Instance daily loss 3 % → 5 %. The Instance halts after losing 25 USDT in one UTC day (previously 15 USDT), based on Instance capital at the start of the UTC day: 500 USDT. The daily loss limit still halts the Instance at 25 USDT.",
  "confirmation_given": true, "outcome": "pending", "refusal": null,
  "before": { "state": "Running", … }, "after": { "state": "Running", … },
  "settings": {
    "setting": "instance_daily_loss", "previous": "3%", "new": "5%", "in_force_before": "3%",
    "kind": "loosen", "bound": null,
    "figures_used": [["Instance capital at start of UTC day", "500 USDT"]],
    "profile": null, "profile_values": null, "promoted": null },
  "at": "2026-12-30T10:15:03Z" } }
```

`settings_promoted`: `confirmation_text: ""`, `confirmation_given: false`, `outcome: "done"`,
`settings.promoted = { "action_ids": [...], "in_force_from": "…Z" }`. Folding the history shows it
as "in force from …" on the referenced actions, not as a separate history row.

Refused entries: `outcome: "refused"`, `refusal { rule_id: "settings.out_of_bounds" |
"settings.inconsistent" | "settings.stale" | "settings.unknown_tier", measured: <new>, limit:
<bound>, message }`. Never contains the session secret or confirm token.

## Decision Record v8

- `versions.strategy_profile`: one of the shipped ids (`trend_following@1`, `mean_reversion@1`,
  `breakout@1`, `discretionary@1`).
- New `strategy_choice { profile, version, chosen_style: null | "trend_following" |
  "mean_reversion" | "breakout" }`. Absent in v1–v7 → read as `{trend_following, 1, null}`.
- `config` contains `strategy_profile` and `tier.<role>` entries with sources.

## Execution entries

`order_submitted` and trade-close entries gain optional `strategy` (same shape as
`strategy_choice`); absent in v1–v7 → `trend_following@1`.
