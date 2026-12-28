//! User Story 4 (feature 006): with a position open the Strategist may only hold, tighten, or
//! exit, and an action that does not match the position is discarded and recorded, never clipped.
//!
//! Hermetic like `execution_entry`: manual clock, paused tokio time, the `FakeExchange`, and
//! ticks the test sends. The Policy Engine of 005 approves the entry; a position action is the
//! same approved evaluation rewritten, with its digest recomputed, as `approved_with` documents.
mod common;

use actrader::agents::snapshot::AgentSnapshot;
use actrader::execution::RecordRef;
use actrader::execution::executor::{DiscardReason, ExecutableAction, pre_policy_discard};
use actrader::execution::task::ExecutionReport;
use actrader::market::MarketTick;
use actrader::policy::input::{Action, ActionType, OrderMethod};
use actrader::policy::risk_state::OpenPosition;
use common::execution::{ExecRig, approved_with, book, forming_candle, px};
use common::policy::{PolicyInput, T0};
use rust_decimal::Decimal;
use serde_json::{Value, json};

fn entry() -> ExecutableAction {
    let (evaluation, approval) = approved_with(&PolicyInput::new().quantity("1"), |evaluation| {
        evaluation.action.method = Some(OrderMethod::Limit);
    });
    let cycle_id = evaluation.cycle_id;
    ExecutableAction::Approved {
        origin: actrader::execution::executor::EntryOrigin::Automatic,
        action: evaluation.action,
        approval,
        cycle_id,
        record_ref: RecordRef {
            cycle_id,
            record_seq: 3,
        },
        time_exit_candles: Some(12),
        approving_close: T0,
    }
}

fn position_action(
    action_type: ActionType,
    stop: Option<&str>,
    quantity: Option<&str>,
) -> (Action, ExecutableAction) {
    // A reducing evaluation the Policy Engine approves on a held position; the stated figures
    // are then put in place, as `approved_with` documents, so mismatches can be tested.
    let held = OpenPosition {
        quantity: px("1"),
        cost_basis: px("100.3"),
        stop_price: px("98"),
        ..OpenPosition::default()
    };
    let input = PolicyInput::new()
        .action_type(action_type.clone())
        .quantity("0.5")
        .risk(|risk| risk.position = Some(held));
    let (evaluation, approval) = approved_with(&input, |evaluation| {
        let action = &mut evaluation.action;
        action.stop_price = stop.map(px);
        action.quantity = quantity.map(px);
    });
    let cycle_id = evaluation.cycle_id;
    (
        evaluation.action.clone(),
        ExecutableAction::Approved {
            origin: actrader::execution::executor::EntryOrigin::Automatic,
            action: evaluation.action,
            approval,
            cycle_id,
            record_ref: RecordRef {
                cycle_id,
                record_seq: 9,
            },
            time_exit_candles: None,
            approving_close: T0,
        },
    )
}

fn d(value: &Value) -> Decimal {
    value.as_str().expect("a decimal string").parse().unwrap()
}

fn requests(entries: &[Value], purpose: &str, operation: &str) -> Vec<Value> {
    entries
        .iter()
        .filter(|e| {
            e["event"] == "order_request"
                && e["order"]["purpose"] == purpose
                && e["operation"] == operation
        })
        .map(|e| e["order"].clone())
        .collect()
}

fn of_event(entries: &[Value], event: &str) -> Vec<Value> {
    entries
        .iter()
        .filter(|e| e["event"] == event)
        .cloned()
        .collect()
}

/// A rig holding 1.0 base at 100.20 with its stop (98) and target (104) resting.
async fn rig_holding_one() -> ExecRig {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let report = rig.handle.execute(entry()).await;
    assert!(matches!(report, ExecutionReport::EntryPlaced { .. }));
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    let position = rig.handle.snapshot().await.position.expect("a position");
    assert_eq!(position.quantity, px("1"));
    rig
}

#[tokio::test(start_paused = true)]
async fn a_tighter_stop_replaces_the_resting_stop_for_the_same_quantity() {
    let rig = rig_holding_one().await;
    let (_, action) = position_action(ActionType::StopAdjust, Some("99"), None);

    let report = rig.handle.execute(action).await;

    assert_eq!(report, ExecutionReport::StopTightened);
    let position = rig.handle.snapshot().await.position.unwrap();
    assert_eq!(position.stop_price, px("99"));
    assert_eq!(position.quantity, px("1"));
    let entries = rig.execution_entries();
    let stops = requests(&entries, "protective_stop", "place");
    assert_eq!(stops.len(), 2);
    assert_eq!(d(&stops[1]["quantity"]), px("1"));
    assert_eq!(d(&stops[1]["stop_price"]), px("99"));
    assert_eq!(requests(&entries, "protective_stop", "cancel").len(), 1);
    assert!(requests(&entries, "exit", "place").is_empty());
    assert!(
        of_event(&entries, "position_changed")
            .iter()
            .any(|e| e["why"] == "stop_tightened")
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_partial_exit_sells_exactly_the_stated_quantity_and_resizes_stop_and_target() {
    let rig = rig_holding_one().await;
    let before = rig.handle.snapshot().await.cash_free;
    let (_, action) = position_action(ActionType::PartialExit, None, Some("0.4"));

    let report = rig.handle.execute(action).await;

    assert!(matches!(
        report,
        ExecutionReport::ExitFilled { closed: false, .. }
    ));
    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.position.unwrap().quantity, px("0.6"));
    assert!(snapshot.cash_free > before, "the sale paid in");
    let entries = rig.execution_entries();
    let exits = requests(&entries, "exit", "place");
    assert_eq!(exits.len(), 1);
    assert_eq!(d(&exits[0]["quantity"]), px("0.4"));
    let stops = requests(&entries, "protective_stop", "place");
    let targets = requests(&entries, "profit_target", "place");
    assert_eq!(d(&stops.last().unwrap()["quantity"]), px("0.6"));
    assert_eq!(d(&targets.last().unwrap()["quantity"]), px("0.6"));
    assert!(
        of_event(&entries, "position_changed")
            .iter()
            .any(|e| e["why"] == "partial_exit")
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_full_exit_sells_everything_and_cancels_the_stop_and_the_target() {
    let rig = rig_holding_one().await;
    let (_, action) = position_action(ActionType::FullExit, None, None);

    let report = rig.handle.execute(action).await;

    assert!(matches!(
        report,
        ExecutionReport::ExitFilled { closed: true, .. }
    ));
    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let exits = requests(&entries, "exit", "place");
    assert_eq!(d(&exits[0]["quantity"]), px("1"));
    assert_eq!(requests(&entries, "protective_stop", "cancel").len(), 1);
    assert_eq!(requests(&entries, "profit_target", "cancel").len(), 1);
    let closed = of_event(&entries, "position_closed");
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0]["exit_type"], "agent_exit");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_exit_larger_than_the_holding_is_discarded_and_recorded_with_both_quantities() {
    let rig = rig_holding_one().await;
    let (action, executable) = position_action(ActionType::PartialExit, None, Some("1.5"));

    // Before the Policy Engine: the cycle runner reads the published snapshot.
    let published = rig.handle.snapshot().await;
    assert_eq!(
        pre_policy_discard(&action, &published),
        Some((DiscardReason::ExceedsHeld, Some(px("1.5")), Some(px("1"))))
    );

    // At the Executor, against live state: the same discard, recorded, with no order.
    let report = rig.handle.execute(executable).await;
    assert_eq!(
        report,
        ExecutionReport::Discarded {
            reason: DiscardReason::ExceedsHeld,
            requested: Some(px("1.5")),
            held: Some(px("1")),
        }
    );
    let entries = rig.execution_entries();
    let discarded = of_event(&entries, "action_discarded");
    assert_eq!(discarded.len(), 1);
    assert_eq!(discarded[0]["reason"], "exceeds_held");
    assert_eq!(d(&discarded[0]["requested"]), px("1.5"));
    assert_eq!(d(&discarded[0]["held"]), px("1"));
    assert!(requests(&entries, "exit", "place").is_empty());
    assert_eq!(
        rig.handle.snapshot().await.position.unwrap().quantity,
        px("1")
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_entry_with_a_position_open_is_discarded() {
    let rig = rig_holding_one().await;

    let report = rig.handle.execute(entry()).await;

    assert!(matches!(
        report,
        ExecutionReport::Discarded {
            reason: DiscardReason::PositionExists,
            ..
        }
    ));
    let entries = rig.execution_entries();
    assert_eq!(
        of_event(&entries, "action_discarded")[0]["reason"],
        "position_exists"
    );
    assert_eq!(requests(&entries, "entry", "place").len(), 1);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_stop_that_does_not_tighten_is_discarded_and_the_stop_stays() {
    let rig = rig_holding_one().await;
    let (action, executable) = position_action(ActionType::StopAdjust, Some("97"), None);

    assert_eq!(
        pre_policy_discard(&action, &rig.handle.snapshot().await),
        Some((DiscardReason::StopNotTighter, None, None))
    );
    let report = rig.handle.execute(executable).await;

    assert!(matches!(
        report,
        ExecutionReport::Discarded {
            reason: DiscardReason::StopNotTighter,
            ..
        }
    ));
    assert_eq!(
        rig.handle.snapshot().await.position.unwrap().stop_price,
        px("98")
    );
    let entries = rig.execution_entries();
    assert_eq!(requests(&entries, "protective_stop", "place").len(), 1);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn any_position_action_with_no_position_is_discarded() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    for (kind, stop, quantity) in [
        (ActionType::FullExit, None, None),
        (ActionType::PartialExit, None, Some("0.4")),
        (ActionType::StopAdjust, Some("99"), None),
    ] {
        let (action, executable) = position_action(kind, stop, quantity);
        assert_eq!(
            pre_policy_discard(&action, &rig.handle.snapshot().await),
            Some((DiscardReason::NoPosition, None, None))
        );
        let report = rig.handle.execute(executable).await;
        assert!(matches!(
            report,
            ExecutionReport::Discarded {
                reason: DiscardReason::NoPosition,
                ..
            }
        ));
    }
    assert!(requests(&rig.execution_entries(), "exit", "place").is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn the_agent_snapshot_shows_the_real_position_and_the_free_cash() {
    let rig = rig_holding_one().await;
    let published = rig.handle.snapshot().await;
    let mut snapshot = actrader_agent_snapshot();
    assert!(!snapshot.position_open());

    snapshot.show_position(&published);

    assert!(snapshot.position_open());
    assert_eq!(d(&snapshot.value["position"]["quantity"]), px("1"));
    assert_eq!(d(&snapshot.value["position"]["stop_price"]), px("98"));
    assert_eq!(snapshot.value["cash_free"], published.cash_free.to_string());
    rig.finish().await;
}

fn actrader_agent_snapshot() -> AgentSnapshot {
    AgentSnapshot {
        value: json!({"position": "none", "evidence_keys": {}}),
    }
}
