//! Resuming a drawdown halt (feature 010, user story 3, FR-017, FR-018): the peak is the
//! Operator's explicit choice, a kept peak is refused while the drawdown is at or over the limit,
//! the daily-loss halt waits for its reset, and the audit-write halt is never lifted by resume.
//! Hermetic: manual clock, paused tokio time, `FakeExchange`, paper venue.
mod common;

use std::sync::atomic::Ordering;

use actrader::control::request::{ControlAction, Outcome, PeakFlag};
use actrader::domain::state::InstanceState;
use common::control::DeskRig;
use common::execution::ExecRig;
use common::policy::dec;

fn resume(peak: PeakFlag) -> ControlAction {
    ControlAction::ResumeDrawdown {
        peak,
        acknowledged: true,
    }
}

/// A Halted Instance whose drawdown is `measured` % against an 8 % limit; equity 910, peak 1000.
async fn halted(measured: &str) -> DeskRig {
    let rig = DeskRig::start(ExecRig::start(), 0);
    *rig.env.state.lock().unwrap() = InstanceState::Halted;
    rig.env.drawdown_halt.store(true, Ordering::SeqCst);
    *rig.env.drawdown_measured.lock().unwrap() = dec(measured);
    *rig.env.equity.lock().unwrap() = dec("910");
    rig
}

fn operator_actions(rig: &DeskRig) -> Vec<serde_json::Value> {
    rig.trail_entries()
        .into_iter()
        .filter(|(k, _)| k == "operator_action")
        .map(|(_, e)| e)
        .collect()
}

#[test]
fn there_is_no_default_peak_choice() {
    let without = r#"{"kind":"resume_drawdown","acknowledged":true}"#;
    assert!(serde_json::from_str::<ControlAction>(without).is_err());
    let unknown = r#"{"kind":"resume_drawdown","peak":"default","acknowledged":true}"#;
    assert!(serde_json::from_str::<ControlAction>(unknown).is_err());
}

#[tokio::test(start_paused = true)]
async fn keep_peak_is_refused_over_the_limit_with_the_figures_and_changes_nothing() {
    let rig = halted("9").await;

    let answer = rig.submit(rig.request(resume(PeakFlag::KeepPeak))).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Halted);
    let reason = answer.reason.expect("a reason");
    assert!(
        reason.what.contains("9 %") && reason.what.contains("8 %"),
        "{reason:?}"
    );
    assert_eq!(reason.measured.as_deref(), Some("9 %"));
    assert_eq!(reason.limit.as_deref(), Some("8 %"));
    assert!(reason.next.contains("reset the peak"), "{reason:?}");
    assert!(rig.env.resumed.lock().unwrap().is_empty());
    assert!(rig.env.transitions.lock().unwrap().is_empty());
    let action = operator_actions(&rig).pop().unwrap();
    assert_eq!(action["action_type"], "resume_drawdown");
    assert_eq!(action["outcome"], "refused");
}

#[tokio::test(start_paused = true)]
async fn keep_peak_at_exactly_the_limit_is_refused() {
    let rig = halted("8").await;
    let answer = rig.submit(rig.request(resume(PeakFlag::KeepPeak))).await;
    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
}

#[tokio::test(start_paused = true)]
async fn keep_peak_below_the_limit_resumes_and_keeps_the_peak() {
    let rig = halted("5").await;

    let answer = rig.submit(rig.request(resume(PeakFlag::KeepPeak))).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Running);
    assert_eq!(*rig.env.resumed.lock().unwrap(), [PeakFlag::KeepPeak]);
    let action = operator_actions(&rig).pop().unwrap();
    assert_eq!(action["outcome"], "done");
    assert_eq!(action["before"]["state"], "Halted");
    assert_eq!(action["after"]["state"], "Running");
    assert_eq!(action["before"]["peak"], action["after"]["peak"]);
}

#[tokio::test(start_paused = true)]
async fn reset_peak_sets_the_peak_to_current_equity_even_over_the_limit() {
    let rig = halted("9").await;

    let answer = rig.submit(rig.request(resume(PeakFlag::ResetPeak))).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Running);
    assert_eq!(*rig.env.peak.lock().unwrap(), dec("910"));
    let action = operator_actions(&rig).pop().unwrap();
    assert_eq!(action["after"]["peak"], "910");
    assert_eq!(action["before"]["peak"], "1000");
}

#[tokio::test(start_paused = true)]
async fn a_daily_loss_halt_alone_is_refused_with_measured_limit_and_reset_time() {
    let rig = halted("0").await;
    rig.env.drawdown_halt.store(false, Ordering::SeqCst);
    rig.env.daily_halt.store(true, Ordering::SeqCst);

    let answer = rig.submit(rig.request(resume(PeakFlag::ResetPeak))).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    let reason = answer.reason.expect("a reason");
    assert_eq!(reason.measured.as_deref(), Some("3.4 %"));
    assert_eq!(reason.limit.as_deref(), Some("3 %"));
    assert!(reason.what.contains("daily reset"), "{reason:?}");
    assert!(rig.env.resumed.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn with_both_halts_the_drawdown_resume_leaves_the_instance_halted() {
    let rig = halted("9").await;
    rig.env.daily_halt.store(true, Ordering::SeqCst);

    let answer = rig.submit(rig.request(resume(PeakFlag::ResetPeak))).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Halted);
    assert!(
        rig.env.transitions.lock().unwrap().is_empty(),
        "still halted"
    );
    let action = operator_actions(&rig).pop().unwrap();
    assert_eq!(action["after"]["state"], "Halted");
}

#[tokio::test(start_paused = true)]
async fn the_audit_write_halt_is_refused_with_the_fix() {
    let rig = halted("5").await;
    rig.env.audit_halt.store(true, Ordering::SeqCst);

    let answer = rig.submit(rig.request(resume(PeakFlag::KeepPeak))).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    let reason = answer.reason.expect("a reason");
    assert!(reason.what.contains("audit trail"), "{reason:?}");
    assert!(reason.next.contains("start a new one"), "{reason:?}");
    assert!(rig.env.resumed.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_running_instance_has_nothing_to_resume() {
    let rig = DeskRig::start(ExecRig::start(), 0);

    let answer = rig.submit(rig.request(resume(PeakFlag::ResetPeak))).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Running);
    assert!(rig.env.resumed.lock().unwrap().is_empty());
}
