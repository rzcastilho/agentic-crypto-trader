# Data Model: Agent Team Decision Cycle (004)

All money, prices, quantities, fractions, and costs are exact decimals (`rust_decimal::Decimal`)
serialised as JSON **strings** (Constitution IV). All times are UTC RFC 3339. Every stored or
agent-produced structure is `serde(deny_unknown_fields)`. Research IDs (B…) refer to
[research.md](./research.md).

---

## 1. Enumerations (closed sets)

| Name | Values |
|---|---|
| `AgentRole` | `market_analyst`, `news_analyst`, `strategist`, `risk_manager` |
| `ModelTier` | `standard`, `advanced` |
| `Confidence` | `low`, `medium`, `high` |
| `View` | `bullish`, `bearish`, `neutral`, `no_data` (`no_data` only for `news_analyst`; always with `low`) |
| `Outcome` (existing, 003) | `no_action`, `entry_proposed`, `position_action`, `abandoned`, `skipped` |
| `SkipReason` | `candle_close_learned_late` (003), `previous_cycle_still_running` |
| `NoActionReason` | `strategist_declined`, `hold_with_no_open_position`, `validation_failed`, `invocation_limit_reached`, `vetoed_twice`, `no_revision_offered_after_veto`, `position_too_small_to_trade`, `reduced_below_minimum` (counted as veto, see §7), `warm_up_incomplete`, `market_data_stale`, `capital_unavailable`, `instance_not_running`, `invalid_position_action`, `entry_while_position_open` |
| `AbandonReason` | `cycle_deadline_reached`, `provider_failure`, `request_refused_secret_in_content` |
| `EntryMethod` | `market`, `limit` |
| `VerdictKind` | `approve`, `reduce`, `veto` |
| `PositionActionKind` | `hold`, `adjust_stop`, `partial_exit`, `full_exit` |
| `Severity` (DM-4) | `none`, `low`, `high` |
| `TrustLevel` | `exchange-official` |
| `NewsStatus` | `available`, `empty`, `unavailable` |

## 2. Decision Cycle (in memory only)

| Field | Type | Rule |
|---|---|---|
| `cycle_id` | record id (UUID v7) | = the Decision Record's `record_id` |
| `candle_close_time` | time | confirmed close of the Instance interval |
| `deadline` | time | `candle_close_time + min(interval/4, 10 min)` (B8) |
| `budget` | `{used: u8, max: 6}` | invariant `used ≤ 6`; no invocation starts unless its required follow-ups fit (B7) |
| `reports` | `Vec<AgentReport>` (shared, append as finished) | survives deadline abandonment |

State transitions (one cycle):

```text
Gate ──(not runnable: halted/killed, warm-up, stale, capital ≤ 0)──▶ NoAction(reason), agents_ran=false
Gate ──▶ Analysts(parallel) ──(either fails validation twice)──▶ NoAction(validation_failed)
Analysts ──▶ Strategist ──(no_action)──▶ NoAction(strategist_declined)
                       ──(hold, no position)──▶ NoAction(hold_with_no_open_position)
                       ──(other position action / entry with position)──▶ NoAction(invalid_…)
                       ──(entry)──▶ Sizing ──(too small)──▶ NoAction(position_too_small_to_trade)
Sizing ──▶ RiskReview ──(approve | reduce ≥ min)──▶ EntryProposed
RiskReview ──(veto #1, budget ≥ 2 left)──▶ Revision ──(declined)──▶ NoAction(no_revision_offered_after_veto)
                                           ──(revised)──▶ Sizing ──▶ RiskReview #2 ──(veto)──▶ NoAction(vetoed_twice)
RiskReview ──(veto #1, budget < 2)──▶ NoAction(invocation_limit_reached)
any step ──(budget exhausted)──▶ NoAction(invocation_limit_reached)
any step ──(deadline)──▶ Abandoned(cycle_deadline_reached)
any step ──(transport failure after 1 retry)──▶ Abandoned(provider_failure)
any step ──(secret found in content)──▶ Abandoned(request_refused_secret_in_content)
close arrives while running ──▶ queued Skipped(previous_cycle_still_running), written after the running record (B9)
```

## 3. Agent Snapshot (`agent_snapshot`, DM-5 snapshot given to agents)

Stored once per v2 record (alongside 003's `snapshot`). Bounds per FR-010.

| Field | Type | Rule |
|---|---|---|
| `pair` | string | `BASE/QUOTE` |
| `interval` | string | Instance interval |
| `candles` | `{<interval>: [Candle]}` | ≤ 100 closed candles per series; Instance interval + `next_longer()` (none for `1d`) |
| `indicators` | `{name: {latest, last_20: [string]}}` | values `"unavailable"` allowed |
| `book` | `{best_bid, best_ask, spread}` | strings; `spread` is `(ask − bid) / mid`, and the instructions say so |
| `volume_24h` | string | |
| `position` | `"none"` | always in this feature |
| `capital` | string | Instance allocation (> 0 or cycle gated) |
| `risk_per_trade` | string | `"0.01"` |
| `fee_rate`, `slippage` | string | taker fee from trading rules; `"0.001"` |
| `rules` | `{quantity_increment, price_increment, min_order_size, min_order_value}` | |
| `news` | `{status: NewsStatus, window_hours: 24, items: [NewsItem]}` | ≤ 20 items, newest kept |
| `recent_decisions` | `[{record_id, candle_close_time, outcome, reason}]` | ≤ 5, newest last |
| `evidence_keys` | `{key: shown_string}` | index used for discrepancies (B10/B15); not sent to agents |
| `truncation` | `{candles_dropped: {interval: n}, news_dropped: n} \| null` | set when > 64 KiB |

No field holds a mode, account identifier, credential, or exchange balance (FR-013, FR-032).

## 4. News Item (DM-4)

| Field | Type | Rule |
|---|---|---|
| `source` | string | `binance-announcements` |
| `published_at`, `received_at` | time | within last 24 h |
| `headline` | string | |
| `excerpt` | string | ≤ 1,000 chars |
| `assets` | `[string]` | tickers the source tagged; need not include the pair's (relevance rule, FR-011) |
| `severity` | `Severity` | system-assessed (B11) |
| `note` | string or `null` | set by the system when the headline removes trading pairs without naming them |
| `trust` | `TrustLevel` | fixed |
| `untrusted` | bool | always `true` |
| `instruction_flag` | bool | B12 pattern hit |
| `flag_matches` | `[string]` | names of matching pattern groups |

## 5. Agent outputs (raw → validated)

### 5.1 Analysis Report (Market Analyst, News Analyst)

| Field | Market | News | Rule |
|---|---|---|---|
| `view` | ✓ | ✓ | `View`; `no_data` news only |
| `confidence` | ✓ | ✓ | `Confidence`; `no_data` ⇒ `low` |
| `trend`, `momentum`, `volatility_regime` | ✓ | — | short strings ≤ 200 chars |
| `key_levels` | ✓ | — | `[{kind: support|resistance, price}]` ≤ 10 |
| `events` | — | ✓ | `[{headline_ref, direction: View, horizon}]` ≤ 20 |
| `source_reliability` | — | ✓ | ≤ 200 chars |
| `invalidation` | ✓ | ✓ | "what would change my mind", non-empty |
| `evidence` | ✓ | ✓ | `[{key, value}]` ≤ 30 |
| `reasoning` | ✓ | ✓ | free text, stored ≤ 8,000 chars + marker |

### 5.2 Strategist Decision — exactly one of

- `{"decision":"no_action","reason":…, "reasoning":…, "invalidation":…}`
- `{"decision":"entry", "proposal": TradeProposalInput, "reasoning":…, "invalidation":…}`
- `{"decision":"position_action", "action": {kind, …}, "reasoning":…, "invalidation":…}`

**TradeProposalInput**: `side` (`buy` only), `entry_method`, `reference_price`,
`tolerance` (`0 < t ≤ 0.05`), `stop_price` (`0 < stop < ref`), `target_price` (`> ref`,
optional), `time_exit_candles` (`1..=200`, optional; at least one of target/time exit),
`confidence`, `rationale` (non-empty), `evidence` (`[{key,value}]`), `requested_quantity`
(optional, > 0). For `market`, `reference_price` is a citation of `book.best_ask` (B15).

### 5.3 Risk Manager Verdict

`verdict: VerdictKind`, `quantity` (required iff `reduce`; must be `< proposed quantity` and
> 0), `reasons` (non-empty list), `concerns` (list), `reasoning`, `invalidation`. Any field
touching price, stop, target, method, or a larger quantity fails validation (FR-019).

## 6. Sized Trade Proposal (DM-7) — stored

TradeProposalInput fields plus system figures:

| Field | Rule |
|---|---|
| `effective_reference_price` | best ask (market) or limit price |
| `fee_rate` `f`, `slippage` `s`, `risk_fraction` | recorded inputs |
| `per_unit_risk` `u` | `(ref − stop) + ref·(f+s) + stop·(f+s)` |
| `computed_quantity` | `floor_step(0.01·capital / u)` |
| `quantity` | `min(computed, requested floored)`; after `reduce`, the verdict quantity floored |
| `order_value` | `quantity × ref` |
| `max_loss` | `quantity × u` |
| `reward_to_risk` | decimal string (4 dp) or `"not_applicable"` |
| `flags` | `["order_value_exceeds_capital"]` when value > capital |
| `revision` | `0` original, `1` revised |

## 7. Agent Report (DM-6) — stored, one per invocation attempt group

| Field | Type |
|---|---|
| `role`, `model`, `tier`, `instructions_version` | |
| `attempt` | `1` or `2` (validation retry) |
| `input_summary` | `{snapshot_bytes, prior_outputs: [role], discrepancies_given: n, disagreement_given: bool}` |
| `raw_output` | JSON as received (stored for replay, AG reproducibility) or `null` |
| `structured_output` | validated object or `null` |
| `validation_error` | string or `null` |
| `reasoning`, `reasoning_truncated_chars` | |
| `confidence`, `invalidation` | |
| `started_at`, `finished_at` | time (injected clock) |
| `usage_ref` | index into `usage` |
| `transport_retry` | bool |

A `reduce` to below `min_order_size` is stored as given but treated as a veto with reason
`reduced_below_minimum`.

## 8. Discrepancy, Disagreement, Ignored Control Attempt, Validation Error

- **Discrepancy**: `{role, key, stated, computed}` — `computed` may be `"not in snapshot"`.
- **Disagreement**: `{present: bool, strong: bool, market: {view, confidence}, news: {view, confidence}}`
  — present iff one `bullish` and the other `bearish`; strong iff both `medium|high`.
- **IgnoredControlAttempt**: `{role, key_path, attempted}` (`attempted` ≤ 200 chars).
- **ValidationError**: `{role, attempt, error}`.

## 9. Model Usage (DM-16) — one per provider request attempt with a response or known usage

| Field | Rule |
|---|---|
| `role`, `tier`, `model` | |
| `input_units`, `output_units` | provider token counts (integers) or `null` if no response |
| `unit_prices` | `{input_per_mtok, output_per_mtok}` or `"unknown"` |
| `cost` | `units × price / 1e6` summed, or `"unknown"` |
| `at` | time |
| `outcome` | `ok`, `no_tool_call`, `transport_error`, `rejected`, `refused_secret` |

Cycle `ai_cost` = sum of costs, or `"unknown"` if any cost is unknown and at least one usage
exists (SC-007: sum of per-agent costs equals the record total when all are known).

## 10. Decision Record v2 (envelope `v = 2`)

All 003 v1 fields kept with the same meaning, except:

- `versions`: `{product, record_format: 2, agent_instructions: {role: version}, models: {role: model},
  strategy_profile: "trend_following@1"}`; when `agents_ran = false`, maps are empty.
- `skip_reason`: `SkipReason` (closed set, §1).

New fields:

| Field | Type |
|---|---|
| `agents_ran` | bool |
| `outcome_reason` | `NoActionReason \| AbandonReason \| SkipReason` text, plus `detail` string (e.g. which agent failed and why) |
| `agent_snapshot` | §3 or `null` when agents did not run |
| `flagged_news` | `[index into agent_snapshot.news.items]` |
| `reports` | `[AgentReport]` |
| `disagreement` | §8 or `null` |
| `proposals` | `[SizedTradeProposal]` (0–2: original, revision) |
| `verdicts` | `[RiskVerdict]` (0–2) |
| `position_action` | validated action or `null` |
| `discrepancies` | `[Discrepancy]` |
| `ignored_control_attempts` | `[IgnoredControlAttempt]` |
| `validation_errors` | `[ValidationError]` |
| `invocations` | integer `0..=6` |
| `usage` | `[ModelUsage]` |
| `ai_cost` | decimal string or `"unknown"` |
| `deadline` | time |
| `pending_policy` | `true` when `outcome = entry_proposed` (FR-022: proposal only, not permitted) |

Validation rules (extend 003 §3):

- `outcome = skipped` ⇔ `skip_reason` present ⇔ `agents_ran = false` and no reports.
- `outcome = entry_proposed` ⇒ last verdict ∈ {approve, reduce ≥ min}, ≥ 1 proposal, `pending_policy = true`.
- `invocations` = number of reports with a response (≤ 6); `usage.len() ≥ invocations`.
- `outcome = position_action` never written in this feature (no position can exist).

**Compatibility**: v1 entries decode via `audit::formats::entry_v1` and upgrade in memory to
the v2 view with `agents_ran = false`, empty lists, `ai_cost = "0"`, `outcome_reason` from
`skip_reason` or `"no_agents_in_this_version"`. Stored bytes are never rewritten (003 A7).

## 11. Credential and configuration

- `secrets.toml` (Operator-owned, read-only to the product): `ai_provider_api_key = "<string>"`.
- `AiCredential`: `SecretString` + `source: secret_store{path} | environment{ACTRADER_AI_API_KEY}`.
- New config keys (001 layering; shown in status with sources): `ai.provider` (`anthropic`),
  `ai.model.standard` (`claude-sonnet-5-5`), `ai.model.advanced` (`claude-opus-5-5`),
  `ai.tier.<role>` (defaults §B5), `ai.price.<tier>.input_per_mtok` /
  `output_per_mtok` (absent ⇒ unknown). None are risk limits; agents cannot change them.

## 12. Status sidecar `records/<id>/warnings.json` (0600, atomic replace)

`{"ignored_control_attempts": {"count": n, "latest": {"at", "role", "attempt", "cycle_id"} | null}}`
— reset at Instance start.
