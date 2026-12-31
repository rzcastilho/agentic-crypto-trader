//! User Story 2 (feature 006): partial fills, unfilled entries, and a protective stop that
//! always equals the position quantity.
//!
//! Hermetic like `execution_entry`: manual clock, paused tokio time, the `FakeExchange`, and
//! ticks the test sends. Acceptance 6 (dust) and 7 (the Position Monitor repairing a stop) need
//! an exit fill or a venue the task owns; they are exercised inside `execution::task`'s tests,
//! where the task's own state is reachable.
mod common;

use actrader::execution::executor::ExecutableAction;
use actrader::execution::order::OrderPurpose;
use actrader::execution::task::ExecutionReport;
use actrader::execution::{FaultPlan, RecordRef};
use actrader::market::MarketTick;
use actrader::policy::input::OrderMethod;
use common::execution::{ExecRig, approved_with, book, closed_candle, forming_candle, px};
use common::policy::{PolicyInput, T0};
use rust_decimal::Decimal;
use serde_json::Value;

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
        time_exit_candles: Some(12),
        approving_close: T0,
    }
}

fn d(value: &Value) -> Decimal {
    value.as_str().expect("a decimal string").parse().unwrap()
}

/// The `order` bodies of `event` entries for `purpose` with `operation`, in trail order.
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

fn changes(entries: &[Value], why: &str) -> Vec<Value> {
    entries
        .iter()
        .filter(|e| e["event"] == "position_changed" && e["why"] == why)
        .cloned()
        .collect()
}

async fn rig_with_entry(rig: &ExecRig) {
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let report = rig.handle.execute(entry()).await;
    assert!(matches!(report, ExecutionReport::EntryPlaced { .. }));
}

#[tokio::test(start_paused = true)]
async fn a_window_close_cancels_the_remainder_and_keeps_the_filled_part_protected() {
    let rig = ExecRig::start();
    rig_with_entry(&rig).await;

    // 16.7 traded through the limit: 10 % is 1.67 of the 4.173, about 40 %.
    rig.feed([MarketTick::Closed(closed_candle(
        T0,
        ["100.5", "101", "100.10", "100.4"],
        "16.7",
    ))])
    .await;

    let snapshot = rig.handle.snapshot().await;
    let position = snapshot.position.expect("the filled part is a position");
    assert_eq!(position.quantity, px("1.67"));
    assert!(!snapshot.pending_entry, "the remainder was cancelled");
    // 1.67 × 100.20 + 0.1 % maker fee; the rest of the reservation is back in free cash.
    assert_eq!(snapshot.cash_free, px("832.498666"));

    let entries = rig.execution_entries();
    let stops = requests(&entries, "protective_stop", "place");
    assert_eq!(stops.len(), 1);
    assert_eq!(d(&stops[0]["quantity"]), px("1.67"));
    let cancels = requests(&entries, "entry", "cancel");
    assert_eq!(cancels.len(), 1);
    let closed = changes(&entries, "entry_window_closed");
    assert_eq!(closed.len(), 1);
    assert_eq!(d(&closed[0]["quantity"]), px("1.67"));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_never_filled_is_cancelled_and_its_cash_released() {
    let rig = ExecRig::start();
    rig_with_entry(&rig).await;
    assert!(rig.handle.snapshot().await.cash_free < px("1000"));

    rig.feed([MarketTick::Closed(closed_candle(
        T0,
        ["100.5", "101", "100.30", "100.4"],
        "500",
    ))])
    .await;

    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.position, None);
    assert!(!snapshot.pending_entry);
    assert_eq!(snapshot.cash_free, px("1000"));
    let entries = rig.execution_entries();
    assert_eq!(changes(&entries, "entry_not_filled").len(), 1);
    assert!(requests(&entries, "protective_stop", "place").is_empty());
    assert!(rig.halts.lock().unwrap().is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_second_part_resizes_the_stop_and_the_target_in_the_same_step() {
    let rig = ExecRig::start();
    rig_with_entry(&rig).await;

    let forming = |volume: &str| {
        MarketTick::Forming(forming_candle(
            T0,
            ["100.5", "101", "100.19", "100.4"],
            volume,
        ))
    };
    rig.feed([forming("16.7")]).await;
    assert_eq!(
        rig.handle.snapshot().await.position.unwrap().quantity,
        px("1.67")
    );
    rig.feed([forming("33.4")]).await;

    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.position.unwrap().quantity, px("3.34"));
    let entries = rig.execution_entries();
    let stops = requests(&entries, "protective_stop", "place");
    let targets = requests(&entries, "profit_target", "place");
    let quantities =
        |orders: &[Value]| orders.iter().map(|o| d(&o["quantity"])).collect::<Vec<_>>();
    assert_eq!(quantities(&stops), vec![px("1.67"), px("3.34")]);
    assert_eq!(quantities(&targets), vec![px("1.67"), px("3.34")]);
    // The first pair is cancelled, the stop before the target, before the new pair is placed.
    let cancelled = requests(&entries, "protective_stop", "cancel");
    assert_eq!(cancelled.len(), 1);
    assert_eq!(requests(&entries, "profit_target", "cancel").len(), 1);
    let events = rig.events();
    let last = |name: &str| events.iter().rposition(|e| e == name).unwrap();
    assert!(last("position_changed") < last("order_request"));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_rejected_stop_is_retried_once_with_corrected_parameters() {
    let rig = ExecRig::start_with_faults(FaultPlan::none().reject(OrderPurpose::ProtectiveStop, 1));
    rig_with_entry(&rig).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;

    let entries = rig.execution_entries();
    let stops = requests(&entries, "protective_stop", "place");
    assert_eq!(stops.len(), 2, "the retry is a second order");
    assert_ne!(stops[0]["client_id"], stops[1]["client_id"]);
    assert_eq!(d(&stops[1]["quantity"]), px("4.173"));
    assert!(rig.halts.lock().unwrap().is_empty());
    assert!(rig.handle.snapshot().await.position.is_some());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_stop_rejected_twice_sells_at_market_and_halts_with_the_reason() {
    let rig = ExecRig::start_with_faults(FaultPlan::none().reject(OrderPurpose::ProtectiveStop, 2));
    rig_with_entry(&rig).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;

    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.position, None, "the position was sold");
    let entries = rig.execution_entries();
    let forced = requests(&entries, "forced_exit", "place");
    assert_eq!(forced.len(), 1);
    assert_eq!(d(&forced[0]["quantity"]), px("4.173"));
    let closed = entries
        .iter()
        .find(|e| e["event"] == "position_closed")
        .expect("the position closed");
    assert_eq!(closed["exit_type"], "forced");
    // Sold at the bid less slippage: 100.1 × 0.999 = 99.9999, floored to 99.99, taker 0.2 %.
    let sale = entries
        .iter()
        .filter(|e| e["event"] == "fill")
        .map(|e| e["fill"].clone())
        .find(|f| f["liquidity"] == "taker")
        .expect("the sale fill");
    assert_eq!(d(&sale["price"]), px("99.99"));
    assert_eq!(d(&sale["quantity"]), px("4.173"));
    // A loss: it bought at 100.20 and sold at 99.99, and paid fees both ways.
    assert!(d(&closed["net_result"]) < Decimal::ZERO);
    let halts = rig.halts.lock().unwrap().clone();
    assert_eq!(halts.len(), 1);
    assert!(halts[0].contains("protection"), "reason: {}", halts[0]);
    rig.finish().await;
}
