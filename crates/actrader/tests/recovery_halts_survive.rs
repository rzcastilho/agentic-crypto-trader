//! US1 5 (feature 014, quickstart; FR-013, SC-010): an Instance recovers no better than it was
//! stopped. Halts (daily loss, drawdown, AI spend cap) and a kill survive a restart unchanged;
//! an audit-write halt, which the risk state does not hold, survives too; a Killed Instance stays
//! Killed until the Operator's resume. A daily reset that passed while down clears the daily halts
//! and the day's counters only, and the summary says the reset happened while down.
//!
//! Hermetic: paused tokio time, `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::audit::risk_state_file;
use actrader::control::request::{ControlAction, ControlRequest, KillChoice, Origin, Outcome};
use actrader::domain::state::InstanceState;
use actrader::ids::{IdGenerator, InstanceId};
use actrader::instance::StopCause;
use actrader::policy::risk_state::{Halt, HaltRule, InstanceRiskState, ResumeCondition};
use common::recovery::{RecoveryHarness, START};
use time::macros::datetime;

fn halt(rule: HaltRule, resume: ResumeCondition) -> Halt {
    Halt {
        rule,
        measured: "6".to_owned(),
        limit: "5".to_owned(),
        since: START,
        resume,
    }
}

fn records_dir(h: &RecoveryHarness, id: &InstanceId) -> std::path::PathBuf {
    h.paths.records_dir(id)
}

/// Leave `halts` in the risk state of the dead Instance `id`, as a run that tripped them would.
fn seed_halts(h: &RecoveryHarness, id: &InstanceId, halts: Vec<Halt>) {
    let dir = records_dir(h, id);
    let mut state = risk_state_file::read(&dir)
        .expect("readable")
        .unwrap_or_else(|| {
            InstanceRiskState::fresh(Some(rust_decimal::Decimal::from(1000)), START)
        });
    state.active_halts = halts;
    risk_state_file::write(&dir, &state).expect("the sidecar");
}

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

#[tokio::test(start_paused = true)]
async fn halts_survive_a_restart_on_the_same_day_unchanged() {
    for (rule, resume) in [
        (HaltRule::InstanceDailyLoss, ResumeCondition::DailyReset),
        (HaltRule::InstanceDrawdown, ResumeCondition::Operator),
        (HaltRule::AiSpendDailyCap, ResumeCondition::DailyReset),
    ] {
        let h = RecoveryHarness::new();
        let id = crashed(&h).await;
        seed_halts(&h, &id, vec![halt(rule, resume)]);
        pass(&h, 1, 6).await;

        let second = h.restart().await.expect("resumed");
        assert_eq!(second.snapshot().state, InstanceState::Halted, "{rule:?}");
        let recovered = second.recovery().expect("a summary");
        assert_eq!(recovered.summary.state_reached, InstanceState::Halted);
        assert!(recovered.summary.action_needed.is_some(), "{rule:?}");
        let after = risk_state_file::read(&records_dir(&h, &id))
            .unwrap()
            .expect("the sidecar");
        assert_eq!(
            after.active_halts,
            vec![halt(rule, resume)],
            "{rule:?} is unchanged"
        );
        second.stop(StopCause::Signal).await.expect("the stop");
    }
}

#[tokio::test(start_paused = true)]
async fn a_daily_reset_while_down_clears_only_daily_halts_and_the_summary_says_so() {
    let h = RecoveryHarness::new();
    let id = crashed(&h).await;
    seed_halts(
        &h,
        &id,
        vec![
            halt(HaltRule::InstanceDailyLoss, ResumeCondition::DailyReset),
            halt(HaltRule::InstanceDrawdown, ResumeCondition::Operator),
        ],
    );
    // Midnight passes while down.
    h.clock.set_wall(datetime!(2026-12-31 00:30:00 UTC));
    h.clock.advance(Duration::from_secs(1));
    tokio::time::advance(Duration::from_secs(1)).await;
    h.serve_history(1);

    let second = h.restart().await.expect("resumed");
    let recovered = second.recovery().expect("a summary");
    assert!(recovered.summary.reset_while_down);
    let after = risk_state_file::read(&records_dir(&h, &id))
        .unwrap()
        .expect("the sidecar");
    let rules: Vec<_> = after.active_halts.iter().map(|halt| halt.rule).collect();
    assert_eq!(
        rules,
        [HaltRule::InstanceDrawdown],
        "only the daily halt cleared"
    );
    assert_eq!(after.entries_today, 0);
    assert_eq!(after.day, datetime!(2026-12-31 00:30:00 UTC).date());
    // The drawdown halt still holds the Instance.
    assert_eq!(second.snapshot().state, InstanceState::Halted);
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_daily_halt_alone_is_cleared_by_the_reset_and_the_instance_runs() {
    let h = RecoveryHarness::new();
    let id = crashed(&h).await;
    seed_halts(
        &h,
        &id,
        vec![halt(
            HaltRule::InstanceDailyLoss,
            ResumeCondition::DailyReset,
        )],
    );
    h.clock.set_wall(datetime!(2026-12-31 00:30:00 UTC));
    h.clock.advance(Duration::from_secs(1));
    tokio::time::advance(Duration::from_secs(1)).await;
    h.serve_history(1);

    let second = h.restart().await.expect("resumed");
    assert_eq!(second.snapshot().state, InstanceState::Running);
    assert!(second.recovery().unwrap().summary.reset_while_down);
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_killed_instance_stays_killed_through_a_restart() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let desk = first.control().expect("the control desk").clone();
    let answer = desk
        .submit(ControlRequest {
            format: 1,
            request_id: *h.ids.next_id().as_uuid(),
            origin: Origin::dashboard("3f9a1c2b4d5e6f70"),
            requested_at: START,
            action: ControlAction::Kill {
                choice: KillChoice::KeepPositions,
            },
            confirmation_text: "confirmed".to_owned(),
            confirmed: true,
        })
        .await
        .expect("the desk answers");
    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    let _ = h.kill_started(first).await;
    pass(&h, 2, 11).await;

    let second = h.restart().await.expect("resumed");
    let recovered = second.recovery().expect("a summary");
    assert_eq!(recovered.summary.state_reached, InstanceState::Killed);
    assert_eq!(recovered.reached, actrader::recovery::Reached::Killed);
    // No cycle ran: the skipped records are all there is on the trail besides the kill.
    let entries = h.read_trail(&id);
    assert!(
        entries
            .iter()
            .filter(|e| e["kind"] == "decision")
            .all(|e| e["entry"]["outcome"] == "skipped"),
        "{entries:?}"
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn an_audit_write_halt_the_risk_state_does_not_hold_survives_the_restart() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    // The record says the Instance was Halted when it died; the risk state holds no halt.
    let record_path = h.paths.record_file(&id);
    let mut record = actrader::store::read_record(&record_path).expect("the record");
    let at = record.state_changed_at.clone();
    record.transitions.push(actrader::store::Transition {
        from: Some(InstanceState::Running),
        to: InstanceState::Halted,
        reason: "the audit trail could not be written".to_owned(),
        at,
    });
    record.state = InstanceState::Halted;
    std::fs::write(&record_path, serde_json::to_vec(&record).unwrap()).expect("the record");
    let _ = h.kill_started(first).await;
    pass(&h, 1, 6).await;

    let second = h.restart().await.expect("resumed");
    assert_eq!(second.snapshot().state, InstanceState::Halted);
    let recovered = second.recovery().expect("a summary");
    assert_eq!(recovered.summary.state_reached, InstanceState::Halted);
    assert!(
        recovered.summary.state_reason.contains("audit trail"),
        "{}",
        recovered.summary.state_reason
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}
