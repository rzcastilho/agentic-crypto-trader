# Data Model: Paper Execution and Position Management (006)

All money/price/quantity fields are `rust_decimal::Decimal`, serialized as strings. All times
are `time::OffsetDateTime` in UTC, serialized RFC 3339. Rust names are indicative; module paths
under `crates/actrader/src/execution/` unless stated.

## 1. PaperAccount (`account.rs`) — Simulated Account (DM: spec "Simulated Account")

| Field | Type | Rule |
|---|---|---|
| `quote_asset` / `base_asset` | `String` | From the Instance pair. |
| `cash_free` | Decimal | Starts = allocation (FR-001). Never < 0. |
| `cash_reserved` | Decimal | Sum of open entry reservations (FR-007). |
| `base_held` | Decimal | Σ entry fills − Σ exit fills − dust moved out. |
| `base_committed` | Decimal | Quantity covered by resting *non-protective* sells (agent partial exit pending). Stop/target OCO covers `base_held` and is not counted here. |
| `dust` | Decimal | Residual below pair minimum (FR-024). Excluded from position logic. |
| `fees_paid_quote` | Decimal | Σ fill fees in quote. |

Invariants (proptest): `cash_free ≥ 0`; `cash_reserved ≥ 0`; `base_held ≥ 0`;
`base_committed ≤ base_held`; Σ sold ≤ Σ bought; `cash_free + cash_reserved + Σ sale proceeds
net − Σ buy costs gross == allocation` (conservation).

Operations: `reserve(order)`, `release(order)`, `apply_buy_fill(fill)`
(reserved → spent: `qty × price + fee`, excess reservation returned to free),
`apply_sell_fill(fill)` (`cash_free += qty × price − fee`), `move_to_dust(qty)`.

## 2. Order (`order.rs`) — DM-11

| Field | Type | Notes |
|---|---|---|
| `order_id` | UUID v7 | Internal id. |
| `client_id` | `ClientOrderId` (36 chars, `act-` + 32 hex) | Deterministic (research E6). Unique per Instance. |
| `purpose` | `OrderPurpose` | `entry`, `protective_stop`, `profit_target`, `exit`, `forced_exit`. |
| `side` | `buy` \| `sell` | Entry buy; all others sell. |
| `kind` | `OrderKind` | `limit` (entry, target), `stop_market` (stop), `market` (exit, forced exit). |
| `entry_method` | `Option<limit\|market>` | Entries only. |
| `limit_price` | `Option<Decimal>` | Entry `L`, target `T`. |
| `bound_price` | `Option<Decimal>` | Entry `B`. |
| `stop_price` | `Option<Decimal>` | Stop `S`. |
| `reference_price` | Decimal | For slippage (spec Clarification): entry ref, stop `S`, target `T`, market exit = bid at creation. |
| `quantity` | Decimal | Floored to quantity increment. |
| `filled_quantity` | Decimal | Σ fills. |
| `status` | `OrderStatus` | See state machine §2.1. |
| `status_history` | `Vec<(OrderStatus, OffsetDateTime)>` | One entry per change (FR-013). |
| `origin` | `Origin` | `Decision { cycle_id, record_hash, evaluation_id }` or `SystemRule { rule, entry_order_id }`. |
| `oco_group` | `Option<Uuid>` | Stop + target share one. |
| `window_ends_at` | `Option<OffsetDateTime>` | Entries: close time of the next Instance candle (FR-015). |
| `last_seen_volume` | `Option<(open_time, Decimal)>` | Volume-budget cursor (FR-008). |
| `reservation` | Decimal | Entries only. |
| `simulated` | `true` | Always in this version. |

### 2.1 Order state machine

```text
pending_submission ──place ok──▶ open ──fill(part)──▶ partially_filled ──fill(rest)──▶ filled
        │                         │  └──fill(all)────────────────────────────────────▶ filled
        │                         ├──cancel──▶ cancelled        partially_filled ──cancel──▶ cancelled
        ├──rejected──▶ rejected   └──(oco partner filled)──▶ cancelled
        └──outcome append failed──▶ unknown ──lookup by client_id──▶ (actual status)
```

Every transition is appended as an `execution/order_update` (or `fill`) entry. Terminal:
`filled`, `cancelled`, `rejected`. `unknown` is never re-sent (FR-014).

## 3. Fill (`order.rs`) — DM-12

| Field | Type | Notes |
|---|---|---|
| `fill_id` | UUID v7 | |
| `order_id`, `client_id` | | |
| `price`, `quantity` | Decimal | |
| `fee`, `fee_asset`, `fee_quote` | Decimal, String, Decimal | Fee asset = quote; `fee_quote == fee` (identity conversion, FR-012). |
| `liquidity` | `maker` \| `taker` | Rate chosen per research E5. |
| `reference_price` | Decimal | From the order. |
| `slippage_quote` | Decimal (signed) | Buy: `(price − ref) × qty`; sell: `(ref − price) × qty`. Positive = worse. |
| `slippage_fraction` | Decimal (signed) | `(price − ref)/ref` for buy, `(ref − price)/ref` for sell. |
| `gap_risk_quote` | `Option<Decimal>` | Stop gap fills only: `(S − price) × qty`. |
| `observed_at` | OffsetDateTime | Exchange time of the tick/candle that produced it. |
| `trigger` | `book` \| `forming_candle` \| `closed_candle` \| `immediate` | Diagnostic. |

## 4. Position (`position.rs`) — DM-13

| Field | Type | Notes |
|---|---|---|
| `position_id` | UUID v7 | |
| `status` | `open` \| `closed` | Dust is an account field; position closes when the rest is dust. |
| `quantity` | Decimal | = `base_held` while open. |
| `average_entry` | Decimal | Volume-weighted entry fill price (fees excluded). |
| `cost_basis` | Decimal | Σ buy cost incl. fees (feeds 005 `OpenPosition.cost_basis`). |
| `stop_price`, `target_price` | Decimal, `Option<Decimal>` | Current values. |
| `stop_order_id`, `target_order_id` | | Current protective orders. |
| `protection_generation` | u32 | Feeds client-id `seq` for system-rule orders. |
| `time_exit_at` | `Option<OffsetDateTime>` | `approving_close + N × interval` (FR-018). |
| `entry_order_id` | | |
| `opened_at`, `closed_at` | | First entry fill; final exit fill. |
| `exit_type` | `Option<ExitType>` | `stop`, `target`, `agent_exit`, `time`, `forced`. |
| `gross_result`, `fees_quote`, `net_result` | Decimal | Gross = Σ sell qty×price − Σ buy qty×price; net = gross − Σ fees. |
| `gap_risk_quote` | Decimal | Σ gap risk on exit fills. |
| `decision_refs` | `Vec<RecordRef>` | Every Decision Record that acted on it. |
| `dust_quantity` | Decimal | Remainder moved to dust at close. |

Invariant (proptest, SC-002): while open, `stop_order.quantity − stop_order.filled ==
position.quantity`, and if a target exists the same holds for it.

### 4.1 Position lifecycle

```text
(none) ──entry first fill──▶ open ──entry more fills / partial exit / stop tighten──▶ open
open ──stop fill | target fill | agent full exit | time exit | forced exit──▶ closed
open ──partial exit leaving < minimum──▶ closed (remainder → dust)
```

At most one non-closed position and no pending entry when a new entry is accepted (FR-005).

## 5. ExecutableAction (`executor.rs`)

What the Executor accepts:

```text
ExecutableAction =
  | Approved { action: policy::input::Action, approval: Approval, cycle_id, record_ref,
               time_exit_candles: Option<u32>, approving_close: OffsetDateTime }
  | SystemRule { rule: SystemRuleKind, position_id }
SystemRuleKind = PlaceProtection | ResizeProtection | ReplaceProtection | TimeExit
               | ForcedExit { reason } | ConformAfterRuleChange
```

Validation order (all pure, first failure → `ActionRefused` or `ActionDiscarded`, no state
change):

1. `Approved`: `approval.accepts(action, current_cycle)` else refused `not_bound`; unknown type
   → refused `unknown_action`.
2. Entry while any halt active → refused `halted` (FR-026).
3. Entry while position or pending entry exists → discarded `position_exists` (FR-005).
4. Entry in event cycle / while halted → discarded `entries_not_permitted_in_event_cycle` /
   `entries_not_permitted_while_halted`. Checks 3–7 are first run by the cycle runner against
   the published position snapshot **before** policy evaluation (result stored in the Decision
   Record `discard`, outcome `no_action`); the Executor re-runs them against live state and
   records any late failure as `execution/action_discarded`.
5. Position action with no position → discarded `no_position`.
6. Exit quantity > `base_held − base_committed` → discarded `exceeds_held` with requested/held
   (never clipped, FR-021).
7. Stop adjust ≤ current stop or ≥ bid → discarded `stop_not_tighter` (RP-3.4).
8. Conform to rules (FR-025); cash check for entries (FR-007) → discarded
   `insufficient_cash` / `nonconforming`.

## 6. MonitorState (`monitor.rs`)

| Field | Notes |
|---|---|
| `cycle_reference_bid: Option<Decimal>` | Set by `CycleStarted { bid }`; reset on event trigger. |
| `cycle_running: bool` | From `CycleStarted`/`CycleEnded`. |
| `event_move: Decimal` | Fraction, 0.01–0.10. |
| `stale: bool` | No evaluation on quotes while stale; next closed candle evaluated by full range. |
| `last_supervision_at` | For the 60 s check. |

Monitor step outputs a list of `MonitorEffect`: `ApplyFill`, `CancelOrder`, `PlaceOrder`
(system rule), `ClosePosition`, `TriggerEventCycle`, `Halt`, `RecordCorrection`. The task
applies them in order, each with record-before-act.

Per-tick evaluation order (pessimistic, EC-3.6): stop → target → pending partial-exit sells
(cancelled if now exceed held) → entry.

## 7. Configuration additions (`config/resolve.rs`)

| Key | CLI | Env | Default | Bounds | Error |
|---|---|---|---|---|---|
| `slippage` | `--slippage` | `ACTRADER_SLIPPAGE` | `0.1%` | `0 ≤ x < 5%` | names `slippage` |
| `event_move` | `--event-move` | `ACTRADER_EVENT_MOVE` | `3%` | `1% ≤ x ≤ 10%` | names `event_move` |

## 8. Instance Risk State changes (`policy/risk_state.rs`, sidecar format 1 → 2)

`OpenPosition` gains `average_entry`, `target_price: Option`, `opened_at` (all
`#[serde(default)]`, so format-1 files still read). Writer for `position`, `pending_entry`,
`realized_today`, `entries_today` (+1 on first entry fill only, keyed by position id),
`consecutive_losses` (net < 0 → +1; ≥ 0 → 0), `third_loss_closed_at`, `cooldown_until`,
`last_exit_fill_at`, `peak_equity`, `last_mark` becomes `ExecutionTask` (FR-027).

## 9. Paper account sidecar `records/<id>/paper_account.json`

```json
{ "format": 1, "account": { …PaperAccount… }, "position": { …Position… } | null,
  "open_orders": [ …Order… ], "last_event_cycle_at": "…" | null,
  "monitored": true, "unprotected_reason": "…" | null, "trail_seq": 1234 }
```

Derived cache; rebuilt from the trail if missing; `monitored = false` after `actrader stop`
with an open position (spec Clarification). `unprotected_reason` is set to
`trail unwritable — position unprotected` when a protection-path append still fails after its
two retries (spec FR-014) and cleared once a stop for the full position quantity is recorded
again or the position closes; `status` shows it with an action-required message.

## 10. Audit records

- Decision Record **v4** (`audit/record.rs`): v3 + `trigger: "scheduled" | "event"`,
  `event_reference_bid: Option`, `allowed_outcomes`, `discard: Option<Discard>` (pre-policy
  discards only; later execution results are `execution` entries joined by `cycle_id`).
- New envelope kind `execution` (body `v = 1`). Shapes in
  [contracts/trail-entries-v4.md](./contracts/trail-entries-v4.md).
