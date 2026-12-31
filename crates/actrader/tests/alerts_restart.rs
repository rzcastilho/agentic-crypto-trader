//! US4 (013): restart in the middle of a condition (quickstart #6, SC-007, FR-009): the same
//! alert continues with no new notification; a condition no longer true is cleared with its
//! recovery notice; a new condition is raised. Hermetic: manual clock, scripted channel.

#[path = "common/alerts_eval.rs"]
mod alerts_eval;
mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::time::Duration;

use actrader::alerts::AlertType;
use actrader::alerts::fold::{ClearReason, NotificationKind};
use alerts_eval::Eval;

fn queued(e: &Eval) -> usize {
    e.rig.account.account_entries("notification_queued").len()
}

#[tokio::test]
async fn a_condition_still_true_after_a_restart_is_the_same_alert_with_no_new_notification() {
    let e = Eval::new();
    e.set(|s| s.unprotected_positions = vec!["pos-1".into()]);
    let mut sender = e.rig.sender();
    e.evaluate();
    sender.tick().await.unwrap();
    let before = e.alerts_of(AlertType::UnprotectedPosition);
    assert_eq!(before.len(), 1);
    let (queued_before, raised_before) = (
        queued(&e),
        e.rig.account.account_entries("alert_raised").len(),
    );

    // The Instance restarts: new evaluator, no memory of the earlier one.
    e.rig.advance(Duration::from_secs(120));
    let restarted = e.restarted();
    for _ in 0..3 {
        e.evaluate_with(&restarted);
        e.rig.advance(Duration::from_secs(5));
    }
    sender.tick().await.unwrap();

    let after = e.alerts_of(AlertType::UnprotectedPosition);
    assert_eq!(after.len(), 1, "no duplicate alert");
    assert_eq!(after[0].alert_id, before[0].alert_id, "the same alert");
    assert!(after[0].seen_count > before[0].seen_count);
    assert_eq!(
        e.rig.account.account_entries("alert_raised").len(),
        raised_before
    );
    // Only reminders may follow; no second alert notification, no recovery.
    assert_eq!(e.count(after[0].alert_id, NotificationKind::Alert), 1);
    assert_eq!(e.count(after[0].alert_id, NotificationKind::Recovery), 0);
    assert!(queued(&e) >= queued_before);
}

#[tokio::test]
async fn a_condition_no_longer_true_at_start_is_cleared_and_gets_one_recovery() {
    let e = Eval::new();
    e.set(|s| s.unprotected_positions = vec!["pos-1".into()]);
    let mut sender = e.rig.sender();
    e.evaluate();
    sender.tick().await.unwrap();
    let id = e.alerts_of(AlertType::UnprotectedPosition)[0].alert_id;

    // While the Instance was down the position was protected; at start the condition is gone.
    e.rig.advance(Duration::from_secs(600));
    e.set(|s| s.unprotected_positions.clear());
    let restarted = e.restarted();
    e.evaluate_with(&restarted);
    e.evaluate_with(&restarted);
    sender.tick().await.unwrap();
    sender.tick().await.unwrap();

    let alert = &e.alerts_of(AlertType::UnprotectedPosition)[0];
    assert_eq!(alert.clear_reason, Some(ClearReason::ConditionAbsent));
    assert_eq!(alert.duration(), Some(time::Duration::seconds(600)));
    assert_eq!(e.count(id, NotificationKind::Recovery), 1);
}

#[tokio::test]
async fn a_new_condition_at_start_is_raised_once() {
    let e = Eval::new();
    e.set(|s| s.pending_approval = Some("req-9".into()));
    let restarted = e.restarted();
    e.evaluate_with(&restarted);
    e.evaluate_with(&restarted);
    assert_eq!(e.alerts_of(AlertType::ApprovalPending).len(), 1);
}

#[test]
fn the_seen_count_is_written_at_most_once_a_minute_per_alert() {
    let e = Eval::new();
    e.set(|s| s.unprotected_positions = vec!["pos-1".into()]);
    // 120 evaluations 5 s apart: 10 minutes.
    for _ in 0..120 {
        e.evaluate();
        e.rig.advance(Duration::from_secs(5));
    }
    let seen = e.rig.account.account_entries("alert_seen").len();
    assert!(
        (9..=10).contains(&seen),
        "{seen} alert_seen entries in 10 minutes"
    );
    // The in-memory count is carried into the log by the clear.
    e.set(|s| s.unprotected_positions.clear());
    e.evaluate();
    let alert = &e.alerts_of(AlertType::UnprotectedPosition)[0];
    assert_eq!(alert.seen_count, 120, "the raise plus 119 repeats");
}
