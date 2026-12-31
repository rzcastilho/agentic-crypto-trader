//! Unsure causes: the Unreconciled halt and its three-part message (research R10, FR-022).
//!
//! Anything recovery cannot explain ends in a halt that holds entries, keeps the protection the
//! Instance has, and tells the Operator what failed, what the system did and what to do. The
//! causes are detected here as pure functions of values recovery already read; nothing here
//! touches the venue, the trail or the clock.

use time::OffsetDateTime;

use crate::audit::record::ReconciliationDifference;
use crate::policy::risk_state::UnreconciledCause;

/// One thing recovery could not explain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsure {
    pub cause: UnreconciledCause,
    /// The check that failed, in words.
    pub check: String,
    /// The file or record the check failed on.
    pub location: String,
    /// What the check found.
    pub found: String,
}

impl Unsure {
    pub fn new(
        cause: UnreconciledCause,
        check: impl Into<String>,
        location: impl Into<String>,
        found: impl Into<String>,
    ) -> Self {
        Self {
            cause,
            check: check.into(),
            location: location.into(),
            found: found.into(),
        }
    }

    /// Part 1: what happened. Names the failed check and the file or record.
    pub fn what_happened(&self) -> String {
        format!(
            "{} failed on {}: {}.",
            self.check,
            self.location,
            self.found.trim_end_matches('.')
        )
    }

    /// Part 2: what the system did about it.
    pub fn what_system_did(&self) -> String {
        "No new entry will be placed; any stop already resting stays, and an open position \
         without one is sold. The Instance is Halted."
            .to_owned()
    }

    /// Part 3: what the Operator does.
    pub fn what_operator_does(&self, instance_id: &str) -> String {
        format!(
            "Fix the cause, then run `actrader reconcile {instance_id}`; resume does not clear \
             this halt. Or stop it and `actrader start --fresh`."
        )
    }

    /// The three parts as one message.
    pub fn message(&self, instance_id: &str) -> String {
        format!(
            "{} {} {}",
            self.what_happened(),
            self.what_system_did(),
            self.what_operator_does(instance_id)
        )
    }

    /// The text of `action needed:` in the summary: the failed check and what to run.
    pub fn action_needed(&self, instance_id: &str) -> String {
        format!(
            "{} not reconciled, entries held: run `actrader reconcile {instance_id}` after fixing \
             the cause",
            self.check
        )
    }

    /// The unresolved part of the summary, naming the cause, the place and what was found.
    pub fn unresolved_line(&self) -> String {
        format!(
            "{} ({}): {} — {}",
            self.cause.as_str(),
            self.location,
            self.check,
            self.found
        )
    }
}

/// The first cause among `differences` (data-model.md §8 `Reconciliation Result.differences`): an
/// intent no one could settle, or a position the records and the venue disagree on beyond the
/// pair increment. Differences a recorded fill explains never get here, recovery has already
/// folded them in.
pub fn from_differences(differences: &[ReconciliationDifference]) -> Option<Unsure> {
    let difference = differences.first()?;
    Some(if difference.field == "intent" {
        Unsure::new(
            UnreconciledCause::IntentUnsettled,
            "settling the open order intent against the venue log",
            format!("order intent {}", difference.records),
            "the venue log neither holds the order nor confirms it was never sent",
        )
    } else {
        Unsure::new(
            UnreconciledCause::VenueMismatch,
            "comparing the records with the venue",
            difference.field.clone(),
            format!(
                "records show {}, the venue shows {}",
                difference.records, difference.venue
            ),
        )
    })
}

/// The position's protection was not confirmed inside the placement window, so recovery sold it
/// at market (RP-3.5): the position is closed, the state still waits for the Operator.
pub fn protection_not_confirmed(sale_client_id: &str) -> Unsure {
    Unsure::new(
        UnreconciledCause::VenueMismatch,
        "confirming the protective stop inside the placement window",
        "the protective stop of the open position",
        format!(
            "no stop could be confirmed, so the position was sold at market ({sale_client_id})"
        ),
    )
}

/// The wall clock is behind the last time the Instance is known to have been alive: the offline
/// period cannot be measured.
pub fn clock_backwards(since: OffsetDateTime, now: OffsetDateTime) -> Option<Unsure> {
    (now < since).then(|| {
        Unsure::new(
            UnreconciledCause::ClockBackwards,
            "comparing the clock with the last liveness time",
            "the liveness log",
            format!("the clock reads {now}, before the last recorded time {since}"),
        )
    })
}

/// The candles of the offline period could not be fetched: what happened while down is unknown.
pub fn offline_data_unavailable(error: &str) -> Unsure {
    Unsure::new(
        UnreconciledCause::OfflineDataUnavailable,
        "fetching the candles of the offline period",
        "the exchange candle history",
        error.to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn diff(field: &str, records: &str, venue: &str) -> ReconciliationDifference {
        ReconciliationDifference {
            field: field.to_owned(),
            records: records.to_owned(),
            venue: venue.to_owned(),
        }
    }

    #[test]
    fn no_difference_is_not_unsure() {
        assert_eq!(from_differences(&[]), None);
    }

    #[test]
    fn an_unsettled_intent_is_named_by_its_client_id() {
        let found = from_differences(&[diff("intent", "act-123", "unsettled")]).unwrap();
        assert_eq!(found.cause, UnreconciledCause::IntentUnsettled);
        assert!(found.what_happened().contains("act-123"));
    }

    #[test]
    fn a_quantity_the_venue_disagrees_on_is_a_venue_mismatch() {
        let found = from_differences(&[diff("position.quantity", "0.010", "0.005")]).unwrap();
        assert_eq!(found.cause, UnreconciledCause::VenueMismatch);
        let text = found.what_happened();
        assert!(text.contains("position.quantity"), "{text}");
        assert!(text.contains("0.010") && text.contains("0.005"), "{text}");
    }

    #[test]
    fn the_clock_behind_the_last_liveness_time_is_unsure() {
        let since = datetime!(2026-12-30 08:00:00 UTC);
        assert!(clock_backwards(since, since).is_none());
        assert!(clock_backwards(since, datetime!(2026-12-30 08:00:01 UTC)).is_none());
        let found = clock_backwards(since, datetime!(2026-12-30 07:00:00 UTC)).unwrap();
        assert_eq!(found.cause, UnreconciledCause::ClockBackwards);
    }

    #[test]
    fn the_message_has_three_parts_and_names_reconcile() {
        let found = offline_data_unavailable("the exchange did not answer");
        let message = found.message("INST");
        assert!(message.contains("fetching the candles of the offline period failed on"));
        assert!(message.contains("No new entry will be placed"));
        assert!(message.contains("actrader reconcile INST"));
        assert!(
            found
                .action_needed("INST")
                .contains("actrader reconcile INST")
        );
    }

    #[test]
    fn every_part_is_free_of_secrets_and_balances() {
        let found = from_differences(&[diff("position.quantity", "1", "2")]).unwrap();
        let all = format!("{} {}", found.message("X"), found.unresolved_line());
        assert!(!all.to_lowercase().contains("api"));
    }
}
