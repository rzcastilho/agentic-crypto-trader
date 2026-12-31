//! US3 3, 4 (feature 014, quickstart; FR-022): an unsure halt is cleared only by an Operator
//! reconcile that finds the state consistent. `resume` refuses and names `actrader reconcile`; an
//! inconsistent result stays Halted with the current differences; the halt survives a restart.
//! Hermetic: paused tokio time, `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::audit::risk_state_file;
use actrader::control::request::{ControlAction, ControlRequest, Origin, Outcome, PeakFlag};
use actrader::domain::state::InstanceState;
use actrader::ids::{IdGenerator, InstanceId};
use actrader::instance::{Started, StopCause};
use actrader::policy::risk_state::{InstanceRiskState, UnreconciledCause};
use common::recovery::{RecoveryHarness, START};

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

/// A start that ends unsure: the risk state of the dead Instance cannot be read.
async fn unsure_start(h: &RecoveryHarness) -> (InstanceId, Started) {
    let id = crashed(h).await;
    std::fs::write(
        h.paths.records_dir(&id).join("risk_state.json"),
        b"{ not json",
    )
    .expect("corrupt the state");
    pass(h, 1, 6).await;
    let started = h.restart().await.expect("resumed");
    assert_eq!(started.snapshot().state, InstanceState::Halted);
    (id, started)
}

async fn send(
    h: &RecoveryHarness,
    started: &Started,
    action: ControlAction,
) -> actrader::control::request::ControlAnswer {
    started
        .control()
        .expect("the control desk")
        .submit(ControlRequest {
            format: 1,
            request_id: *h.ids.next_id().as_uuid(),
            origin: Origin::dashboard("3f9a1c2b4d5e6f70"),
            requested_at: START,
            action,
            confirmation_text: "confirmed".to_owned(),
            confirmed: true,
        })
        .await
        .expect("the desk answers")
}

#[tokio::test(start_paused = true)]
async fn resume_refuses_an_unsure_halt_and_names_reconcile() {
    let h = RecoveryHarness::new();
    let (id, started) = unsure_start(&h).await;
    let answer = send(
        &h,
        &started,
        ControlAction::ResumeDrawdown {
            peak: PeakFlag::ResetPeak,
            acknowledged: true,
        },
    )
    .await;
    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    let reason = format!("{:?}", answer.reason);
    assert!(reason.contains("actrader reconcile"), "{reason}");
    assert_eq!(started.snapshot().state, InstanceState::Halted);
    let risk = risk_state_file::read(&h.paths.records_dir(&id))
        .unwrap()
        .expect("the sidecar");
    assert!(
        risk.unreconciled_cause().is_some(),
        "resume did not clear it"
    );
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn an_inconsistent_reconcile_stays_halted_and_a_consistent_one_clears() {
    let h = RecoveryHarness::new();
    let (id, started) = unsure_start(&h).await;
    let dir = h.paths.records_dir(&id);

    // The cause is still there: the state file cannot be read.
    std::fs::write(dir.join("risk_state.json"), b"{ still not json").expect("corrupt again");
    let answer = send(&h, &started, ControlAction::Reconcile).await;
    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    let reason = format!("{:?}", answer.reason);
    assert!(reason.contains("risk_state.json"), "{reason}");
    assert!(reason.contains("Halted"), "{reason}");
    assert_eq!(started.snapshot().state, InstanceState::Halted);

    // The Operator fixes it: the file reads again, with the halt still in it.
    let mut fixed = InstanceRiskState::fresh(Some(rust_decimal::Decimal::from(1000)), START);
    fixed.hold_unreconciled(UnreconciledCause::StateUnreadable, START);
    risk_state_file::write(&dir, &fixed).expect("repair");
    let answer = send(&h, &started, ControlAction::Reconcile).await;
    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(started.snapshot().state, InstanceState::Running);
    let risk = risk_state_file::read(&dir).unwrap().expect("the sidecar");
    assert!(!risk.is_halted(), "{:?}", risk.active_halts);

    // Both attempts are Operator Actions on the trail.
    let actions: Vec<String> = h
        .trail_entries(&id, "operator_action")
        .iter()
        .filter_map(|e| e["entry"]["action_type"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        actions
            .iter()
            .filter(|a| *a == "rerun_reconciliation")
            .count(),
        2,
        "{actions:?}"
    );
    started.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn the_unsure_halt_survives_a_restart_until_reconciled() {
    let h = RecoveryHarness::new();
    let (id, started) = unsure_start(&h).await;
    let _ = h.kill_started(started).await;
    pass(&h, 2, 6).await;

    let again = h.restart().await.expect("resumed");
    assert_eq!(again.snapshot().id, id);
    assert_eq!(again.snapshot().state, InstanceState::Halted);
    let risk = risk_state_file::read(&h.paths.records_dir(&id))
        .unwrap()
        .expect("the sidecar");
    assert!(
        risk.unreconciled_cause().is_some(),
        "{:?}",
        risk.active_halts
    );

    let answer = send(&h, &again, ControlAction::Reconcile).await;
    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(again.snapshot().state, InstanceState::Running);
    again.stop(StopCause::Signal).await.expect("the stop");
}
