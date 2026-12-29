//! The fixed rule table: stable rule ids, their order, the entry and reducing splits and the
//! built-in constants.
//!
//! Pure: each rule is a function of its inputs alone, with no time source, file or network access.

use std::time::Duration;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::RuleResult;
use super::explain;
use super::figures::{self, Exposure, RecomputeError};
use super::input::{ActionClass, ActionType, EvaluationInput, OrderMethod};
use crate::domain::interval::Interval;

const fn d(num: u32, scale: u32) -> Decimal {
    Decimal::from_parts(num, 0, 0, false, scale)
}

/// Stop distance, in multiples of ATR14: inclusive lower bound.
pub const STOP_DISTANCE_MIN: Decimal = d(5, 1);
/// Stop distance, in multiples of ATR14: inclusive upper bound.
pub const STOP_DISTANCE_MAX: Decimal = d(4, 0);
/// Fee viability: the gain at the target must be at least this multiple of the round-trip fees.
pub const FEE_VIABILITY_MIN: Decimal = d(3, 0);
/// The bid and ask must be no older than this.
pub const BOOK_AGE_MAX: Duration = Duration::from_secs(10);
/// Largest allowed absolute offset between the local and the exchange clock.
pub const CLOCK_OFFSET_MAX_MS: i64 = 1_000;
/// Entries are blocked once this many consecutive AI cycles have failed.
pub const AI_FAILURE_STREAK_LIMIT: u32 = 3;
/// Latest true range over the prior ATR(14) must not exceed this.
pub const VOLATILITY_MAX: Decimal = d(4, 0);
/// The ask may drift from the reference price by at most this fraction (0.5 %).
pub const PRICE_MOVE_CAP: Decimal = d(5, 3);
/// Slippage allowance applied when sizing (0.1 %).
pub const SLIPPAGE_ALLOWANCE: Decimal = d(1, 3);
/// Slippage allowance for a market entry (0.1 %).
pub const MARKET_ENTRY_SLIPPAGE: Decimal = d(1, 3);
/// Minimum gap between an exit fill and the next entry, in intervals.
pub const EXIT_GAP_INTERVALS: u32 = 1;
/// Consecutive losses that start the cooldown.
pub const COOLDOWN_LOSS_COUNT: u32 = 3;
/// The cooldown is the longer of this many intervals and [`COOLDOWN_MIN`].
pub const COOLDOWN_INTERVALS: u32 = 12;
/// Floor of the cooldown: 24 hours.
pub const COOLDOWN_MIN: Duration = Duration::from_secs(24 * 60 * 60);

/// The cooldown after the third consecutive loss: `max(12 × interval, 24 h)`.
pub fn cooldown_duration(interval: Interval) -> Duration {
    (interval.duration() * COOLDOWN_INTERVALS).max(COOLDOWN_MIN)
}

/// The minimum gap between an exit fill and the next entry.
pub fn exit_gap(interval: Interval) -> Duration {
    interval.duration() * EXIT_GAP_INTERVALS
}

/// A rule id. The ids are stable record values; the declaration order is the evaluation order
/// within each class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuleId {
    // Entry class, in evaluation order.
    ActionTypeKnown,
    NoActiveHalt,
    StopPresent,
    FiguresConsistent,
    RiskPerTrade,
    PositionValue,
    RewardToRisk,
    FeeViability,
    Liquidity,
    StopDistance,
    OnePosition,
    EntriesPerDay,
    ExitGap,
    LossCooldown,
    MarketEntrySlippage,
    DataFresh,
    Spread,
    ClockOffset,
    AiHealthy,
    Volatility,
    PriceMove,
    PairTrading,
    RecordsWritable,
    // Reducing class, in evaluation order.
    ExitWithinHeld,
    ExitMinQuantity,
    ExitMinValue,
    ExitQuantityIncrement,
    StopTightensOnly,
    StopBelowBid,
}

const ENTRY_RULES: [RuleId; 23] = [
    RuleId::ActionTypeKnown,
    RuleId::NoActiveHalt,
    RuleId::StopPresent,
    RuleId::FiguresConsistent,
    RuleId::RiskPerTrade,
    RuleId::PositionValue,
    RuleId::RewardToRisk,
    RuleId::FeeViability,
    RuleId::Liquidity,
    RuleId::StopDistance,
    RuleId::OnePosition,
    RuleId::EntriesPerDay,
    RuleId::ExitGap,
    RuleId::LossCooldown,
    RuleId::MarketEntrySlippage,
    RuleId::DataFresh,
    RuleId::Spread,
    RuleId::ClockOffset,
    RuleId::AiHealthy,
    RuleId::Volatility,
    RuleId::PriceMove,
    RuleId::PairTrading,
    RuleId::RecordsWritable,
];

const REDUCING_RULES: [RuleId; 6] = [
    RuleId::ExitWithinHeld,
    RuleId::ExitMinQuantity,
    RuleId::ExitMinValue,
    RuleId::ExitQuantityIncrement,
    RuleId::StopTightensOnly,
    RuleId::StopBelowBid,
];

/// The 23 entry-class rules, in evaluation order.
pub fn entry_rules() -> &'static [RuleId] {
    &ENTRY_RULES
}

/// The 6 reducing-class rules, in evaluation order. A partial or full exit runs the first four and
/// a stop adjustment the last two (see [`reducing_rules_for`]).
pub fn reducing_rules() -> &'static [RuleId] {
    &REDUCING_RULES
}

impl RuleId {
    /// The id as stored in records.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ActionTypeKnown => "action-type-known",
            Self::NoActiveHalt => "no-active-halt",
            Self::StopPresent => "stop-present",
            Self::FiguresConsistent => "figures-consistent",
            Self::RiskPerTrade => "risk-per-trade",
            Self::PositionValue => "position-value",
            Self::RewardToRisk => "reward-to-risk",
            Self::FeeViability => "fee-viability",
            Self::Liquidity => "liquidity",
            Self::StopDistance => "stop-distance",
            Self::OnePosition => "one-position",
            Self::EntriesPerDay => "entries-per-day",
            Self::ExitGap => "exit-gap",
            Self::LossCooldown => "loss-cooldown",
            Self::MarketEntrySlippage => "market-entry-slippage",
            Self::DataFresh => "data-fresh",
            Self::Spread => "spread",
            Self::ClockOffset => "clock-offset",
            Self::AiHealthy => "ai-healthy",
            Self::Volatility => "volatility",
            Self::PriceMove => "price-move",
            Self::PairTrading => "pair-trading",
            Self::RecordsWritable => "records-writable",
            Self::ExitWithinHeld => "exit-within-held",
            Self::ExitMinQuantity => "exit-min-quantity",
            Self::ExitMinValue => "exit-min-value",
            Self::ExitQuantityIncrement => "exit-quantity-increment",
            Self::StopTightensOnly => "stop-tightens-only",
            Self::StopBelowBid => "stop-below-bid",
        }
    }

    pub fn class(self) -> ActionClass {
        if ENTRY_RULES.contains(&self) {
            ActionClass::Entry
        } else {
            ActionClass::Reducing
        }
    }
}

/// The reducing-class rules that apply to one action type: the four exchange-order rules for an
/// exit, the two stop rules for a stop adjustment, none for an entry.
pub fn reducing_rules_for(action: &super::input::ActionType) -> &'static [RuleId] {
    use super::input::ActionType;
    match action {
        ActionType::PartialExit
        | ActionType::FullExit
        | ActionType::ManualClose
        | ActionType::KillSell => &REDUCING_RULES[..4],
        ActionType::StopAdjust | ActionType::TightenStop => &REDUCING_RULES[4..],
        // Cancels and re-protection never sell more than is held; the only exchange constraint
        // that applies is that the quantity stays within the position (RP-1.4: missing data
        // passes).
        ActionType::CancelEntry | ActionType::KillCancel | ActionType::RestoreProtection => {
            &REDUCING_RULES[..1]
        }
        ActionType::Entry | ActionType::Unknown(_) => &[],
    }
}

/// Run one rule over the input. `None` for a rule that has no check; every rule in the table has
/// one.
pub fn check(rule: RuleId, input: &EvaluationInput) -> Option<RuleResult> {
    match rule {
        RuleId::ActionTypeKnown => Some(action_type_known(input)),
        RuleId::StopPresent => Some(stop_present(input)),
        RuleId::FiguresConsistent => Some(figures_consistent(input)),
        RuleId::StopDistance => Some(stop_distance(input)),
        RuleId::ExitWithinHeld => Some(exit_within_held(input)),
        RuleId::ExitMinQuantity => Some(exit_min_quantity(input)),
        RuleId::ExitMinValue => Some(exit_min_value(input)),
        RuleId::ExitQuantityIncrement => Some(exit_quantity_increment(input)),
        RuleId::StopTightensOnly => Some(stop_tightens_only(input)),
        RuleId::StopBelowBid => Some(stop_below_bid(input)),
        RuleId::RiskPerTrade => Some(risk_per_trade(input)),
        RuleId::PositionValue => Some(position_value(input)),
        RuleId::RewardToRisk => Some(reward_to_risk(input)),
        RuleId::FeeViability => Some(fee_viability(input)),
        RuleId::Liquidity => Some(liquidity(input)),
        RuleId::NoActiveHalt => Some(no_active_halt(input)),
        RuleId::OnePosition => Some(one_position(input)),
        RuleId::EntriesPerDay => Some(entries_per_day(input)),
        RuleId::ExitGap => Some(exit_gap_rule(input)),
        RuleId::LossCooldown => Some(loss_cooldown(input)),
        RuleId::MarketEntrySlippage => Some(market_entry_slippage(input)),
        RuleId::DataFresh => Some(data_fresh(input)),
        RuleId::Spread => Some(spread(input)),
        RuleId::ClockOffset => Some(clock_offset(input)),
        RuleId::AiHealthy => Some(ai_healthy(input)),
        RuleId::Volatility => Some(volatility(input)),
        RuleId::PriceMove => Some(price_move(input)),
        RuleId::PairTrading => Some(pair_trading(input)),
        RuleId::RecordsWritable => Some(records_writable(input)),
    }
}

/// A decimal as text: trailing zeros dropped, never rounded.
fn text(value: Decimal) -> String {
    value.normalize().to_string()
}

/// A time as RFC 3339 text in universal time.
fn stamp(at: time::OffsetDateTime) -> String {
    at.to_offset(time::UtcOffset::UTC)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// A decimal as text for display: at most eight decimal places, trailing zeros dropped. Only the
/// text is rounded; every comparison runs on the exact values.
fn shown(value: Decimal) -> String {
    text(value.round_dp(8))
}

/// The capital in force, when there is some.
fn capital(input: &EvaluationInput) -> Option<Decimal> {
    input.risk.capital.filter(|c| *c > Decimal::ZERO)
}

/// The exposure of the entry at the quantity it names, or the result that says why it cannot be
/// measured: unavailable for a missing input, failed for a proposal that cannot be sized at all.
fn exposure_of(
    rule: RuleId,
    input: &EvaluationInput,
    limit: &str,
) -> Result<Exposure, Box<RuleResult>> {
    figures::exposure(&input.action, &input.rules).map_err(|error| {
        Box::new(match error {
            RecomputeError::Unavailable(what) => {
                explain::missing_input(rule, input.action.class(), what, limit)
            }
            RecomputeError::Invalid(why) => explain::fail(
                rule,
                &[],
                limit,
                &format!("the exposure cannot be measured: {why}"),
            ),
        })
    })
}

fn risk_per_trade(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::RiskPerTrade;
    let max = input.limits.risk_per_trade;
    let limit = format!("≤ {}% of capital", text(max));
    let class = input.action.class();
    let Some(capital) = capital(input) else {
        return explain::missing_input(rule, class, "capital", &limit);
    };
    let exposure = match exposure_of(rule, input, &limit) {
        Ok(exposure) => exposure,
        Err(result) => return *result,
    };
    let percent = exposure.max_loss / capital * Decimal::ONE_HUNDRED;
    let measured = [
        ("max_loss", text(exposure.max_loss)),
        ("capital", text(capital)),
        ("max_loss_percent", shown(percent)),
    ];
    // Compared as `max_loss × 100 ≤ limit × capital`: no division, no rounding.
    if exposure.max_loss * Decimal::ONE_HUNDRED <= max * capital {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!(
                "the most the trade can lose at its stop is {}% of capital",
                shown(percent)
            ),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "the most the trade can lose at its stop is {}% of capital, above the {}% allowed",
                shown(percent),
                text(max)
            ),
        )
    }
}

fn position_value(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::PositionValue;
    let max = input.limits.position_value_cap;
    let limit = format!("≤ {}% of capital", text(max));
    let class = input.action.class();
    let Some(capital) = capital(input) else {
        return explain::missing_input(rule, class, "capital", &limit);
    };
    let exposure = match exposure_of(rule, input, &limit) {
        Ok(exposure) => exposure,
        Err(result) => return *result,
    };
    let percent = exposure.order_value / capital * Decimal::ONE_HUNDRED;
    let measured = [
        ("order_value", text(exposure.order_value)),
        ("capital", text(capital)),
        ("order_value_percent", shown(percent)),
    ];
    if exposure.order_value * Decimal::ONE_HUNDRED <= max * capital {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!("the position is worth {}% of capital", shown(percent)),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "the position would be worth {}% of capital, above the {}% allowed",
                shown(percent),
                text(max)
            ),
        )
    }
}

/// The text of the input that the two target rules lack.
const NO_TARGET: &str = "no profit target";

fn reward_to_risk(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::RewardToRisk;
    let min = input.limits.min_reward_to_risk;
    let limit = format!("≥ {}", text(min));
    let class = input.action.class();
    let (Some(reference), Some(stop)) = (input.action.reference_price, input.action.stop_price)
    else {
        return explain::missing_input(rule, class, "reference or stop price", &limit);
    };
    let Some(target) = input.action.target_price else {
        return explain::missing_input(rule, class, NO_TARGET, &limit);
    };
    if stop >= reference {
        return explain::fail(
            rule,
            &[],
            &limit,
            "the reward-to-risk cannot be measured: the stop is not below the entry price",
        );
    }
    let ratio = (target - reference) / (reference - stop);
    let measured = [("reward_to_risk", shown(ratio))];
    if ratio >= min {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!("the planned gain is {}× the planned loss", shown(ratio)),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "the planned gain is {}× the planned loss; at least {}× is required",
                shown(ratio),
                text(min)
            ),
        )
    }
}

fn fee_viability(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::FeeViability;
    let limit = format!("≥ {}× round-trip fees", text(FEE_VIABILITY_MIN));
    let class = input.action.class();
    let Some(reference) = input.action.reference_price else {
        return explain::missing_input(rule, class, "reference price", &limit);
    };
    let Some(target) = input.action.target_price else {
        return explain::missing_input(rule, class, NO_TARGET, &limit);
    };
    // `(target − ref) × q ÷ (ref × q × f + target × q × f)`: the quantity cancels.
    let gain = target - reference;
    let fees = input.rules.taker_fee * (reference + target);
    let pass = |ratio: Decimal| {
        let measured = [("gain_to_fees", shown(ratio))];
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!("the planned gain is {}× the round-trip fees", shown(ratio)),
        )
    };
    if fees <= Decimal::ZERO {
        return if gain > Decimal::ZERO {
            explain::pass(
                rule,
                &[("gain_to_fees", "no fees".to_owned())],
                &limit,
                "there are no fees to recover",
            )
        } else {
            explain::fail(
                rule,
                &[("gain_to_fees", shown(gain))],
                &limit,
                "the target is not above the entry price, so there is no planned gain",
            )
        };
    }
    let ratio = gain / fees;
    if ratio >= FEE_VIABILITY_MIN {
        pass(ratio)
    } else {
        explain::fail(
            rule,
            &[("gain_to_fees", shown(ratio))],
            &limit,
            &format!(
                "the planned gain is {}× the round-trip fees; at least {}× is required",
                shown(ratio),
                text(FEE_VIABILITY_MIN)
            ),
        )
    }
}

fn liquidity(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::Liquidity;
    let max = input.limits.liquidity_fraction;
    let limit = format!("≤ {}% of average traded value", text(max));
    let class = input.action.class();
    let Some(average) = input
        .health
        .avg_traded_value_20
        .filter(|a| *a > Decimal::ZERO)
    else {
        return explain::missing_input(
            rule,
            class,
            "average traded value (needs 20 closed candles)",
            &limit,
        );
    };
    let exposure = match exposure_of(rule, input, &limit) {
        Ok(exposure) => exposure,
        Err(result) => return *result,
    };
    let percent = exposure.order_value / average * Decimal::ONE_HUNDRED;
    let measured = [
        ("order_value", text(exposure.order_value)),
        ("avg_traded_value", text(average)),
        ("order_value_percent", shown(percent)),
    ];
    if exposure.order_value * Decimal::ONE_HUNDRED <= max * average {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!(
                "the order is {}% of the pair's recent average traded value per interval",
                shown(percent)
            ),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "the order is {}% of the pair's recent average traded value per interval; at most {}% is allowed",
                shown(percent),
                text(max)
            ),
        )
    }
}

fn no_active_halt(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::NoActiveHalt;
    let limit = "no active halt";
    let halts = &input.risk.active_halts;
    if halts.is_empty() {
        return explain::pass(
            rule,
            &[("active_halts", "0".to_owned())],
            limit,
            "no halt is active on this Instance",
        );
    }
    let names = halts
        .iter()
        .map(|h| {
            serde_json::to_value(h.rule)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(", ");
    explain::fail(
        rule,
        &[
            ("active_halts", halts.len().to_string()),
            ("halted_by", names),
        ],
        limit,
        "a halt is active, so no new entry may be opened",
    )
}

fn one_position(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::OnePosition;
    let limit = "no open position or pending entry";
    let risk = &input.risk;
    let measured = [
        ("open_position", risk.position.is_some().to_string()),
        ("pending_entry", risk.pending_entry.to_string()),
    ];
    if risk.position.is_some() {
        explain::fail(
            rule,
            &measured,
            limit,
            "the Instance already holds a position",
        )
    } else if risk.pending_entry {
        explain::fail(
            rule,
            &measured,
            limit,
            "an entry order is already pending on this Instance",
        )
    } else {
        explain::pass(
            rule,
            &measured,
            limit,
            "the Instance holds no position and has no pending entry",
        )
    }
}

fn entries_per_day(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::EntriesPerDay;
    let max = input.limits.entries_per_day;
    let today = input.risk.entries_today;
    let limit = format!("≤ {max} per day");
    let measured = [
        ("entries_today", today.to_string()),
        ("limit", max.to_string()),
    ];
    if today < max {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!("{today} entries opened today; one more stays within {max}"),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!("{today} entries already opened today; the daily limit is {max}"),
        )
    }
}

fn exit_gap_rule(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::ExitGap;
    let limit = "≥ 1 interval after the last exit fill";
    let Some(last) = input.risk.last_exit_fill_at else {
        return explain::pass(
            rule,
            &[("last_exit_fill", "none".to_owned())],
            limit,
            "no exit has filled yet, so there is no gap to keep",
        );
    };
    let gap = exit_gap(input.interval);
    let earliest = last + gap;
    let since = input.evaluated_at - last;
    let measured = [
        ("last_exit_fill", stamp(last)),
        ("earliest_entry", stamp(earliest)),
    ];
    if input.evaluated_at >= earliest {
        explain::pass(
            rule,
            &measured,
            limit,
            &format!(
                "{} seconds since the last exit fill, at least one interval",
                since.whole_seconds()
            ),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            limit,
            &format!(
                "the last exit filled {} seconds ago; the next entry may be evaluated from {}",
                since.whole_seconds(),
                stamp(earliest)
            ),
        )
    }
}

fn loss_cooldown(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::LossCooldown;
    let limit = "no cooldown after three consecutive losses";
    let Some(until) = input.risk.cooldown_until else {
        return explain::pass(
            rule,
            &[(
                "consecutive_losses",
                input.risk.consecutive_losses.to_string(),
            )],
            limit,
            "no loss cooldown is running",
        );
    };
    let measured = [
        (
            "consecutive_losses",
            input.risk.consecutive_losses.to_string(),
        ),
        ("earliest_entry", stamp(until)),
    ];
    if input.evaluated_at >= until {
        explain::pass(rule, &measured, limit, "the loss cooldown has ended")
    } else {
        explain::fail(
            rule,
            &measured,
            limit,
            &format!(
                "three consecutive losses started a cooldown; entries are allowed again from {}",
                stamp(until)
            ),
        )
    }
}

fn action_type_known(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::ActionTypeKnown;
    let limit = "entry, partial_exit, full_exit or stop_adjust";
    let name = input.action.action_type.as_str();
    let measured = [("type", name.to_owned())];
    match input.action.action_type {
        ActionType::Unknown(_) => explain::fail(
            rule,
            &measured,
            limit,
            &format!("the action type `{name}` is not one the system knows"),
        ),
        _ => explain::pass(
            rule,
            &measured,
            limit,
            &format!("the action type `{name}` is a known type"),
        ),
    }
}

fn stop_present(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::StopPresent;
    let limit = "a stop price is required";
    match input.action.stop_price {
        Some(stop) => explain::pass(
            rule,
            &[("stop_price", text(stop))],
            limit,
            "the action carries a stop price",
        ),
        None => explain::fail(rule, &[], limit, "the action has no stop price"),
    }
}

fn figures_consistent(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::FiguresConsistent;
    let limit = "attached figures equal the recomputed figures";
    let class = input.action.class();
    let Some(attached) = &input.action.proposal_figures else {
        return explain::missing_input(rule, class, "proposal figures", limit);
    };
    let recomputed = match figures::recompute(
        &input.action,
        &input.limits,
        &input.rules,
        input.risk.capital,
    ) {
        Ok(figures) => figures,
        Err(RecomputeError::Unavailable(what)) => {
            return explain::missing_input(rule, class, what, limit);
        }
        Err(RecomputeError::Invalid(why)) => {
            return explain::fail(
                rule,
                &[],
                limit,
                &format!("the figures cannot be recomputed: {why}"),
            );
        }
    };
    let rtr = |value: Option<Decimal>| value.map_or_else(|| "none".to_owned(), text);
    let fields = [
        (
            "per_unit_risk",
            text(attached.per_unit_risk),
            text(recomputed.per_unit_risk),
        ),
        (
            "max_loss",
            text(attached.max_loss),
            text(recomputed.max_loss),
        ),
        (
            "order_value",
            text(attached.order_value),
            text(recomputed.order_value),
        ),
        (
            "reward_to_risk",
            rtr(attached.reward_to_risk.map(|v| v.round_dp(4))),
            rtr(recomputed.reward_to_risk),
        ),
        (
            "quantity",
            text(attached.quantity),
            text(recomputed.quantity),
        ),
    ];
    let mismatches: Vec<(&str, String)> = fields
        .iter()
        .filter(|(_, a, r)| a != r)
        .map(|(name, a, r)| (*name, format!("attached {a}, recomputed {r}")))
        .collect();
    if mismatches.is_empty() {
        return explain::pass(
            rule,
            &[("mismatches", "0".to_owned())],
            limit,
            "every attached figure matches the system's own figures",
        );
    }
    let names: Vec<&str> = mismatches.iter().map(|(name, _)| *name).collect();
    let mut measured = vec![("mismatches", mismatches.len().to_string())];
    measured.extend(mismatches.iter().cloned());
    explain::fail(
        rule,
        &measured,
        limit,
        &format!(
            "the attached {} do not match the system's own figures",
            names.join(", ")
        ),
    )
}

fn stop_distance(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::StopDistance;
    let limit = "0.5–4";
    let class = input.action.class();
    let Some(atr) = input.health.atr14.filter(|a| *a > Decimal::ZERO) else {
        return explain::missing_input(rule, class, "ATR14 (needs 14 closed candles)", limit);
    };
    let (Some(reference), Some(stop)) = (input.action.reference_price, input.action.stop_price)
    else {
        return explain::missing_input(rule, class, "reference or stop price", limit);
    };
    let ratio = (reference - stop) / atr;
    let measured = [
        ("stop_distance_atr", text(ratio.round_dp(4))),
        ("atr14", text(atr)),
    ];
    let shown = text(ratio.round_dp(4));
    if (STOP_DISTANCE_MIN..=STOP_DISTANCE_MAX).contains(&ratio) {
        explain::pass(
            rule,
            &measured,
            limit,
            &format!(
                "the stop is {shown}× the average candle range (ATR14) from the entry, inside the allowed band"
            ),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            limit,
            &format!(
                "the stop is {shown}× the average candle range (ATR14) from the entry; it must be between 0.5× and 4×"
            ),
        )
    }
}

/// The quantity an exit sells, as far as the exchange-order rules are concerned. A full exit that
/// sells the whole holding rounds down to the quantity increment, so a dust remainder never blocks
/// it; a partial exit is taken as requested. `None` when there is no quantity to judge.
fn exit_quantity(input: &EvaluationInput) -> Option<Decimal> {
    let held = input.risk.position.as_ref().map(|p| p.quantity);
    let quantity = input.action.quantity.or_else(|| {
        (input.action.action_type == ActionType::FullExit)
            .then_some(held)
            .flatten()
    })?;
    let increment = input.rules.quantity_increment;
    if input.action.action_type == ActionType::FullExit
        && Some(quantity) == held
        && increment > Decimal::ZERO
    {
        return Some((quantity / increment).floor() * increment);
    }
    Some(quantity)
}

fn exit_within_held(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::ExitWithinHeld;
    let class = ActionClass::Reducing;
    let limit = "at most the held quantity";
    let Some(held) = input.risk.position.as_ref().map(|p| p.quantity) else {
        return explain::missing_input(rule, class, "held quantity", limit);
    };
    let Some(quantity) = input.action.quantity.or(Some(held)) else {
        return explain::missing_input(rule, class, "exit quantity", limit);
    };
    let measured = [("quantity", text(quantity)), ("held", text(held))];
    if quantity <= held {
        explain::pass(
            rule,
            &measured,
            limit,
            "the exit sells no more than the position holds",
        )
    } else {
        explain::fail(
            rule,
            &measured,
            limit,
            "the exit sells more than the position holds",
        )
    }
}

fn exit_min_quantity(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::ExitMinQuantity;
    let class = ActionClass::Reducing;
    let minimum = input.rules.min_quantity;
    let limit = format!("at least {}", text(minimum));
    let Some(quantity) = exit_quantity(input) else {
        return explain::missing_input(rule, class, "exit quantity", &limit);
    };
    let measured = [("quantity", text(quantity))];
    if quantity >= minimum {
        explain::pass(
            rule,
            &measured,
            &limit,
            "the exit is at least the exchange's minimum order size",
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            "the exit is below the exchange's minimum order size",
        )
    }
}

fn exit_min_value(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::ExitMinValue;
    let class = ActionClass::Reducing;
    let minimum = input.rules.min_order_value;
    let limit = format!("at least {}", text(minimum));
    let Some(quantity) = exit_quantity(input) else {
        return explain::missing_input(rule, class, "exit quantity", &limit);
    };
    let Some(bid) = input.health.best_bid else {
        return explain::missing_input(rule, class, "best bid", &limit);
    };
    let value = quantity * bid;
    let measured = [("order_value", text(value)), ("best_bid", text(bid))];
    if value >= minimum {
        explain::pass(
            rule,
            &measured,
            &limit,
            "the exit is worth at least the exchange's minimum order value",
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            "the exit is worth less than the exchange's minimum order value",
        )
    }
}

fn exit_quantity_increment(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::ExitQuantityIncrement;
    let class = ActionClass::Reducing;
    let increment = input.rules.quantity_increment;
    let limit = format!("a multiple of {}", text(increment));
    let Some(quantity) = exit_quantity(input) else {
        return explain::missing_input(rule, class, "exit quantity", &limit);
    };
    if increment <= Decimal::ZERO {
        return explain::missing_input(rule, class, "quantity increment", &limit);
    }
    let measured = [("quantity", text(quantity))];
    if (quantity % increment).is_zero() {
        explain::pass(
            rule,
            &measured,
            &limit,
            "the exit quantity is on the exchange's quantity increment",
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            "the exit quantity is not on the exchange's quantity increment",
        )
    }
}

fn stop_tightens_only(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::StopTightensOnly;
    let class = ActionClass::Reducing;
    let limit = "new stop at or above the current stop";
    let Some(current) = input.risk.position.as_ref().map(|p| p.stop_price) else {
        return explain::missing_input(rule, class, "current stop", limit);
    };
    let Some(new) = input.action.stop_price else {
        return explain::missing_input(rule, class, "new stop", limit);
    };
    let measured = [("new_stop", text(new)), ("current_stop", text(current))];
    if new < current {
        return explain::fail(
            rule,
            &measured,
            limit,
            "the new stop is further from the price than the current stop; only tightening is allowed",
        );
    }
    let mut result = explain::pass(
        rule,
        &measured,
        limit,
        if new == current {
            "the new stop equals the current stop"
        } else {
            "the new stop is closer to the price than the current stop"
        },
    );
    if new == current {
        result.note = Some("unchanged".to_owned());
    }
    result
}

fn stop_below_bid(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::StopBelowBid;
    let class = ActionClass::Reducing;
    let limit = "new stop below the best bid";
    let Some(new) = input.action.stop_price else {
        return explain::missing_input(rule, class, "new stop", limit);
    };
    let Some(bid) = input.health.best_bid else {
        return explain::missing_input(rule, class, "best bid", limit);
    };
    let measured = [("new_stop", text(new)), ("best_bid", text(bid))];
    if new < bid {
        explain::pass(rule, &measured, limit, "the new stop is below the best bid")
    } else {
        explain::fail(
            rule,
            &measured,
            limit,
            "the new stop is at or above the best bid, so the exchange would reject it",
        )
    }
}

fn market_entry_slippage(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::MarketEntrySlippage;
    let limit = "limit entry";
    match input.action.method {
        Some(OrderMethod::Limit) => explain::pass(
            rule,
            &[("method", "limit".to_owned())],
            limit,
            "a limit entry is not subject to market-order slippage",
        ),
        Some(OrderMethod::Market) => explain::missing_input(
            rule,
            input.action.class(),
            "visible book depth — a limit entry is required",
            limit,
        ),
        None => explain::missing_input(rule, input.action.class(), "entry order method", limit),
    }
}

fn data_fresh(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::DataFresh;
    let class = input.action.class();
    let limit = format!("book age ≤ {} s, no missed candle", BOOK_AGE_MAX.as_secs());
    let Some(age) = input.health.book_age else {
        return explain::missing_input(rule, class, "book age", &limit);
    };
    let Some(missed) = input.health.candle_missed else {
        return explain::missing_input(rule, class, "candle continuity", &limit);
    };
    let measured = [
        (
            "book_age_seconds",
            text(Decimal::from(age.as_millis()) / Decimal::ONE_THOUSAND),
        ),
        ("candle_missed", missed.to_string()),
    ];
    if age > BOOK_AGE_MAX {
        explain::fail(
            rule,
            &measured,
            &limit,
            "the order book data is older than the allowed age",
        )
    } else if missed {
        explain::fail(rule, &measured, &limit, "a candle was missed")
    } else {
        explain::pass(
            rule,
            &measured,
            &limit,
            "the market data is fresh and no candle was missed",
        )
    }
}

fn spread(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::Spread;
    let max = input.limits.spread_limit;
    let limit = format!("≤ {}%", text(max));
    let Some(spread) = input.health.spread else {
        return explain::missing_input(rule, input.action.class(), "bid-ask spread", &limit);
    };
    let percent = spread * Decimal::ONE_HUNDRED;
    let measured = [("spread_percent", shown(percent))];
    if percent <= max {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!("the bid-ask spread is {}% of the price", shown(percent)),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "the bid-ask spread is {}% of the price; at most {}% is allowed",
                shown(percent),
                text(max)
            ),
        )
    }
}

fn clock_offset(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::ClockOffset;
    let limit = format!("|offset| ≤ {} ms", CLOCK_OFFSET_MAX_MS);
    let Some(offset) = input.health.clock_offset_ms else {
        return explain::missing_input(rule, input.action.class(), "clock offset", &limit);
    };
    let measured = [("clock_offset_ms", offset.to_string())];
    if offset.unsigned_abs() <= CLOCK_OFFSET_MAX_MS.unsigned_abs() {
        explain::pass(
            rule,
            &measured,
            &limit,
            "the local clock agrees with the exchange clock",
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "the local clock is {} ms away from the exchange clock; at most {} ms is allowed",
                offset.unsigned_abs(),
                CLOCK_OFFSET_MAX_MS
            ),
        )
    }
}

fn ai_healthy(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::AiHealthy;
    let streak = input.risk.ai_failure_streak;
    let limit = format!("< {AI_FAILURE_STREAK_LIMIT} consecutive failed cycles");
    let measured = [("ai_failure_streak", streak.to_string())];
    if streak < AI_FAILURE_STREAK_LIMIT {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!("{streak} consecutive cycles failed on the AI provider"),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "{streak} consecutive cycles failed on the AI provider; fewer than {AI_FAILURE_STREAK_LIMIT} is required"
            ),
        )
    }
}

fn volatility(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::Volatility;
    let class = input.action.class();
    let limit = format!(
        "latest true range ≤ {}× prior ATR(14)",
        text(VOLATILITY_MAX)
    );
    let (Some(range), Some(atr)) = (input.health.latest_true_range, input.health.atr14_prior)
    else {
        return explain::missing_input(
            rule,
            class,
            "volatility history (needs 15 closed candles)",
            &limit,
        );
    };
    if atr <= Decimal::ZERO {
        return explain::missing_input(rule, class, "prior ATR(14)", &limit);
    }
    let ratio = range / atr;
    let measured = [
        ("latest_true_range", text(range)),
        ("atr14_prior", text(atr)),
        ("true_range_to_atr", shown(ratio)),
    ];
    if range <= VOLATILITY_MAX * atr {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!(
                "the latest candle's range is {}× the recent average",
                shown(ratio)
            ),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "the latest candle's range is {}× the recent average; at most {}× is allowed",
                shown(ratio),
                text(VOLATILITY_MAX)
            ),
        )
    }
}

fn price_move(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::PriceMove;
    let class = input.action.class();
    let cap = input
        .action
        .tolerance
        .map_or(PRICE_MOVE_CAP, |t| t.min(PRICE_MOVE_CAP));
    let limit = format!(
        "≤ {}% of the reference price",
        text(cap * Decimal::ONE_HUNDRED)
    );
    let Some(reference) = input.action.reference_price.filter(|r| *r > Decimal::ZERO) else {
        return explain::missing_input(rule, class, "reference price", &limit);
    };
    let Some(ask) = input.health.best_ask else {
        return explain::missing_input(rule, class, "best ask", &limit);
    };
    let moved = (ask - reference).abs();
    let percent = moved / reference * Decimal::ONE_HUNDRED;
    let measured = [
        ("best_ask", text(ask)),
        ("reference_price", text(reference)),
        ("move_percent", shown(percent)),
    ];
    if moved <= cap * reference {
        explain::pass(
            rule,
            &measured,
            &limit,
            &format!(
                "the price moved {}% from the reference price",
                shown(percent)
            ),
        )
    } else {
        explain::fail(
            rule,
            &measured,
            &limit,
            &format!(
                "the price moved {}% from the reference price; at most {}% is allowed",
                shown(percent),
                text(cap * Decimal::ONE_HUNDRED)
            ),
        )
    }
}

fn pair_trading(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::PairTrading;
    let limit = "pair trading normally";
    match input.health.pair_trading {
        None => explain::missing_input(rule, input.action.class(), "pair trading status", limit),
        Some(true) => explain::pass(
            rule,
            &[("pair_trading", "true".to_owned())],
            limit,
            "the pair is trading normally",
        ),
        Some(false) => explain::fail(
            rule,
            &[("pair_trading", "false".to_owned())],
            limit,
            "the pair is not trading normally on the exchange",
        ),
    }
}

fn records_writable(input: &EvaluationInput) -> RuleResult {
    let rule = RuleId::RecordsWritable;
    let limit = "record store writable";
    match input.health.records_writable {
        None => explain::missing_input(rule, input.action.class(), "record store health", limit),
        Some(true) => explain::pass(
            rule,
            &[("records_writable", "true".to_owned())],
            limit,
            "the record store accepts writes",
        ),
        Some(false) => explain::fail(
            rule,
            &[("records_writable", "false".to_owned())],
            limit,
            "the record store cannot be written, so no decision could be recorded",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_holds_23_entry_and_6_reducing_rules_each_once() {
        assert_eq!(entry_rules().len(), 23);
        assert_eq!(reducing_rules().len(), 6);
        let mut all: Vec<RuleId> = entry_rules()
            .iter()
            .chain(reducing_rules())
            .copied()
            .collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 29);
        assert!(
            entry_rules()
                .iter()
                .all(|r| r.class() == ActionClass::Entry)
        );
        assert!(
            reducing_rules()
                .iter()
                .all(|r| r.class() == ActionClass::Reducing)
        );
    }

    #[test]
    fn declaration_order_is_evaluation_order() {
        let order: Vec<RuleId> = entry_rules()
            .iter()
            .chain(reducing_rules())
            .copied()
            .collect();
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(order, sorted);
    }

    #[test]
    fn serde_ids_are_the_stable_kebab_case_strings() {
        for rule in entry_rules().iter().chain(reducing_rules()) {
            let json = serde_json::to_string(rule).unwrap();
            assert_eq!(json, format!("\"{}\"", rule.as_str()));
        }
    }

    #[test]
    fn cooldown_is_twelve_intervals_with_a_24_hour_floor() {
        assert_eq!(
            cooldown_duration(Interval::H1),
            Duration::from_secs(24 * 3600)
        );
        assert_eq!(
            cooldown_duration(Interval::H4),
            Duration::from_secs(48 * 3600)
        );
        assert_eq!(
            cooldown_duration(Interval::M5),
            Duration::from_secs(24 * 3600)
        );
    }
}
