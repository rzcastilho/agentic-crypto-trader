# Contract: Configuration Profile file (011 extension of 001 `config-file.md`)

Location: `<config dir>/profiles/<name>.toml`, `name` matching `^[A-Za-z0-9_-]{1,40}$`.
Mode 0600 (dir 0700). Written atomically (temp name in the same dir + rename). Read and fully
validated at each start that names it; unknown keys refuse the start.

Grammar: unchanged 001 TOML (any key 001 accepts) plus:

```toml
strategy_profile = "breakout"     # trend_following | mean_reversion | breakout | discretionary
```

Page-saved profile — exactly these keys, nothing else:

```toml
# Saved from the dashboard of Instance <id> at 2026-12-30T10:15:00Z.
risk_per_trade = "0.5%"
position_value_cap = "100%"
min_reward_to_risk = "2"
liquidity_fraction = "1%"
entries_per_day = 4
instance_daily_loss = "3%"
instance_drawdown = "8%"
spread_limit = "0.2%"
placement_window = "60s"
approval_expiry = "30m"
strategy_profile = "trend_following"

[ai.tier]
market_analyst = "standard"
news_analyst = "standard"
strategist = "advanced"
risk_manager = "advanced"
```

Notation for limits, units and accepted forms is the one already parsed by
`config/file.rs` (percent strings, `"60s"`, minutes as the 001 file defines); the writer emits
the form the parser round-trips (property-tested). Errors name `setting: <key> (from profile
<name> (<path>))`, the bound, and "no Instance was started".
