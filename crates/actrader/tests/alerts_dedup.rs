//! US4 (013): no alert storm (quickstart #4, SC-005, FR-006, FR-037): any number of evaluations of
//! one condition gives exactly one alert and at most one recovery notice; a recurrence is a new
//! episode; two processes observing the same condition give one alert. Hermetic.

#[path = "common/alerts_eval.rs"]
mod alerts_eval;
mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::time::Duration;

use actrader::alerts::AlertType;
use actrader::alerts::fold::NotificationKind;
use alerts_eval::Eval;
use proptest::prelude::*;

fn pending(e: &Eval, on: bool) {
    e.set(|s| s.pending_approval = on.then(|| "req-1".to_owned()));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn one_alert_and_at_most_one_recovery_per_episode(evaluations in 1usize..=1000, episodes in 1usize..=3) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let e = Eval::new();
            let mut sender = e.rig.sender();
            for episode in 1..=episodes {
                pending(&e, true);
                for _ in 0..evaluations {
                    e.evaluate();
                    e.rig.advance(Duration::from_secs(5));
                }
                prop_assert_eq!(e.alerts_of(AlertType::ApprovalPending).len(), episode);
                prop_assert_eq!(e.active_of(AlertType::ApprovalPending).len(), 1);
                sender.tick().await.unwrap();
                pending(&e, false);
                e.evaluate();
                sender.tick().await.unwrap();
                // More evaluations after the clear change nothing.
                e.evaluate();
                sender.tick().await.unwrap();
            }
            let alerts = e.alerts_of(AlertType::ApprovalPending);
            prop_assert_eq!(alerts.len(), episodes);
            for alert in &alerts {
                prop_assert_eq!(e.count(alert.alert_id, NotificationKind::Alert), 1);
                prop_assert!(e.count(alert.alert_id, NotificationKind::Recovery) <= 1);
                prop_assert_eq!(e.count(alert.alert_id, NotificationKind::Recovery), 1);
            }
            Ok(())
        })?;
    }
}

#[test]
fn two_processes_observing_one_condition_raise_one_alert() {
    let e = Eval::new();
    let other = e.restarted();
    pending(&e, true);
    for _ in 0..10 {
        e.evaluate();
        e.evaluate_with(&other);
        e.rig.advance(Duration::from_secs(5));
    }
    assert_eq!(e.alerts_of(AlertType::ApprovalPending).len(), 1);
    assert_eq!(e.rig.account.account_entries("alert_raised").len(), 1);
}

#[tokio::test]
async fn two_processes_send_one_notification_and_one_recovery() {
    let e = Eval::new();
    let other = e.restarted();
    let mut sender = e.rig.sender();
    pending(&e, true);
    e.evaluate_with(&other);
    e.evaluate();
    sender.tick().await.unwrap();
    pending(&e, false);
    e.evaluate_with(&other);
    e.evaluate();
    sender.tick().await.unwrap();
    let alert = e.alerts_of(AlertType::ApprovalPending)[0].alert_id;
    assert_eq!(e.count(alert, NotificationKind::Alert), 1);
    assert_eq!(e.count(alert, NotificationKind::Recovery), 1);
}

#[tokio::test]
async fn a_point_event_has_no_recovery_notice() {
    use actrader::alerts::sources::{TradeEvent, TradeEventKind};
    let e = Eval::new();
    let mut sender = e.rig.sender();
    e.set(|s| {
        s.trade_events = vec![TradeEvent {
            kind: TradeEventKind::Entry,
            trade_id: "t-1".to_owned(),
            pair: "BTCUSDT".to_owned(),
            trail_seq: 1,
        }]
    });
    for _ in 0..3 {
        e.evaluate();
        sender.tick().await.unwrap();
    }
    assert_eq!(e.alerts_of(AlertType::Entry).len(), 1);
    assert!(e.rig.all_of(NotificationKind::Recovery).is_empty());
}
