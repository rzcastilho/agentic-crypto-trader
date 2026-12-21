# Contract: InstanceViewState JSON (007)

Returned by `GET /api/state` and carried by the `state` SSE event. Field semantics are in
[data-model.md](../data-model.md) §2–§5. Money/price values are **strings** with the exact
decimals `actrader status` prints; never numbers. Times are RFC 3339 UTC (`Z`). Unknown or
unavailable values are explicit strings or `null` as listed — never `"0"`.

```json
{
  "format": 1,
  "version": 42,
  "generated_at": "2026-12-21T10:07:12Z",
  "mode_label": "live",
  "header": {
    "instance_id": "0193f0c2-…",
    "exchange": "binance",
    "pair": "BTC/USDT",
    "interval": "15m",
    "mode": "paper",
    "simulated_label": "SIMULATED — paper trading",
    "state": "Running",
    "state_reason": "startup complete"
  },
  "connection": {
    "last_market_data_at": "2026-12-21T10:07:11Z",
    "stale": false,
    "stale_reasons": [],
    "feed": "live"
  },
  "integrity": { "ok": true, "first_failing_seq": null, "command": null },
  "halts": [
    {
      "rule": "daily_loss",
      "cause": "daily loss limit reached",
      "measured": "-31.20 USDT (3.12%)",
      "limit": "≤ 3%",
      "since": "2026-12-21T09:45:00Z",
      "resume": "automatic at the daily reset (00:00 UTC)",
      "exits_keep_working": true
    }
  ],
  "first_cycle": {
    "at": "2026-12-21T10:15:00Z",
    "server_now": "2026-12-21T10:07:12Z",
    "warm_up": null,
    "what_happens": "the agent team looks at the market and decides to enter or take no action"
  },
  "no_action_note": null,
  "position": {
    "status": "open",
    "quantity": "0.01000",
    "average_entry": "64000.00",
    "current_value": "642.10",
    "unrealized": "2.10",
    "unrealized_pct": "0.33%",
    "stop": "63000.00",
    "target": "66000.00",
    "distance_to_stop": "-1210.00",
    "distance_to_stop_pct": "-1.88%",
    "distance_to_target": "1790.00",
    "distance_to_target_pct": "2.79%",
    "valued_at": "valued at best bid",
    "entry_record": "/records/0193f0c3-…"
  },
  "orders": [
    { "order_id": "…", "purpose": "stop", "side": "sell", "price": "63000.00",
      "quantity": "0.01000", "filled_quantity": "0", "status": "open" }
  ],
  "capital": {
    "allocation": "1000 USDT", "free_cash": "357.90", "reserved_cash": "0",
    "equity": "1002.10", "result_today": "2.10"
  },
  "risk": [
    { "key": "risk_per_trade", "name": "Risk per trade", "limit": "≤ 1%",
      "measured": "0.85%", "kind": "maximum", "fraction_pct": 85,
      "status": "close", "status_text": "close",
      "scope": { "per_action": { "at": "2026-12-21T10:00:00Z", "record": "/records/…" } } },
    { "key": "reward_to_risk", "name": "Reward-to-risk", "limit": "≥ 1.5",
      "measured": null, "kind": "minimum", "fraction_pct": 0,
      "status": "not_measured", "status_text": "not measured yet — measured when a trade is proposed",
      "scope": "instance_level" }
  ],
  "chart": {
    "width": 960, "height": 360,
    "window": { "from": "…", "to": "…", "interval": "15m", "count": 200 },
    "candles": [ { "x": 4, "w": 3, "open_y": 120, "close_y": 110, "high_y": 100, "low_y": 130, "up": true, "time": "…" } ],
    "gaps": [ { "x0": 300, "x1": 340, "text": "no candles stored from 10:15 to 11:00 UTC" } ],
    "lines": [ { "kind": "stop", "y": 250, "price": "63000.00", "label": "stop 63000.00" } ],
    "markers": [ { "x": 500, "y": 140, "items": [
      { "kind": "entry", "position_id": "…", "fill_time": "…", "price": "64000.00",
        "record": "/records/…", "highlight_rule": null, "label": "entry 0.01 at 64000.00" } ] } ],
    "outside_window": 0,
    "axis": { "prices": [ { "y": 40, "text": "65000" } ], "times": [ { "x": 100, "text": "09:00" } ] }
  },
  "trades": {
    "page": 1, "per_page": 50, "total": 1, "older": null, "newer": null,
    "rows": [ { "position_id": "…", "status": "open", "entry_time": "…", "exit_time": null,
                "result": null, "entry_record": "/records/…", "exit_record": null } ]
  },
  "final_state": null
}
```

Rules:
- `position.status = "none"` → only `status` and `"text": "no open position"`.
- No best bid → every valuation field is `"not available — no price received yet"`.
- `mode_label = "final"` → `final_state = { "as_of", "stop_reason", "remaining": "the simulated
  position remains open and is no longer monitored" | null }` and every live figure label reads
  `final stored state, as of <time>`.
- `format` bumps only on breaking change; additive fields allowed.
- No field ever contains a credential, the session secret, or raw model output.
