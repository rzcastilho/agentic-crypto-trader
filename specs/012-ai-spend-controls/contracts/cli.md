# Contract: CLI and configuration (012)

## Configuration keys (001 layers: defaults < file/profile < env < command line)

| Key | Form | Rule |
|---|---|---|
| `ai.price.<tier>.input_per_mtok` | quoted decimal or integer | ≥ 0, existing (008); unit = quote asset per 1,000,000 input units |
| `ai.price.<tier>.output_per_mtok` | same | ≥ 0 |
| `ai.daily_spend_cap` | quoted decimal or integer | > 0, ≤ 2 fractional digits, ≤ allocation |

No key exists for the 30-day warning/halt percentages; `ai.spend_warning_pct`, `ai.spend_halt_pct`
or any other unknown key is refused as an unknown key (existing behaviour).

## Command-line option

`actrader start <PAIR> <INTERVAL> … --ai-daily-cap <DECIMAL>` — same rule as `ai.daily_spend_cap`; source label
`command line`.

## Start refusals (stderr, exit code non-zero, NFR-7.4 three-part message)

| Condition | Message names |
|---|---|
| Anthropic provider, tier in use unpriced | the tier, the keys `ai.price.<tier>.*`, the settings page |
| cap ≤ 0, malformed, > 2 fractional digits, > allocation | `ai.daily_spend_cap` / `--ai-daily-cap`, accepted form |

## Startup summary additions (human; also in `status --json` as `ai_spend.estimate`)

```
AI spend
  Prices (quote asset per 1M units): standard 1 / 4 (config file), advanced 5 / 25 (config file)
  Expected AI spend: 2.40 USDT/day (24 cycles × 0.10, basis: worst-case estimate)
  Daily cap: 3.60 USDT (proposed from interval)   proposal: 3.60
  30-day thresholds (fixed): warning above 2 % (20.00 USDT), halt above 5 % (50.00 USDT)
```

Variants: `warning: expected 30-day spend 72.00 exceeds the 30-day halt amount 50.00; the
Instance is expected to reach its daily cap or the 30-day halt`; `Expected AI spend: unknown (no
prices configured); no cap proposed` + `AI spend caps are not enforced: no prices configured; set
prices to enable them`; `AI spend caps partly enforced: tier advanced has no price`.

## `actrader status` additions

Human:
```
AI spend today: 2.40 / 3.00 USDT (80.00 %), resets 00:00 UTC   [1 request of unknown cost]
AI spend 30 days: 12.34 USDT = 1.23 % of 1,000.00 (warning > 2 %, halt > 5 %)
Entries paused: daily AI spend cap reached, resumes at 00:00 UTC
```

JSON (`status --json`), key `ai_spend`:
```json
{
  "enforcement": "full | partial | not_enforced",
  "unpriced_tiers": [],
  "today": {"spend": "2.40", "requests": 30, "unknown": 1, "cap": "3.00", "cap_source": "proposed from interval", "resets_at": "2026-12-31T00:00:00Z"},
  "rolling_30d": {"spend": "12.34", "requests": 412, "unknown": 1, "pct": "1.23", "warning_pct": "2", "halt_pct": "5", "allocation": "1000"},
  "since_start": {"spend": "...", "requests": 0, "unknown": 0},
  "halts": ["ai-spend-daily-cap", "ai-spend-30-day"],
  "warning": false
}
```
Decimals as strings; figures exact (display rounding only in human form).
