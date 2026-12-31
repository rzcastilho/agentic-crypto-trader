//! Pure flatten state machine and its backoff schedule (data-model.md §6).
//!
//! A flatten (the kill's `flatten` choice, and a manual close under the same states) sells what
//! the Instance holds at market and does not stop trying until the position is gone or below the
//! pair's minimum order size. [`Flatten::step`] takes what happened and says where the flatten
//! stands; it reads no clock and calls nothing. The desk supplies the events and the time, and
//! does the ordering.
//!
//! ```text
//! Pending ─► Selling{attempt} ─fill→ Confirmed{residual}
//!               │ fail / no price
//!               ▼
//!           Restoring ─► WaitingPrice{next_at} ──timer──► Selling{attempt+1}
//! ```

use std::time::Duration;

use rust_decimal::Decimal;
use time::OffsetDateTime;

pub use super::fold::FlattenState;

/// Seconds to wait after attempt 1, 2, 3, 4, 5; every later attempt waits [`BACKOFF_CAP`].
const BACKOFF_SECONDS: [u64; 5] = [1, 2, 4, 8, 16];

/// The wait after the sixth failed attempt and every one after it.
pub const BACKOFF_CAP: Duration = Duration::from_secs(30);

/// How long to wait after the failed `attempt` (1-based) before the next sale: 1, 2, 4, 8, 16 s,
/// then 30 s forever.
pub fn backoff(attempt: u32) -> Duration {
    let index = usize::try_from(attempt.saturating_sub(1)).unwrap_or(usize::MAX);
    BACKOFF_SECONDS
        .get(index)
        .map_or(BACKOFF_CAP, |s| Duration::from_secs(*s))
}

/// What happened to a flatten.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A market sale was issued for what remains.
    SellIssued,
    /// The sale filled; `remaining` is what is still held afterwards.
    SellFilled { remaining: Decimal },
    /// The sale was rejected, could not be priced or could not be placed.
    SellFailed,
    /// The stop and target are in force again for what remains.
    ProtectionRestored,
    /// The backoff timer ran out.
    TimerElapsed,
    /// The position is found gone (or below the minimum) without a sale of ours.
    PositionGone { remaining: Decimal },
}

/// A flatten under way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flatten {
    state: FlattenState,
    /// Sales issued so far.
    attempts: u32,
    /// The pair's minimum order size: a remainder below it is dust.
    min_quantity: Decimal,
}

impl Flatten {
    pub fn new(min_quantity: Decimal) -> Self {
        Self {
            state: FlattenState::Pending,
            attempts: 0,
            min_quantity,
        }
    }

    /// Resume at `state` after a restart, `attempts` sales already issued.
    pub fn resume(state: FlattenState, attempts: u32, min_quantity: Decimal) -> Self {
        Self {
            state,
            attempts,
            min_quantity,
        }
    }

    pub fn state(&self) -> &FlattenState {
        &self.state
    }

    /// Sales issued so far; the attempt number of the next one is this plus one.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn is_confirmed(&self) -> bool {
        self.state.is_confirmed()
    }

    /// Whether a sale is due: no flatten is waiting on its timer or settled.
    pub fn sale_due(&self) -> bool {
        matches!(
            self.state,
            FlattenState::Pending | FlattenState::Selling { .. }
        )
    }

    /// The residual to record when a position of `remaining` ends the flatten: `None` when it is
    /// gone, `Some` when what is left is dust (below the minimum order size).
    fn settled(&self, remaining: Decimal) -> Option<Option<Decimal>> {
        if remaining.is_zero() {
            Some(None)
        } else if remaining < self.min_quantity {
            Some(Some(remaining))
        } else {
            None
        }
    }

    /// Apply `event` at `now`. A confirmed flatten stays confirmed; an event that does not fit the
    /// current state changes nothing.
    pub fn step(&mut self, event: Event, now: OffsetDateTime) -> &FlattenState {
        if self.state.is_confirmed() {
            return &self.state;
        }
        let next = match (&self.state, event) {
            (_, Event::PositionGone { remaining }) => self
                .settled(remaining)
                .map(|residual| FlattenState::Confirmed { residual }),
            (FlattenState::Pending | FlattenState::Selling { .. }, Event::SellIssued) => {
                self.attempts += 1;
                Some(FlattenState::Selling {
                    attempt: self.attempts,
                })
            }
            (FlattenState::Selling { .. }, Event::SellFilled { remaining }) => Some(
                self.settled(remaining)
                    .map_or(FlattenState::Restoring, |residual| {
                        FlattenState::Confirmed { residual }
                    }),
            ),
            (FlattenState::Selling { .. } | FlattenState::Pending, Event::SellFailed) => {
                Some(FlattenState::Restoring)
            }
            (FlattenState::Restoring, Event::ProtectionRestored) => {
                Some(FlattenState::WaitingPrice {
                    next_at: Some(now + backoff(self.attempts.max(1))),
                })
            }
            (FlattenState::WaitingPrice { .. }, Event::TimerElapsed) => Some(FlattenState::Pending),
            _ => None,
        };
        if let Some(next) = next {
            self.state = next;
        }
        &self.state
    }
}

/// What an interrupted sale (a kill's flatten or a manual close) turned out to be, read from the
/// venue log under the client id stored in its intent (feature 014, FR-006). A sale is looked up,
/// never placed a second time; whether the flatten is confirmed is decided afterwards by the
/// position that remains, so a kill not yet confirmed stays so (and its alert active).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaleCheck {
    /// The sale reached the venue and filled.
    Filled,
    /// The sale reached the venue and rests there.
    Resting,
    /// The sale never reached the venue; the flatten's own schedule issues the next one.
    NotSent,
    /// The venue refused or cancelled the sale; the flatten's schedule issues the next one.
    Failed,
}

/// Reads the venue's answer to an interrupted sale's intent.
pub fn verify_sale(outcome: crate::audit::execution_entry::IntentOutcome) -> SaleCheck {
    use crate::audit::execution_entry::IntentOutcome as Outcome;
    match outcome {
        Outcome::Filled => SaleCheck::Filled,
        Outcome::Placed => SaleCheck::Resting,
        Outcome::NotPlaced => SaleCheck::NotSent,
        Outcome::Rejected | Outcome::Cancelled => SaleCheck::Failed,
    }
}

impl SaleCheck {
    /// The flatten event this check stands for, given what the position holds afterwards;
    /// `None` while the sale still rests (nothing happened yet).
    pub fn event(self, remaining: Decimal) -> Option<Event> {
        match self {
            Self::Filled => Some(Event::SellFilled { remaining }),
            Self::Resting => None,
            Self::NotSent | Self::Failed => Some(Event::SellFailed),
        }
    }

    /// The summary's `orders:` wording for the interrupted sale.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Filled => "sale filled; found on the venue, not repeated",
            Self::Resting => "sale resting; found on the venue, not repeated",
            Self::NotSent => "sale not sent before the stop; the flatten goes on, unconfirmed",
            Self::Failed => "sale not completed; the flatten goes on, unconfirmed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-28 10:00 UTC);

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn event_strategy() -> impl Strategy<Value = Event> {
        prop_oneof![
            Just(Event::SellIssued),
            (0u32..5).prop_map(|n| Event::SellFilled {
                remaining: Decimal::new(i64::from(n), 4)
            }),
            Just(Event::SellFailed),
            Just(Event::ProtectionRestored),
            Just(Event::TimerElapsed),
            (0u32..5).prop_map(|n| Event::PositionGone {
                remaining: Decimal::new(i64::from(n), 4)
            }),
        ]
    }

    #[test]
    fn an_interrupted_sale_is_looked_up_and_never_confirms_the_flatten_by_itself() {
        use crate::audit::execution_entry::IntentOutcome as Outcome;
        let mut flatten = Flatten::new(dec("0.001"));
        flatten.step(Event::SellIssued, T0);
        // Found filled with something still held: not confirmed, protection comes next.
        let check = verify_sale(Outcome::Filled);
        assert_eq!(check, SaleCheck::Filled);
        flatten.step(check.event(dec("0.5")).unwrap(), T0);
        assert!(!flatten.is_confirmed());
        // Found resting: nothing happened yet, nothing to apply.
        assert_eq!(verify_sale(Outcome::Placed).event(dec("1")), None);
        // Never sent or refused: a failed sale, the flatten's schedule goes on.
        for outcome in [Outcome::NotPlaced, Outcome::Rejected, Outcome::Cancelled] {
            let event = verify_sale(outcome).event(dec("1"));
            assert_eq!(event, Some(Event::SellFailed), "{outcome:?}");
        }
        assert!(
            verify_sale(Outcome::NotPlaced)
                .describe()
                .contains("unconfirmed")
        );
    }

    #[test]
    fn backoff_is_one_two_four_eight_sixteen_then_thirty_forever() {
        let waits: Vec<u64> = (1..=9).map(|a| backoff(a).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30, 30]);
        assert_eq!(backoff(0).as_secs(), 1);
        assert_eq!(backoff(u32::MAX).as_secs(), 30);
    }

    #[test]
    fn a_sale_that_fills_everything_confirms_with_no_residual() {
        let mut flatten = Flatten::new(dec("0.001"));
        flatten.step(Event::SellIssued, T0);
        assert_eq!(flatten.state(), &FlattenState::Selling { attempt: 1 });
        flatten.step(
            Event::SellFilled {
                remaining: Decimal::ZERO,
            },
            T0,
        );
        assert_eq!(flatten.state(), &FlattenState::Confirmed { residual: None });
    }

    #[test]
    fn dust_left_after_the_sale_is_confirmed_with_a_residual() {
        let mut flatten = Flatten::new(dec("0.001"));
        flatten.step(Event::SellIssued, T0);
        flatten.step(
            Event::SellFilled {
                remaining: dec("0.0004"),
            },
            T0,
        );
        assert_eq!(
            flatten.state(),
            &FlattenState::Confirmed {
                residual: Some(dec("0.0004"))
            }
        );
    }

    #[test]
    fn a_failed_sale_restores_protection_then_waits_the_backoff_then_sells_again() {
        let mut flatten = Flatten::new(dec("0.001"));
        flatten.step(Event::SellIssued, T0);
        flatten.step(Event::SellFailed, T0);
        assert_eq!(flatten.state(), &FlattenState::Restoring);
        flatten.step(Event::ProtectionRestored, T0);
        assert_eq!(
            flatten.state(),
            &FlattenState::WaitingPrice {
                next_at: Some(T0 + Duration::from_secs(1))
            }
        );
        assert!(!flatten.sale_due());
        flatten.step(Event::TimerElapsed, T0);
        assert!(flatten.sale_due());
        flatten.step(Event::SellIssued, T0);
        assert_eq!(flatten.state(), &FlattenState::Selling { attempt: 2 });
    }

    #[test]
    fn a_partial_fill_above_the_minimum_keeps_selling() {
        let mut flatten = Flatten::new(dec("0.001"));
        flatten.step(Event::SellIssued, T0);
        flatten.step(
            Event::SellFilled {
                remaining: dec("1"),
            },
            T0,
        );
        assert_eq!(flatten.state(), &FlattenState::Restoring);
    }

    proptest! {
        /// Whatever happens, the attempt number only grows, a confirmed flatten never leaves
        /// `Confirmed`, and a wait always names a time in the future of the event.
        #[test]
        fn the_machine_only_moves_forward(events in proptest::collection::vec(event_strategy(), 0..40)) {
            let mut flatten = Flatten::new(dec("0.001"));
            let mut attempts = 0;
            let mut confirmed = false;
            for event in events {
                flatten.step(event, T0);
                prop_assert!(flatten.attempts() >= attempts);
                attempts = flatten.attempts();
                if confirmed {
                    prop_assert!(flatten.is_confirmed());
                }
                confirmed = flatten.is_confirmed();
                if let FlattenState::WaitingPrice { next_at: Some(at) } = flatten.state() {
                    prop_assert!(*at > T0);
                }
                if let FlattenState::Selling { attempt } = flatten.state() {
                    prop_assert_eq!(*attempt, flatten.attempts());
                }
            }
        }
    }

    /// Every (state, event) pair, once: the transition it makes, or that it makes none.
    #[test]
    fn every_state_and_event_pair_has_its_transition() {
        use Event::{
            PositionGone, ProtectionRestored, SellFailed, SellFilled, SellIssued, TimerElapsed,
        };
        use FlattenState::{Confirmed, Pending, Restoring, Selling, WaitingPrice};
        let waiting = WaitingPrice {
            next_at: Some(T0 + Duration::from_secs(1)),
        };
        let gone = || PositionGone {
            remaining: Decimal::ZERO,
        };
        let dust = || PositionGone {
            remaining: dec("0.0004"),
        };
        let held = || PositionGone {
            remaining: dec("1"),
        };
        let filled = |remaining: &str| SellFilled {
            remaining: dec(remaining),
        };
        let confirmed = Confirmed { residual: None };
        let dusty = Confirmed {
            residual: Some(dec("0.0004")),
        };
        // (state, attempts so far, event, state after)
        let table: Vec<(FlattenState, u32, Event, FlattenState)> = vec![
            // Pending
            (Pending, 0, SellIssued, Selling { attempt: 1 }),
            (Pending, 0, filled("0"), Pending),
            (Pending, 0, SellFailed, Restoring),
            (Pending, 0, ProtectionRestored, Pending),
            (Pending, 0, TimerElapsed, Pending),
            (Pending, 0, gone(), confirmed.clone()),
            (Pending, 0, dust(), dusty.clone()),
            (Pending, 0, held(), Pending),
            // Selling
            (
                Selling { attempt: 1 },
                1,
                SellIssued,
                Selling { attempt: 2 },
            ),
            (Selling { attempt: 1 }, 1, filled("0"), confirmed.clone()),
            (Selling { attempt: 1 }, 1, filled("0.0004"), dusty.clone()),
            (Selling { attempt: 1 }, 1, filled("1"), Restoring),
            (Selling { attempt: 1 }, 1, SellFailed, Restoring),
            (
                Selling { attempt: 1 },
                1,
                ProtectionRestored,
                Selling { attempt: 1 },
            ),
            (
                Selling { attempt: 1 },
                1,
                TimerElapsed,
                Selling { attempt: 1 },
            ),
            (Selling { attempt: 1 }, 1, gone(), confirmed.clone()),
            (Selling { attempt: 1 }, 1, dust(), dusty.clone()),
            (Selling { attempt: 1 }, 1, held(), Selling { attempt: 1 }),
            // Restoring
            (Restoring, 1, SellIssued, Restoring),
            (Restoring, 1, filled("0"), Restoring),
            (Restoring, 1, SellFailed, Restoring),
            (Restoring, 1, ProtectionRestored, waiting.clone()),
            (Restoring, 1, TimerElapsed, Restoring),
            (Restoring, 1, gone(), confirmed.clone()),
            (Restoring, 1, dust(), dusty.clone()),
            (Restoring, 1, held(), Restoring),
            // WaitingPrice
            (waiting.clone(), 1, SellIssued, waiting.clone()),
            (waiting.clone(), 1, filled("0"), waiting.clone()),
            (waiting.clone(), 1, SellFailed, waiting.clone()),
            (waiting.clone(), 1, ProtectionRestored, waiting.clone()),
            (waiting.clone(), 1, TimerElapsed, Pending),
            (waiting.clone(), 1, gone(), confirmed.clone()),
            (waiting.clone(), 1, dust(), dusty.clone()),
            (waiting.clone(), 1, held(), waiting.clone()),
        ];
        for (state, attempts, event, expected) in table {
            let mut flatten = Flatten::resume(state.clone(), attempts, dec("0.001"));
            assert_eq!(flatten.step(event, T0), &expected, "{state:?} on {event:?}");
        }
        // A confirmed flatten stays as it is, whatever happens.
        for settled in [confirmed, dusty] {
            for event in [
                SellIssued,
                filled("1"),
                SellFailed,
                ProtectionRestored,
                TimerElapsed,
                held(),
            ] {
                let mut flatten = Flatten::resume(settled.clone(), 2, dec("0.001"));
                assert_eq!(
                    flatten.step(event, T0),
                    &settled,
                    "{settled:?} on {event:?}"
                );
            }
        }
    }
}
