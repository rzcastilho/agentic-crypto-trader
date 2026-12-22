# Trail Contract: Decision Record v4 and `execution` entries

Extends 003 (envelope, hash chain), 004 (decision v2), 005 (decision v3, `risk_event`).
Envelope fields (`seq`, `prev_hash`, `hash`, `kind`, `at`, `instance_id`, `body`) are unchanged.

## Decision Record v4 (`kind = "decision"`, `body.v = 4`)

v3 body plus:

| Field | Type | Rule |
|---|---|---|
| `trigger` | `"scheduled"` \| `"event"` | Event cycles from FR-023. |
| `event_reference_bid` | string \| null | Price recorded at the previous cycle's start (event only). |
| `allowed_outcomes` | `"all"` \| `"position_actions_only"` | `position_actions_only` for event cycles and Halted-with-position cycles. |
| `discard` | object \| null | Set when the outcome was discarded **before** policy evaluation (the record is written before any approval exists, so order creation and Executor refusals cannot be known here): `{ "reason": …, "requested": … \| null, "held": … \| null, "original_decision": "entry" \| "position_action" }`; the cycle's outcome is then `no_action`. Order creation, Executor refusals, and "entry not filled" are appended later as `execution` entries carrying this record's `cycle_id`; `record show` joins them to the cycle (records are never edited). |

Read-time upgrade: v1–v3 → v4 with `trigger = "scheduled"`, `event_reference_bid = null`,
`allowed_outcomes = "all"`, `discard = null`. Writers emit v4 only.
`audit::RECORD_FORMAT_VERSION` becomes 4.

Discard reasons (closed set; Decision Record `discard` or `execution/action_discarded`):
`exceeds_held`, `stop_not_tighter`, `no_position`, `position_exists`,
`entries_not_permitted_in_event_cycle`, `entries_not_permitted_while_halted` (pre-policy, in the
record); `insufficient_cash`, `nonconforming` (at execution, in `action_discarded`).
Refusal reasons (`execution/action_refused` only): `not_bound`, `unknown_action`, `halted`.

## `execution` entry (`kind = "execution"`, `body.v = 1`)

Common body fields: `v`, `event`, `position_id` (nullable), `cycle_id` (nullable),
`origin` (`{"decision": {"cycle_id", "record_seq"}}` or `{"system_rule": "<rule>"}`).

| `event` | Extra fields | Written |
|---|---|---|
| `account_opened` | `quote_asset`, `base_asset`, `allocation`, `slippage`, `event_move` | Once, at start. |
| `order_request` | full Order (status `pending_submission`), `operation` (`place`\|`cancel`\|`replace`) | **Before** the venue call (FR-014). |
| `order_update` | `client_id`, `status`, `reason` (nullable), `at` | After the venue call; every status change. |
| `fill` | full Fill (data-model §3) | Appended before the resulting account/position state is published (sidecar, risk state, status). |
| `position_opened` | Position snapshot | First entry fill. |
| `position_changed` | `quantity`, `stop_price`, `target_price`, `why` (`entry_fill`, `partial_exit`, `stop_tightened`, `entry_window_closed`, `entry_not_filled`) | |
| `position_closed` | `exit_type`, `gross_result`, `fees_quote`, `net_result`, `gap_risk_quote`, `dust_quantity`, `closed_at` | |
| `protection_corrected` | `found` (`missing`\|`size_mismatch`\|`nonconforming`), `old_quantity`, `new_quantity` | FR-018 / FR-025. |
| `action_refused` | `action` (canonical), `reason` | FR-002. |
| `action_discarded` | `action`, `reason`, `requested`, `held` | FR-021. |
| `monitoring_stopped` | `position_id`, `quantity`, `stop_price` | On `actrader stop` with a position open. |

Ordering guarantee: for one order the sequence is `order_request` < `order_update(open)` <
`fill`* < `order_update(filled|cancelled)`. A stop fill's entries precede any cancel of a
pending partial exit triggered by it (EC-3.6).

## `verify`

`verify` accepts `execution` v1 and decision v4; unknown `event` values are a format error;
chain rules unchanged. Committed fixture: `tests/fixtures/audit/trail-v1-v2-v3-v4/`.
