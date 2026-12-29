//! Tighten stop (feature 010, user story 4): a higher stop replaces the held one; a lower, an
//! off-increment, or an at-or-above-bid price is refused with the rule, what was measured and the
//! limit, and nothing changes. Hermetic: manual clock, paused tokio time, `FakeExchange`.
mod common;

use actrader::control::request::{ControlAction, Outcome};
use common::control::{DeskRig, open_position};
use common::execution::{ExecRig, px};
use serde_json::Value;

async fn rig() -> DeskRig {
    let rig = ExecRig::start();
    open_position(&rig).await;
    DeskRig::start(rig, 0)
}

fn tighten(price: &str) -> ControlAction {
    ControlAction::TightenStop {
        new_stop: px(price),
    }
}

fn operator_actions(rig: &DeskRig) -> Vec<Value> {
    rig.trail_entries()
        .into_iter()
        .filter(|(k, _)| k == "operator_action")
        .map(|(_, v)| v)
        .collect()
}

async fn stop_of(rig: &DeskRig) -> rust_decimal::Decimal {
    rig.rig
        .handle
        .snapshot()
        .await
        .position
        .expect("a position")
        .stop_price
}

#[tokio::test(start_paused = true)]
async fn a_higher_stop_below_the_bid_replaces_the_stop_at_the_same_quantity() {
    let rig = rig().await;
    let before = rig.rig.handle.snapshot().await.position.expect("held");

    let answer = rig.submit(rig.request(tighten("99.50"))).await;

    assert_eq!(answer.outcome, Outcome::Done, "{answer:?}");
    let after = rig.rig.handle.snapshot().await.position.expect("held");
    assert_eq!(after.stop_price, px("99.50"));
    assert_eq!(after.quantity, before.quantity, "quantity never increases");
    let actions = operator_actions(&rig);
    assert_eq!(actions[0]["action_type"], "tighten_stop");
    assert_eq!(actions[0]["evaluation"]["phase"], "operator_action");
}

#[tokio::test(start_paused = true)]
async fn a_lower_stop_is_refused_with_the_rule_and_the_current_stop() {
    let rig = rig().await;
    let current = stop_of(&rig).await;

    let answer = rig.submit(rig.request(tighten("90.00"))).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    let reason = answer.reason.expect("a reason");
    assert_eq!(reason.rule, "stop-tightens-only");
    assert!(reason.measured.expect("measured").contains("90"));
    assert!(reason.limit.expect("limit").contains(&current.to_string()));
    assert_eq!(stop_of(&rig).await, current, "unchanged");
}

#[tokio::test(start_paused = true)]
async fn an_off_increment_price_names_the_two_nearest_prices_and_is_not_rounded() {
    let rig = rig().await;
    let current = stop_of(&rig).await;

    let answer = rig.submit(rig.request(tighten("99.505"))).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    let reason = answer.reason.expect("a reason");
    assert!(reason.what.contains("99.50"), "{}", reason.what);
    assert!(reason.what.contains("99.51"), "{}", reason.what);
    assert_eq!(stop_of(&rig).await, current);
}

#[tokio::test(start_paused = true)]
async fn a_stop_at_or_above_the_best_bid_is_refused() {
    let rig = rig().await;
    let current = stop_of(&rig).await;

    let answer = rig.submit(rig.request(tighten("100.10"))).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert_eq!(answer.reason.expect("a reason").rule, "stop-below-bid");
    assert_eq!(stop_of(&rig).await, current);
}

#[tokio::test(start_paused = true)]
async fn the_unchanged_stop_is_a_no_change_and_places_nothing() {
    let rig = rig().await;
    let current = stop_of(&rig).await;
    let entries = rig.rig.execution_entries().len();

    let answer = rig
        .submit(rig.request(ControlAction::TightenStop { new_stop: current }))
        .await;

    assert_eq!(answer.outcome, Outcome::NoChange, "{answer:?}");
    assert_eq!(rig.rig.execution_entries().len(), entries);
    assert_eq!(operator_actions(&rig).len(), 1, "recorded all the same");
}

#[tokio::test(start_paused = true)]
async fn no_best_bid_refuses_the_change() {
    let rig = rig().await;
    *rig.env.best_bid.lock().unwrap() = None;
    let current = stop_of(&rig).await;

    let answer = rig.submit(rig.request(tighten("99.50"))).await;

    assert_eq!(answer.outcome, Outcome::Refused, "{answer:?}");
    assert_eq!(stop_of(&rig).await, current);
}

#[test]
fn the_confirmation_names_the_new_maximum_loss() {
    use actrader::control::confirm::{ConfirmFigures, LimitFigures, tighten_stop_text};
    let figures = ConfirmFigures {
        position_qty: px("0.5"),
        base_asset: "BTC".to_owned(),
        quote_asset: "USDT".to_owned(),
        avg_entry: Some(px("100")),
        stop: Some(px("90")),
        target: Some(px("120")),
        best_bid: Some(px("110")),
        taker_fee_rate: px("0.001"),
        open_orders: Vec::new(),
        pending_approval: None,
        limits: LimitFigures {
            per_trade_risk: px("1"),
            daily_loss: px("3"),
            drawdown: px("8"),
            entries_per_day: 3,
        },
        autonomy_threshold: None,
        daily_loss_measured: px("0"),
        drawdown_measured: px("0"),
        peak: px("1000"),
        equity: px("1000"),
        page_stale: false,
    };
    let text = tighten_stop_text(&figures, px("95"));
    assert!(text.contains("90") && text.contains("95"), "{text}");
    assert!(text.contains("maximum loss"), "{text}");
}
