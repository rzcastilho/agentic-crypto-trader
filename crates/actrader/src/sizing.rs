//! Pure position sizing (spec FR-017, research B13).
//!
//! The strategist proposes prices; the system sizes the entry so that a stop-out costs at most
//! `risk_fraction` of capital including fees and slippage on both legs:
//!
//! ```text
//! u = (ref − stop) + ref·(f+s) + stop·(f+s)        loss per unit if the stop fills
//! q = floor_to_increment(risk_fraction · capital ÷ u)
//! ```
//!
//! Quantities are floored to the exchange increment, never rounded up, so the computed maximum
//! loss never exceeds the risk fraction. `Decimal` only: no I/O, no clock, no gateway.

use rust_decimal::Decimal;

/// Flag set when the order is worth more than the capital allocated to the Instance.
pub const FLAG_ORDER_VALUE_EXCEEDS_CAPITAL: &str = "order_value_exceeds_capital";

/// `SizedTradeProposal.reward_to_risk` when there is no target price (a time exit only).
pub const NOT_APPLICABLE: &str = "not_applicable";

/// Decimal places of a reward-to-risk ratio.
const RATIO_PLACES: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizingInput {
    pub capital: Decimal,
    /// Best ask for a market entry, the limit price for a limit entry.
    pub reference_price: Decimal,
    pub stop_price: Decimal,
    pub target_price: Option<Decimal>,
    /// Taker fee rate `f`.
    pub fee_rate: Decimal,
    /// Slippage `s`.
    pub slippage: Decimal,
    /// Fraction of capital that may be lost on the trade (`0.01`).
    pub risk_fraction: Decimal,
    pub quantity_increment: Decimal,
    /// The strategist's wish: a minimum-only cap that can shrink the position, never grow it.
    pub requested_quantity: Option<Decimal>,
}

/// The system's figures for one proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sizing {
    /// `u`, the loss per unit if the stop fills.
    pub per_unit_risk: Decimal,
    /// `floor_step(risk_fraction · capital ÷ u)`.
    pub computed_quantity: Decimal,
    /// `min(computed, requested floored)`.
    pub quantity: Decimal,
    pub order_value: Decimal,
    pub max_loss: Decimal,
    /// Four decimal places, or [`NOT_APPLICABLE`].
    pub reward_to_risk: String,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SizingError {
    /// A named input that must be strictly positive is not.
    NotPositive(&'static str),
    /// The stop must lie below the reference price.
    StopNotBelowReference,
    /// The target, when given, must lie above the reference price.
    TargetNotAboveReference,
    /// Fees plus slippage of 100 % or more: the per-unit risk would not be positive.
    CostsTooHigh,
}

impl std::fmt::Display for SizingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPositive(name) => write!(f, "{name} must be greater than zero"),
            Self::StopNotBelowReference => {
                f.write_str("the stop must be below the reference price")
            }
            Self::TargetNotAboveReference => {
                f.write_str("the target must be above the reference price")
            }
            Self::CostsTooHigh => f.write_str("fee rate plus slippage must be below 1"),
        }
    }
}

impl std::error::Error for SizingError {}

/// Round `value` down to a multiple of `increment` (`increment > 0`, `value ≥ 0`).
pub fn floor_to_increment(value: Decimal, increment: Decimal) -> Decimal {
    (value / increment).floor() * increment
}

fn check(input: &SizingInput) -> Result<(), SizingError> {
    for (name, value) in [
        ("capital", input.capital),
        ("reference price", input.reference_price),
        ("stop price", input.stop_price),
        ("risk fraction", input.risk_fraction),
        ("quantity increment", input.quantity_increment),
    ] {
        if value <= Decimal::ZERO {
            return Err(SizingError::NotPositive(name));
        }
    }
    if input.fee_rate < Decimal::ZERO || input.slippage < Decimal::ZERO {
        return Err(SizingError::NotPositive("fee rate and slippage"));
    }
    if input.requested_quantity.is_some_and(|q| q <= Decimal::ZERO) {
        return Err(SizingError::NotPositive("requested quantity"));
    }
    if input.stop_price >= input.reference_price {
        return Err(SizingError::StopNotBelowReference);
    }
    if input
        .target_price
        .is_some_and(|t| t <= input.reference_price)
    {
        return Err(SizingError::TargetNotAboveReference);
    }
    if input.fee_rate + input.slippage >= Decimal::ONE {
        return Err(SizingError::CostsTooHigh);
    }
    Ok(())
}

/// Loss per unit if the stop fills, costs on both legs included.
fn per_unit_risk(input: &SizingInput) -> Decimal {
    per_unit_loss(
        input.reference_price,
        input.stop_price,
        input.fee_rate,
        input.slippage,
    )
}

/// `u`: the stop distance plus fees and slippage on the entry and on the stop fill. The one
/// formula behind every per-unit risk, so a caller that checks a quantity it did not size (the
/// Policy Engine) measures with the same figure.
pub fn per_unit_loss(
    reference_price: Decimal,
    stop_price: Decimal,
    fee_rate: Decimal,
    slippage: Decimal,
) -> Decimal {
    let costs = fee_rate + slippage;
    (reference_price - stop_price) + reference_price * costs + stop_price * costs
}

fn reward_to_risk(input: &SizingInput) -> String {
    match input.target_price {
        Some(target) => {
            let ratio =
                (target - input.reference_price) / (input.reference_price - input.stop_price);
            format!("{:.*}", RATIO_PLACES as usize, ratio.round_dp(RATIO_PLACES))
        }
        None => NOT_APPLICABLE.to_owned(),
    }
}

fn figures(input: &SizingInput, u: Decimal, computed: Decimal, quantity: Decimal) -> Sizing {
    let order_value = quantity * input.reference_price;
    let mut flags = Vec::new();
    if order_value > input.capital {
        flags.push(FLAG_ORDER_VALUE_EXCEEDS_CAPITAL.to_owned());
    }
    Sizing {
        per_unit_risk: u,
        computed_quantity: computed,
        quantity,
        order_value,
        max_loss: quantity * u,
        reward_to_risk: reward_to_risk(input),
        flags,
    }
}

/// Size one proposal. A quantity of zero is a valid answer (the position is too small to trade);
/// the caller decides what that means against the exchange minimums.
pub fn size(input: &SizingInput) -> Result<Sizing, SizingError> {
    check(input)?;
    let u = per_unit_risk(input);
    let computed = floor_to_increment(
        input.risk_fraction * input.capital / u,
        input.quantity_increment,
    );
    let quantity = match input.requested_quantity {
        Some(requested) => computed.min(floor_to_increment(requested, input.quantity_increment)),
        None => computed,
    };
    Ok(figures(input, u, computed, quantity))
}

/// The figures of the same proposal at a smaller quantity, as after a Risk Manager `reduce`: the
/// verdict quantity floored to the increment, then order value and maximum loss recomputed.
pub fn with_quantity(input: &SizingInput, quantity: Decimal) -> Result<Sizing, SizingError> {
    check(input)?;
    let u = per_unit_risk(input);
    let computed = floor_to_increment(
        input.risk_fraction * input.capital / u,
        input.quantity_increment,
    );
    let quantity = floor_to_increment(quantity, input.quantity_increment).min(computed);
    Ok(figures(input, u, computed, quantity))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn d(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn input() -> SizingInput {
        SizingInput {
            capital: d("1000"),
            reference_price: d("100"),
            stop_price: d("95"),
            target_price: Some(d("110")),
            fee_rate: Decimal::ZERO,
            slippage: Decimal::ZERO,
            risk_fraction: d("0.01"),
            quantity_increment: d("0.001"),
            requested_quantity: None,
        }
    }

    #[test]
    fn the_specified_example() {
        let s = size(&SizingInput {
            quantity_increment: d("1"),
            ..input()
        })
        .unwrap();
        assert_eq!(s.per_unit_risk, d("5"));
        assert_eq!(s.quantity, d("2"));
        assert_eq!(s.order_value, d("200"));
        assert_eq!(s.max_loss, d("10"));
        assert_eq!(s.reward_to_risk, "2.0000");
        assert!(s.flags.is_empty());
    }

    #[test]
    fn fees_and_slippage_widen_the_per_unit_risk_on_both_legs() {
        let s = size(&SizingInput {
            fee_rate: d("0.001"),
            slippage: d("0.001"),
            ..input()
        })
        .unwrap();
        // 5 + 100·0.002 + 95·0.002 = 5.39
        assert_eq!(s.per_unit_risk, d("5.39"));
        // 10 / 5.39 = 1.8552… floored to 0.001
        assert_eq!(s.computed_quantity, d("1.855"));
        assert!(s.max_loss <= d("10"));
    }

    #[test]
    fn quantity_never_rounds_up() {
        // 10 / 3 = 3.333…
        let s = size(&SizingInput {
            reference_price: d("100"),
            stop_price: d("97"),
            quantity_increment: d("0.01"),
            ..input()
        })
        .unwrap();
        assert_eq!(s.quantity, d("3.33"));
        assert!(s.max_loss <= d("10"));
    }

    #[test]
    fn a_requested_quantity_can_only_shrink_the_position() {
        let smaller = size(&SizingInput {
            requested_quantity: Some(d("0.5")),
            ..input()
        })
        .unwrap();
        assert_eq!(smaller.quantity, d("0.5"));
        assert_eq!(smaller.computed_quantity, d("2"));
        let larger = size(&SizingInput {
            requested_quantity: Some(d("50")),
            ..input()
        })
        .unwrap();
        assert_eq!(larger.quantity, d("2"));
        let unfloored = size(&SizingInput {
            requested_quantity: Some(d("0.5009")),
            ..input()
        })
        .unwrap();
        assert_eq!(unfloored.quantity, d("0.5"));
    }

    #[test]
    fn reward_to_risk_is_not_applicable_with_a_time_exit_only() {
        let s = size(&SizingInput {
            target_price: None,
            ..input()
        })
        .unwrap();
        assert_eq!(s.reward_to_risk, "not_applicable");
        let s = size(&SizingInput {
            target_price: Some(d("107")),
            ..input()
        })
        .unwrap();
        assert_eq!(s.reward_to_risk, "1.4000");
        let s = size(&SizingInput {
            target_price: Some(d("101")),
            stop_price: d("97"),
            ..input()
        })
        .unwrap();
        assert_eq!(s.reward_to_risk, "0.3333");
    }

    #[test]
    fn an_order_worth_more_than_the_capital_is_flagged() {
        // Tight stop: 10 / 0.5 = 20 units × 100 = 2000 > 1000.
        let s = size(&SizingInput {
            stop_price: d("99.5"),
            ..input()
        })
        .unwrap();
        assert_eq!(s.order_value, d("2000"));
        assert_eq!(s.flags, [FLAG_ORDER_VALUE_EXCEEDS_CAPITAL]);
    }

    #[test]
    fn too_small_a_position_sizes_to_zero() {
        let s = size(&SizingInput {
            capital: d("1"),
            quantity_increment: d("1"),
            ..input()
        })
        .unwrap();
        assert_eq!(s.quantity, Decimal::ZERO);
        assert_eq!(s.max_loss, Decimal::ZERO);
    }

    #[test]
    fn a_reduction_floors_and_recomputes_the_figures() {
        let s = with_quantity(&input(), d("0.7777")).unwrap();
        assert_eq!(s.quantity, d("0.777"));
        assert_eq!(s.order_value, d("77.700"));
        assert_eq!(s.max_loss, d("3.885"));
        // Never above what the sizing allowed.
        assert_eq!(with_quantity(&input(), d("99")).unwrap().quantity, d("2"));
    }

    #[test]
    fn invalid_inputs_are_refused() {
        let bad = |i: SizingInput| size(&i).unwrap_err();
        assert_eq!(
            bad(SizingInput {
                stop_price: d("100"),
                ..input()
            }),
            SizingError::StopNotBelowReference
        );
        assert_eq!(
            bad(SizingInput {
                target_price: Some(d("100")),
                ..input()
            }),
            SizingError::TargetNotAboveReference
        );
        assert_eq!(
            bad(SizingInput {
                capital: Decimal::ZERO,
                ..input()
            }),
            SizingError::NotPositive("capital")
        );
        assert_eq!(
            bad(SizingInput {
                fee_rate: d("0.6"),
                slippage: d("0.4"),
                ..input()
            }),
            SizingError::CostsTooHigh
        );
    }

    /// Prices in hundredths, rates in hundred-thousandths: exact, no floats.
    fn scenario() -> impl Strategy<Value = SizingInput> {
        (
            1_000u64..100_000_000,               // capital in cents
            200u64..10_000_000,                  // reference in cents
            1u64..10_000,                        // stop distance in basis points of the reference
            0u64..500,                           // fee in 1e-5
            0u64..500,                           // slippage in 1e-5
            0u32..6,                             // increment exponent
            proptest::option::of(1u64..100_000), // requested quantity in thousandths
        )
            .prop_map(|(capital, reference, bps, fee, slip, exp, requested)| {
                let reference_price = Decimal::new(i64::try_from(reference).unwrap(), 2);
                let distance = reference_price * Decimal::new(i64::try_from(bps).unwrap(), 4);
                SizingInput {
                    capital: Decimal::new(i64::try_from(capital).unwrap(), 2),
                    reference_price,
                    stop_price: (reference_price - distance).max(Decimal::new(1, 2)),
                    target_price: Some(reference_price * Decimal::new(11, 1)),
                    fee_rate: Decimal::new(i64::try_from(fee).unwrap(), 5),
                    slippage: Decimal::new(i64::try_from(slip).unwrap(), 5),
                    risk_fraction: Decimal::new(1, 2),
                    quantity_increment: Decimal::new(1, exp),
                    requested_quantity: requested
                        .map(|q| Decimal::new(i64::try_from(q).unwrap(), 3)),
                }
            })
            .prop_filter("stop below reference", |i| i.stop_price < i.reference_price)
    }

    proptest! {
        #[test]
        fn max_loss_never_exceeds_the_risk_fraction(input in scenario()) {
            let s = size(&input).unwrap();
            prop_assert!(s.max_loss <= input.risk_fraction * input.capital);
            prop_assert!(s.quantity >= Decimal::ZERO);
            prop_assert!(s.quantity <= s.computed_quantity);
            // A multiple of the increment.
            prop_assert_eq!(s.quantity % input.quantity_increment, Decimal::ZERO);
        }

        #[test]
        fn quantity_never_rounds_up_to_a_loss_above_one_percent(input in scenario()) {
            let s = size(&input).unwrap();
            // One more increment would breach the limit (or the unrounded quantity is exact).
            let one_more = (s.computed_quantity + input.quantity_increment) * s.per_unit_risk;
            prop_assert!(one_more > input.risk_fraction * input.capital);
        }

        #[test]
        fn a_wider_stop_never_buys_more(input in scenario(), shrink in 1u32..99) {
            let narrower = size(&input).unwrap();
            let wider_stop = input.stop_price * Decimal::new(i64::from(shrink), 2);
            prop_assume!(wider_stop > Decimal::ZERO);
            let wider = size(&SizingInput { stop_price: wider_stop, ..input }).unwrap();
            prop_assert!(wider.computed_quantity <= narrower.computed_quantity);
        }

        #[test]
        fn a_reduction_never_exceeds_the_original(input in scenario(), q in 0u64..1_000_000) {
            let original = size(&input).unwrap();
            let reduced = with_quantity(&input, Decimal::new(i64::try_from(q).unwrap(), 3)).unwrap();
            prop_assert!(reduced.quantity <= original.computed_quantity);
            prop_assert!(reduced.max_loss <= input.risk_fraction * input.capital);
        }
    }
}
