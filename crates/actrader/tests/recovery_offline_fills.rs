//! US1 2 (feature 014, quickstart; SC-005): what the market did to the resting orders while the
//! Instance was down is replayed on restart at the simulated candle time, price and fee, and is
//! identical to an uninterrupted control run: a stop, a target, and a candle through both (the
//! 006 tie-break takes the stop). An entry that filled while down is protected at once, and an
//! entry resting past its window is cancelled as an orphan.
//!
//! Hermetic like `execution_monitor`: manual clock, paused tokio time, the `FakeExchange`.
mod common;

use std::time::Duration as StdDuration;

use actrader::execution::executor::ExecutableAction;
use actrader::market::MarketTick;
use actrader::policy::input::OrderMethod;
use common::execution::{ExecRig, approved_with, book, closed_candle, forming_candle, px};
use common::policy::{PolicyInput, T0};
use serde_json::Value;
use time::Duration;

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
        record_ref: actrader::execution::RecordRef {
            cycle_id,
            record_seq: 3,
        },
        time_exit_candles: Some(12),
        approving_close: T0,
    }
}

fn at(minutes: i64) -> time::OffsetDateTime {
    T0 + Duration::minutes(minutes)
}

/// A rig with the entry placed and not yet filled.
async fn resting_entry() -> ExecRig {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry()).await;
    rig
}

/// A rig with the default position open and protected (4.173 at 100.20, stop 98, target 104).
async fn open_position() -> ExecRig {
    let rig = resting_entry().await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    assert_eq!(
        rig.handle.snapshot().await.position.unwrap().quantity,
        px("4.173")
    );
    rig
}

/// The facts of the sale and of the closed trade that must not differ between a run that saw the
/// candle live and one that replayed it after a restart.
fn outcome(rig: &ExecRig) -> Value {
    let entries = rig.execution_entries();
    let sale = entries
        .iter()
        .filter(|e| e["event"] == "fill")
        .map(|e| e["fill"].clone())
        .next_back()
        .expect("a sale fill");
    let closed = entries
        .iter()
        .find(|e| e["event"] == "position_closed")
        .expect("the position closed")
        .clone();
    serde_json::json!({
        "price": sale["price"],
        "quantity": sale["quantity"],
        "fee": sale["fee"],
        "liquidity": sale["liquidity"],
        "observed_at": sale["observed_at"],
        "exit_type": closed["exit_type"],
        "net_result": closed["net_result"],
        "gross_result": closed["gross_result"],
        "fees_quote": closed["fees_quote"],
    })
}

/// Run `ohlc` as one closed candle (opening at `at(5)`) live on one rig and replayed on another,
/// and return both outcomes.
async fn control_and_replayed(ohlc: [&str; 4]) -> (Value, Value, ExecRig) {
    let control = open_position().await;
    control.harness.advance(StdDuration::from_secs(600));
    control
        .feed([MarketTick::Closed(closed_candle(at(5), ohlc, "5000"))])
        .await;
    assert_eq!(control.handle.snapshot().await.position, None);
    let live = outcome(&control);
    control.finish().await;

    let restarted = open_position().await;
    let fills = restarted
        .handle
        .replay_offline(vec![closed_candle(at(5), ohlc, "5000")])
        .await;
    assert_eq!(restarted.handle.snapshot().await.position, None);
    assert_eq!(fills.len(), 1, "the sale is the one fill found: {fills:?}");
    assert_eq!(fills[0].close_time, at(10), "at the simulated time");
    (live, outcome(&restarted), restarted)
}

#[tokio::test(start_paused = true)]
async fn a_stop_triggered_while_down_fills_as_an_uninterrupted_run_would() {
    let (live, replayed, rig) = control_and_replayed(["97", "98.5", "94", "95.5"]).await;
    assert_eq!(live["exit_type"], "stop");
    assert_eq!(replayed, live);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_target_triggered_while_down_fills_as_an_uninterrupted_run_would() {
    let (live, replayed, rig) = control_and_replayed(["102", "104.2", "101.5", "104.1"]).await;
    assert_eq!(live["exit_type"], "target");
    assert_eq!(replayed, live);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_candle_through_both_takes_the_stop_in_the_replay_too() {
    let (live, replayed, rig) = control_and_replayed(["100", "111", "94", "105"]).await;
    assert_eq!(live["exit_type"], "stop");
    assert_eq!(replayed, live);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_filled_while_down_gets_its_stop_at_once() {
    let rig = resting_entry().await;
    // The limit is touched by the candle's low while the Instance is down.
    let fills = rig
        .handle
        .replay_offline(vec![closed_candle(
            T0,
            ["100.5", "101", "100.19", "100.4"],
            "200",
        )])
        .await;
    assert_eq!(fills.len(), 1, "{fills:?}");
    let position = rig.handle.snapshot().await.position.expect("a position");
    assert_eq!(position.quantity, px("4.173"));
    assert_eq!(position.stop_price, px("98"));
    let entries = rig.execution_entries();
    let stops = entries
        .iter()
        .filter(|e| {
            e["event"] == "order_request"
                && e["operation"] == "place"
                && e["order"]["purpose"] == "protective_stop"
        })
        .count();
    assert_eq!(stops, 1, "{:?}", rig.events());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_entry_resting_past_its_window_is_cancelled_as_an_orphan() {
    let rig = resting_entry().await;
    // A candle that never reaches the limit, long after the placement window ended.
    let candles: Vec<_> = (0..12)
        .map(|n| closed_candle(at(5 * n), ["101", "102", "100.5", "101.5"], "100"))
        .collect();
    let fills = rig.handle.replay_offline(candles).await;
    assert!(fills.is_empty(), "{fills:?}");
    let snapshot = rig.handle.snapshot().await;
    assert!(snapshot.position.is_none());
    assert!(
        snapshot.entry_orders.is_empty(),
        "the orphaned entry is cancelled: {:?}",
        rig.events()
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_partial_fill_while_down_amends_the_stop_to_the_full_remaining_quantity() {
    let rig = resting_entry().await;
    let candle = |volume: &str| closed_candle(T0, ["100.5", "101", "100.19", "100.4"], volume);
    // 1.67 traded before the stop; the second part (to 3.34) trades while the Instance is down.
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "16.7",
    ))])
    .await;
    assert_eq!(
        rig.handle.snapshot().await.position.unwrap().quantity,
        px("1.67")
    );
    let fills = rig.handle.replay_offline(vec![candle("33.4")]).await;
    assert_eq!(fills.len(), 1, "{fills:?}");
    assert_eq!(
        rig.handle.snapshot().await.position.unwrap().quantity,
        px("3.34")
    );
    let placed: Vec<Value> = rig
        .execution_entries()
        .into_iter()
        .filter(|e| {
            e["event"] == "order_request"
                && e["operation"] == "place"
                && e["order"]["purpose"] == "protective_stop"
        })
        .map(|e| e["order"]["quantity"].clone())
        .collect();
    let quantities: Vec<String> = placed
        .iter()
        .map(|q| {
            q.as_str()
                .expect("a decimal")
                .parse::<rust_decimal::Decimal>()
                .unwrap()
        })
        .map(|q| q.normalize().to_string())
        .collect();
    assert_eq!(quantities, ["1.67", "3.34"]);
    rig.finish().await;
}
