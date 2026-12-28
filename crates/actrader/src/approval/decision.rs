//! The Operator's decision on a request and the validation that runs before the re-check
//! (data-model.md `OperatorDecision`). Invalid input is answered with a message and leaves the
//! request pending; nothing is recorded for it (FR-014, FR-016).

use rust_decimal::Decimal;
use time::OffsetDateTime;

use super::request::NOTE_MAX_CHARS;
use crate::exchange::types::TradingRules;
use crate::policy::input::ExchangeRules;

/// The three exchange limits a quantity is checked against: the figures the desk has at hand when
/// the Operator decides (the engine's [`ExchangeRules`]) or the pair's full [`TradingRules`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuantityRules {
    pub increment: Decimal,
    pub min_quantity: Decimal,
    pub min_order_value: Decimal,
}

impl From<&TradingRules> for QuantityRules {
    fn from(rules: &TradingRules) -> Self {
        Self {
            increment: rules.quantity_increment,
            min_quantity: rules.min_order_size,
            min_order_value: rules.min_order_value,
        }
    }
}

impl From<&ExchangeRules> for QuantityRules {
    fn from(rules: &ExchangeRules) -> Self {
        Self {
            increment: rules.quantity_increment,
            min_quantity: rules.min_quantity,
            min_order_value: rules.min_order_value,
        }
    }
}

/// What the Operator chose. A reduced approval can only lower the quantity: price, stop, target
/// and tolerance are not fields of any variant (FR-015).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperatorDecision {
    Approve,
    ApproveReduced { quantity: Decimal },
    Reject { note: Option<String> },
}

/// A decision with who made it and when the Instance received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorAction {
    pub decision: OperatorDecision,
    /// Opaque session id (never the session secret).
    pub session: String,
    pub received_at: OffsetDateTime,
}

/// Why a reduced quantity is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuantityReason {
    NotPositive,
    AboveProposed,
    OffIncrement,
    BelowMinQuantity,
    BelowMinNotional,
}

impl QuantityReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotPositive => "not_positive",
            Self::AboveProposed => "above_proposed",
            Self::OffIncrement => "off_increment",
            Self::BelowMinQuantity => "below_min_quantity",
            Self::BelowMinNotional => "below_min_notional",
        }
    }
}

/// The quantities an approval may name: at least `min`, below `max_exclusive` (the proposed
/// quantity), in steps of `increment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllowedRange {
    pub min: Decimal,
    pub max_exclusive: Decimal,
    pub increment: Decimal,
}

/// A refused reduced quantity, with what would be accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("quantity refused: {}", reason.as_str())]
pub struct QuantityError {
    pub reason: QuantityReason,
    pub allowed_range: AllowedRange,
}

/// Why a decision is refused before the re-check; the request stays pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DecisionError {
    #[error(transparent)]
    Quantity(#[from] QuantityError),
    #[error("a note has at most {NOTE_MAX_CHARS} characters")]
    NoteTooLong,
}

impl OperatorDecision {
    /// Check the decision against the request it names: `proposed` is the request's quantity and
    /// `reference` its reference price. A reduced quantity equal to the proposed one is a plain
    /// approval; an empty note is no note.
    pub fn validate(
        self,
        proposed: Decimal,
        reference: Decimal,
        rules: impl Into<QuantityRules>,
    ) -> Result<Self, DecisionError> {
        match self {
            Self::Approve => Ok(Self::Approve),
            Self::ApproveReduced { quantity } => {
                validate_quantity(quantity, proposed, reference, rules.into()).map_err(Into::into)
            }
            Self::Reject { note } => Ok(Self::Reject {
                note: validate_note(note)?,
            }),
        }
    }
}

/// An optional note: trimmed, empty is no note, at most [`NOTE_MAX_CHARS`] characters.
pub fn validate_note(note: Option<String>) -> Result<Option<String>, DecisionError> {
    let note = note.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    if note
        .as_ref()
        .is_some_and(|n| n.chars().count() > NOTE_MAX_CHARS)
    {
        return Err(DecisionError::NoteTooLong);
    }
    Ok(note)
}

/// Validate a reduced `quantity` of a request for `proposed` at `reference` (FR-014). Equal to
/// the proposed quantity gives a plain `Approve`; never rounded, never above proposed.
pub fn validate_quantity(
    quantity: Decimal,
    proposed: Decimal,
    reference: Decimal,
    rules: impl Into<QuantityRules>,
) -> Result<OperatorDecision, QuantityError> {
    let rules = rules.into();
    let allowed_range = allowed_range(proposed, reference, rules);
    let refuse = |reason| {
        Err(QuantityError {
            reason,
            allowed_range,
        })
    };
    if quantity <= Decimal::ZERO {
        return refuse(QuantityReason::NotPositive);
    }
    if quantity > proposed {
        return refuse(QuantityReason::AboveProposed);
    }
    if quantity == proposed {
        return Ok(OperatorDecision::Approve);
    }
    if !(quantity % rules.increment).is_zero() {
        return refuse(QuantityReason::OffIncrement);
    }
    if quantity < rules.min_quantity {
        return refuse(QuantityReason::BelowMinQuantity);
    }
    if quantity * reference < rules.min_order_value {
        return refuse(QuantityReason::BelowMinNotional);
    }
    Ok(OperatorDecision::ApproveReduced { quantity })
}

/// The smallest accepted quantity: the exchange minimum, or the least multiple of the increment
/// that reaches the minimum order value at `reference`, whichever is larger.
pub fn allowed_range(
    proposed: Decimal,
    reference: Decimal,
    rules: impl Into<QuantityRules>,
) -> AllowedRange {
    let rules = rules.into();
    let increment = rules.increment;
    let for_value = if reference.is_zero() || increment.is_zero() {
        Decimal::ZERO
    } else {
        (rules.min_order_value / reference / increment).ceil() * increment
    };
    let for_size = if increment.is_zero() {
        rules.min_quantity
    } else {
        (rules.min_quantity / increment).ceil() * increment
    };
    AllowedRange {
        min: for_value.max(for_size).normalize(),
        max_exclusive: proposed.normalize(),
        increment: increment.normalize(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::{FeeSchedule, FeeSource};
    use time::macros::datetime;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn rules() -> TradingRules {
        TradingRules {
            pair: "BTC/USDT".parse().unwrap(),
            price_increment: dec("0.01"),
            quantity_increment: dec("0.001"),
            min_order_size: dec("0.001"),
            max_order_size: dec("100"),
            min_order_value: dec("5"),
            fees: FeeSchedule {
                maker: dec("0.001"),
                taker: dec("0.001"),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: datetime!(2026-12-27 10:00:00 UTC),
        }
    }

    fn reduced(quantity: &str) -> Result<OperatorDecision, DecisionError> {
        OperatorDecision::ApproveReduced {
            quantity: dec(quantity),
        }
        .validate(dec("6"), dec("20"), &rules())
    }

    fn reason(quantity: &str) -> QuantityReason {
        match reduced(quantity) {
            Err(DecisionError::Quantity(e)) => e.reason,
            other => panic!("{quantity}: {other:?}"),
        }
    }

    #[test]
    fn a_reduced_quantity_inside_the_range_is_accepted() {
        assert_eq!(
            reduced("4"),
            Ok(OperatorDecision::ApproveReduced { quantity: dec("4") })
        );
        assert_eq!(
            reduced("5.999"),
            Ok(OperatorDecision::ApproveReduced {
                quantity: dec("5.999")
            })
        );
        // 0.25 × 20 = 5: exactly the minimum order value.
        assert_eq!(
            reduced("0.25"),
            Ok(OperatorDecision::ApproveReduced {
                quantity: dec("0.25")
            })
        );
    }

    #[test]
    fn each_kind_of_bad_quantity_is_named() {
        assert_eq!(reason("0"), QuantityReason::NotPositive);
        assert_eq!(reason("-1"), QuantityReason::NotPositive);
        assert_eq!(reason("6.001"), QuantityReason::AboveProposed);
        assert_eq!(reason("100"), QuantityReason::AboveProposed);
        assert_eq!(reason("2.0005"), QuantityReason::OffIncrement);
        assert_eq!(reason("0.0005"), QuantityReason::OffIncrement);
        // 0.2 × 20 = 4 < 5, and 0.2 is above the exchange minimum size.
        assert_eq!(reason("0.2"), QuantityReason::BelowMinNotional);
        assert_eq!(reason("0.249"), QuantityReason::BelowMinNotional);
    }

    #[test]
    fn below_the_exchange_minimum_size_is_its_own_reason() {
        let mut rules = rules();
        rules.min_order_size = dec("1");
        rules.min_order_value = dec("1");
        let err = validate_quantity(dec("0.5"), dec("6"), dec("20"), &rules).unwrap_err();
        assert_eq!(err.reason, QuantityReason::BelowMinQuantity);
        assert_eq!(err.allowed_range.min, dec("1"));
    }

    #[test]
    fn the_refusal_says_what_would_be_accepted() {
        let Err(DecisionError::Quantity(error)) = reduced("0.1") else {
            panic!("refused")
        };
        assert_eq!(
            error.allowed_range,
            AllowedRange {
                min: dec("0.25"),
                max_exclusive: dec("6"),
                increment: dec("0.001"),
            }
        );
        assert_eq!(error.to_string(), "quantity refused: below_min_notional");
    }

    #[test]
    fn a_quantity_equal_to_the_proposed_one_is_a_plain_approval() {
        assert_eq!(reduced("6"), Ok(OperatorDecision::Approve));
        assert_eq!(reduced("6.000"), Ok(OperatorDecision::Approve));
    }

    #[test]
    fn a_note_of_five_hundred_characters_is_accepted_and_one_more_is_not() {
        let note = |n: usize| OperatorDecision::Reject {
            note: Some("é".repeat(n)),
        };
        assert_eq!(
            note(500).validate(dec("6"), dec("20"), &rules()),
            Ok(note(500))
        );
        assert_eq!(
            note(501).validate(dec("6"), dec("20"), &rules()),
            Err(DecisionError::NoteTooLong)
        );
    }

    #[test]
    fn an_empty_note_is_no_note_and_approve_passes_through() {
        assert_eq!(
            OperatorDecision::Reject {
                note: Some("   ".to_owned())
            }
            .validate(dec("6"), dec("20"), &rules()),
            Ok(OperatorDecision::Reject { note: None })
        );
        assert_eq!(
            OperatorDecision::Reject { note: None }.validate(dec("6"), dec("20"), &rules()),
            Ok(OperatorDecision::Reject { note: None })
        );
        assert_eq!(
            OperatorDecision::Approve.validate(dec("6"), dec("20"), &rules()),
            Ok(OperatorDecision::Approve)
        );
    }
}
