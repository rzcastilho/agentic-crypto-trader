//! Loss halt during a partly filled entry (feature 010, user story 5): the unfilled remainder is
//! cancelled, the filled part keeps a stop sized to it and stays managed, and no further entry
//! order is placed. Hermetic: manual clock, paused tokio time, the `FakeExchange`.
mod common;

use actrader::market::MarketTick;
use actrader::policy::risk_state::{Halt, HaltRule, ResumeCondition};
use common::control::{open_partial_fill, place_resting_entry};
use common::execution::{ExecRig, forming_candle, px};
use common::policy::T0;
use rust_decimal::Decimal;
use serde_json::Value;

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

/// The daily-loss rule trips, as the cycle runner records it at a candle close.
fn trip_daily_loss(rig: &ExecRig) {
    rig.risk.lock().unwrap().active_halts.push(Halt {
        rule: HaltRule::InstanceDailyLoss,
        measured: "5.00".to_owned(),
        limit: "5".to_owned(),
        since: T0,
        resume: ResumeCondition::DailyReset,
    });
}

/// More volume through the limit than the first part had: it would fill another 1.67 if the
/// remainder still rested.
fn more_volume() -> MarketTick {
    MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.10", "100.4"],
        "33.4",
    ))
}

#[tokio::test(start_paused = true)]
async fn a_loss_halt_cancels_the_remainder_and_keeps_the_filled_part_protected() {
    let rig = ExecRig::start();
    open_partial_fill(&rig).await;
    let before = rig.handle.snapshot().await;
    assert!(before.pending_entry, "the remainder rests");
    assert_eq!(before.position.expect("filled part").quantity, px("1.67"));

    trip_daily_loss(&rig);
    rig.feed([more_volume()]).await;

    let after = rig.handle.snapshot().await;
    assert!(!after.pending_entry, "the remainder was cancelled");
    assert!(after.entry_orders.is_empty());
    let position = after.position.expect("the filled part stays managed");
    assert_eq!(
        position.quantity,
        px("1.67"),
        "nothing filled after the halt"
    );

    let entries = rig.execution_entries();
    let cancels = requests(&entries, "entry", "cancel");
    assert_eq!(cancels.len(), 1, "the remainder is cancelled once");
    assert_eq!(
        requests(&entries, "entry", "place").len(),
        1,
        "no further entry"
    );
    let stops = requests(&entries, "protective_stop", "place");
    assert_eq!(stops.len(), 1, "the stop already covers the filled part");
    assert_eq!(d(&stops[0]["quantity"]), px("1.67"));
    assert!(
        requests(&entries, "protective_stop", "cancel").is_empty(),
        "the stop stays in force"
    );
    assert!(rig.halts.lock().unwrap().is_empty(), "not an audit halt");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_loss_halt_is_acted_on_once_and_a_later_tick_changes_nothing() {
    let rig = ExecRig::start();
    open_partial_fill(&rig).await;
    trip_daily_loss(&rig);
    rig.feed([more_volume()]).await;
    let recorded = rig.execution_entries().len();

    rig.feed([more_volume()]).await;

    assert_eq!(rig.execution_entries().len(), recorded);
    assert_eq!(
        rig.handle.snapshot().await.position.unwrap().quantity,
        px("1.67")
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_loss_halt_cancels_an_entry_that_has_not_filled_and_frees_its_cash() {
    let rig = ExecRig::start();
    place_resting_entry(&rig).await;
    assert!(rig.handle.snapshot().await.cash_free < px("1000"));

    trip_daily_loss(&rig);
    rig.feed([more_volume()]).await;

    let after = rig.handle.snapshot().await;
    assert!(!after.pending_entry);
    assert_eq!(after.position, None, "nothing filled after the halt");
    assert_eq!(after.cash_free, px("1000"));
    let entries = rig.execution_entries();
    assert_eq!(requests(&entries, "entry", "cancel").len(), 1);
    assert!(requests(&entries, "protective_stop", "place").is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn without_a_halt_the_remainder_keeps_resting() {
    let rig = ExecRig::start();
    open_partial_fill(&rig).await;

    rig.feed([more_volume()]).await;

    let after = rig.handle.snapshot().await;
    assert_eq!(after.position.unwrap().quantity, px("3.34"));
    rig.finish().await;
}
