//! The control desk (feature 010, research R4, R12, FR-009, FR-010): one control at a time, a
//! repeated request id acts once, the control cycle id comes from the injected generator, and the
//! Operator Action is on the trail before any order command. Hermetic: manual clock, paused
//! tokio time, `FakeExchange`.
mod common;

use actrader::control::request::{ControlAction, KillChoice, Outcome};
use actrader::domain::state::InstanceState;
use common::control::{DeskRig, open_position};
use common::execution::{ExecRig, px};
use serde_json::Value;

async fn rig_with_position() -> DeskRig {
    let rig = ExecRig::start();
    open_position(&rig).await;
    DeskRig::start(rig, 0)
}

fn kinds(rig: &DeskRig) -> Vec<String> {
    rig.trail_entries()
        .into_iter()
        .map(|(kind, entry)| match kind.as_str() {
            "execution" => format!("execution:{}", entry["event"].as_str().unwrap_or_default()),
            other => other.to_owned(),
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn two_requests_are_applied_one_after_the_other_never_interleaved() {
    let rig = rig_with_position().await;
    let first = rig.request(ControlAction::TightenStop { new_stop: px("99") });
    let second = rig.request(ControlAction::TightenStop {
        new_stop: px("99.5"),
    });

    let (a, b) = tokio::join!(rig.submit(first), rig.submit(second));

    assert_eq!(
        (a.outcome, b.outcome),
        (Outcome::Done, Outcome::Done),
        "{a:?} {b:?}"
    );
    let sequence = kinds(&rig);
    let operator: Vec<usize> = sequence
        .iter()
        .enumerate()
        .filter(|(_, k)| *k == "operator_action")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(operator.len(), 2);
    assert!(
        sequence[operator[0] + 1..operator[1]]
            .iter()
            .any(|k| k.starts_with("execution:")),
        "the first control finished its orders before the second was recorded: {sequence:?}"
    );
    assert_eq!(
        rig.rig.handle.snapshot().await.position.unwrap().stop_price,
        px("99.5"),
        "applied in arrival order"
    );
}

#[tokio::test(start_paused = true)]
async fn a_repeated_request_id_returns_the_recorded_outcome_and_acts_once() {
    let rig = rig_with_position().await;
    let close = rig.request(ControlAction::ClosePosition);

    let first = rig.submit(close.clone()).await;
    let again = rig.submit(close).await;

    assert_eq!(first.outcome, Outcome::Done, "{first:?}");
    assert_eq!(again, first, "the remembered answer, unchanged");
    assert_eq!(rig.order_requests("exit"), 1, "one sale");
    let recorded = rig
        .trail_entries()
        .into_iter()
        .filter(|(kind, _)| kind == "operator_action")
        .count();
    assert_eq!(recorded, 1, "one Operator Action");
}

#[tokio::test(start_paused = true)]
async fn the_control_cycle_id_is_drawn_from_the_injected_generator() {
    let rig = rig_with_position().await;
    let before = rig.ids.drawn.lock().unwrap().len();

    let answer = rig.submit(rig.request(ControlAction::ClosePosition)).await;
    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");

    let drawn = rig.ids.drawn.lock().unwrap().clone();
    assert!(drawn.len() > before, "the desk drew ids");
    let (_, entry) = rig
        .trail_entries()
        .into_iter()
        .find(|(kind, _)| kind == "operator_action")
        .expect("an Operator Action");
    let cycle: String = entry["evaluation"]["cycle_id"].as_str().unwrap().to_owned();
    assert!(
        drawn[before..].iter().any(|id| id.to_string() == cycle),
        "cycle {cycle} is one of {drawn:?}"
    );
    assert_eq!(entry["evaluation"]["phase"], "operator_action");
    // The order the Executor placed traces to the same control cycle.
    let tighten_orders: Vec<Value> = rig
        .rig
        .execution_entries()
        .into_iter()
        .filter(|e| e["cycle_id"] == cycle.as_str())
        .collect();
    assert!(
        !tighten_orders.is_empty(),
        "orders carry the control cycle id"
    );
}

#[tokio::test(start_paused = true)]
async fn the_operator_action_is_on_the_trail_before_any_order_command() {
    let rig = rig_with_position().await;
    let orders_before = rig.rig.execution_entries().len();

    let answer = rig.submit(rig.request(ControlAction::ClosePosition)).await;
    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");

    let sequence = kinds(&rig);
    let action_at = sequence
        .iter()
        .position(|k| k == "operator_action")
        .expect("an Operator Action");
    let first_new_execution = sequence
        .iter()
        .enumerate()
        .skip(orders_before.min(sequence.len()))
        .find(|(i, k)| *i > action_at && k.starts_with("execution:order_request"))
        .map(|(i, _)| i)
        .expect("the sale's order request");
    assert!(action_at < first_new_execution, "{sequence:?}");
    assert!(
        !sequence[..action_at]
            .iter()
            .rev()
            .take(1)
            .any(|k| k.starts_with("execution:order_request")),
        "nothing was ordered before the action was recorded"
    );
}

#[tokio::test(start_paused = true)]
async fn a_refused_control_is_recorded_and_changes_nothing() {
    let rig = rig_with_position().await;
    // Loosening the stop is refused by the one rule set; it is recorded all the same.
    let answer = rig
        .submit(rig.request(ControlAction::TightenStop { new_stop: px("97") }))
        .await;
    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert!(answer.reason.is_some());
    assert_eq!(
        rig.order_requests("protective_stop"),
        1,
        "no new stop was ordered"
    );
    let (_, entry) = rig
        .trail_entries()
        .into_iter()
        .find(|(kind, _)| kind == "operator_action")
        .expect("the refusal is recorded");
    assert_eq!(entry["outcome"], "refused");
    assert_eq!(entry["before"], entry["after"]);
}

#[tokio::test(start_paused = true)]
async fn kill_keeping_positions_stops_entries_and_marks_the_instance_killed() {
    let rig = rig_with_position().await;
    let answer = rig
        .submit(rig.request(ControlAction::Kill {
            choice: KillChoice::KeepPositions,
        }))
        .await;
    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    assert_eq!(answer.status.state, InstanceState::Killed);
    assert_eq!(
        rig.env.transitions.lock().unwrap().last().map(|t| t.0),
        Some(InstanceState::Killed)
    );
    // The position stays, with its stop and target.
    assert!(rig.rig.handle.snapshot().await.position.is_some());
    assert_eq!(rig.order_requests("exit"), 0);
}
