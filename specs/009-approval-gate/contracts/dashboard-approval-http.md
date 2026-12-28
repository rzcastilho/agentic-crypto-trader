# Contract: Dashboard approval and threshold endpoints

Base: [007 dashboard-http.md](../../007-instance-dashboard/contracts/dashboard-http.md) (guard,
headers, SSE). Requirements: FR-003–FR-006, FR-011, FR-014–FR-023, FR-030. Research R9, R10.

These are the dashboard's first state-changing routes. All are `POST`, JSON bodies
(`Content-Type: application/json`), parsed with `deny_unknown_fields`, and pass the 007 guard
(Host check, Origin/Referer same-origin, `X-Actrader-Session` token). A guard refusal changes
nothing and is answered by the guard as in 007 (`403`). Served only by `actrader start`
(`DashboardSource::Live`); `actrader dashboard` (read-only) answers every route
`409 {"error":"read_only", …}`.

Every error body: `{"error": "<code>", "what": "...", "did": "...", "next": "...", …extra}` —
what happened, what the system did, what the Operator should do (NFR-7.4).

## `POST /api/threshold`

Request: `{"value": "50" | "unlimited", "confirm_token": "<hex>"?}`

| Case | Status | Body |
|---|---|---|
| same as current | `200` | `{"applied": false, "threshold": "50"}` (nothing recorded) |
| lower | `200` | `{"applied": true, "threshold": "40", "previous": "50", "at": "<UTC>"}` |
| raise, no token | `409` | `{"error":"confirmation_required","previous":"50","new":"500","text":"Entries with an order value up to 500 USDT will be placed without asking you after they pass the Policy Engine; today only entries up to 50 USDT are. The largest single loss is still bounded by this Instance's risk limits.","confirm_token":"…"}` |
| raise to unlimited, no token | `409` | as above, `text` = "Every entry will be placed without asking you. The largest single loss is still bounded by this Instance's risk limits." |
| raise with valid token | `200` | applied, as "lower" |
| token unknown/used/expired/for other values, or current changed | `409` | `{"error":"confirmation_stale", …}` — nothing changed |
| invalid value | `400` | `{"error":"invalid_threshold","reason":"negative"\|"not_a_number"\|"too_many_decimals","allowed_decimals":2,"in_force":"50"}` |
| trading rules not loaded | `409` | `{"error":"data_unavailable", …}` |
| Instance not running | `409` | `{"error":"instance_not_running", …}` |

## `POST /api/approval/{request_id}/approve`

Request: `{}` (plain approval) or `{"quantity": "4"}` (reduced). Any other field
(`price`, `reference_price`, `stop`, `target`, `tolerance`, …) → `400 unknown_field`, nothing
changes (FR-015).

| Case | Status | Body |
|---|---|---|
| re-check passes | `200` | `{"status":"approved"\|"approved_reduced","approved_quantity":"4","evaluation_id":"<cycle>:1","at":"<UTC>"}` |
| re-check fails | `200` | `{"status":"cancelled","failed_rules":[{"rule":"entry_tolerance","measured":"0.42%","limit":"0.30%","explanation":"…"}],"did":"cancelled, nothing placed","next":"wait for the next proposal"}` |
| quantity invalid (0, negative, > proposed, off increment, below minimum size/value, not a number) | `400` | `{"error":"invalid_quantity","reason":"…","allowed":{"min":"0.001","max_exclusive":"6","increment":"0.001"}}` — request stays pending |
| `quantity` == proposed | handled as plain approval |
| at/after `expires_at` | `409` | `{"error":"expired","expired_at":"<UTC>"}` |
| already resolved | `409` | `{"error":"already_resolved","status":"approved","at":"10:15:03 UTC","action":"approve","session":"<opaque>"}` |
| unknown request id | `404` |
| resolution could not be recorded | `503` | `{"error":"not_recorded", "did":"nothing was placed", …}` |

## `POST /api/approval/{request_id}/reject`

Request: `{"note": "too large for a Friday"?}` — note plain text, ≤ 500 characters.

| Case | Status | Body |
|---|---|---|
| ok | `200` | `{"status":"rejected","at":"<UTC>","note":"…"\|null}` |
| note > 500 chars | `400` | `{"error":"note_too_long","max":500}` |
| expired / already resolved / unknown / not recorded | as for approve |

## View state additions (`GET /api/state`, SSE `state` event)

```json
{
  "instance_now": "<UTC>",
  "threshold": {"value":"50","source":"dashboard","changed_at":"<UTC>","quote":"USDT",
                "allowed_decimals":2,"enabled":true,"disabled_reason":null},
  "approval": null | {
    "request_id":"…","status":"pending","pair":"BTCUSDT","side":"buy",
    "quantity":"6","order_value":"120.00","reference_price":"20.00","entry_bound":"20.06",
    "stop":"19.50","target":"21.20","time_exit":null,
    "max_loss_quote":"3.00","max_loss_pct_capital":"0.30","reward_to_risk":"2.40",
    "rationale_short":"…","rationale_truncated":true,"concerns":[],
    "created_at":"<UTC>","expires_at":"<UTC>","decision_record":"/records/<id>",
    "current_price":"20.02","distance_pct":"0.10","tolerance_pct":"0.30"
  },
  "approval_history": [{"request_id":"…","status":"rejected"|"…"|"ended_without_decision","at":"…","note":…}]
}
```

All text fields are rendered as inert text (HTML-escaped server side; `textContent` in `app.js`).
Controls are disabled with the 007 banner when the page is disconnected or stale (FR-019).
