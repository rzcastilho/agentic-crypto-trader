//! A Killed Instance stays quiet (feature 010, user story 2, FR-011): no cycle, entry, approval
//! request or new order across ten candle closes, while its resting stop and target keep working.
//! Hermetic: manual clock, paused tokio time, `FakeExchange`, paper venue.
mod common;

use actrader::control::request::{ControlAction, KillChoice, Outcome};
use actrader::domain::state::InstanceState;
use actrader::execution::executor::RefuseReason;
use actrader::execution::task::ExecutionReport;
use actrader::market::MarketTick;
use common::control::{DeskRig, advance_candle, open_position};
use common::execution::{ExecRig, entry_action, forming_candle};
use common::policy::T0;

fn order_requests(rig: &DeskRig) -> usize {
    rig.rig
        .execution_entries()
        .iter()
        .filter(|e| e["event"] == "order_request")
        .count()
}

fn kinds(rig: &DeskRig, kind: &str) -> usize {
    rig.trail_entries()
        .iter()
        .filter(|(k, _)| k == kind)
        .count()
}

#[tokio::test(start_paused = true)]
async fn no_entry_approval_or_order_appears_across_ten_candle_closes() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    let answer = rig
        .submit(rig.request(ControlAction::Kill {
            choice: KillChoice::KeepPositions,
        }))
        .await;
    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    let orders = order_requests(&rig);
    let approvals = kinds(&rig, "approval");

    let mut open = T0;
    for _ in 0..10 {
        open = advance_candle(&rig.rig, open, ["100.4", "100.6", "100.3", "100.5"], "50").await;
        // Whatever a late proposal would be, the Executor refuses it before any order is built.
        let report = rig.rig.handle.execute(entry_action()).await;
        assert_eq!(report, ExecutionReport::Refused(RefuseReason::Killed));
    }

    assert_eq!(order_requests(&rig), orders, "no new order of any kind");
    assert_eq!(rig.order_requests("entry"), 1, "only the original entry");
    assert_eq!(kinds(&rig, "approval"), approvals, "no Approval Request");
    assert_eq!(kinds(&rig, "decision"), 0, "no cycle ran");
    assert_eq!(
        rig.env.transitions.lock().unwrap().len(),
        1,
        "the kill is the only transition"
    );
    assert!(rig.rig.handle.snapshot().await.position.is_some());
}

#[tokio::test(start_paused = true)]
async fn the_stop_and_target_still_fill_and_are_recorded_while_killed() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(ControlAction::Kill {
        choice: KillChoice::KeepPositions,
    }))
    .await;

    rig.rig
        .feed([MarketTick::Forming(forming_candle(
            T0,
            ["100.4", "100.5", "97", "97.5"],
            "500",
        ))])
        .await;
    rig.rig.settle().await;

    assert!(rig.rig.handle.snapshot().await.position.is_none());
    assert!(rig.rig.events().iter().any(|e| e == "position_closed"));
    assert_eq!(rig.order_requests("entry"), 1, "no entry after the fill");
}

#[tokio::test(start_paused = true)]
async fn a_killed_instance_refuses_to_amend_its_stop_or_start_a_cycle() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let rig = DeskRig::start(rig, 0);
    rig.submit(rig.request(ControlAction::Kill {
        choice: KillChoice::KeepPositions,
    }))
    .await;
    let orders = order_requests(&rig);

    let tighten = rig
        .submit(rig.request(ControlAction::TightenStop {
            new_stop: "99".parse().unwrap(),
        }))
        .await;
    let cycle = rig.submit(rig.request(ControlAction::RequestCycle)).await;

    assert_eq!(tighten.outcome, Outcome::Refused, "{tighten:?}");
    assert_eq!(cycle.outcome, Outcome::Refused, "{cycle:?}");
    assert_eq!(order_requests(&rig), orders, "no order was amended");
    assert_eq!(tighten.status.state, InstanceState::Killed);
}
