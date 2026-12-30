# Data Model: Settings, Limits, and Strategy Profiles (011)

Types are Rust, in `crates/actrader/src/`. All money and limit values are `rust_decimal::Decimal`;
all times `time::OffsetDateTime` in UTC from the injected `Clock`. "Existing" marks a type this
feature extends rather than creates. Decisions referenced as R# are in [research.md](./research.md).

## 1. LimitSpec / Limit Bounds (existing, `config/limits.rs`)

Unchanged table `LIMITS: [LimitSpec; 13]`. This feature exposes the **ten per-Instance** keys
on the settings page and in saved profiles:

| key (file / form) | unit | tightest | default | loosest | precision | looser when |
|---|---|---|---|---|---|---|
| `risk_per_trade` | % | 0.1 | 1 | 2 | ≤2 dp | higher |
| `position_value_cap` | % | 10 | 100 | 100 | ≤2 dp | higher |
| `min_reward_to_risk` | ratio | 3.0 | 1.5 | 1.0 | ≤2 dp | **lower** |
| `liquidity_fraction` | % | 0.1 | 1 | 5 | ≤2 dp | higher |
| `entries_per_day` | count | 1 | 4 | 12 | integer | higher |
| `instance_daily_loss` | % | 1 | 3 | 5 | ≤2 dp | higher |
| `instance_drawdown` | % | 3 | 8 | 15 | ≤2 dp | higher |
| `spread_limit` | % | 0.05 | 0.2 | 1 | ≤2 dp | higher |
| `placement_window` | s | 10 | 60 | 120 | integer | higher |
| `approval_expiry` | min | 1 | min(30, interval) | interval (≤1440) | integer | higher |

`pair_exposure`, `account_daily_loss`, `account_drawdown` stay in the table, resolved and
enforced as today, but are **not** on the page and not in a page-saved profile (FR-002).

New pure functions:

- `pub const INSTANCE_KEYS: [LimitKey; 10]`.
- `fn bounds_for(key, interval) -> (tightest, default, loosest)` — interval-adjusted for
  `approval_expiry`.
- `fn parse_form(key, text: &str) -> Result<LimitValue, FormError>` — number only, rejects
  empty / non-number / negative / exponent / scale above precision (FR-007).
- `fn check_bounds(key, value, interval) -> Result<(), BoundRefusal>` — inclusive.
- `fn direction(key, in_force, new) -> ChangeKind` (R4).

`ChangeKind = Loosen | Tighten | Unchanged`.

## 2. StrategyProfile (new, `agents/strategy_profiles/mod.rs`)

```text
enum StrategyProfile { TrendFollowing (default), MeanReversion, Breakout, Discretionary }
enum Style { TrendFollowing, MeanReversion, Breakout }          // discretionary's choices
struct StrategyProfileContent {
    profile: StrategyProfile,
    name: &'static str,          // "trend_following" … (file / form key)
    label: &'static str,         // "Trend following"
    version: u32,                // 1 for all four at ship
    summary: &'static str,       // one-line plain language (page)
    description: &'static str,   // full style text given to the Strategist (include_str!)
    parameters: &'static [(&'static str, &'static str)], // read-only, shown on the page
}
fn id(&self) -> String           // "breakout@1"
```

Validation: a name outside the four → `ValueError` naming `strategy_profile`, the source, and the
four names (US4-AS8). Content is compile-time; never Operator-editable (FR-023).

## 3. StrategyChoice (new, carried on records)

```text
struct StrategyChoice { profile: StrategyProfile, version: u32, chosen_style: Option<Style> }
```

Invariant: `chosen_style.is_some() ⇔ profile == Discretionary` (on Decision Records of cycles
whose Strategist answered validly; a cycle that ended before the Strategist answered carries
`None`). Carried on Decision Record v8, order and trade execution entries v8 (FR-026).

## 4. Setting / SettingKey (new, `config/settings.rs`)

```text
enum SettingKey { Limit(LimitKey), StrategyProfile, Tier(AgentRole) }   // 10 + 1 + 4 = 15
enum SettingValue { Limit(Decimal), Strategy(StrategyProfile), Tier(ModelTier) }
```

Form keys: limit name, `strategy_profile`, `tier.market_analyst` … `tier.risk_manager`.
The autonomy threshold is **displayed** from the 009 `ThresholdState` with its own control; it is
not a `SettingKey` (spec clarification).

## 5. SettingsInForce (new, immutable snapshot)

```text
struct SettingsInForce {
    limits: BTreeMap<LimitKey, Sourced<Decimal>>,   // all 13; page shows 10
    strategy: Sourced<StrategyProfile>,
    tiers: BTreeMap<AgentRole, Sourced<ModelTier>>,
    in_force_from: OffsetDateTime,                   // start time or last promotion
}
fn policy_limits(&self) -> PolicyLimits             // replaces PolicyLimits::from_resolved at runtime
```

`Source` (existing, `config/mod.rs`) gains `Operator { at: OffsetDateTime }`, label
`Operator, dashboard (2026-12-30 10:15 UTC)`.

Published by the desk through `watch::Sender<Arc<SettingsInForce>>`. A cycle clones the `Arc`
at start and uses only it (FR-011). Between-cycle consumers (risk-state halts, approval request
creation, entry creation) borrow the current value. Never contains a pending value.

## 6. SettingsBook (new, owned by the control desk)

```text
struct SettingsBook {
    in_force: Arc<SettingsInForce>,
    pending: BTreeMap<SettingKey, PendingChange>,    // ≤ 1 per key
    promote_at: Option<OffsetDateTime>,              // next candle close after first pending change
    outcomes: HashMap<Uuid /*request_id*/, SettingsAnswer>, // idempotency, Instance lifetime
}
struct PendingChange { value: SettingValue, action_id: Uuid, changed_at: OffsetDateTime }
```

### State transitions (per setting)

```text
            change(new ≠ in_force, valid)          promote (cycle start | candle close)
 InForce ─────────────────────────────▶ Pending ─────────────────────────────▶ InForce(new)
   ▲                                     │  │
   │      change(new == in_force)        │  │ change(new' ≠ in_force) → replaces pending
   └─────────── cancels pending ◀────────┘  └──────────────────────────▶ Pending(new')
                                         │
                                         └─ Instance stops ─▶ "never took effect" (read-only view)
```

Rules:

- `change(new == in_force)` with no pending → outcome `no_change`, recorded.
- `change(new == in_force)` with pending → outcome `cancelled_pending`, recorded.
- Loosen test and confirmation always vs `in_force` (FR-014).
- A confirmation token is bound to `(key, in_force value, new value)`; mismatch at apply →
  outcome `refused`, reason `stale`, with the current in-force value (FR-017).
- Promotion: all pending keys at once; one `settings_promoted` trail entry listing action ids
  and `in_force_from`; then `watch` publishes and the lifecycle snapshot is persisted.
- The lifecycle snapshot is also persisted on every change of the pending set (created,
  replaced, cancelled) and holds pending values and `promote_at`; it is the source of `status`
  pending rows and of the read-only "never took effect" view.
- No transition changes `InstanceState`, a halt, or a kill (FR-015).

## 7. LooseningConfirmation / Consequence (new, `control/consequence.rs`)

```text
struct ConsequenceFigures {
    quote_asset: String, allocation: Decimal,
    capital: Decimal,              // allocation − net realised losses, ≤ allocation
    capital_day_start: Decimal,    // capital at start of current UTC day
    peak_equity: Decimal,
    loss_today: Decimal, drawdown_now: Decimal, entries_today: u32,
    last_price: Option<Decimal>, avg_traded_value_per_interval: Option<Decimal>,
    interval: Interval,
}
struct Consequence {
    old_amount: Option<Decimal>, new_amount: Decimal, // quote currency, rounded down
    text: String,                                     // the exact text shown and recorded
    floor_rule: String,                               // "the daily loss limit still halts …"
    figures_used: Vec<(String, String)>,              // label → value, shown and recorded
    warnings: Vec<String>,                            // e.g. already beyond new limit
}
```

Per-limit formula (spec clarification): risk per trade `pct × capital`; position cap
`pct × capital`; daily loss `pct × capital_day_start`; drawdown `pct × peak_equity`; reward-to-risk
`ratio × (risk_per_trade × capital)`; liquidity `pct × avg_traded_value` (fallback: largest by
cap); entries `n × risk_per_trade × capital` capped note by daily loss; spread `pct × largest
order value`; placement window `largest position value` for `n` s; approval expiry `min(next
close, n min)` and largest order value. Example: capital 500 USDT, 3 % → 5 % → "15 USDT → 25 USDT".

Tightening warnings: `loss_today ≥ new daily-loss amount`, `drawdown_now ≥ new drawdown amount`,
`entries_today ≥ new entries_per_day` → warning text shown before apply (FR-015).

## 8. ConfigurationProfile (existing file, extended)

```text
struct ProfileName(String)   // [A-Za-z0-9_-]{1,40}, case-sensitive (changed from [a-z0-9_-]{1,64})
file: <config dir>/profiles/<name>.toml, mode 0600, written temp+rename
```

Names are compared exactly, but because the file system may ignore letter case (macOS APFS
default), lookup matches names exactly by listing the directory, and saving a name that differs
only in case from an existing file is treated as that existing profile (overwrite confirmation
naming the existing name); two profiles differing only in case cannot both exist.

May be partial and may hold anything 001 accepts (mode, exchange, allocation, port, limits,
`[ai]`, slippage, event_move) plus new `strategy_profile`. A page-saved profile contains exactly
the ten limits, `strategy_profile`, and `[ai.tier]` for the four roles. See
[contracts/config-profile-file.md](./contracts/config-profile-file.md).

`SaveProfile { name, values: in_force ⊕ pending, overwrite_confirmed: bool }` — overwrite
confirmation restates old file values, new values, and keys the old file held that will drop.

## 9. OperatorActionEntry (existing, body v1 → v2)

Adds (see [contracts/trail-entries-v8.md](./contracts/trail-entries-v8.md)):

```text
action_type += limit_change | strategy_profile_change | model_tier_change
             | config_profile_saved | config_profile_overwritten | config_profile_deleted
             | settings_promoted                                  // status progression
outcome     += pending | cancelled_pending
settings: Option<SettingsChange>
struct SettingsChange {
    setting: String,                 // form key
    previous: String, new: String,   // display notation ("1%", "breakout@1", "advanced")
    in_force_before: String,         // value in force when judged (differs from previous if pending replaced)
    kind: loosen | tighten | unchanged | refused,
    bound: Option<String>,           // the violated bound, for refused
    figures_used: Vec<(String,String)>,
    profile: Option<String>,         // profile name for config_profile_*
    profile_values: Option<Map>,     // values saved / old values on overwrite
    promoted: Option<{ action_ids: Vec<Uuid>, in_force_from }>,
}
```

Not recorded: malformed form input (form error only), dismissed confirmations.

## 10. DecisionRecord (existing, v7 → v8)

- `versions.strategy_profile`: any shipped `name@version` (was fixed `trend_following@1`).
- New `strategy_choice: StrategyChoice` (absent in v1–v7 → `trend_following@1`, no style).
- `config` map (existing `{key: {value, source}}`) now always contains the ten limits,
  `strategy_profile`, and `tier.<role>`, from the snapshot the cycle started with (FR-029).
- `agent_reports[*]` already hold model per role; tier added if absent.

## 11. Execution entries (existing, v8)

`order_submitted` / trade-closed entries gain `strategy: StrategyChoice` (optional field; absent
in v1–v7 read as `trend_following@1`).

## 12. Relationships

```text
ResolvedConfig (start) ──▶ SettingsInForce₀ ──(desk promotion)──▶ SettingsInForceₙ
                                   │                                     │
                     cycle snapshot│                                     │ watch
                                   ▼                                     ▼
              DecisionRecord.config + strategy_choice      PolicyLimits / monitor / approval
SettingsBook ── records ──▶ OperatorActionEntry (trail, append-only)
SettingsBook ── save ──▶ ConfigurationProfile file ──(next start)──▶ ResolvedConfig
```
