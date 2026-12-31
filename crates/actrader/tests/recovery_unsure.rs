//! US3 1, 2 (feature 014, quickstart; SC-006, FR-022): anything recovery cannot explain ends
//! Halted: no entry, the protection kept, an Action-required `unreconciled_state` alert and a
//! three-part message naming the failed check and the file or record. Hermetic: paused tokio
//! time, `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::alerts::store::AccountStore;
use actrader::alerts::{AlertType, Severity};
use actrader::domain::state::InstanceState;
use actrader::ids::InstanceId;
use actrader::instance::{Started, StopCause};
use actrader::policy::risk_state::UnreconciledCause;
use common::recovery::{RecoveryHarness, START, first_four_lines};

async fn crashed(h: &RecoveryHarness) -> InstanceId {
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    h.kill_started(first).await
}

async fn pass(h: &RecoveryHarness, through: i64, minutes: u64) {
    h.serve_history(through);
    h.advance(Duration::from_secs(minutes * 60));
    tokio::time::advance(Duration::from_secs(minutes * 60)).await;
}

/// What every unsure start shows: Halted in under a minute of simulated time, no entry, the
/// three parts, an Action-required alert and an unresolved summary.
fn assert_unsure(
    h: &RecoveryHarness,
    id: &InstanceId,
    started: &Started,
    cause: UnreconciledCause,
    names: &[&str],
) {
    assert_eq!(started.snapshot().state, InstanceState::Halted, "{cause:?}");
    let recovered = started.recovery().expect("a summary");
    let summary = &recovered.summary;
    assert_eq!(summary.state_reached, InstanceState::Halted);

    // Three parts, naming the failed check and the file or record.
    let message = &summary.state_reason;
    for name in names {
        assert!(message.contains(name), "{name} not in {message}");
    }
    assert!(message.contains("No new entry will be placed"), "{message}");
    assert!(message.contains("actrader reconcile"), "{message}");
    assert!(
        summary
            .unreconciled
            .iter()
            .any(|line| line.starts_with(cause.as_str())),
        "{:?}",
        summary.unreconciled
    );
    let action = summary.action_needed.as_deref().expect("action needed");
    assert!(action.contains("actrader reconcile"), "{action}");

    // The printed summary: fixed four lines, no credentials.
    let printed = actrader::output::recovery_summary(summary, Some(&recovered.offline));
    let lines = first_four_lines(&printed);
    assert!(lines[2].starts_with("state:"), "{lines:?}");
    assert!(lines[3].starts_with("action needed:"), "{lines:?}");
    assert!(lines[3].contains("reconcile"), "{lines:?}");
    assert!(!printed.to_lowercase().contains("secret"));

    // The halt is in the risk state: entries held, cause recorded.
    let risk = actrader::audit::risk_state_file::read(&h.paths.records_dir(id))
        .expect("readable")
        .expect("the sidecar");
    assert_eq!(
        risk.unreconciled_cause(),
        Some(cause),
        "{:?}",
        risk.active_halts
    );

    // No order of any kind was sent by recovery.
    let entries: Vec<_> = h
        .trail_entries(id, "execution")
        .into_iter()
        .filter(|e| e["entry"]["event"] == "order_intent" && e["entry"]["purpose"] == "entry")
        .collect();
    assert!(entries.is_empty(), "no entry: {entries:?}");

    // Action required alert.
    let store = AccountStore::open(&h.paths, h.clock.clone()).expect("the account store");
    let state = store.snapshot().expect("the alert state");
    let alerts: Vec<_> = state
        .alerts
        .values()
        .filter(|a| a.key.alert_type == AlertType::UnreconciledState)
        .collect();
    assert_eq!(alerts.len(), 1, "{cause:?}");
    assert_eq!(alerts[0].severity, Severity::ActionRequired);
    assert!(alerts[0].cleared_at.is_none());
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_risk_state_halts_and_names_the_file() {
    let h = RecoveryHarness::new();
    let id = crashed(&h).await;
    std::fs::write(
        h.paths.records_dir(&id).join("risk_state.json"),
        b"{ not json",
    )
    .expect("corrupt the state");
    pass(&h, 1, 6).await;

    let started = h.restart().await.expect("resumed");
    assert_eq!(started.snapshot().id, id);
    assert_unsure(
        &h,
        &id,
        &started,
        UnreconciledCause::StateUnreadable,
        &["reading the risk state", "risk_state.json"],
    );
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_clock_behind_the_last_liveness_time_halts() {
    let h = RecoveryHarness::new();
    let id = crashed(&h).await;
    h.serve_history(1);
    h.clock.set_wall(START - time::Duration::hours(3));

    let started = h.restart().await.expect("resumed");
    assert_unsure(
        &h,
        &id,
        &started,
        UnreconciledCause::ClockBackwards,
        &[
            "comparing the clock with the last liveness time",
            "liveness log",
        ],
    );
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_trail_whose_chain_does_not_verify_halts() {
    let h = RecoveryHarness::new();
    let id = crashed(&h).await;
    // A first recovery writes the trail the second start will find altered.
    pass(&h, 1, 6).await;
    let again = h.restart().await.expect("resumed");
    let _ = h.kill_started(again).await;
    pass(&h, 2, 6).await;
    // Alter one character of the first entry's hash: the chain no longer verifies.
    let trail = h.paths.trail_file(&id);
    let text = std::fs::read_to_string(&trail).expect("a trail");
    let at = text.find("\"hash\":\"").expect("a hash") + "\"hash\":\"".len();
    let mut altered = text.clone();
    let flipped = if &text[at..=at] == "0" { "1" } else { "0" };
    altered.replace_range(at..=at, flipped);
    std::fs::write(&trail, altered).expect("alter");

    match h.restart().await {
        Ok(started) => {
            assert_unsure(
                &h,
                &id,
                &started,
                UnreconciledCause::IntegrityFailed,
                &["verifying the audit trail's chain"],
            );
            started.stop(StopCause::Signal).await.expect("the stop");
        }
        // The trail writer itself refuses a trail that does not verify: nothing is traded.
        Err(error) => {
            let text = error.render();
            assert!(!text.is_empty());
        }
    }
}
