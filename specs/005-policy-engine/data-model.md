# Data Model: Deterministic Policy Engine and Instance Halts (005)

All money, prices, quantities, ratios: `rust_decimal::Decimal`, serialized as JSON strings.
All times: UTC `OffsetDateTime`, RFC 3339 with `Z`. Percent limits are stored as the percent
number (`1` = 1 %) as in `config::limits`; the engine divides by 100 before comparing.

## 1. Action (input to an evaluation)

| Field | Type | Notes |
|---|---|---|
| `type` | `entry` \| `partial_exit` \| `full_exit` \| `stop_adjust` \| `unknown(String)` | `unknown` is evaluated as entry-class and rejected (`action-type-known`) |
| `method` | `limit` \| `market` \| `null` | entries only |
| `reference_price` | Decimal? | system-derived (004): best ask for market, limit price for limit |
| `stop_price` | Decimal? | entry: mandatory (`stop-present`); stop_adjust: the new stop |
| `target_price` | Decimal? | `None` for time-exit-only entries |
| `tolerance` | Decimal? | proposal entry tolerance (fraction) |
| `quantity` | Decimal? | entry: quantity in force (Risk Manager reduced, else computed); exits: requested sell quantity (`full_exit` = held quantity) |
| `proposal_figures` | `ProposalFigures`? | 004 attached figures; used only by `figures-consistent` |

`ActionClass` = `Entry` for `entry`/`unknown`, `Reducing` for the others.

**ProposalFigures** (defined in `policy/input.rs`; plain `Decimal`s, no agent types)

| Field | Type | Notes |
|---|---|---|
| `per_unit_risk` | Decimal | copied from 004 `SizedTradeProposal.per_unit_risk` |
| `max_loss` | Decimal | from `SizedTradeProposal.max_loss` |
| `order_value` | Decimal | from `SizedTradeProposal.order_value` |
| `reward_to_risk` | Decimal? | from `SizedTradeProposal.reward_to_risk`; `None` for `"not_applicable"` |
| `quantity` | Decimal | from `SizedTradeProposal.quantity` |

The orchestrator (`audit/cycle.rs`, outside `policy/`) converts 004's `SizedTradeProposal`
(`audit/record.rs`, which carries agent types and depends on `gateway`/`agents`) into
`ProposalFigures`. `policy/` never names `SizedTradeProposal`, `audit::record`, or any
agent type (EntryMethod, Confidence, Evidence, rationale); Principle I.

## 2. EvaluationInput

| Field | Type | Notes |
|---|---|---|
| `cycle_id` | RecordId (UUID v7) | the Decision Record id of the current cycle |
| `evaluated_at` | time | injected; the engine reads no clock |
| `phase` | `initial` | only value in this feature |
| `action` | Action | §1 |
| `limits` | PolicyLimits | §4 |
| `rules` | `TradingRules` subset | min quantity, quantity increment, min order value, taker fee |
| `health` | HealthInputs | §3 |
| `risk` | InstanceRiskState | §6 (already assessed for `evaluated_at`) |
| `interval` | `Interval` | Instance interval |

## 3. HealthInputs (all `Option`, `None` = input unavailable)

| Field | Source | Used by rule |
|---|---|---|
| `best_bid`, `best_ask`, `spread` | 002 `BookTop` | `spread`, `price-move`, `stop-below-bid`, exit value |
| `book_age` | monotonic age of bid/ask | `data-fresh` (≤ 10 s) |
| `candle_missed` | 002 `health::candle_missed` / stale reasons | `data-fresh` |
| `clock_offset_ms` | 002 `ClockCheck` | `clock-offset` (\|offset\| ≤ 1000 ms) |
| `pair_trading` | exchange pair status | `pair-trading` |
| `atr14` | Wilder ATR(14) over closed candles (004 indicator) | `stop-distance` |
| `latest_true_range`, `atr14_prior` | latest closed candle TR; ATR(14) over the 14 candles before it (≥ 15 candles) | `volatility` (TR ÷ ATR ≤ 4) |
| `avg_traded_value_20` | mean of `volume × close` over last 20 closed candles | `liquidity` |
| `records_writable` | audit writer not halted and last append ok | `records-writable` |

## 4. PolicyLimits

Configurable (from `config::limits`, bounded by RP-9 at Instance start; fixed for the run):
`risk_per_trade` (1 %), `position_value_cap` (100 %), `min_reward_to_risk` (1.5),
`liquidity_fraction` (1 %), `entries_per_day` (4), `instance_daily_loss` (3 %),
`instance_drawdown` (8 %), `spread_limit` (0.2 %).

Fixed constants (`policy/rules.rs`): stop band `[0.5, 4]` × ATR14; fee viability `≥ 3`;
book age `≤ 10 s`; clock offset `≤ 1 s`; AI failure streak `< 3`; volatility `≤ 4`;
price-move cap `0.5 %`; slippage allowance `0.1 %`; market-entry slippage `0.1 %`;
exit gap `≥ 1 interval`; cooldown after 3 losses `max(12 × interval, 24 h)`.

The limits in force are copied into every `PolicyEvaluation` (`limits` map, key → string).

## 5. PolicyEvaluation (DM-9) and RuleResult

**PolicyEvaluation**

| Field | Type | Notes |
|---|---|---|
| `evaluation_id` | string | `<cycle_id>:<n>` — n = 0-based index within the cycle |
| `cycle_id` | RecordId | |
| `phase` | `initial` | |
| `action` | Action (serialized) | |
| `action_digest` | hex SHA-256 | canonical form, research P7 |
| `action_class` | `entry` \| `reducing` | |
| `verdict` | `approved` \| `rejected` | approved iff every result is `pass` |
| `results` | `Vec<RuleResult>` | fixed rule order (§7) |
| `limits` | map string → string | limits in force |
| `note` | string? | e.g. "entry-only conditions do not apply" |
| `evaluated_at` | time | |

**RuleResult**

| Field | Type | Notes |
|---|---|---|
| `rule` | RuleId (kebab-case string) | §7 |
| `result` | `pass` \| `fail` | |
| `measured` | map name → string | e.g. `{"stop_distance_atr": "0.3"}`; empty when unavailable |
| `limit` | string | human bound, e.g. `"0.5–4"`, `"≤ 0.2%"` |
| `unavailable` | string? | `"input unavailable: <what>"` |
| `note` | string? | e.g. `"unchanged"` |
| `explanation` | string | plain language naming rule, measured value, bound (FR-011) |

Validation: `results` non-empty; `verdict == approved` ⇔ all `pass`; reducing actions never
contain entry-only rule ids.

**Approval** (in memory only, never serialized to disk in this feature)

`{ cycle_id, action_digest, evaluation_id }`. Created only after the Decision Record that
contains the approved evaluation was durably appended. `accepts(action, current_cycle)` ⇔
`cycle_id == current_cycle ∧ digest(action) == action_digest`; else
`"approval not bound to this action"`. Dropped at the next candle close.

## 6. InstanceRiskState (DM-14) — sidecar `records/<id>/risk_state.json`

| Field | Type | Notes |
|---|---|---|
| `format` | u32 = 1 | |
| `capital` | Decimal? | Instance capital (config); `None`/0 → percentage rules unavailable |
| `set_aside_gains` | Decimal | 0 in this feature |
| `day` | date (UTC) | day of last reset |
| `capital_day_start` | Decimal | capital at last reset, or at start if later |
| `unrealized_at_reset` | Decimal | unrealized result carried at reset |
| `realized_today` | Decimal | net of fees, trades closed since reset |
| `peak_equity` | Decimal | starts at capital |
| `equity_at_resume` | Decimal? | set on `--keep-peak` resume (re-trip rule); cleared to `None` by `assess` when equity sets a new peak (equity > kept peak) |
| `entries_today` | u32 | entries that opened a position since reset |
| `consecutive_losses` | u32 | win/break-even resets to 0 |
| `third_loss_closed_at` | time? | |
| `cooldown_until` | time? | `third_loss_closed_at + max(12 × interval, 24 h)` |
| `last_exit_fill_at` | time? | exit-gap rule |
| `ai_failure_streak` | u32 | research P12 |
| `position` | OpenPosition? | `{quantity, cost_basis, stop_price}` |
| `pending_entry` | bool | |
| `active_halts` | `Vec<Halt>` | |
| `last_mark` | Decimal? | latest closed candle close |

Derived (not stored, computed by `assess`):

- `unrealized = position ? q × last_mark − cost_basis − q × last_mark × f : 0`
- `result_today = realized_today + unrealized − unrealized_at_reset`
- `daily_loss_pct = max(0, −result_today) ÷ capital_day_start × 100`
- `equity = capital + unrealized`; `drawdown_pct = (peak − equity) ÷ peak × 100`; peak = max(peak, equity)

**Halt**

| Field | Type | Notes |
|---|---|---|
| `rule` | `instance-daily-loss` \| `instance-drawdown` | |
| `measured` | string | percent |
| `limit` | string | percent |
| `since` | time | |
| `resume` | `daily_reset` \| `operator` | text: "automatic at the daily reset, 00:00 universal time" / "Operator resume with acknowledgement" |

### State transitions (pure functions in `policy/risk_state.rs`)

```text
assess(now, mark):
  if now.date() > day          -> daily_reset: clear daily-loss halts, entries_today=0,
                                  capital_day_start=capital, unrealized_at_reset=unrealized
  if daily_loss_pct >= limit   -> add Halt(instance-daily-loss) if absent
  if equity > peak             -> peak = equity, equity_at_resume = None
                                  (a new peak ends the keep-peak exemption)
  if drawdown_pct  >= limit    -> add Halt(instance-drawdown) if absent
       (only while equity_at_resume is Some: additionally require equity < equity_at_resume;
        when it is None the drawdown rule applies unconditionally)
apply_resume(peak):            -> requires a drawdown halt, else ResumeError (no change)
  remove drawdown halts; reset -> peak = equity, equity_at_resume = None
                         keep  -> equity_at_resume = equity
after_cycle(outcome):          -> ai_failure_streak update
```

Example (keep-peak): resume at equity 900 with peak 1000 ⇒ `equity_at_resume = 900`. Equity
rises to 1100 ⇒ peak 1100, `equity_at_resume = None`. Equity falls to 1000 ⇒ drawdown 9.1 %
≥ 8 % ⇒ `instance-drawdown` halt trips (FR-028 re-trip is not suppressed by a stale resume
equity).

Every change emits a `RiskEvent` (trail kind `risk_event`, see contracts/trail-entries-v3.md).

Instance lifecycle (`domain/state.rs`) adds `Halted → Running`, taken only when
`active_halts` is empty **and** the 003 audit-write halt is not active. `Running → Halted`
on the first halt; pending entry cancelled (`pending_entry=false`, event
`pending_entry_cancelled`); position and its stop untouched.

## 7. Rules (fixed order, ids are stable record values)

Entry-class:

| # | Rule id | Measured | Pass when | Source |
|---|---|---|---|---|
| 1 | `action-type-known` | type | type ∈ known set | EC-0 |
| 2 | `no-active-halt` | active halts | none active | RP-5.5 |
| 3 | `stop-present` | stop | present | RP-3.2 |
| 4 | `figures-consistent` | recomputed vs attached | equal | RP-1.2 |
| 5 | `risk-per-trade` | max_loss ÷ capital | ≤ limit | RP-2.1 |
| 6 | `position-value` | order_value ÷ capital | ≤ limit | RP-2.2 |
| 7 | `reward-to-risk` | 004 formula | ≥ limit; no target → unavailable | RP-2.4 |
| 8 | `fee-viability` | (T−R)q ÷ (Rqf+Tqf) | ≥ 3; no target → unavailable | RP-2.8 |
| 9 | `liquidity` | order_value ÷ avg_traded_value_20 | ≤ limit | RP-2.7 |
| 10 | `stop-distance` | (R−S) ÷ atr14 | 0.5 ≤ x ≤ 4 | RP-3.3 |
| 11 | `one-position` | position / pending entry | none | RP-2.5, RP-2.6 |
| 12 | `entries-per-day` | entries_today | < limit (the next would be ≤ limit) | RP-4.1 |
| 13 | `exit-gap` | now − last_exit_fill | ≥ 1 interval | RP-4.2 |
| 14 | `loss-cooldown` | now vs cooldown_until | now ≥ cooldown_until | RP-4.3 |
| 15 | `market-entry-slippage` | method | limit method (market → unavailable: visible book depth) | RP-10.1 |
| 16 | `data-fresh` | book age, candle missed | age ≤ 10 s ∧ no miss | RP-7.1 |
| 17 | `spread` | BookTop.spread | ≤ limit | RP-7.2 |
| 18 | `clock-offset` | \|offset\| | ≤ 1 s | RP-7.3 |
| 19 | `ai-healthy` | ai_failure_streak | < 3 | RP-7.4 |
| 20 | `volatility` | TR ÷ atr14_prior | ≤ 4 | RP-7.5 |
| 21 | `price-move` | \|ask − R\| ÷ R | ≤ min(tolerance, 0.5 %) | RP-7.6 |
| 22 | `pair-trading` | status | trading normally | RP-7.8 |
| 23 | `records-writable` | writer health | writable | RP-7.9 |

Reducing-class (`partial_exit`, `full_exit`): `exit-within-held`, `exit-min-quantity`,
`exit-min-value`, `exit-quantity-increment`. `stop_adjust`: `stop-tightens-only`
(new ≥ current; equal → pass, note "unchanged"), `stop-below-bid` (new < best bid).
Missing inputs on reducing rules → pass with "input unavailable".

## 8. Decision Record v3 additions

`DecisionRecordV3` = `DecisionRecordV2` fields plus:

| Field | Type | Notes |
|---|---|---|
| `policy_evaluations` | `Vec<PolicyEvaluation>` | empty when nothing to act on |
| `policy_note` | string? | `"no policy evaluation: nothing to act on"` for no_action/abandoned/skipped/hold |
| `risk_state` | RiskStateSummary | figures at evaluation time (§6 derived values + halts) |

`pending_policy` becomes `false` when an evaluation is present. v1 and v2 records read as v3
with empty `policy_evaluations`, `policy_note = null`, `risk_state = null`.
