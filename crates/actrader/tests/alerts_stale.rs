//! US4 (013): the stale-data rule at its exact boundary (quickstart #5, SC-001, FR-008): 9 min
//! 59 s raises nothing, 10 min 00 s raises one Warning, fresh data sends one recovery notice, and
//! a shorter stale period raises nothing. Hermetic: manual clock, scripted channel.

#[path = "common/alerts_eval.rs"]
mod alerts_eval;
mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::time::Duration;

use actrader::alerts::fold::{ClearReason, NotificationKind};
use actrader::alerts::{AlertType, Severity};
use alerts_eval::Eval;

const NINE_59: Duration = Duration::from_secs(9 * 60 + 59);
const TEN_00: Duration = Duration::from_secs(10 * 60);

#[test]
fn nine_minutes_fifty_nine_seconds_raises_nothing() {
    let e = Eval::new();
    e.stale_for(NINE_59);
    e.evaluate();
    assert!(e.alerts_of(AlertType::StaleData).is_empty());
    assert!(e.rig.account.account_entries("alert_raised").is_empty());
}

#[tokio::test]
async fn ten_minutes_raises_one_warning_and_fresh_data_sends_one_recovery() {
    let e = Eval::new();
    let mut sender = e.rig.sender();
    // The staleness grows tick by tick on the monotonic clock; the alert appears at 10 min 00 s.
    let mut age = Duration::from_secs(9 * 60 + 45);
    while age < TEN_00 {
        e.stale_for(age);
        e.evaluate();
        assert!(e.alerts_of(AlertType::StaleData).is_empty(), "age {age:?}");
        age += Duration::from_secs(5);
        e.rig.advance(Duration::from_secs(5));
    }
    e.stale_for(TEN_00);
    for _ in 0..30 {
        e.evaluate();
        e.rig.advance(Duration::from_secs(5));
    }
    let stale = e.alerts_of(AlertType::StaleData);
    assert_eq!(stale.len(), 1, "exactly one alert for the episode");
    assert_eq!(stale[0].severity, Severity::Warning);
    assert!(stale[0].seen_count > 1, "later evaluations only count");

    sender.tick().await.expect("tick");
    assert_eq!(e.count(stale[0].alert_id, NotificationKind::Alert), 1);
    assert_eq!(e.count(stale[0].alert_id, NotificationKind::Recovery), 0);

    e.fresh();
    e.evaluate();
    let cleared = &e.alerts_of(AlertType::StaleData)[0];
    assert_eq!(cleared.clear_reason, Some(ClearReason::ConditionAbsent));
    assert!(cleared.duration().is_some());
    for _ in 0..3 {
        sender.tick().await.expect("tick");
        e.evaluate();
    }
    assert_eq!(e.count(stale[0].alert_id, NotificationKind::Alert), 1);
    assert_eq!(e.count(stale[0].alert_id, NotificationKind::Recovery), 1);
    assert_eq!(e.alerts_of(AlertType::StaleData).len(), 1);
}

#[tokio::test]
async fn a_stale_period_that_ends_before_ten_minutes_raises_and_sends_nothing() {
    let e = Eval::new();
    let mut sender = e.rig.sender();
    e.stale_for(NINE_59);
    e.evaluate();
    e.fresh();
    e.evaluate();
    sender.tick().await.expect("tick");
    assert!(e.alerts_of(AlertType::StaleData).is_empty());
    assert!(e.rig.channel.sent().is_empty());
}

#[tokio::test]
async fn staleness_that_restarts_is_a_new_episode_with_its_own_alert_and_recovery() {
    let e = Eval::new();
    let mut sender = e.rig.sender();
    for _ in 0..2 {
        e.stale_for(TEN_00);
        e.evaluate();
        sender.tick().await.expect("tick");
        e.fresh();
        e.evaluate();
        sender.tick().await.expect("tick");
        e.rig.advance(Duration::from_secs(5));
    }
    let alerts = e.alerts_of(AlertType::StaleData);
    assert_eq!(alerts.len(), 2);
    for alert in &alerts {
        assert_eq!(e.count(alert.alert_id, NotificationKind::Alert), 1);
        assert_eq!(e.count(alert.alert_id, NotificationKind::Recovery), 1);
    }
}

#[test]
fn a_clock_jump_does_not_change_the_age_of_the_staleness() {
    let e = Eval::new();
    // The age is the monotonic one the snapshot carries; moving the wall clock changes nothing.
    e.stale_for(NINE_59);
    e.rig
        .account
        .clock
        .set_wall(e.rig.now() + time::Duration::hours(2));
    e.evaluate();
    assert!(e.alerts_of(AlertType::StaleData).is_empty());
}
