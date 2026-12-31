# Contract: Dashboard settings HTTP (011)

Served by the Instance's own dashboard (007). Every `POST` passes `dashboard/guard.rs`
unchanged: session secret header, own `Origin`, own `Host`; a failure changes nothing and is
answered exactly as 007 specifies (US3-AS4). Read-only reopened dashboards serve the `GET`s
with `controls: false` and answer every `POST` 409 `read_only`. JSON bodies use
`deny_unknown_fields`. Values are strings in the field's unit (`"0.5"` = 0.5 % for a percent
field).

## `GET /settings` → `text/html`

Server-rendered page, embedded assets. Sections: limits (10 rows), Strategy Profile (4 options
with summary, description, read-only parameters, version), model tiers (4 roles with note),
autonomy threshold (display + link to its 009 control), read-only context (mode, exchange,
pair, interval, allocation), save-as-profile form, history (`?page=n`, 50 per page, newest first).
Each change form carries a one-time `request_id` (UUID v7). When the SSE stream is stale or
disconnected, all controls are `disabled` with the 007 explanation.

## `GET /api/settings` → `200 application/json`

```json
{
  "instance_id": "…", "controls": true, "quote_asset": "USDT",
  "next_promotion_at": "2026-12-30T10:30:00Z",
  "settings": [
    { "key": "risk_per_trade", "label": "risk per trade", "unit": "%",
      "value": "1", "default": "1", "tightest": "0.1", "loosest": "2",
      "source": { "kind": "default" }, "pending": null,
      "explanation": "…plain language…", "fixed_rules": ["stops can only be tightened"] },
    { "key": "strategy_profile", "value": "trend_following", "version": 1,
      "default": "trend_following", "source": {"kind":"default"}, "pending": null,
      "options": ["trend_following","mean_reversion","breakout","discretionary"] },
    { "key": "tier.news_analyst", "value": "standard", "default": "standard",
      "options": ["standard","advanced"], "source": {"kind":"default"}, "pending": null }
  ],
  "autonomy_threshold": { "value": "unlimited", "default": "unlimited", "source": {"kind":"default"} },
  "context": { "mode": "paper", "exchange": "binance", "pair": "BTC/USDT", "interval": "15m", "allocation": "500" },
  "history": { "page": 1, "pages": 1, "entries": [
    { "at": "…Z", "setting": "risk_per_trade", "previous": "1%", "new": "0.5%",
      "kind": "tighten", "outcome": "pending", "in_force_from": null } ] }
}
```

`pending` when present: `{ "value": "0.5", "changed_at": "…Z", "takes_effect": "about 10:30 UTC" }`;
after a stop: `{ …, "never_took_effect": true }`.

## `POST /api/settings/{key}/preview`

Request `{ "request_id": "<uuid>", "value": "5" }`. No state change, nothing recorded.

| status | body |
|---|---|
| 200 | `{ "kind": "loosen", "confirmation": { "text": "…25 USDT (previously 15 USDT)…", "figures_used": [["Instance capital at start of UTC day","500 USDT"]], "token": "<opaque>", "expires_at": "…Z" }, "warnings": [] }` |
| 200 | `{ "kind": "tighten" \| "unchanged" \| "cancels_pending", "confirmation": null, "warnings": ["today's loss of 14 USDT is already beyond the new limit of 10 USDT; the Instance will halt at the next evaluation"] }` |
| 422 | `{ "error": "malformed", "setting": "risk per trade", "accepted": "a number from 0.1 to 2 with at most two decimals" }` — form error, not recorded |
| 422 | `{ "error": "out_of_bounds", "message": "Risk per trade cannot be 3 %. The loosest allowed is 2 %. Nothing was changed; the limit stays at 1 %. Enter a value between 0.1 % and 2 %." }` — preview does not record; the apply does |
| 404 | unknown `key` (account-level keys included, FR-002) |

## `POST /api/settings/{key}`

Request `{ "request_id": "<uuid>", "value": "5", "confirm_token": "<opaque>|null" }`.
Handled by the control desk, one at a time in arrival order.

| status | outcome | recorded |
|---|---|---|
| 200 | `{ "outcome": "pending", "kind": "loosen"\|"tighten", "takes_effect": "about 10:30 UTC", "action_id": "…" }` | yes |
| 200 | `{ "outcome": "no_change" }` / `{ "outcome": "cancelled_pending" }` | yes |
| 200 | same body as first answer, for a repeated `request_id` | no |
| 409 | `{ "outcome": "refused", "reason": "confirmation_required" }` — loosening without token | no |
| 409 | `{ "outcome": "refused", "reason": "stale", "in_force_now": "4" }` | yes |
| 422 | `{ "outcome": "refused", "reason": "out_of_bounds", "bound": "2", "message": "…" }` | yes |
| 422 | `{ "outcome": "refused", "reason": "inconsistent", "message": "approval expiry cannot be longer than the 15m interval" }` | yes |
| 422 | `{ "outcome": "refused", "reason": "unknown_tier", "role": "strategist", "available": ["standard","advanced"] }` | yes |
| 422 | malformed (as preview) | no |
| 503 | `{ "outcome": "refused", "reason": "trail_unwritable", "message": "Nothing was changed: the audit trail could not be written (tried 3 times). … Check disk space and permissions of <path>, then retry." }` | no (cannot be) |

Strategy Profile and tier changes never require `confirm_token` (FR-021).

## `POST /api/settings/profile/preview`

Request `{ "request_id": "<uuid>", "name": "cautious" }` →
`200 { "values": {…15 values…}, "exists": false, "token": "…" }` or with `exists: true`,
`"old_values": {…}`, `"dropped_keys": ["allocation"]`. Invalid name → 422 with the accepted form
(`1 to 40 letters, digits, hyphen or underscore`).

## `POST /api/settings/profile`

Request `{ "request_id", "name", "confirm_token" }` → `200 { "outcome": "saved"|"overwritten",
"path": "…/profiles/cautious.toml", "action_id" }`. The running Instance is unchanged.

## SSE `/events` (existing stream)

New event `settings` with `{ "changed": ["risk_per_trade"], "promoted": bool, "in_force_from" }`;
clients refetch `/api/settings` and invalidate open confirmations.
