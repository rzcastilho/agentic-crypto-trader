//! Figures the rules compare against the limits: risk, order value, reward-to-risk and the like,
//! derived from plain decimals with no rounding before comparison.
//!
//! Pure: arithmetic over supplied values only, with no time source, file or network access.

use rust_decimal::Decimal;

use super::input::{Action, ExchangeRules, PolicyLimits};
use super::rules::SLIPPAGE_ALLOWANCE;
use crate::sizing::{self, NOT_APPLICABLE, SizingInput};

/// Candles needed for a 14-candle Wilder average.
const ATR_PERIOD: usize = 14;
/// Closed candles averaged for the traded-value reading.
const TRADED_VALUE_CANDLES: usize = 20;

/// The figures the system computes for an entry, to set against the ones the proposal carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recomputed {
    pub per_unit_risk: Decimal,
    pub max_loss: Decimal,
    pub order_value: Decimal,
    /// Four decimal places, `None` when there is no target.
    pub reward_to_risk: Option<Decimal>,
    pub quantity: Decimal,
}

/// Why the figures cannot be recomputed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecomputeError {
    /// A needed input is missing; the text names it.
    Unavailable(&'static str),
    /// The inputs cannot be sized (for example the stop is not below the reference price).
    Invalid(String),
}

/// Recompute per-unit risk, maximum loss, order value, reward-to-risk and quantity from the
/// system's own inputs, through the sizing function: quantity in force, configured risk per
/// trade (a percent), taker fee, slippage 0.1 % and the capital in force.
pub fn recompute(
    action: &Action,
    limits: &PolicyLimits,
    rules: &ExchangeRules,
    capital: Option<Decimal>,
) -> Result<Recomputed, RecomputeError> {
    let capital = capital.ok_or(RecomputeError::Unavailable("capital"))?;
    let reference_price = action
        .reference_price
        .ok_or(RecomputeError::Unavailable("reference price"))?;
    let stop_price = action
        .stop_price
        .ok_or(RecomputeError::Unavailable("stop price"))?;
    let quantity = action
        .quantity
        .ok_or(RecomputeError::Unavailable("quantity"))?;
    let input = SizingInput {
        capital,
        reference_price,
        stop_price,
        target_price: action.target_price,
        fee_rate: rules.taker_fee,
        slippage: SLIPPAGE_ALLOWANCE,
        risk_fraction: limits.risk_per_trade / Decimal::ONE_HUNDRED,
        quantity_increment: rules.quantity_increment,
        requested_quantity: None,
    };
    let sized = sizing::with_quantity(&input, quantity)
        .map_err(|error| RecomputeError::Invalid(error.to_string()))?;
    let reward_to_risk = if sized.reward_to_risk == NOT_APPLICABLE {
        None
    } else {
        sized.reward_to_risk.parse::<Decimal>().ok()
    };
    Ok(Recomputed {
        per_unit_risk: sized.per_unit_risk,
        max_loss: sized.max_loss,
        order_value: sized.order_value,
        reward_to_risk,
        quantity: sized.quantity,
    })
}

/// The exposure of an entry at the quantity it names, measured with no cap: the figures the
/// sizing, exposure and fee rules compare against their limits. Unlike [`recompute`], a quantity
/// above what the risk limit allows is not reduced, so an oversized order shows as such.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exposure {
    pub max_loss: Decimal,
    pub order_value: Decimal,
    /// Exact `(target − reference) ÷ (reference − stop)`, `None` without a target.
    pub reward_to_risk: Option<Decimal>,
}

/// Exposure of `action` at its own quantity, from its reference price, stop, target and the fee.
pub fn exposure(action: &Action, rules: &ExchangeRules) -> Result<Exposure, RecomputeError> {
    let reference = action
        .reference_price
        .ok_or(RecomputeError::Unavailable("reference price"))?;
    let stop = action
        .stop_price
        .ok_or(RecomputeError::Unavailable("stop price"))?;
    let quantity = action
        .quantity
        .ok_or(RecomputeError::Unavailable("quantity"))?;
    if stop <= Decimal::ZERO || stop >= reference {
        return Err(RecomputeError::Invalid(
            "the stop must be positive and below the reference price".to_owned(),
        ));
    }
    if quantity < Decimal::ZERO {
        return Err(RecomputeError::Invalid(
            "the quantity must not be negative".to_owned(),
        ));
    }
    let per_unit = sizing::per_unit_loss(reference, stop, rules.taker_fee, SLIPPAGE_ALLOWANCE);
    Ok(Exposure {
        max_loss: quantity * per_unit,
        order_value: quantity * reference,
        reward_to_risk: action
            .target_price
            .map(|target| (target - reference) / (reference - stop)),
    })
}

/// The few fields of a closed candle the health readings need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
}

/// True range of `bars[index]`: the high-low range, widened by the gap from the previous close.
fn true_range(bars: &[Bar], index: usize) -> Decimal {
    let bar = bars[index];
    match index.checked_sub(1).map(|p| bars[p].close) {
        None => bar.high - bar.low,
        Some(prev) => (bar.high - bar.low)
            .max((bar.high - prev).abs())
            .max((bar.low - prev).abs()),
    }
}

/// Wilder ATR(14) over `bars` (oldest first): seeded with the mean of the first 14 true ranges,
/// then `(prev·13 + tr) / 14`. `None` with fewer than 14 bars.
fn wilder_atr(bars: &[Bar]) -> Option<Decimal> {
    if bars.len() < ATR_PERIOD {
        return None;
    }
    let count = Decimal::from(ATR_PERIOD);
    let ranges: Vec<Decimal> = (0..bars.len()).map(|i| true_range(bars, i)).collect();
    let mut average = ranges[..ATR_PERIOD].iter().sum::<Decimal>() / count;
    for range in &ranges[ATR_PERIOD..] {
        average = (average * (count - Decimal::ONE) + *range) / count;
    }
    Some(average)
}

/// True range of the latest closed candle. `None` without any candle.
pub fn latest_true_range(bars: &[Bar]) -> Option<Decimal> {
    let last = bars.len().checked_sub(1)?;
    Some(true_range(bars, last))
}

/// ATR(14) of the candles before the latest one: the baseline the latest true range is set
/// against. `None` with fewer than 15 candles.
pub fn atr14_prior(bars: &[Bar]) -> Option<Decimal> {
    wilder_atr(bars.get(..bars.len().checked_sub(1)?)?)
}

/// Mean of `volume × close` over the last 20 closed candles. `None` with fewer than 20.
pub fn avg_traded_value_20(bars: &[Bar]) -> Option<Decimal> {
    let tail = bars.get(bars.len().checked_sub(TRADED_VALUE_CANDLES)?..)?;
    let total: Decimal = tail.iter().map(|b| b.volume * b.close).sum();
    Some(total / Decimal::from(TRADED_VALUE_CANDLES))
}
