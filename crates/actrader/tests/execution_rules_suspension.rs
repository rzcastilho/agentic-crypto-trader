//! User Story 2 (feature 006), EC-3.14 and EC-3.15 (FR-025, research E13): a trading-rules change
//! replaces what no longer conforms; a suspended pair halts the Instance and leaves the stop and
//! target resting.
mod common;

use std::time::Duration;

use actrader::execution::RecordRef;
use actrader::execution::executor::ExecutableAction;
use actrader::market::MarketTick;
use actrader::policy::input::OrderMethod;
use common::execution::{ExecRig, approved_with, book, forming_candle, px, test_rules};
use common::policy::{PolicyInput, T0};
use rust_decimal::Decimal;
use serde_json::Value;

/// More than the 24 h the rules may age, so the next supervision tick fetches them again.
const STALE: Duration = Duration::from_secs(25 * 3600);

fn entry() -> ExecutableAction {
    let (evaluation, approval) = approved_with(&PolicyInput::new(), |evaluation| {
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
        // No time exit: the clock jumps a day, and an exit that came due would close the position.
        time_exit_candles: None,
        approving_close: T0,
    }
}

async fn open_position(rig: &ExecRig) {
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry()).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    assert!(rig.handle.snapshot().await.position.is_some());
}

fn placed(entries: &[Value], purpose: &str) -> Vec<Value> {
    entries
        .iter()
        .filter(|e| {
            e["event"] == "order_request"
                && e["operation"] == "place"
                && e["order"]["purpose"] == purpose
        })
        .map(|e| e["order"].clone())
        .collect()
}

fn d(value: &Value) -> Decimal {
    value.as_str().expect("a decimal string").parse().unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_rules_change_replaces_nonconforming_stop_and_target_stop_first() {
    let rig = ExecRig::start();
    open_position(&rig).await;

    // A 0.3 price increment: 98 and 104 are no longer multiples of it.
    let mut rules = test_rules();
    rules.price_increment = px("0.3");
    rig.harness.exchange.set_rules(rules);
    rig.harness.advance_all(STALE).await;
    rig.settle().await;

    let entries = rig.execution_entries();
    let stops = placed(&entries, "protective_stop");
    let targets = placed(&entries, "profit_target");
    assert_eq!((stops.len(), targets.len()), (2, 2));
    assert_eq!(d(&stops[1]["stop_price"]), px("97.8"));
    assert_eq!(d(&targets[1]["limit_price"]), px("103.8"));
    // The stop still equals the position, and the replacements are the system's.
    assert_eq!(d(&stops[1]["quantity"]), px("4.173"));
    assert_eq!(stops[1]["origin"]["system_rule"], "place_protection");
    // Cancelled before replaced, the stop before the target.
    let order: Vec<(String, String)> = entries
        .iter()
        .filter(|e| e["event"] == "order_request")
        .map(|e| {
            (
                e["operation"].as_str().unwrap().to_owned(),
                e["order"]["purpose"].as_str().unwrap().to_owned(),
            )
        })
        .skip(1) // the entry
        .skip(2) // the first stop and target
        .collect();
    let expected: Vec<(String, String)> = [
        ("cancel", "protective_stop"),
        ("cancel", "profit_target"),
        ("place", "protective_stop"),
        ("place", "profit_target"),
    ]
    .map(|(a, b)| (a.to_owned(), b.to_owned()))
    .to_vec();
    assert_eq!(order, expected);
    assert!(
        entries
            .iter()
            .any(|e| e["event"] == "protection_corrected" && e["found"] == "nonconforming")
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn conforming_orders_are_left_alone_when_the_rules_change() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let before = rig.events().len();

    let mut rules = test_rules();
    rules.min_order_size = px("0.002");
    rig.harness.exchange.set_rules(rules);
    rig.harness.advance_all(STALE).await;
    rig.settle().await;

    assert_eq!(rig.events().len(), before, "nothing was replaced");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_suspended_pair_halts_with_an_alert_and_keeps_stop_and_target() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let pair = "BTC/USDT".parse().unwrap();
    rig.harness.exchange.set_pair_trading(&pair, false);

    rig.harness.advance_all(Duration::from_secs(61)).await;
    rig.settle().await;

    let halts = rig.halts.lock().unwrap().clone();
    assert_eq!(halts.len(), 1);
    assert!(halts[0].contains("action required"), "reason: {}", halts[0]);
    let entries = rig.execution_entries();
    assert!(
        entries
            .iter()
            .all(|e| !(e["event"] == "order_request" && e["operation"] == "cancel")),
        "the halt cancels nothing"
    );
    assert!(
        entries
            .iter()
            .all(|e| e["event"] != "position_closed" && e["order"]["purpose"] != "forced_exit"),
        "no exit is attempted while the pair is suspended"
    );
    assert!(rig.handle.snapshot().await.position.is_some());

    // One halt, not one per supervision tick.
    rig.harness.advance_all(Duration::from_secs(120)).await;
    rig.settle().await;
    assert_eq!(rig.halts.lock().unwrap().len(), 1);
    rig.finish().await;
}
