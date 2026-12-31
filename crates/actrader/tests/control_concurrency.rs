//! Concurrent controls (feature 010, NFR-7.5, research R12): the control desk takes one request at
//! a time. Twenty kills sent together act exactly once; a mix of controls sent together is decided
//! and recorded in the order it arrived, each exactly once. Hermetic: manual clock, paused tokio
//! time, `FakeExchange`, paper venue.
mod common;

use actrader::control::request::{ControlAction, ControlAnswer, KillChoice, Outcome};
use actrader::domain::state::InstanceState;
use common::control::{DeskRig, open_position};
use common::execution::ExecRig;
use common::policy::dec;
use futures_util::future::join_all;
use serde_json::Value;

async fn desk() -> DeskRig {
    let rig = ExecRig::start();
    open_position(&rig).await;
    DeskRig::start(rig, 0)
}

fn operator_actions(rig: &DeskRig) -> Vec<Value> {
    rig.trail_entries()
        .into_iter()
        .filter(|(kind, _)| kind == "operator_action")
        .map(|(_, entry)| entry)
        .collect()
}

/// Sends every request at once, in the order given, and returns the answers in the same order.
async fn send_together(
    rig: &DeskRig,
    requests: Vec<actrader::control::request::ControlRequest>,
) -> Vec<ControlAnswer> {
    join_all(requests.into_iter().map(|r| rig.submit(r))).await
}

#[tokio::test(start_paused = true)]
async fn twenty_concurrent_kills_act_exactly_once() {
    let rig = desk().await;
    let requests: Vec<_> = (0..20)
        .map(|_| {
            rig.request(ControlAction::Kill {
                choice: KillChoice::Flatten,
            })
        })
        .collect();

    let answers = send_together(&rig, requests).await;

    let done = answers
        .iter()
        .filter(|a| a.outcome == Outcome::Done)
        .count();
    let no_change = answers
        .iter()
        .filter(|a| a.outcome == Outcome::NoChange)
        .count();
    assert_eq!((done, no_change), (1, 19), "{answers:?}");
    assert!(
        answers
            .iter()
            .all(|a| a.status.state == InstanceState::Killed)
    );
    assert_eq!(rig.order_requests("exit"), 1, "one market sale, not twenty");
    assert!(rig.rig.handle.snapshot().await.position.is_none());
    let actions = operator_actions(&rig);
    assert_eq!(actions.len(), 20, "every request is recorded");
    assert_eq!(
        actions.iter().filter(|a| a["outcome"] == "done").count(),
        1,
        "one of them acted"
    );
}

#[tokio::test(start_paused = true)]
async fn controls_sent_together_are_recorded_in_arrival_order_each_once() {
    let rig = desk().await;
    let mut actions = vec![ControlAction::Kill {
        choice: KillChoice::KeepPositions,
    }];
    for step in 0..19 {
        actions.push(match step % 3 {
            0 => ControlAction::TightenStop {
                new_stop: dec("98.5") + dec("0.1") * rust_decimal::Decimal::from(step),
            },
            1 => ControlAction::ClosePosition,
            _ => ControlAction::RequestCycle,
        });
    }
    let requests: Vec<_> = actions.into_iter().map(|a| rig.request(a)).collect();
    let sent: Vec<String> = requests.iter().map(|r| r.request_id.to_string()).collect();

    let answers = send_together(&rig, requests).await;

    assert_eq!(answers.len(), 20, "every request is answered");
    assert_eq!(answers[0].outcome, Outcome::Done, "{:?}", answers[0]);
    assert_eq!(answers[0].status.state, InstanceState::Killed);
    let recorded: Vec<String> = operator_actions(&rig)
        .iter()
        .map(|a| a["action_id"].as_str().expect("action_id").to_owned())
        .collect();
    assert_eq!(recorded, sent, "decided and recorded in arrival order");
}
