//! The gate: a pure routing function from an entry's order value to what happens next
//! (research R1). No clock, no I/O, no state; the caller supplies whether a request is pending.

use rust_decimal::Decimal;

use super::threshold::AutonomyThreshold;
use crate::policy::input::ActionClass;

/// What happens to an action that passed the Policy Engine's first pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Hand it to the Executor now, as before this feature.
    Execute,
    /// Create an Approval Request; the Executor is not called (FR-001).
    Park,
    /// Another request is pending: discard the proposal with `approval_request_pending` (FR-010).
    DiscardPending,
}

/// Route one action. Only entries wait: every action that reduces exposure goes straight to the
/// Executor at any size, at any threshold, with or without a pending request (FR-025). An entry
/// is discarded while a request is pending, else executed when the threshold admits its order
/// value (inclusive at equality), else parked.
pub fn route(
    class: ActionClass,
    order_value: Decimal,
    threshold: AutonomyThreshold,
    pending: bool,
) -> Route {
    if class != ActionClass::Entry {
        return Route::Execute;
    }
    if pending {
        return Route::DiscardPending;
    }
    if threshold.admits(order_value) {
        Route::Execute
    } else {
        Route::Park
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    const ENTRY: ActionClass = ActionClass::Entry;

    fn entry(value: &str, threshold: AutonomyThreshold) -> Route {
        route(ENTRY, dec(value), threshold, false)
    }

    #[test]
    fn the_sc_002_table_routes_every_threshold_at_just_below_and_just_above() {
        use AutonomyThreshold::{Limit, Unlimited};
        // (threshold, [(order value, expected route)])
        let table = [
            (
                Limit(dec("0")),
                vec![
                    ("0", Route::Execute),
                    ("0.01", Route::Park),
                    ("1000", Route::Park),
                ],
            ),
            (
                Limit(dec("50")),
                vec![
                    ("49.99", Route::Execute),
                    ("50", Route::Execute),
                    ("50.00", Route::Execute),
                    ("50.01", Route::Park),
                ],
            ),
            (
                Limit(dec("500")),
                vec![
                    ("499.99", Route::Execute),
                    ("500", Route::Execute),
                    ("500.01", Route::Park),
                ],
            ),
            (
                Unlimited,
                vec![
                    ("0", Route::Execute),
                    ("500.01", Route::Execute),
                    ("79228162514264337593543950335", Route::Execute),
                ],
            ),
        ];
        for (threshold, cases) in table {
            for (value, expected) in cases {
                assert_eq!(
                    entry(value, threshold),
                    expected,
                    "{value} against {threshold}"
                );
            }
        }
    }

    #[test]
    fn exits_bypass_the_gate_at_any_size_and_any_threshold() {
        for class in [ActionClass::Reducing] {
            for threshold in [
                AutonomyThreshold::Limit(dec("0")),
                AutonomyThreshold::Limit(dec("50")),
                AutonomyThreshold::Unlimited,
            ] {
                for pending in [false, true] {
                    assert_eq!(
                        route(class, dec("1000000"), threshold, pending),
                        Route::Execute
                    );
                }
            }
        }
    }

    #[test]
    fn every_action_type_that_reduces_exposure_routes_to_execute_and_only_entries_wait() {
        use crate::policy::input::ActionType;
        let types = [
            ActionType::PartialExit,
            ActionType::FullExit,
            ActionType::StopAdjust,
            ActionType::Entry,
            ActionType::Unknown("anything_else".to_owned()),
        ];
        let zero = AutonomyThreshold::Limit(dec("0"));
        for action_type in types {
            let class = action_type.class();
            for pending in [false, true] {
                let routed = route(class, dec("1000000"), zero, pending);
                if class == ActionClass::Entry {
                    // An unknown type is treated as an entry: it is never waved through.
                    let expected = if pending {
                        Route::DiscardPending
                    } else {
                        Route::Park
                    };
                    assert_eq!(routed, expected, "{action_type:?}");
                } else {
                    assert_eq!(routed, Route::Execute, "{action_type:?}");
                }
            }
        }
    }

    #[test]
    fn an_injected_pending_request_discards_every_entry_and_replaces_nothing() {
        for threshold in [
            AutonomyThreshold::Limit(dec("0")),
            AutonomyThreshold::Limit(dec("500")),
            AutonomyThreshold::Unlimited,
        ] {
            for value in ["0", "50", "500.01"] {
                assert_eq!(
                    route(ENTRY, dec(value), threshold, true),
                    Route::DiscardPending
                );
            }
        }
    }

    proptest! {
        #[test]
        fn threshold_routing_matches_the_comparison(
            value_cents in 0u64..10_000_000,
            limit_cents in 0u64..10_000_000,
            unlimited in any::<bool>(),
        ) {
            let value = Decimal::new(value_cents as i64, 2);
            let threshold = if unlimited {
                AutonomyThreshold::Unlimited
            } else {
                AutonomyThreshold::Limit(Decimal::new(limit_cents as i64, 2))
            };
            let expected = if unlimited || value_cents <= limit_cents {
                Route::Execute
            } else {
                Route::Park
            };
            prop_assert_eq!(route(ENTRY, value, threshold, false), expected);
            // Raising the threshold never moves an entry from automatic to parked.
            if let AutonomyThreshold::Limit(limit) = threshold {
                let higher = AutonomyThreshold::Limit(limit + Decimal::ONE);
                if expected == Route::Execute {
                    prop_assert_eq!(route(ENTRY, value, higher, false), Route::Execute);
                }
            }
        }
    }
}
