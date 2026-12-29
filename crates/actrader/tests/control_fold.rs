//! `KillProgress` and the Operator Action history rebuilt from a trail (feature 010,
//! data-model.md §6), including an interrupted flatten found again after a restart. Hermetic.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use actrader::approval::request::{RequestId, Status};
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::record::{
    ActionValues, ApprovalEvent, ExecutionEntry, ExecutionEvent, ExitType, FlattenAttempt,
    FlattenAttemptOutcome, KillDetail, OperatorActionEntry, OrderStatus, OrderUpdate,
    PositionClosed, ProtectionRestored, Residual, StatusEvent, StatusReason,
};
use actrader::audit::trail::TrailWriter;
use actrader::clock::ManualClock;
use actrader::control::fold::{Cancelled, ControlFold, FlattenState, fold_trail};
use actrader::control::request::{ActionType, KillChoice, Origin, Outcome};
use actrader::domain::state::InstanceState;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use common::approval::approval_entry;
use common::policy::dec;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

const AT: OffsetDateTime = datetime!(2026-12-28 10:15:03 UTC);

struct Rig {
    _dir: tempfile::TempDir,
    trail: PathBuf,
    checkpoint: PathBuf,
    ids: SequenceIdGenerator,
    instance: InstanceId,
    position: Uuid,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let trail = dir.path().join("trail.jsonl");
        let checkpoint = dir.path().join("checkpoint.json");
        Checkpoint::create_empty(&checkpoint, &ManualClock::new(AT)).unwrap();
        let ids = SequenceIdGenerator::new();
        let instance = ids.next_id();
        Self {
            _dir: dir,
            trail,
            checkpoint,
            ids,
            instance,
            position: Uuid::now_v7(),
        }
    }

    fn writer(&self) -> TrailWriter {
        TrailWriter::open(
            &self.trail,
            &self.checkpoint,
            Arc::new(ManualClock::new(AT)),
        )
        .unwrap()
    }

    fn values(&self, state: InstanceState) -> ActionValues {
        ActionValues {
            state,
            position_qty: Some(dec("0.5")),
            stop: Some(dec("90")),
            peak: Some(dec("10000")),
            threshold: "unlimited".to_owned(),
        }
    }

    fn action(
        &self,
        action_type: ActionType,
        outcome: Outcome,
        choice: Option<KillChoice>,
    ) -> OperatorActionEntry {
        let before = self.values(InstanceState::Running);
        let after = if outcome == Outcome::Done {
            self.values(InstanceState::Killed)
        } else {
            before.clone()
        };
        OperatorActionEntry {
            v: 1,
            record_id: self.ids.next_id(),
            instance_id: self.instance,
            action_id: *self.ids.next_id().as_uuid(),
            action_type,
            origin: Origin::CommandLine,
            confirmation_text: "confirmed".to_owned(),
            confirmation_given: true,
            outcome,
            refusal: (outcome == Outcome::Refused).then(|| actrader::audit::record::Refusal {
                rule_id: "flatten-in-progress".to_owned(),
                measured: None,
                limit: None,
                message: "flatten still in progress".to_owned(),
            }),
            before,
            after,
            kill: choice.map(|choice| KillDetail { choice }),
            decision_ref: None,
            evaluation: None,
            at: AT,
        }
    }

    fn execution(&self, event: ExecutionEvent) -> ExecutionEntry {
        ExecutionEntry::new(self.ids.next_id(), self.instance, AT, event)
            .with_position(self.position)
    }

    fn attempt(&self, attempt: u32, outcome: FlattenAttemptOutcome, secs: i64) -> ExecutionEntry {
        self.execution(ExecutionEvent::FlattenAttempt(FlattenAttempt {
            attempt,
            outcome,
            next_at: (outcome != FlattenAttemptOutcome::Placed)
                .then(|| AT + Duration::seconds(secs)),
        }))
    }

    fn fold(&self) -> ControlFold {
        fold_trail(&self.trail).unwrap()
    }
}

fn closed() -> ExecutionEvent {
    ExecutionEvent::PositionClosed(PositionClosed {
        exit_type: ExitType::Forced,
        gross_result: dec("-1"),
        fees_quote: dec("0.1"),
        net_result: dec("-1.1"),
        gap_risk_quote: dec("0"),
        dust_quantity: dec("0"),
        closed_at: AT,
    })
}

#[test]
fn an_empty_or_missing_trail_folds_to_nothing() {
    let rig = Rig::new();
    assert_eq!(rig.fold(), ControlFold::new());
    rig.writer(); // an existing, empty trail
    let fold = rig.fold();
    assert!(fold.history.is_empty() && fold.kill.is_none());
}

#[test]
fn a_keep_positions_kill_has_no_flatten_state() {
    let rig = Rig::new();
    let kill = rig.action(
        ActionType::Kill,
        Outcome::Done,
        Some(KillChoice::KeepPositions),
    );
    rig.writer().append_operator_action(&kill).unwrap();
    let fold = rig.fold();
    let progress = fold.kill.expect("a kill in force");
    assert_eq!(progress.choice, KillChoice::KeepPositions);
    assert_eq!(progress.origin, Origin::CommandLine);
    assert_eq!(progress.at, AT);
    assert_eq!(progress.flatten, None);
    assert!(!progress.flatten_in_progress());
    assert_eq!(fold.history, vec![kill]);
}

#[test]
fn a_flatten_walks_pending_selling_waiting_restoring_and_confirmed() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    writer
        .append_operator_action(&rig.action(
            ActionType::Kill,
            Outcome::Done,
            Some(KillChoice::Flatten),
        ))
        .unwrap();
    drop(writer);
    assert_eq!(
        rig.fold().kill.unwrap().flatten,
        Some(FlattenState::Pending)
    );

    let steps: Vec<(ExecutionEntry, FlattenState)> = vec![
        (
            rig.attempt(1, FlattenAttemptOutcome::Placed, 0),
            FlattenState::Selling { attempt: 1 },
        ),
        (
            rig.attempt(2, FlattenAttemptOutcome::NoPrice, 2),
            FlattenState::WaitingPrice {
                next_at: Some(AT + Duration::seconds(2)),
            },
        ),
        (
            rig.execution(ExecutionEvent::ProtectionRestored(ProtectionRestored {
                stop_order: Uuid::now_v7(),
                target_order: Some(Uuid::now_v7()),
                quantity: dec("0.5"),
            })),
            // The restore belongs to the failed attempt: still waiting for the timer.
            FlattenState::WaitingPrice {
                next_at: Some(AT + Duration::seconds(2)),
            },
        ),
        (
            rig.attempt(3, FlattenAttemptOutcome::Placed, 0),
            FlattenState::Selling { attempt: 3 },
        ),
        (
            rig.execution(closed()),
            FlattenState::Confirmed { residual: None },
        ),
    ];
    for (entry, expected) in steps {
        rig.writer().append_execution(&entry).unwrap();
        let progress = rig.fold().kill.unwrap();
        assert_eq!(progress.flatten, Some(expected));
    }
    assert!(!rig.fold().kill.unwrap().flatten_in_progress());
}

#[test]
fn a_failed_sale_with_no_timer_yet_reads_as_restoring_after_a_restore() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    writer
        .append_operator_action(&rig.action(
            ActionType::Kill,
            Outcome::Done,
            Some(KillChoice::Flatten),
        ))
        .unwrap();
    writer
        .append_execution(
            &rig.execution(ExecutionEvent::ProtectionRestored(ProtectionRestored {
                stop_order: Uuid::now_v7(),
                target_order: None,
                quantity: dec("0.5"),
            })),
        )
        .unwrap();
    drop(writer);
    assert_eq!(
        rig.fold().kill.unwrap().flatten,
        Some(FlattenState::Restoring)
    );
}

#[test]
fn dust_confirms_the_flatten_with_its_residual() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    writer
        .append_operator_action(&rig.action(
            ActionType::Kill,
            Outcome::Done,
            Some(KillChoice::Flatten),
        ))
        .unwrap();
    writer
        .append_execution(&rig.execution(ExecutionEvent::Residual(Residual {
            quantity: dec("0.0004"),
            min_quantity: dec("0.001"),
            at: AT,
        })))
        .unwrap();
    // The close that follows the residual keeps it.
    writer.append_execution(&rig.execution(closed())).unwrap();
    drop(writer);
    assert_eq!(
        rig.fold().kill.unwrap().flatten,
        Some(FlattenState::Confirmed {
            residual: Some(dec("0.0004"))
        })
    );
}

#[test]
fn an_interrupted_flatten_is_found_where_it_stopped_after_a_restart() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    writer
        .append_operator_action(&rig.action(
            ActionType::Kill,
            Outcome::Done,
            Some(KillChoice::Flatten),
        ))
        .unwrap();
    writer
        .append_execution(&rig.attempt(1, FlattenAttemptOutcome::Failed, 1))
        .unwrap();
    writer
        .append_execution(&rig.attempt(2, FlattenAttemptOutcome::Placed, 0))
        .unwrap();
    drop(writer); // the process dies here
    let first = rig.fold();
    let again = rig.fold();
    assert_eq!(first, again, "folding is deterministic");
    let progress = first.kill.unwrap();
    assert_eq!(progress.flatten, Some(FlattenState::Selling { attempt: 2 }));
    assert!(progress.flatten_in_progress());
}

#[test]
fn what_the_kill_cancelled_is_listed_orders_and_approvals() {
    let rig = Rig::new();
    let request = RequestId::generate(&rig.ids);
    let mut writer = rig.writer();
    // Before the kill: not the kill's doing.
    writer
        .append_execution(&rig.execution(ExecutionEvent::OrderUpdate(OrderUpdate {
            client_id: "before".to_owned(),
            status: OrderStatus::Cancelled,
            reason: None,
            at: AT,
        })))
        .unwrap();
    writer
        .append_operator_action(&rig.action(
            ActionType::Kill,
            Outcome::Done,
            Some(KillChoice::KeepPositions),
        ))
        .unwrap();
    writer
        .append_execution(&rig.execution(ExecutionEvent::OrderUpdate(OrderUpdate {
            client_id: "entry-1".to_owned(),
            status: OrderStatus::Cancelled,
            reason: Some("kill".to_owned()),
            at: AT,
        })))
        .unwrap();
    writer
        .append_execution(&rig.execution(ExecutionEvent::OrderUpdate(OrderUpdate {
            client_id: "other".to_owned(),
            status: OrderStatus::Open,
            reason: None,
            at: AT,
        })))
        .unwrap();
    writer
        .append_approval(&approval_entry(
            &rig.ids,
            rig.instance,
            AT,
            ApprovalEvent::Status(StatusEvent {
                request_id: request,
                status: Status::Cancelled,
                reason: Some(StatusReason::KillSwitch),
                failed_rules: vec![],
                approved_quantity: None,
            }),
        ))
        .unwrap();
    // A halt cancellation is not the kill's.
    writer
        .append_approval(&approval_entry(
            &rig.ids,
            rig.instance,
            AT,
            ApprovalEvent::Status(StatusEvent {
                request_id: RequestId::generate(&rig.ids),
                status: Status::Cancelled,
                reason: Some(StatusReason::Halt),
                failed_rules: vec![],
                approved_quantity: None,
            }),
        ))
        .unwrap();
    drop(writer);
    assert_eq!(
        rig.fold().kill.unwrap().cancelled,
        vec![
            Cancelled::Order {
                client_id: "entry-1".to_owned()
            },
            Cancelled::Approval {
                request_id: request
            }
        ]
    );
}

#[test]
fn history_keeps_refused_and_no_change_actions_and_finds_a_request_id() {
    let rig = Rig::new();
    let done = rig.action(
        ActionType::Kill,
        Outcome::Done,
        Some(KillChoice::KeepPositions),
    );
    let again = rig.action(
        ActionType::Kill,
        Outcome::NoChange,
        Some(KillChoice::Flatten),
    );
    let refused = rig.action(ActionType::ResumeKilled, Outcome::Refused, None);
    let mut writer = rig.writer();
    for entry in [&done, &again, &refused] {
        writer.append_operator_action(entry).unwrap();
    }
    drop(writer);
    let fold = rig.fold();
    assert_eq!(
        fold.history,
        vec![done.clone(), again.clone(), refused.clone()]
    );
    assert_eq!(fold.recorded(again.action_id), Some(&again));
    assert_eq!(fold.recorded(Uuid::now_v7()), None);
    // Neither the no-change nor the refusal changed the kill in force.
    let progress = fold.kill.unwrap();
    assert_eq!(progress.choice, KillChoice::KeepPositions);
}

#[test]
fn a_done_resume_ends_the_kill_and_a_later_kill_starts_a_new_one() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    writer
        .append_operator_action(&rig.action(
            ActionType::Kill,
            Outcome::Done,
            Some(KillChoice::Flatten),
        ))
        .unwrap();
    writer
        .append_operator_action(&rig.action(ActionType::ResumeKilled, Outcome::Done, None))
        .unwrap();
    drop(writer);
    assert_eq!(rig.fold().kill, None);
    // Execution entries with no kill in force fold to nothing.
    rig.writer()
        .append_execution(&rig.attempt(1, FlattenAttemptOutcome::Placed, 0))
        .unwrap();
    assert_eq!(rig.fold().kill, None);
    rig.writer()
        .append_operator_action(&rig.action(
            ActionType::Kill,
            Outcome::Done,
            Some(KillChoice::KeepPositions),
        ))
        .unwrap();
    let progress = rig.fold().kill.unwrap();
    assert_eq!(progress.choice, KillChoice::KeepPositions);
    assert_eq!(rig.fold().history.len(), 3);
}
