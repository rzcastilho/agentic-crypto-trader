# Data Model: AI Spend Tracking and Caps (012)

All money is `rust_decimal::Decimal` in the Instance's quote asset, stored as decimal strings;
`"unknown"` is a distinct value, never `0`. All times UTC (RFC 3339). Records are append-only in
the per-Instance hash-chained trail (format **v9**, see `contracts/trail-entries-v9.md`).

## 1. PriceSetting (existing `config/ai.rs`, `gateway/usage.rs`, extended)

| Field | Type | Rule |
|---|---|---|
| tier | `ModelTier` (`standard`, `advanced`) | |
| input_per_mtok | `Option<Decimal>` | ≥ 0; `None` = never set ("unknown") |
| output_per_mtok | `Option<Decimal>` | ≥ 0 |
| source | `Source` | 001 layer label or "Operator, dashboard (UTC time)" |

- Changes: Operator Action `AiPriceChange` (previous, new); in force from 011 promotion point.
- A tier is "priced" only when both prices are `Some`.

## 2. ModelUsage (existing DM-16, unchanged shape)

One per request attempt: `role`, `tier`, `provider`, `model`, `input_units?`, `output_units?`
(`null` = not reported), `unit_prices` (`Known{input_per_mtok, output_per_mtok}` | `"unknown"`),
`cost` (decimal | `"unknown"`), `outcome`, `at`, `cycle_id`.

- `cost = (in × p_in + out × p_out) / 1_000_000`, exact, computed once at write.
- No response + priced tier ⇒ cost `0`; unpriced tier ⇒ `"unknown"`.
- Counts toward spend regardless of `outcome`.

## 3. SpendFigure (derived, never stored as truth)

| Field | Type |
|---|---|
| known_sum | `Decimal` |
| requests | `u64` |
| unknown | `u64` |

Scopes: cycle, trade, UTC day, Instance since start, rolling 30 days (`now − 720 h < at ≤ now`),
per role. Built by `SpendLedger` from usage entries.

## 4. SpendLedger (in-memory, `spend/ledger.rs`)

Ordered entries `{at, cost: Option<Decimal>, role, cycle_id, trade_id: Option<TradeId>}`;
rebuilt at start from every usage entry of this Instance's trail; appended on each usage write.
Flag `entry_invocations_blocked` (FR-028). Pure queries take `now`.

Trade attribution: cycles from the entry-producing cycle through the closing cycle (inclusive)
carry `trade_id`; others are "not attributed to a trade".

## 5. DailySpendCap

| Field | Type | Rule |
|---|---|---|
| value | `Option<Decimal>` | > 0, ≤ 2 fractional digits, ≤ allocation |
| source | `CapSource` | `config layer` / `command line` / `proposed from interval` / `Operator, dashboard` |
| proposal | `Option<Decimal>` | shown beside it |
| enforcement | `Enforcement` | see §7 |

`None` only in the unpriced Claude Code case. Change: Operator Action `AiDailyCapChange`; raise
= loosening (011 confirmation: old, new, max/day, % of allocation); lower = tightening.

## 6. SpendEstimate (startup summary)

`{basis: measured | worst_case, full_cycle_cost, cycles_per_day, expected_daily,
proposal, halt_amount = 5 % × allocation, exceeds_halt: bool}`; `None` when no tier in use is
priced (Claude Code).

## 7. Enforcement (derived per cycle)

- `Full` — every tier in use priced.
- `Partial { unpriced: Vec<ModelTier> }` — Claude Code only.
- `NotEnforced` — Claude Code, no tier in use priced.

Transition `NotEnforced|Partial → Full` at a promotion ⇒ if cap `None`, proposal computed, put in
force with source `proposed from interval`, `ai_spend_event{kind: proposed_cap_in_force}`
recorded. Anthropic API provider: start refused unless `Full`.

## 8. Spend halts (extend `policy/risk_state.rs`)

`HaltRule` gains:

| Rule | Resume | Trips when | Clears when |
|---|---|---|---|
| `ai-spend-daily-cap` | `DailyReset` | `day.known_sum ≥ cap` (Enforcement ≠ NotEnforced) | next UTC day, or cap raised above spend at promotion |
| `ai-spend-30-day` | `Operator` (latched) | `armed && pct > 5 %` | only `ResumeAiSpend` with acknowledgement |

`InstanceRiskState` gains `ai_spend_30d_armed: bool` (initially true; set false by a resume while
`pct > 5 %`; set true when `pct ≤ 5 %`) and `ai_spend_warning: bool` (raised on `≤2 % → >2 %`,
cleared on `→ ≤2 %`). Risk-state sidecar format 2 → 3; v1/v2 read with defaults
(`armed = true`, `warning = false`), then recomputed from the trail.

`pct = rolling_30d.known_sum / allocated_capital × 100`, exact; thresholds are constants
`WARN_PCT = 2`, `HALT_PCT = 5` in `spend/mod.rs`.

## 9. CycleMode (Decision Record)

`full | reduced | reduced_escalated | minimum_set | ended_by_spend_cap | skipped_by_spend_cap`.
The invocation-bound case keeps 004 `no_action` + `invocation_limit_reached`.

## 10. PrecheckResult (stored on Decision Record when considered)

| Field | Type |
|---|---|
| price_move | `Decimal` (abs close delta) |
| avg_range_14 | `Option<Decimal>` (`None` if < 14 prior candles) |
| price_quiet | bool (`move < 0.5 × avg_range`) |
| volume_ratio | `Option<Decimal>` |
| volume_quiet | bool (`0.5 ≤ ratio ≤ 2`) |
| news | `quiet | new_item | fetch_failed | disabled` |
| state_quiet | bool (no position, nothing pending, prev outcome no-action/reduced, running normally) |
| first_after_start | bool |
| consecutive_reduced | u8 (< 6 required) |
| compared_cycle | `CycleId` |
| verdict | `reduce | full { reasons }` |

## 11. Decision Record `ai_spend` block (v9)

`{cycle_cost, cycle_unknown, invocations, cycle_mode, day: SpendFigure, cap?, rolling_30d:
SpendFigure, rolling_30d_pct, enforcement, precheck?, dropped_proposal?, agents_run[],
agents_not_run[]}`.

## 12. Operator Actions (DM-21 extension, records migration)

| ActionType | Body |
|---|---|
| `AiPriceChange` | tier, kind, previous, new, origin |
| `AiDailyCapChange` | previous, new, kind (loosen/tighten/unchanged/refused), confirmation_text?, origin |
| `ResumeAiSpend` | acknowledged, shown_text, rolling_30d, pct, threshold, allocation, above: bool |

## 13. Spend events (`ai_spend_event` trail entry)

`kind ∈ {daily_cap_reached, daily_cap_reset, warning_raised, warning_cleared, halt_tripped,
halt_resumed, enforcement_changed, proposed_cap_in_force, usage_unwritable, settings_at_start}`
with figures and `at`. `settings_at_start` is appended at every start before the first cycle and
carries the resolved cap (`value?`, `source`) and each tier's prices (`input_per_mtok?`,
`output_per_mtok?`, `source`), so cap and prices in force are rebuilt from the trail (FR-025, FR-027).
