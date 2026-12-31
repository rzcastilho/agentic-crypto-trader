//! The decision of one evaluation tick, as a pure function (data-model.md `ConditionKey`).
//!
//! At most one active alert exists per condition key. A condition that holds with no active alert
//! is raised, one that holds with an active alert is seen again, and an active alert of a key this
//! evaluator owns whose condition no longer holds is cleared. Point events are raised once per
//! source record, are born resolved (the fold does that) and are never seen again or cleared.

use std::collections::HashSet;

use super::fold::AccountState;
use super::sources::Observation;
use super::{AlertId, ConditionKey, Scope};

/// What one tick does about one condition.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Append `alert_raised`.
    Raise(Observation),
    /// Append `alert_seen` for the active alert.
    Seen(AlertId),
    /// Append `alert_cleared` (reason `ConditionAbsent`) for the active alert.
    Clear(AlertId),
    /// Already recorded: nothing to append.
    NoOp,
}

/// Decide what to append, given the fold of the whole log and what holds now.
///
/// `owns` says which active keys this evaluator is responsible for clearing; keys it does not own
/// (another Instance's, or a type another task evaluates) are left alone.
pub fn decide(
    state: &AccountState,
    observations: &[Observation],
    owns: &dyn Fn(&ConditionKey) -> bool,
) -> Vec<Decision> {
    // Point events already raised, in any state, by key.
    let raised_points: HashSet<&ConditionKey> = state
        .alerts
        .values()
        .filter(|a| a.key.alert_type.is_point_event())
        .map(|a| &a.key)
        .collect();

    let mut decisions = Vec::new();
    let mut seen_keys: HashSet<&ConditionKey> = HashSet::new();
    for observation in observations {
        let key = &observation.key;
        if !seen_keys.insert(key) {
            continue;
        }
        if key.alert_type.is_point_event() {
            let behind_cursor = match (&key.scope, observation.trail_seq) {
                (Scope::Instance(id), Some(seq)) => state
                    .source_cursors
                    .get(&id.to_string())
                    .is_some_and(|cursor| *cursor >= seq),
                _ => false,
            };
            decisions.push(if behind_cursor || raised_points.contains(key) {
                Decision::NoOp
            } else {
                Decision::Raise(observation.clone())
            });
        } else {
            decisions.push(match state.active.get(key) {
                Some(id) => Decision::Seen(*id),
                None => Decision::Raise(observation.clone()),
            });
        }
    }

    let mut gone: Vec<(&ConditionKey, &AlertId)> = state
        .active
        .iter()
        .filter(|(key, _)| owns(key) && !seen_keys.contains(key))
        .collect();
    gone.sort();
    decisions.extend(gone.into_iter().map(|(_, id)| Decision::Clear(*id)));
    decisions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::AlertType;
    use crate::alerts::describe::DescriptionFields;
    use crate::ids::{IdGenerator, SequenceIdGenerator};

    fn observation(alert_type: AlertType, subject: &str, scope: Scope) -> Observation {
        Observation {
            key: ConditionKey {
                alert_type,
                scope,
                subject: subject.to_owned(),
            },
            description: DescriptionFields::UnreconciledState,
            instance_label: None,
            link: "/x".to_owned(),
            source_record: None,
            trail_seq: None,
        }
    }

    #[test]
    fn raise_seen_clear_and_duplicates() {
        use crate::alerts::fold::Alert;
        use time::OffsetDateTime;

        let ids = SequenceIdGenerator::new();
        let scope = Scope::Instance(ids.next_id());
        let o = observation(AlertType::ApprovalPending, "r1", scope.clone());
        let empty = AccountState::default();
        assert_eq!(
            decide(&empty, std::slice::from_ref(&o), &|_| true),
            vec![Decision::Raise(o.clone())]
        );
        // The same observation twice is still one decision.
        assert_eq!(decide(&empty, &[o.clone(), o.clone()], &|_| true).len(), 1);

        let id = AlertId::generate(&ids);
        let mut state = AccountState::default();
        state.active.insert(o.key.clone(), id);
        state.alerts.insert(
            id,
            Alert {
                alert_id: id,
                seq: 1,
                key: o.key.clone(),
                severity: o.key.alert_type.severity(),
                description: serde_json::Value::Null,
                instance_label: None,
                link: String::new(),
                source_record: None,
                raised_at: OffsetDateTime::UNIX_EPOCH,
                last_seen_at: OffsetDateTime::UNIX_EPOCH,
                seen_count: 1,
                acknowledged_at: None,
                dismissed_at: None,
                cleared_at: None,
                clear_reason: None,
                stored: true,
            },
        );
        assert_eq!(
            decide(&state, std::slice::from_ref(&o), &|_| true),
            vec![Decision::Seen(id)]
        );
        assert_eq!(decide(&state, &[], &|_| true), vec![Decision::Clear(id)]);
        // A key the evaluator does not own is left alone.
        assert!(decide(&state, &[], &|_| false).is_empty());
    }
}
