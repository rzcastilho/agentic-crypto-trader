//! US4 (013): graceful stop semantics (quickstart #7, FR-008a): run-time conditions of the stopped
//! Instance clear with `InstanceStopped`; stored-state conditions stay active; account-scoped
//! run-time conditions clear with `NoInstanceRunning` only when the last Instance stops. Hermetic.

#[path = "common/alerts_eval.rs"]
mod alerts_eval;
mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::time::Duration;

use actrader::alerts::AlertType;
use actrader::alerts::fold::{AlertState, ClearReason, NotificationKind};
use alerts_eval::Eval;
use serde_json::json;

#[tokio::test]
async fn a_stop_clears_stale_data_with_instance_stopped_and_the_recovery_says_so() {
    let e = Eval::new();
    let mut sender = e.rig.sender();
    e.stale_for(Duration::from_secs(11 * 60));
    e.evaluate();
    sender.tick().await.unwrap();
    e.rig.advance(Duration::from_secs(30));

    e.evaluator.stop(e.rig.now(), false).expect("stop");
    sender.tick().await.unwrap();

    let alert = &e.alerts_of(AlertType::StaleData)[0];
    assert_eq!(alert.clear_reason, Some(ClearReason::InstanceStopped));
    assert_eq!(alert.state(), AlertState::Resolved);
    let recoveries = e
        .rig
        .notifications_of(alert.alert_id, NotificationKind::Recovery);
    assert_eq!(recoveries.len(), 1);
    assert!(
        recoveries[0].body.contains("the Instance stopped"),
        "{}",
        recoveries[0].body
    );
}

#[test]
fn a_stop_clears_exchange_degraded() {
    let e = Eval::new();
    let mine = e.rig.raise_with(
        AlertType::ExchangeDegraded,
        Some("binance"),
        json!({"type": "exchange_degraded", "fail_share_percent": 30}),
        "/health",
    );
    e.evaluator.stop(e.rig.now(), false).expect("stop");
    let alert = e.rig.state().alerts.get(&mine).cloned().unwrap();
    assert_eq!(alert.clear_reason, Some(ClearReason::InstanceStopped));
}

#[test]
fn a_stop_keeps_stored_state_alerts_active() {
    let e = Eval::new();
    e.set(|s| {
        s.unprotected_positions = vec!["pos-1".into()];
        s.pending_approval = None;
        s.halts = vec!["daily-loss".into()];
    });
    e.evaluate();
    e.rig.advance(Duration::from_secs(60));
    e.evaluator.stop(e.rig.now(), true).expect("stop");
    assert_eq!(e.active_of(AlertType::UnprotectedPosition).len(), 1);
    assert_eq!(e.active_of(AlertType::Halt).len(), 1);

    // The next start re-evaluates the same alerts, with no new ones.
    let restarted = e.restarted();
    e.evaluate_with(&restarted);
    assert_eq!(e.alerts_of(AlertType::UnprotectedPosition).len(), 1);
    assert_eq!(e.alerts_of(AlertType::Halt).len(), 1);
}

#[test]
fn account_scoped_conditions_clear_only_when_the_last_instance_stops() {
    let e = Eval::new();
    let clock = e.rig.raise_with(
        AlertType::ClockOffset,
        Some("acct"),
        json!({"type": "clock_offset", "offset_ms": 1400}),
        "/health",
    );
    let channel = e.rig.raise_with(
        AlertType::ChannelFailure,
        Some("channel"),
        json!({"type": "channel_failure", "minutes": 20}),
        "/health",
    );

    // Another Instance is still running: the account conditions stay.
    e.evaluator.stop(e.rig.now(), false).expect("stop");
    let state = e.rig.state();
    assert!(state.alerts[&clock].is_active());
    assert!(state.alerts[&channel].is_active());

    // The last Instance stops: they end with the "no Instance running" reason.
    e.rig.advance(Duration::from_secs(5));
    e.evaluator.stop(e.rig.now(), true).expect("stop");
    let state = e.rig.state();
    assert_eq!(
        state.alerts[&clock].clear_reason,
        Some(ClearReason::NoInstanceRunning)
    );
    assert_eq!(
        state.alerts[&channel].clear_reason,
        Some(ClearReason::NoInstanceRunning)
    );
}

#[tokio::test]
async fn the_run_loop_stops_cleanly_on_shutdown() {
    let e = Eval::new();
    e.stale_for(Duration::from_secs(11 * 60));
    let evaluator = e.restarted();
    let (end, shutdown) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(evaluator.run(shutdown));
    // The first tick runs at once; give it a moment, then end it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    end.send(true).unwrap();
    task.await.unwrap();
    let alert = &e.alerts_of(AlertType::StaleData)[0];
    assert_eq!(alert.clear_reason, Some(ClearReason::InstanceStopped));
}
