//! US3 5 (feature 014, quickstart; RP-3.5): a position whose protective stop cannot be confirmed
//! inside the placement window during recovery is sold at market, and recovery says so
//! (`protection.action = sold`). Hermetic: the executor rig, paused time.

mod common;

use actrader::execution::{Boundary, FaultPlan, OrderPurpose};
use actrader::market::MarketTick;
use common::execution::{ExecRig, book, entry_action, forming_candle};
use common::policy::T0;

#[tokio::test(start_paused = true)]
async fn an_unconfirmed_stop_during_recovery_sells_the_position_and_reports_it() {
    // The entry fills; the process dies before the stop request is made.
    let rig = ExecRig::start_with_faults(
        FaultPlan::none().crash_at(Boundary::BeforeIntent, OrderPurpose::ProtectiveStop),
    );
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry_action()).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    rig.harness.advance(std::time::Duration::from_millis(1));

    // The restarted venue refuses every stop placed within the window.
    let rig = rig
        .restart(FaultPlan::none().reject(OrderPurpose::ProtectiveStop, 2))
        .await;
    rig.feed([MarketTick::Book(book("100.9", "101", T0))]).await;
    let resolution = rig.handle.resolve_open_intents().await;

    let sold = resolution.sold.expect("the position was sold at market");
    assert!(sold.starts_with("act-"), "{sold}");
    assert!(
        rig.handle.snapshot().await.position.is_none(),
        "the position is closed, never left unprotected"
    );
    // A second look finds nothing more to sell.
    let again = rig.handle.resolve_open_intents().await;
    assert!(again.sold.is_none());
    rig.finish().await;
}
