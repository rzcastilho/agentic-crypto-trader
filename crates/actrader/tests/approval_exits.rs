//! User Story 5 (feature 009): actions that reduce exposure never wait for approval. With the
//! threshold at zero, so that every entry waits, a held position still manages itself: tighten the
//! stop, exit part, exit all, and let an unfilled entry lapse, each with no Approval Request. A
//! stop that would be loosened is rejected by the Policy Engine and never becomes a request
//! (scenarios 5.1–5.4, FR-025, FR-026, SC-007).
//!
//! Hermetic: scripted agents, manual clock, paused tokio time, fake exchange.
mod common;

use actrader::approval::decision::{OperatorAction, OperatorDecision};
use actrader::approval::threshold::AutonomyThreshold;
use actrader::audit::cycle::Handled;
use actrader::audit::record::Outcome;
use actrader::market::MarketTick;
use actrader::policy::input::{ActionClass, ActionType};
use actrader::policy::risk_state::OpenPosition;
use actrader::policy::rules::RuleId;
use actrader::policy::{ResultKind, Verdict, evaluate};
use common::execution::{book, closed_candle, forming_candle};
use common::gated::{GatedRig, T0, dec, entry_of_quantity};
use common::policy::PolicyInput;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::Duration;

/// A Strategist decision that acts on the open position.
fn position_action(kind: &str, new_stop: Option<&str>, quantity: Option<&str>) -> Value {
    json!({"decision":"position_action","reason":null,"proposal":null,
        "action":{"kind":kind,"new_stop":new_stop,"quantity":quantity},
        "invalidation":"price falls back below 99","reasoning":"strategist reasoning"})
}

fn approve() -> OperatorAction {
    OperatorAction {
        decision: OperatorDecision::Approve,
        session: "1f2e3d4c5b6a7988".to_owned(),
        received_at: T0,
    }
}

fn purposes(rig: &GatedRig, purpose: &str, operation: &str) -> Vec<Value> {
    rig.bodies("execution")
        .into_iter()
        .filter(|e| {
            e["event"] == "order_request"
                && e["order"]["purpose"] == purpose
                && e["operation"] == operation
        })
        .map(|e| e["order"].clone())
        .collect()
}

fn approval_events(rig: &GatedRig) -> usize {
    rig.bodies("approval").len()
}

/// Threshold zero; one entry parked, approved and filled, so that a position and its stop exist.
/// The one request this made is finished: nothing pends afterwards.
async fn holding_one() -> GatedRig {
    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(Decimal::ZERO)));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");
    rig.clock.advance(std::time::Duration::from_secs(30));
    rig.desk
        .decide(pending.request_id, approve())
        .await
        .unwrap();
    rig.feed([
        MarketTick::Book(book("100.10", "100.12", rig.clock_now())),
        MarketTick::Forming(forming_candle(
            T0 + Duration::hours(1),
            ["100.5", "101", "99.0", "100.4"],
            "100000",
        )),
    ])
    .await;
    assert_eq!(
        purposes(&rig, "protective_stop", "place").len(),
        1,
        "the fill is protected"
    );
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    let position = rig.execution.snapshot().await.position.expect("a position");
    assert_eq!(position.quantity, dec("1"));
    rig
}

/// Run the close `hours` after [`T0`] with the Strategist acting on the position.
async fn act(rig: &mut GatedRig, hours: i64, action: Value) -> Value {
    rig.script(action);
    let handled = rig.close(hours).await;
    assert!(
        matches!(
            handled,
            Handled::Recorded {
                outcome: Outcome::PositionAction,
                ..
            }
        ),
        "{handled:?}"
    );
    rig.bodies("decision").pop().expect("a decision record")
}

#[tokio::test(start_paused = true)]
async fn tightening_the_stop_executes_at_threshold_zero_with_no_request() {
    let mut rig = holding_one().await;
    let before = approval_events(&rig);

    let record = act(
        &mut rig,
        2,
        position_action("adjust_stop", Some("97"), None),
    )
    .await;

    assert_ne!(record["outcome_reason"]["reason"], "awaiting_approval");
    assert!(record["approval_request_id"].is_null(), "{record}");
    assert_eq!(record["policy_evaluations"][0]["verdict"], "approved");
    assert_eq!(
        approval_events(&rig),
        before,
        "no request, no approval entry"
    );
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    let stops = purposes(&rig, "protective_stop", "place");
    assert_eq!(stops.len(), 2, "the stop was replaced");
    assert_eq!(dec(stops[1]["stop_price"].as_str().unwrap()), dec("97"));
    let position = rig.execution.snapshot().await.position.unwrap();
    assert_eq!(position.stop_price, dec("97"));
}

#[tokio::test(start_paused = true)]
async fn a_partial_exit_executes_at_threshold_zero_with_no_request() {
    let mut rig = holding_one().await;
    let before = approval_events(&rig);

    let record = act(
        &mut rig,
        2,
        position_action("partial_exit", None, Some("0.4")),
    )
    .await;

    assert!(record["approval_request_id"].is_null(), "{record}");
    assert_eq!(record["policy_evaluations"][0]["verdict"], "approved");
    assert_eq!(approval_events(&rig), before);
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    let exits = purposes(&rig, "exit", "place");
    assert_eq!(exits.len(), 1);
    assert_eq!(dec(exits[0]["quantity"].as_str().unwrap()), dec("0.4"));
    let position = rig.execution.snapshot().await.position.unwrap();
    assert_eq!(position.quantity, dec("0.6"));
}

#[tokio::test(start_paused = true)]
async fn a_full_exit_executes_at_threshold_zero_with_no_request() {
    let mut rig = holding_one().await;
    let before = approval_events(&rig);

    let record = act(&mut rig, 2, position_action("full_exit", None, None)).await;

    assert!(record["approval_request_id"].is_null(), "{record}");
    assert_eq!(record["policy_evaluations"][0]["verdict"], "approved");
    assert_eq!(approval_events(&rig), before);
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    let exits = purposes(&rig, "exit", "place");
    assert_eq!(exits.len(), 1);
    assert_eq!(dec(exits[0]["quantity"].as_str().unwrap()), dec("1"));
    assert!(rig.execution.snapshot().await.position.is_none());
}

#[tokio::test(start_paused = true)]
async fn a_looser_stop_is_discarded_and_never_becomes_a_request() {
    let mut rig = holding_one().await;
    let before = approval_events(&rig);

    // The held stop is 95; 90 would loosen it. The cycle discards it against the published
    // position before evaluation (RP-3.4 is the same guarantee at the Policy Engine below).
    rig.script(position_action("adjust_stop", Some("90"), None));
    rig.close(2).await;
    let record = rig.bodies("decision").pop().unwrap();

    assert_eq!(record["outcome"], "no_action", "{record}");
    assert_eq!(record["discard"]["reason"], "stop_not_tighter");
    assert!(record["approval_request_id"].is_null());
    assert_eq!(approval_events(&rig), before, "no request exists");
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    // Nothing reached the Executor either: the stop stays where it was.
    assert_eq!(purposes(&rig, "protective_stop", "place").len(), 1);
    assert_eq!(
        rig.execution.snapshot().await.position.unwrap().stop_price,
        dec("95")
    );
}

#[test]
fn the_policy_engine_rejects_a_looser_stop_so_nothing_can_be_approved_or_parked() {
    let held = OpenPosition {
        quantity: dec("1"),
        cost_basis: dec("100.3"),
        stop_price: dec("95"),
        ..OpenPosition::default()
    };
    let mut input = PolicyInput::new()
        .action_type(ActionType::StopAdjust)
        .risk(|risk| risk.position = Some(held))
        .build();
    input.action.stop_price = Some(dec("90"));

    let evaluation = evaluate(&input);

    assert_eq!(evaluation.verdict, Verdict::Rejected);
    assert_eq!(evaluation.action_class, ActionClass::Reducing);
    let failed: Vec<RuleId> = evaluation
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .map(|r| r.rule)
        .collect();
    assert_eq!(failed, [RuleId::StopTightensOnly]);
    // A rejection is final: no approval is issued, and the gate only routes approved actions.
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_never_fills_lapses_without_a_request() {
    // The Operator approves an entry that rests unfilled; when its window closes the Executor
    // cancels it on its own. Cancelling is not an entry, so the gate is not consulted again.
    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(Decimal::ZERO)));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");
    rig.clock.advance(std::time::Duration::from_secs(30));
    rig.desk
        .decide(pending.request_id, approve())
        .await
        .unwrap();
    let entry_events = approval_events(&rig);
    assert_eq!(purposes(&rig, "entry", "place").len(), 1);

    // The market stays above the limit, then the candle that ends the entry window closes.
    rig.clock.advance(std::time::Duration::from_secs(2 * 3600));
    rig.feed([
        MarketTick::Book(book("101.10", "101.12", rig.clock_now())),
        MarketTick::Closed(closed_candle(
            T0 + Duration::hours(2),
            ["101.5", "102", "101.0", "101.4"],
            "100000",
        )),
    ])
    .await;

    assert_eq!(
        purposes(&rig, "entry", "cancel").len(),
        1,
        "the entry lapsed"
    );
    assert_eq!(approval_events(&rig), entry_events, "no new request");
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    assert!(rig.execution.snapshot().await.position.is_none());
}

#[tokio::test(start_paused = true)]
async fn the_protective_orders_after_an_approved_fill_are_not_gated_again() {
    let rig = holding_one().await;

    // Request lifecycle: created, Operator action, re-check, approved. Nothing for the stop.
    let events: Vec<String> = rig
        .bodies("approval")
        .iter()
        .map(|e| e["event"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(events, ["created", "operator_action", "re_check", "status"]);
    assert_eq!(purposes(&rig, "protective_stop", "place").len(), 1);
    assert!(rig.halts.lock().unwrap().is_empty());
}
