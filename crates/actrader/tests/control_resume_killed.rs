//! Resuming a Killed Instance (feature 010, user story 2, FR-012, FR-013): explicit, informed,
//! places nothing, leaves the autonomy threshold alone, and never revives what the kill cancelled.
//! Hermetic: manual clock, paused tokio time, `FakeExchange`, paper venue.
mod common;

use std::sync::atomic::Ordering;

use actrader::control::confirm::{
    ConfirmFigures, LimitFigures, OpenOrderFigure, OrderRole, resume_killed_text,
};
use actrader::control::request::{ControlAction, KillChoice, Outcome};
use actrader::domain::state::InstanceState;
use actrader::execution::executor::RefuseReason;
use actrader::execution::task::ExecutionReport;
use common::control::{DeskRig, open_position, place_resting_entry};
use common::execution::{ExecRig, entry_action};
use common::policy::dec;

fn kill(choice: KillChoice) -> ControlAction {
    ControlAction::Kill { choice }
}

fn resume() -> ControlAction {
    ControlAction::ResumeKilled { acknowledged: true }
}

fn figures() -> ConfirmFigures {
    ConfirmFigures {
        position_qty: dec("4.173"),
        base_asset: "BTC".to_owned(),
        quote_asset: "USDT".to_owned(),
        avg_entry: Some(dec("100.2")),
        stop: Some(dec("98")),
        target: Some(dec("106")),
        best_bid: Some(dec("101")),
        taker_fee_rate: dec("0.001"),
        open_orders: vec![OpenOrderFigure {
            id: uuid::Uuid::nil(),
            role: OrderRole::Stop,
            quantity: dec("4.173"),
            filled: dec("0"),
            price: Some(dec("98")),
        }],
        pending_approval: None,
        limits: LimitFigures {
            per_trade_risk: dec("1"),
            daily_loss: dec("3"),
            drawdown: dec("8"),
            entries_per_day: 3,
        },
        autonomy_threshold: None,
        daily_loss_measured: dec("0"),
        drawdown_measured: dec("0"),
        peak: dec("1000"),
        equity: dec("1000"),
        page_stale: false,
    }
}

fn operator_actions(rig: &DeskRig) -> Vec<serde_json::Value> {
    rig.trail_entries()
        .into_iter()
        .filter(|(k, _)| k == "operator_action")
        .map(|(_, e)| e)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn resuming_a_killed_instance_runs_it_again_and_places_nothing() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;
    let orders = rig.rig.execution_entries().len();

    let answer = rig.submit(rig.request(resume())).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Running);
    assert_eq!(rig.rig.execution_entries().len(), orders, "nothing placed");
    assert!(rig.rig.handle.snapshot().await.position.is_some());
    let (state, reason) = rig.env.transitions.lock().unwrap().last().cloned().unwrap();
    assert_eq!(state, InstanceState::Running);
    assert!(!reason.is_empty(), "the transition reason is recorded");
    let action = operator_actions(&rig).pop().unwrap();
    assert_eq!(action["action_type"], "resume_killed");
    assert_eq!(action["outcome"], "done");
    assert_eq!(action["before"]["state"], "Killed");
    assert_eq!(action["after"]["state"], "Running");
    assert_eq!(action["before"]["peak"], action["after"]["peak"]);
    assert_eq!(action["before"]["threshold"], action["after"]["threshold"]);
}

#[tokio::test(start_paused = true)]
async fn entries_are_accepted_again_once_resumed_but_nothing_cancelled_comes_back() {
    let rig = ExecRig::start();
    place_resting_entry(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;
    assert!(!rig.rig.handle.snapshot().await.pending_entry);

    rig.submit(rig.request(resume())).await;

    assert!(
        !rig.rig.handle.snapshot().await.pending_entry,
        "the cancelled entry is not revived"
    );
    let report = rig.rig.handle.execute(entry_action()).await;
    assert_ne!(report, ExecutionReport::Refused(RefuseReason::Killed));
}

#[tokio::test(start_paused = true)]
async fn a_resume_with_a_halt_still_active_lands_in_halted() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;
    rig.env.drawdown_halt.store(true, Ordering::SeqCst);

    let answer = rig.submit(rig.request(resume())).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Halted);
    let (state, reason) = rig.env.transitions.lock().unwrap().last().cloned().unwrap();
    assert_eq!(state, InstanceState::Halted);
    assert!(reason.contains("halt"), "{reason}");
}

#[tokio::test(start_paused = true)]
async fn a_resume_is_refused_while_the_flatten_is_unconfirmed() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;
    rig.env.flatten_unconfirmed.store(true, Ordering::SeqCst);

    let answer = rig.submit(rig.request(resume())).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Killed);
    let reason = answer.reason.expect("a reason");
    assert!(
        reason.what.contains("Flatten still in progress"),
        "{reason:?}"
    );
    assert_eq!(rig.env.transitions.lock().unwrap().len(), 1, "still killed");
    assert_eq!(operator_actions(&rig).pop().unwrap()["outcome"], "refused");
    let report = rig.rig.handle.execute(entry_action()).await;
    assert_eq!(report, ExecutionReport::Refused(RefuseReason::Killed));
}

#[tokio::test(start_paused = true)]
async fn a_dismissed_dialog_leaves_the_instance_killed_and_records_nothing() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(kill(KillChoice::KeepPositions)))
        .await;
    let recorded = operator_actions(&rig).len();
    let mut request = rig.request(resume());
    request.confirmed = false;

    let answer = rig.submit(request).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert_eq!(operator_actions(&rig).len(), recorded, "nothing recorded");
    assert_eq!(*rig.env.state.lock().unwrap(), InstanceState::Killed);
}

#[tokio::test(start_paused = true)]
async fn a_peak_flag_on_a_resume_from_killed_is_rejected() {
    // The page and the CLI cannot even phrase it: a peak belongs to the drawdown resume only.
    let text = r#"{"format":1,"request_id":"01890000-0000-7000-8000-000000000001","origin":{"surface":"dashboard","session":"3f9a1c2b4d5e6f70"},"requested_at":"2026-12-28T22:00:00Z","action":{"type":"resume_killed","acknowledged":true,"peak":"reset_peak"},"confirmation_text":"x","confirmed":true}"#;
    assert!(actrader::control::request::ControlRequest::from_json(text).is_err());
}

#[test]
fn the_confirmation_restates_the_position_orders_and_limits_and_what_resuming_does_not_do() {
    let text = resume_killed_text(&figures());

    for needle in [
        "4.173",
        "BTC",
        "average entry 100.2",
        "stop",
        "target",
        "unrealised result",
        "Open orders: stop",
        "risk per trade",
        "daily loss",
        "drawdown",
        "3 entries per day",
        "autonomy threshold unlimited",
        "places no order",
        "next candle close",
        "does not recover",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in {text}");
    }
}
