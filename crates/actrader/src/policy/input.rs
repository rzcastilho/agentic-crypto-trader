//! Evaluation inputs: the action, proposal figures, limits in force and health inputs.
//!
//! Pure data and constructors only. Every input arrives as a plain value, money is `Decimal`, and
//! a missing health input is `None` rather than a guess.

use std::collections::BTreeMap;
use std::time::Duration;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use super::risk_state::InstanceRiskState;
use crate::config::limits::LimitKey;
use crate::domain::interval::Interval;

/// `Decimal` as a JSON string, so records never go through a float.
pub mod decimal {
    use rust_decimal::Decimal;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Decimal, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(value)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Decimal, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// `Option<Decimal>` as a JSON string or null.
pub mod decimal_opt {
    use rust_decimal::Decimal;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Decimal>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(v) => s.collect_str(v),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Decimal>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|t| t.parse().map_err(serde::de::Error::custom))
            .transpose()
    }
}

/// The kind of action under evaluation. `Unknown` carries the unrecognised name and is evaluated
/// as an entry, so it is rejected by `action-type-known`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum ActionType {
    Entry,
    PartialExit,
    FullExit,
    StopAdjust,
    /// The Operator closes the whole position (feature 010); the evaluation phase is
    /// `operator_action`.
    ManualClose,
    /// The Operator cancels a resting entry order (feature 010).
    CancelEntry,
    /// The Operator tightens the stop to `stop_price` (feature 010).
    TightenStop,
    /// The kill switch cancels an order or an Approval Request (feature 010).
    KillCancel,
    /// The kill switch sells `quantity` of the position (feature 010); phase `kill_switch`.
    KillSell,
    /// Re-places the stop at `stop_price` and the target at `target_price` for `quantity`, after
    /// a failed kill or close sale (feature 010). `quantity` is never above the remaining
    /// position.
    RestoreProtection,
    Unknown(String),
}

impl ActionType {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Entry => "entry",
            Self::PartialExit => "partial_exit",
            Self::FullExit => "full_exit",
            Self::StopAdjust => "stop_adjust",
            Self::ManualClose => "manual_close",
            Self::CancelEntry => "cancel_entry",
            Self::TightenStop => "tighten_stop",
            Self::KillCancel => "kill_cancel",
            Self::KillSell => "kill_sell",
            Self::RestoreProtection => "restore_protection",
            Self::Unknown(name) => name,
        }
    }

    pub fn class(&self) -> ActionClass {
        match self {
            Self::PartialExit
            | Self::FullExit
            | Self::StopAdjust
            | Self::ManualClose
            | Self::CancelEntry
            | Self::TightenStop
            | Self::KillCancel
            | Self::KillSell
            | Self::RestoreProtection => ActionClass::Reducing,
            Self::Entry | Self::Unknown(_) => ActionClass::Entry,
        }
    }
}

impl From<String> for ActionType {
    fn from(name: String) -> Self {
        match name.as_str() {
            "entry" => Self::Entry,
            "partial_exit" => Self::PartialExit,
            "full_exit" => Self::FullExit,
            "stop_adjust" => Self::StopAdjust,
            "manual_close" => Self::ManualClose,
            "cancel_entry" => Self::CancelEntry,
            "tighten_stop" => Self::TightenStop,
            "kill_cancel" => Self::KillCancel,
            "kill_sell" => Self::KillSell,
            "restore_protection" => Self::RestoreProtection,
            _ => Self::Unknown(name),
        }
    }
}

impl From<ActionType> for String {
    fn from(value: ActionType) -> Self {
        value.as_str().to_owned()
    }
}

/// Which rule set applies: entries (and unknown types) get every rule, reducing actions only the
/// exchange-constraint rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionClass {
    Entry,
    Reducing,
}

/// How an entry order is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderMethod {
    Limit,
    Market,
}

/// The sizing figures attached to an entry proposal. Plain decimals: the engine recomputes them
/// and uses these only for the `figures-consistent` comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalFigures {
    #[serde(with = "decimal")]
    pub per_unit_risk: Decimal,
    #[serde(with = "decimal")]
    pub max_loss: Decimal,
    #[serde(with = "decimal")]
    pub order_value: Decimal,
    /// `None` when the proposal has no target.
    #[serde(with = "decimal_opt")]
    pub reward_to_risk: Option<Decimal>,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
}

/// What is being evaluated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    #[serde(rename = "type")]
    pub action_type: ActionType,
    /// Entries only.
    pub method: Option<OrderMethod>,
    #[serde(with = "decimal_opt")]
    pub reference_price: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub stop_price: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub target_price: Option<Decimal>,
    /// The proposal's entry tolerance, as a fraction.
    #[serde(with = "decimal_opt")]
    pub tolerance: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub quantity: Option<Decimal>,
    pub proposal_figures: Option<ProposalFigures>,
}

impl Action {
    pub fn class(&self) -> ActionClass {
        self.action_type.class()
    }
}

/// The evaluation phase. `ReCheckOnApproval` is the re-evaluation of a parked entry when the
/// Operator approves it (feature 009); it appears only in `approval` trail entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Initial,
    ReCheckOnApproval,
    /// An Operator control outside a candle cycle: manual close, cancel entry, tighten stop
    /// (feature 010).
    OperatorAction,
    /// The kill switch's own actions: cancels, sales and re-protection (feature 010).
    KillSwitch,
}

/// The subset of the exchange's trading rules the engine reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExchangeRules {
    #[serde(with = "decimal")]
    pub min_quantity: Decimal,
    #[serde(with = "decimal")]
    pub quantity_increment: Decimal,
    #[serde(with = "decimal")]
    pub min_order_value: Decimal,
    /// Taker fee as a fraction (`0.001` is 0.1 %).
    #[serde(with = "decimal")]
    pub taker_fee: Decimal,
}

/// Market and system health readings. `None` means the input is unavailable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthInputs {
    #[serde(with = "decimal_opt")]
    pub best_bid: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub best_ask: Option<Decimal>,
    /// Relative spread as a fraction of the mid price.
    #[serde(with = "decimal_opt")]
    pub spread: Option<Decimal>,
    pub book_age: Option<Duration>,
    pub candle_missed: Option<bool>,
    pub clock_offset_ms: Option<i64>,
    pub pair_trading: Option<bool>,
    #[serde(with = "decimal_opt")]
    pub atr14: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub latest_true_range: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub atr14_prior: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub avg_traded_value_20: Option<Decimal>,
    pub records_writable: Option<bool>,
}

/// The eight configurable limits in force. Percent values are stored as the percent number
/// (`1` is 1 %), as in `config::limits`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyLimits {
    #[serde(with = "decimal")]
    pub risk_per_trade: Decimal,
    #[serde(with = "decimal")]
    pub position_value_cap: Decimal,
    #[serde(with = "decimal")]
    pub min_reward_to_risk: Decimal,
    #[serde(with = "decimal")]
    pub liquidity_fraction: Decimal,
    pub entries_per_day: u32,
    #[serde(with = "decimal")]
    pub instance_daily_loss: Decimal,
    #[serde(with = "decimal")]
    pub instance_drawdown: Decimal,
    #[serde(with = "decimal")]
    pub spread_limit: Decimal,
}

impl PolicyLimits {
    /// The eight limits from a table of values, one per key (`value_of` returns the value in
    /// force). `PolicyLimits::from_resolved` in `config::resolve` feeds it the resolved
    /// configuration, so this module stays free of config parsing.
    pub fn from_values(value_of: impl Fn(LimitKey) -> Decimal) -> Self {
        Self {
            risk_per_trade: value_of(LimitKey::RiskPerTrade),
            position_value_cap: value_of(LimitKey::PositionValueCap),
            min_reward_to_risk: value_of(LimitKey::MinRewardToRisk),
            liquidity_fraction: value_of(LimitKey::LiquidityFraction),
            entries_per_day: value_of(LimitKey::EntriesPerDay)
                .trunc()
                .to_u32()
                .unwrap_or(0),
            instance_daily_loss: value_of(LimitKey::InstanceDailyLoss),
            instance_drawdown: value_of(LimitKey::InstanceDrawdown),
            spread_limit: value_of(LimitKey::SpreadLimit),
        }
    }

    /// The "limits in force" map copied into every evaluation: every key once, values as strings,
    /// sorted by key so serialization is byte-identical across calls.
    pub fn limits_map(&self) -> BTreeMap<String, String> {
        let entries = [
            (LimitKey::RiskPerTrade, self.risk_per_trade),
            (LimitKey::PositionValueCap, self.position_value_cap),
            (LimitKey::MinRewardToRisk, self.min_reward_to_risk),
            (LimitKey::LiquidityFraction, self.liquidity_fraction),
            (LimitKey::EntriesPerDay, Decimal::from(self.entries_per_day)),
            (LimitKey::InstanceDailyLoss, self.instance_daily_loss),
            (LimitKey::InstanceDrawdown, self.instance_drawdown),
            (LimitKey::SpreadLimit, self.spread_limit),
        ];
        entries
            .into_iter()
            .map(|(key, value)| (key.key().to_owned(), value.normalize().to_string()))
            .collect()
    }
}

/// Everything an evaluation reads. The engine reads no clock: `evaluated_at` is injected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationInput {
    /// The Decision Record id of the current cycle.
    pub cycle_id: Uuid,
    pub phase: Phase,
    #[serde(with = "time::serde::rfc3339")]
    pub evaluated_at: OffsetDateTime,
    pub action: Action,
    pub limits: PolicyLimits,
    pub rules: ExchangeRules,
    pub health: HealthInputs,
    /// Already assessed for `evaluated_at`.
    pub risk: InstanceRiskState,
    pub interval: Interval,
}
