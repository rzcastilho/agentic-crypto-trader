//! Restart and recovery (feature 014): deterministic and model-free. Decides which prior
//! Instance a start resumes, detects the offline period, reconciles against the venue log and
//! writes the Recovery Summary. Nothing here may import `gateway` or `agents` (Constitution I,
//! FR-024); `tests/recovery_authority.rs` enforces it.
//!
//! One Instance's failure never reaches another (FR-023). Every write recovery makes is to the
//! recovering Instance's own files (record, trail, sidecars, liveness log) and, for the one
//! record of the Instance it replaces at a fresh start, its `superseded_by` mark. The shared
//! account log gets single appended entries, through the alert store's own locked section and
//! never a clear (`alerts::sources::raise_from`); a failed append is held in memory, not left
//! half written. Other Instances are only read, and without writing (`Store::peek`,
//! [`siblings`]). `tests/recovery_isolation.rs` holds it to this.

pub mod choice;
pub mod fresh;
pub mod liveness;
pub mod matcher;
pub mod missed;
pub mod reconcile;
pub mod siblings;
pub mod summary;
pub mod unsure;

use time::OffsetDateTime;

use crate::audit::cycle::LATE_AFTER;
use crate::audit::record::{
    DetectedBy, OfflinePeriod, OfflineReason, ProtectionAction, ProtectionOutcome, RecoveryEvent,
    RecoverySummary, SkipReason, SkippedAggregate, SummaryApprovals, SummarySettings,
    SummarySkipped,
};
use crate::audit::trail::TrailError;
use crate::domain::interval::Interval;
use crate::exchange::types::Candle;
use crate::execution::task::{ReplayOutcome, ReplayProtectionAction};
use crate::ids::{IdGenerator, InstanceId};

/// What recovery needs to know about the Instance that stopped, all of it read before anything is
/// written (so a rerun reads the same values).
#[derive(Debug, Clone)]
pub struct RecoveryInputs {
    /// Requested values a resume with the previous settings did not apply (FR-005).
    pub settings_not_applied: Vec<crate::audit::record::SettingNotApplied>,
    pub instance_id: InstanceId,
    /// Attributes this attempt only; it changes per process start (data-model.md §2).
    pub run_id: InstanceId,
    pub interval: Interval,
    /// The last time the Instance is known to have been alive.
    pub since: OffsetDateTime,
    /// When recovery runs.
    pub now: OffsetDateTime,
    /// The prior run ended with a normal stop.
    pub stopped_normally: bool,
    pub detected_by: DetectedBy,
    /// The close time of the last Decision Record the trail holds.
    pub last_cycle_close: Option<OffsetDateTime>,
    /// The close of a cycle that started and left no closing record (FR-014): recorded as
    /// abandoned, never replayed. `None` when no cycle was in flight.
    pub interrupted_close: Option<OffsetDateTime>,
    /// The closed candles of the offline period, oldest first.
    pub candles: Vec<Candle>,
    /// The daily reset moved across the downtime.
    pub reset_while_down: bool,
    /// A kill is still in force (FR-013): recovery leaves it.
    pub killed: bool,
    /// A halt is active (FR-013): recovery leaves it.
    pub halted: bool,
    /// Why the Instance is halted, for the summary.
    pub halt_reason: Option<String>,
    /// The position as the records show it before the offline fills, for the summary.
    pub position_before: String,
    /// The attempt number: one more than the reconciliations already on the trail.
    pub attempt: u32,
    /// Causes found before recovery ran (unreadable or unverifiable state, an unknown record kind,
    /// offline data not available): each leaves the state unsure (FR-022).
    pub unsure: Vec<unsure::Unsure>,
}

/// What recovery does to the running world: the trail, the executor and the approval desk. The
/// Instance implements it; tests use a recording fake.
#[allow(async_fn_in_trait)]
pub trait RecoveryEnv {
    /// Whether a record with this id is already on the trail (a rerun skips it, FR-015).
    fn stored(&self, record_id: &InstanceId) -> bool;
    /// Write the skipped Decision Record of one missed close.
    fn write_skipped(
        &mut self,
        close_time: OffsetDateTime,
        record_id: InstanceId,
        reason: SkipReason,
    ) -> Result<(), TrailError>;
    /// Append a `recovery` entry under `record_id`.
    fn append(&mut self, record_id: InstanceId, event: RecoveryEvent) -> Result<(), TrailError>;
    /// Write the Decision Record of the cycle that was running when the process ended: outcome
    /// `abandoned`, reason `interrupted`.
    fn write_abandoned(
        &mut self,
        close_time: OffsetDateTime,
        record_id: InstanceId,
    ) -> Result<(), TrailError>;
    /// The in-flight cycle is accounted for: forget that it was running.
    fn clear_in_flight(&mut self);
    /// Reconciliation step 1: settle every open order intent by client-id lookup in the venue log
    /// (FR-011). Nothing is sent to the venue.
    async fn resolve_intents(&mut self) -> crate::execution::task::IntentResolution {
        crate::execution::task::IntentResolution::default()
    }
    /// Replay the offline candles against the resting orders (reconciliation steps 2–4).
    async fn replay(&mut self, candles: Vec<Candle>) -> ReplayOutcome;
    /// Expire or cancel the approvals pending at the stop (FR-014).
    fn settle_approvals(&mut self, now: OffsetDateTime) -> SummaryApprovals;
    /// The position as the records show it after the replay.
    fn position_after(&self) -> String;
    /// What the records and the executor still disagree on after the replay (FR-011 step 5):
    /// figures no recorded fill explains. Empty when they agree.
    async fn differences(&mut self) -> Vec<crate::audit::record::ReconciliationDifference> {
        Vec::new()
    }
}

/// The state recovery ends in (FR-013: never better than it found it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reached {
    Running,
    Halted,
    Killed,
}

#[derive(Debug, Clone)]
pub struct RecoveryOutcome {
    pub reached: Reached,
    /// What recovery could not explain, if anything: the Instance is Halted with
    /// `HaltRule::Unreconciled` and this text (FR-022).
    pub unsure: Option<unsure::Unsure>,
    pub offline: OfflinePeriod,
    pub summary: RecoverySummary,
}

/// Why the offline period began (data-model.md §6 `Offline Period.reason`).
fn offline_reason(inputs: &RecoveryInputs) -> OfflineReason {
    // A gap noticed in a living process is a sleep; stale data with no gap is lost connectivity
    // (FR-017). Only a start can find an Instance that was not running.
    match inputs.detected_by {
        DetectedBy::LivenessGap => return OfflineReason::AsleepOrSuspended,
        DetectedBy::Freshness => return OfflineReason::NoConnectivity,
        DetectedBy::Start => {}
    }
    if inputs.stopped_normally {
        OfflineReason::StoppedNormally
    } else {
        OfflineReason::InstanceNotRunning
    }
}

/// How the prior run ended, in words, for the summary. A gap found in a living process is not a
/// stop, and the summary must not claim one.
fn how_stopped(inputs: &RecoveryInputs) -> &'static str {
    match offline_reason(inputs) {
        OfflineReason::NoConnectivity => "did not stop: connection lost",
        OfflineReason::AsleepOrSuspended => "did not stop: computer asleep or suspended",
        OfflineReason::StoppedNormally => "stopped normally",
        OfflineReason::InstanceNotRunning => "stopped unexpectedly",
    }
}

/// A stretch of time the Instance was not working, found while the process lived (FR-017): the
/// cycle task runs recovery for it between cycles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub since: OffsetDateTime,
    pub until: OffsetDateTime,
    /// `LivenessGap` for a sleep, `Freshness` for lost connectivity.
    pub detected_by: DetectedBy,
    /// `2` when this pass finishes a reconciliation the start left pending.
    pub part: u8,
    /// When the machine woke, for a sleep (`until` of the gap); closes after it were missed for
    /// want of a connection when the pass is a retry.
    pub woke_at: Option<OffsetDateTime>,
}

/// How one pass of [`Recovery::run_with`] differs from a plain run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunMode {
    /// `2` when the pass finishes a reconciliation an earlier one left pending (FR-010).
    pub part: u8,
    /// The venue cannot be reached: write what needs no venue, leave the reconciliation pending
    /// (`pending_no_connectivity`) and reach Running with entries held.
    pub pending: bool,
    /// See [`Gap::woke_at`].
    pub woke_at: Option<OffsetDateTime>,
}

impl Default for RunMode {
    fn default() -> Self {
        Self {
            part: 1,
            pending: false,
            woke_at: None,
        }
    }
}

/// An offline period that has begun and is not closed yet (FR-017): what the dashboard shows as
/// "offline since" while entries are held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenOffline {
    pub since: OffsetDateTime,
    pub reason: OfflineReason,
}

/// Who may start a cycle, a proposal or an exposure-changing action (FR-010, FR-017): nothing
/// does while recovery runs, nor while the Instance is offline, nor while a reconciliation is
/// pending for want of a connection. Shared by the liveness task, the cycle task and the
/// Instance's views.
#[derive(Debug, Default)]
pub struct RecoveryGate {
    running: std::sync::atomic::AtomicBool,
    open: std::sync::Mutex<Option<OpenOffline>>,
    /// The reconciliation is pending for want of a connection since this time: retried every
    /// liveness tick until one succeeds (FR-010).
    pending: std::sync::Mutex<Option<Gap>>,
}

impl RecoveryGate {
    /// Recovery begins: nothing starts until [`Self::finish`].
    pub fn begin(&self) {
        self.running
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Recovery ended and the Instance is reconciled: cycles may run again.
    pub fn finish(&self) {
        self.running
            .store(false, std::sync::atomic::Ordering::SeqCst);
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The reconciliation could not reach the venue: keep the gate closed and retry.
    pub fn set_pending(&self, gap: Gap) {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(gap);
    }

    /// The gap whose reconciliation is pending, if one is.
    pub fn pending(&self) -> Option<Gap> {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An offline period has begun at `since` and stays open until [`Self::finish`]. The first
    /// call wins: a period is never re-opened later than it began.
    pub fn open_offline(&self, since: OffsetDateTime, reason: OfflineReason) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if open.is_none() {
            *open = Some(OpenOffline { since, reason });
        }
        self.running
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The open offline period, if any.
    pub fn offline(&self) -> Option<OpenOffline> {
        *self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether anything that starts a cycle or changes exposure must wait.
    pub fn is_closed(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::SeqCst)
    }
}

pub struct Recovery;

impl Recovery {
    /// Run recovery in the fixed order of FR-011: replay the offline candles against the resting
    /// orders, settle pending approvals, write the skipped cycles, then the closed offline
    /// period, the reconciliation result and the summary. No model call, no entry (FR-012,
    /// FR-024). Every record has an id derived from stored values, so a rerun after an
    /// interruption writes only what is missing and ends in the same state (FR-015).
    pub async fn run<E: RecoveryEnv>(
        inputs: &RecoveryInputs,
        env: &mut E,
        ids: &dyn IdGenerator,
    ) -> Result<RecoveryOutcome, TrailError> {
        Self::run_with(inputs, env, ids, RunMode::default()).await
    }

    /// [`Self::run`] with a part number and the pending mode (FR-010, FR-017). A pending pass
    /// writes no skipped cycle and no offline period (they are written, closed, by the pass that
    /// finishes it): it settles what the venue log alone can settle, records the reconciliation
    /// as `pending_no_connectivity` and a part 1 summary that says so.
    pub async fn run_with<E: RecoveryEnv>(
        inputs: &RecoveryInputs,
        env: &mut E,
        ids: &dyn IdGenerator,
        mode: RunMode,
    ) -> Result<RecoveryOutcome, TrailError> {
        let reason = offline_reason(inputs);

        // Step 1: what the stop left half-done is settled from the venue log before anything else
        // touches the venue; nothing is re-sent (FR-006, FR-011).
        let intents = env.resolve_intents().await;
        if mode.pending {
            return Self::pending(inputs, env, ids, reason, intents);
        }

        // Steps 2–4: the offline candles against the resting orders.
        let replayed = if inputs.candles.is_empty() {
            ReplayOutcome::default()
        } else {
            env.replay(inputs.candles.clone()).await
        };
        let fills_found = reconcile::offline_fills(&replayed.fills);
        // A position whose stop could not be established was sold at market (RP-3.5).
        let sold = replayed.sold.clone().or_else(|| intents.sold.clone());
        let protection = match &sold {
            Some(client_id) => Some(ProtectionOutcome {
                action: ProtectionAction::Sold,
                client_id: client_id.clone(),
            }),
            None => replayed.protection.as_ref().map(|found| ProtectionOutcome {
                action: match found.action {
                    ReplayProtectionAction::Confirmed => ProtectionAction::Confirmed,
                    ReplayProtectionAction::Placed => ProtectionAction::Placed,
                    ReplayProtectionAction::Amended => ProtectionAction::Amended,
                },
                client_id: found.client_id.clone(),
            }),
        };

        // Pending approvals do not survive the stop (FR-014).
        let approvals = env.settle_approvals(inputs.now);

        // A cycle that started and never wrote its record is abandoned, not skipped and not
        // replayed (FR-014). Its close is the one record of that candle: the skipped cycles
        // start after it. A rerun finds the record stored (or the trail already past it).
        let mut last_cycle_close = inputs.last_cycle_close;
        if let Some(close) = inputs
            .interrupted_close
            .filter(|close| last_cycle_close.is_none_or(|last| *close > last))
        {
            let record_id =
                crate::audit::cycle::skipped_cycle_record_id(&inputs.instance_id, close);
            if !env.stored(&record_id) {
                env.write_abandoned(close, record_id)?;
            }
            last_cycle_close = Some(close);
        }
        env.clear_in_flight();

        // Skipped cycles (FR-016): one record each, the first 288, then one aggregate.
        let span = missed::OfflineSpan {
            reason,
            woke_at: mode.woke_at,
            recovery_started_at: inputs.now,
        };
        let plan = missed::plan(
            &inputs.instance_id,
            last_cycle_close.unwrap_or(inputs.since),
            inputs.now,
            inputs.interval,
            LATE_AFTER,
            &span,
        );
        for missed in &plan.individual {
            if !env.stored(&missed.record_id) {
                env.write_skipped(missed.close_time, missed.record_id, missed.reason)?;
            }
        }
        if let Some(aggregate) = &plan.aggregate {
            write_aggregate(env, &inputs.instance_id, aggregate)?;
        }

        // The offline period, closed now that the Instance is reconciled. A clock behind the last
        // liveness time cannot measure it: it closes at its own start, empty (FR-022).
        let until = inputs.now.max(inputs.since);
        let offline = OfflinePeriod {
            period_id: crate::audit::cycle::skipped_cycle_record_id(
                &inputs.instance_id,
                inputs.since,
            ),
            since: inputs.since,
            until,
            duration_s: u64::try_from((until - inputs.since).whole_seconds()).unwrap_or(0),
            reason,
            missed_cycles: plan.total,
            detected_by: inputs.detected_by,
        };
        if !env.stored(&offline.period_id) {
            env.append(
                offline.period_id,
                RecoveryEvent::OfflinePeriod(offline.clone()),
            )?;
        }

        let differences = env.differences().await;
        // An intent no one could settle leaves the state unsure: reported as a difference for the
        // halt of user story 3.
        let mut differences = differences;
        differences.extend(intents.unsettled.iter().map(|client_id| {
            crate::audit::record::ReconciliationDifference {
                field: "intent".to_owned(),
                records: client_id.clone(),
                venue: "unsettled".to_owned(),
            }
        }));
        let orders: Vec<String> = intents
            .resolved
            .iter()
            .map(|intent| {
                if intents.sales.contains(&intent.client_id) {
                    // An interrupted kill flatten or manual close is verified, not repeated.
                    let check = crate::control::flatten::verify_sale(intent.outcome);
                    format!("{} {}", intent.client_id, check.describe())
                } else {
                    reconcile::order_line(intent)
                }
            })
            .collect();
        let differences_seen = differences.clone();
        let findings = reconcile::Findings {
            resolved_intents: intents.resolved,
            offline_fills: fills_found.clone(),
            protection: protection.clone(),
            cancelled_orphans: replayed.cancelled_orphans.clone(),
            differences,
        };
        env.append(
            ids.next_id(),
            RecoveryEvent::Reconciliation(reconcile::result(
                inputs.run_id,
                inputs.attempt,
                findings,
            )),
        )?;

        // Anything recovery cannot explain holds entries and waits for the Operator (FR-022).
        let unsure = inputs
            .unsure
            .first()
            .cloned()
            .or_else(|| unsure::clock_backwards(inputs.since, inputs.now))
            .or_else(|| sold.as_deref().map(unsure::protection_not_confirmed))
            .or_else(|| unsure::from_differences(&differences_seen));
        let reached = if inputs.killed {
            Reached::Killed
        } else if inputs.halted || unsure.is_some() {
            Reached::Halted
        } else {
            Reached::Running
        };
        let summary = RecoverySummary {
            summary_id: ids.next_id(),
            run_id: inputs.run_id,
            how_stopped: how_stopped(inputs).to_owned(),
            offline_period_ref: Some(offline.period_id),
            state_reached: match reached {
                Reached::Running => crate::domain::state::InstanceState::Running,
                Reached::Halted => crate::domain::state::InstanceState::Halted,
                Reached::Killed => crate::domain::state::InstanceState::Killed,
            },
            state_reason: match (reached, &inputs.halt_reason) {
                (Reached::Running, _) => "reconciled".to_owned(),
                (Reached::Killed, _) => "the kill is still in force".to_owned(),
                (Reached::Halted, _) if unsure.is_some() => unsure
                    .as_ref()
                    .map_or_else(String::new, |u| u.message(&inputs.instance_id.to_string())),
                (Reached::Halted, Some(why)) => why.clone(),
                (Reached::Halted, None) => "a halt is still in force".to_owned(),
            },
            position_change: position_change(&inputs.position_before, &env.position_after()),
            fills_found,
            protection,
            orders,
            approvals,
            skipped: SummarySkipped {
                total: plan.total,
                first: plan.first,
                last: plan.last,
                individually_recorded: u64::try_from(plan.individual.len()).unwrap_or(u64::MAX),
            },
            settings: SummarySettings {
                resumed: true,
                not_applied: inputs.settings_not_applied.clone(),
            },
            reset_while_down: inputs.reset_while_down,
            partial_records: Vec::new(),
            unreconciled: unsure.iter().map(unsure::Unsure::unresolved_line).collect(),
            pending: Vec::new(),
            action_needed: match reached {
                _ if unsure.is_some() => unsure
                    .as_ref()
                    .map(|u| u.action_needed(&inputs.instance_id.to_string())),
                Reached::Running => None,
                Reached::Halted => Some("resume the halted Instance when ready".to_owned()),
                Reached::Killed => Some("resume the killed Instance when ready".to_owned()),
            },
            part: mode.part,
        };
        env.append(summary.summary_id, RecoveryEvent::Summary(summary.clone()))?;
        Ok(RecoveryOutcome {
            reached,
            unsure,
            offline,
            summary,
        })
    }
}

impl Recovery {
    /// The pass that cannot reach the venue (FR-010): approvals settle, the abandoned cycle is
    /// written, the reconciliation is recorded as pending, and the Instance is Running with
    /// entries held until a later pass succeeds.
    fn pending<E: RecoveryEnv>(
        inputs: &RecoveryInputs,
        env: &mut E,
        ids: &dyn IdGenerator,
        reason: OfflineReason,
        intents: crate::execution::task::IntentResolution,
    ) -> Result<RecoveryOutcome, TrailError> {
        let approvals = env.settle_approvals(inputs.now);
        if let Some(close) = inputs.interrupted_close {
            let record_id =
                crate::audit::cycle::skipped_cycle_record_id(&inputs.instance_id, close);
            if !env.stored(&record_id) {
                env.write_abandoned(close, record_id)?;
            }
        }
        env.clear_in_flight();
        let mut result = reconcile::result(
            inputs.run_id,
            inputs.attempt,
            reconcile::Findings {
                resolved_intents: intents.resolved,
                offline_fills: Vec::new(),
                protection: None,
                cancelled_orphans: Vec::new(),
                differences: Vec::new(),
            },
        );
        result.status = crate::audit::record::ReconciliationStatus::PendingNoConnectivity;
        env.append(ids.next_id(), RecoveryEvent::Reconciliation(result))?;

        // The period stays open: it is written, closed, when the reconciliation finishes. The
        // summary still carries one for its first line.
        let offline = OfflinePeriod {
            period_id: crate::audit::cycle::skipped_cycle_record_id(
                &inputs.instance_id,
                inputs.since,
            ),
            since: inputs.since,
            until: inputs.now.max(inputs.since),
            duration_s: u64::try_from(
                (inputs.now.max(inputs.since) - inputs.since).whole_seconds(),
            )
            .unwrap_or(0),
            reason,
            missed_cycles: 0,
            detected_by: inputs.detected_by,
        };
        let summary = RecoverySummary {
            summary_id: ids.next_id(),
            run_id: inputs.run_id,
            how_stopped: how_stopped(inputs).to_owned(),
            offline_period_ref: None,
            state_reached: crate::domain::state::InstanceState::Running,
            state_reason: "reconciliation pending, no connectivity".to_owned(),
            position_change: format!("unchanged: {}", inputs.position_before),
            fills_found: Vec::new(),
            protection: None,
            orders: Vec::new(),
            approvals,
            skipped: SummarySkipped {
                total: 0,
                first: None,
                last: None,
                individually_recorded: 0,
            },
            settings: SummarySettings {
                resumed: true,
                not_applied: inputs.settings_not_applied.clone(),
            },
            reset_while_down: inputs.reset_while_down,
            partial_records: Vec::new(),
            unreconciled: Vec::new(),
            pending: vec![
                "reconciliation pending, no connectivity; entries are held and it is retried every 15 s"
                    .to_owned(),
            ],
            action_needed: None,
            part: 1,
        };
        env.append(summary.summary_id, RecoveryEvent::Summary(summary.clone()))?;
        Ok(RecoveryOutcome {
            reached: if inputs.killed {
                Reached::Killed
            } else if inputs.halted {
                Reached::Halted
            } else {
                Reached::Running
            },
            unsure: None,
            offline,
            summary,
        })
    }
}

fn position_change(before: &str, after: &str) -> String {
    if before == after {
        format!("unchanged: {after}")
    } else {
        format!("{before} -> {after}")
    }
}

/// The aggregate of the skipped cycles past the 288th is written once: its record id derives from
/// the Instance and its last close, so a rerun finds it on the trail.
fn write_aggregate<E: RecoveryEnv>(
    env: &mut E,
    instance_id: &InstanceId,
    aggregate: &SkippedAggregate,
) -> Result<(), TrailError> {
    let key = crate::audit::cycle::skipped_cycle_record_id(instance_id, aggregate.last_close);
    if env.stored(&key) {
        return Ok(());
    }
    env.append(key, RecoveryEvent::SkippedAggregate(aggregate.clone()))
}
