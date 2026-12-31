//! The per-Instance alert evaluator (research R6): each tick it reads the Instance's snapshot,
//! folds the unseen tail of the account log, applies the episode decisions and appends
//! `alert_raised`, `alert_seen` and `alert_cleared`, all in one critical section of the store.
//!
//! The evaluator holds no handle to orders, stops, halts or approvals: it is handed a closure that
//! returns a [`SourceSnapshot`] value and nothing else (FR-004).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::watch;

use super::describe::DescriptionFields;
use super::episode::{Decision, decide};
use super::fold::{AccountState, Alert, ClearReason};
use super::sources::{Observation, SourceSnapshot, extract};
use super::store::{AccountEntry, AccountStore, EntryKind, NewEntry, StoreError};
use super::{AlertId, AlertType, ConditionKey, EVALUATOR_TICK, Scope};
use crate::clock::Clock;
use crate::ids::{IdGenerator, InstanceId};

/// Gives the evaluator what the Instance's read-only views say now.
pub type SnapshotProvider = Arc<dyn Fn() -> SourceSnapshot + Send + Sync>;

/// The alert types this evaluator raises and clears for its Instance.
const OWNED: [AlertType; 13] = [
    AlertType::ApprovalPending,
    AlertType::UnprotectedPosition,
    AlertType::UnreconciledState,
    AlertType::KillNotConfirmed,
    AlertType::EntryHaltedInsufficientBalance,
    AlertType::PairSuspendedWithPosition,
    AlertType::Halt,
    AlertType::LimitAbove80,
    AlertType::SpendCap,
    AlertType::Spend30DayWarning,
    AlertType::AgentLimitChangeAttempt,
    AlertType::StaleData,
    AlertType::ExchangeDegraded,
];

/// Instance-scoped conditions measured only while the Instance runs; a graceful stop ends them
/// (FR-008a). Stored-state conditions are not in this list: they stay active across a stop.
const ENDS_WITH_INSTANCE: [AlertType; 2] = [AlertType::StaleData, AlertType::ExchangeDegraded];

/// Account-scoped run-time conditions; they end only when the last Instance stops (FR-008a).
const ENDS_WITH_LAST_INSTANCE: [AlertType; 3] = [
    AlertType::ClockOffset,
    AlertType::LimitAbove80,
    AlertType::ChannelFailure,
];

/// The one condition of the storage failure (data-model.md §2: subject `store`).
fn store_unwritable_key() -> ConditionKey {
    ConditionKey {
        alert_type: AlertType::AlertStoreUnwritable,
        scope: Scope::Account,
        subject: "store".to_owned(),
    }
}

/// How often an `alert_seen` is written for one alert at most (research R14).
const SEEN_WRITE_EVERY: time::Duration = time::Duration::minutes(1);

/// Tells whether another Instance of the data directory is still running.
pub type OthersRunning = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct AlertEvaluator {
    store: Arc<AccountStore>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    instance_id: InstanceId,
    provider: SnapshotProvider,
    /// Seen counts held in memory, written at most once a minute per alert (R14).
    seen: Mutex<HashMap<AlertId, u64>>,
    others_running: Option<OthersRunning>,
}

impl AlertEvaluator {
    pub fn new(
        store: Arc<AccountStore>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        instance_id: InstanceId,
        provider: SnapshotProvider,
    ) -> Self {
        Self {
            store,
            clock,
            ids,
            instance_id,
            provider,
            seen: Mutex::new(HashMap::new()),
            others_running: None,
        }
    }

    /// How the evaluator learns, at a graceful stop, that it is the last Instance running. Without
    /// it the account-scoped conditions are never cleared by this evaluator.
    pub fn with_others_running(mut self, others_running: OthersRunning) -> Self {
        self.others_running = Some(others_running);
        self
    }

    /// One evaluation at `now`. Returns the entries appended (none when nothing changed, apart
    /// from the `alert_seen` of every condition that still holds).
    ///
    /// When the log cannot be written the decisions are kept in memory instead (FR-034): the
    /// alerts show as not yet stored, the sender still sends them, and they are appended with the
    /// next successful write. The failure itself is the Action-required `alert_store_unwritable`.
    pub fn evaluate(&self, now: OffsetDateTime) -> Result<Vec<AccountEntry>, StoreError> {
        let snapshot = (self.provider)();
        let observations = extract(&snapshot);
        let siblings_scanned = snapshot.siblings_scanned;
        let scope = Scope::Instance(self.instance_id);
        // Every evaluator judges a failed sibling from the same files, so any of them may clear
        // the alert once the Instance runs again or is superseded (R12).
        let owns = |key: &ConditionKey| {
            (key.scope == scope && OWNED.contains(&key.alert_type))
                || (siblings_scanned && key.alert_type == AlertType::InstanceStoppedUnexpectedly)
        };
        let point_cursor = observations
            .iter()
            .filter(|o| o.is_point_event())
            .filter_map(|o| o.trail_seq)
            .max();
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let mut entries_for = |state: &AccountState| {
            self.entries_for(state, &observations, &owns, point_cursor, now, &mut seen)
        };
        match self.store.transact(&self.instance_id, &mut entries_for) {
            Ok((state, written)) => {
                self.clear_store_unwritable(&state, now)?;
                Ok(written)
            }
            Err(error @ StoreError::Io { .. }) => {
                let state = self.store.fallback_state();
                let mut entries = entries_for(&state);
                if !state.active.contains_key(&store_unwritable_key()) {
                    entries.push(self.store_unwritable_raised());
                }
                self.store.hold(&self.instance_id, entries);
                tracing::warn!(%error, "the account alert log cannot be written; alerts are kept in memory");
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        }
    }

    /// The entries one evaluation appends, given the fold of the log.
    fn entries_for(
        &self,
        state: &AccountState,
        observations: &[Observation],
        owns: &dyn Fn(&ConditionKey) -> bool,
        point_cursor: Option<u64>,
        now: OffsetDateTime,
        seen: &mut HashMap<AlertId, u64>,
    ) -> Vec<NewEntry> {
        let mut entries = Vec::new();
        for decision in decide(state, observations, owns) {
            match decision {
                Decision::Raise(o) => entries.push(self.raised(&o)),
                Decision::Seen(id) => {
                    if let Some(alert) = state.alerts.get(&id) {
                        // The count moves in memory every tick; the log gets it once a minute.
                        let count = seen.get(&id).copied().unwrap_or(0).max(alert.seen_count) + 1;
                        seen.insert(id, count);
                        if now - alert.last_seen_at >= SEEN_WRITE_EVERY {
                            entries.push(NewEntry::new(
                                EntryKind::AlertSeen,
                                json!({
                                    "alert_id": id,
                                    "seen_count": count,
                                    "last_seen_at": now.format(&Rfc3339).expect("a timestamp formats"),
                                }),
                            ));
                        }
                    }
                }
                Decision::Clear(id) => {
                    if let Some(alert) = state.alerts.get(&id) {
                        let count = seen.remove(&id).unwrap_or(0).max(alert.seen_count);
                        entries.push(Self::cleared(
                            alert,
                            ClearReason::ConditionAbsent,
                            count,
                            now,
                        ));
                    }
                }
                Decision::NoOp => {}
            }
        }
        if let Some(seq) = point_cursor
            && state
                .source_cursors
                .get(&self.instance_id.to_string())
                .is_none_or(|cursor| *cursor < seq)
        {
            entries.push(NewEntry::new(
                EntryKind::SourceCursor,
                json!({"instance_id": self.instance_id.to_string(), "trail_seq": seq}),
            ));
        }
        entries
    }

    /// The Action-required alert for the failure itself (FR-034).
    fn store_unwritable_raised(&self) -> NewEntry {
        let key = store_unwritable_key();
        NewEntry::new(
            EntryKind::AlertRaised,
            json!({
                "alert_id": AlertId::generate(self.ids.as_ref()),
                "alert_type": key.alert_type,
                "severity": key.alert_type.severity(),
                "scope": key.scope,
                "subject": key.subject,
                "description": DescriptionFields::AlertStoreUnwritable,
                "link": "/alerts",
            }),
        )
    }

    /// The log took a write: `alert_store_unwritable` clears ("the next append succeeds").
    fn clear_store_unwritable(
        &self,
        state: &AccountState,
        now: OffsetDateTime,
    ) -> Result<(), StoreError> {
        let key = store_unwritable_key();
        if !state.active.contains_key(&key) {
            return Ok(());
        }
        self.store.transact(&self.instance_id, |state| {
            state
                .active
                .get(&key)
                .and_then(|id| state.alerts.get(id))
                .map(|alert| {
                    Self::cleared(alert, ClearReason::ConditionAbsent, alert.seen_count, now)
                })
                .into_iter()
                .collect()
        })?;
        Ok(())
    }

    /// `alert_cleared` with the clear time's `duration_s` (data-model.md `Alert.duration`), the
    /// figure the recovery notice reports.
    fn cleared(
        alert: &Alert,
        reason: ClearReason,
        seen_count: u64,
        now: OffsetDateTime,
    ) -> NewEntry {
        NewEntry::new(
            EntryKind::AlertCleared,
            json!({
                "alert_id": alert.alert_id,
                "reason": reason,
                "duration_s": (now - alert.raised_at).whole_seconds().max(0),
                "seen_count": seen_count,
            }),
        )
    }

    /// A graceful stop of this Instance (FR-008a): its run-time conditions end with
    /// `InstanceStopped`; when it was the last Instance running, the account-scoped run-time
    /// conditions end with `NoInstanceRunning`. Stored-state conditions stay active and are
    /// re-evaluated at the next start (FR-009).
    pub fn stop(
        &self,
        now: OffsetDateTime,
        last_instance: bool,
    ) -> Result<Vec<AccountEntry>, StoreError> {
        let own = Scope::Instance(self.instance_id);
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let (_, written) = self.store.transact(&self.instance_id, |state| {
            let mut ending: Vec<(&ConditionKey, AlertId, ClearReason)> = state
                .active
                .iter()
                .filter_map(|(key, id)| {
                    if key.scope == own && ENDS_WITH_INSTANCE.contains(&key.alert_type) {
                        Some((key, *id, ClearReason::InstanceStopped))
                    } else if last_instance
                        && key.scope == Scope::Account
                        && ENDS_WITH_LAST_INSTANCE.contains(&key.alert_type)
                    {
                        Some((key, *id, ClearReason::NoInstanceRunning))
                    } else {
                        None
                    }
                })
                .collect();
            ending.sort_by(|a, b| a.0.cmp(b.0));
            ending
                .into_iter()
                .filter_map(|(_, id, reason)| {
                    let alert = state.alerts.get(&id)?;
                    let count = seen.remove(&id).unwrap_or(0).max(alert.seen_count);
                    Some(Self::cleared(alert, reason, count, now))
                })
                .collect()
        })?;
        Ok(written)
    }

    fn raised(&self, o: &Observation) -> NewEntry {
        let alert_type = o.key.alert_type;
        NewEntry::new(
            EntryKind::AlertRaised,
            json!({
                "alert_id": AlertId::generate(self.ids.as_ref()),
                "alert_type": alert_type,
                "severity": alert_type.severity(),
                "scope": o.key.scope,
                "subject": o.key.subject,
                "description": o.description,
                "instance_label": o.instance_label,
                "link": o.link,
                "source_record": o.source_record,
            }),
        )
    }

    /// Evaluate every [`EVALUATOR_TICK`] until `shutdown` turns true (or its sender is dropped).
    /// A failed evaluation is logged and retried on the next tick; the log is never the reason the
    /// Instance stops.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        loop {
            if let Err(e) = self.evaluate(self.clock.now()) {
                tracing::warn!(error = %e, "alert evaluation failed; retrying at the next tick");
            }
            tokio::select! {
                () = tokio::time::sleep(EVALUATOR_TICK) => {}
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        let last = self.others_running.as_ref().is_some_and(|f| !f());
                        if let Err(e) = self.stop(self.clock.now(), last) {
                            tracing::warn!(error = %e, "the stop clearing of alerts failed");
                        }
                        return;
                    }
                }
            }
        }
    }
}
