//! User Story 1 (feature 006): an approved entry becomes a protected paper position.
//!
//! Hermetic: a manual clock, paused tokio time, the `FakeExchange`, and ticks the test sends. No
//! network, no system clock.
mod common;

use actrader::execution::RecordRef;
use actrader::execution::executor::{DiscardReason, ExecutableAction, RefuseReason};
use actrader::execution::task::ExecutionReport;
use actrader::market::MarketTick;
use actrader::policy::input::OrderMethod;
use common::execution::{ExecRig, approved_with, book, closed_candle, forming_candle, px};
use common::policy::{PolicyInput, T0};
use rust_decimal::Decimal;
use serde_json::Value;
use uuid::Uuid;

/// The default entry (reference 100, tolerance 0.3 %, quantity 4.173, stop 98, target 104) as an
/// approved action in its own cycle.
fn entry(method: OrderMethod) -> (ExecutableAction, Uuid) {
    let (evaluation, approval) = approved_with(&PolicyInput::new(), |evaluation| {
        evaluation.action.method = Some(method);
    });
    let cycle_id = evaluation.cycle_id;
    (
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
        },
        cycle_id,
    )
}

/// A decimal the trail stores as text.
fn d(value: &Value) -> Decimal {
    value.as_str().expect("a decimal string").parse().unwrap()
}

fn orders(entries: &[Value], event: &str, purpose: &str) -> Vec<Value> {
    entries
        .iter()
        .filter(|e| e["event"] == event && e["order"]["purpose"] == purpose)
        .map(|e| e["order"].clone())
        .collect()
}

fn position_of(entries: &[Value]) -> Option<Value> {
    entries
        .iter()
        .find(|e| e["event"] == "position_opened")
        .map(|e| e["position"].clone())
}

#[tokio::test(start_paused = true)]
async fn a_limit_entry_rests_then_fills_through_the_limit_and_is_protected() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let (action, _) = entry(OrderMethod::Limit);

    let report = rig.handle.execute(action).await;
    let ExecutionReport::EntryPlaced { filled, .. } = report else {
        panic!("expected a placed entry, got {report:?}");
    };
    assert!(!filled, "a limit entry rests");
    let snapshot = rig.handle.snapshot().await;
    assert!(snapshot.pending_entry);
    assert_eq!(snapshot.position, None);
    // 4.173 × 100.20 × 1.001 reserved out of 1000.
    assert!(snapshot.cash_free < px("1000"));

    // Touching the limit exactly does not fill (US1-4).
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.20", "100.4"],
        "100",
    ))])
    .await;
    assert_eq!(rig.handle.snapshot().await.position, None);

    // Strictly through, with 10 % of the new volume available: the whole 4.173 is within budget.
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    let snapshot = rig.handle.snapshot().await;
    let position = snapshot.position.expect("the position opened");
    assert_eq!(position.quantity, px("4.173"));
    assert_eq!(position.average_entry, px("100.20"));
    assert_eq!(position.stop_price, px("98"));
    assert_eq!(position.target_price, Some(px("104")));
    assert!(!snapshot.pending_entry);

    let entries = rig.execution_entries();
    // The fill: at the limit, maker rate, with fee, fee asset, slippage and the observation time.
    let fill = entries
        .iter()
        .find(|e| e["event"] == "fill")
        .expect("a fill entry")["fill"]
        .clone();
    assert_eq!(d(&fill["price"]), px("100.2"));
    assert_eq!(fill["liquidity"], "maker");
    assert_eq!(fill["fee_asset"], "USDT");
    assert_eq!(d(&fill["reference_price"]), px("100"));
    assert!(fill["fee"].is_string() && fill["slippage_quote"].is_string());
    // 4.173 × 100.20 × 0.001
    assert_eq!(d(&fill["fee"]), px("0.4181346"));

    // Record before act: the request precedes the open update, which precedes the fill.
    let events = rig.events();
    let index = |name: &str| events.iter().position(|e| e == name).expect(name);
    assert_eq!(events[0], "account_opened");
    assert!(index("order_request") < index("order_update"));
    assert!(index("order_update") < index("fill"));
    assert!(index("fill") < index("position_opened"));

    // The stop covers exactly the filled quantity and the target sits beside it, one OCO pair.
    let stops = orders(&entries, "order_request", "protective_stop");
    let targets = orders(&entries, "order_request", "profit_target");
    assert_eq!(stops.len(), 1);
    assert_eq!(targets.len(), 1);
    assert_eq!(d(&stops[0]["quantity"]), px("4.173"));
    assert_eq!(d(&stops[0]["stop_price"]), px("98"));
    assert_eq!(d(&targets[0]["quantity"]), px("4.173"));
    assert_eq!(d(&targets[0]["limit_price"]), px("104"));
    assert_eq!(stops[0]["oco_group"], targets[0]["oco_group"]);
    assert!(stops[0]["oco_group"].is_string());
    assert_eq!(stops[0]["origin"]["system_rule"], "place_protection");
    assert!(position_of(&entries).is_some());
    assert!(rig.halts.lock().unwrap().is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_market_entry_inside_the_bound_fills_at_once_at_the_taker_rate() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let (action, _) = entry(OrderMethod::Market);

    let report = rig.handle.execute(action).await;
    assert!(matches!(
        report,
        ExecutionReport::EntryPlaced { filled: true, .. }
    ));
    let snapshot = rig.handle.snapshot().await;
    let position = snapshot.position.expect("the position opened at once");
    // 100.2 × 1.001 = 100.3002, floored to 100.30, which is also the bound.
    assert_eq!(position.average_entry, px("100.30"));
    assert_eq!(position.quantity, px("4.173"));

    let entries = rig.execution_entries();
    let fill = entries.iter().find(|e| e["event"] == "fill").unwrap()["fill"].clone();
    assert_eq!(fill["liquidity"], "taker");
    assert_eq!(fill["trigger"], "immediate");
    assert_eq!(
        orders(&entries, "order_request", "protective_stop").len(),
        1
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_market_entry_above_the_bound_rests_and_never_fills_above_it() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.5", "100.6", T0))])
        .await;
    let (action, _) = entry(OrderMethod::Market);

    let report = rig.handle.execute(action).await;
    assert!(matches!(
        report,
        ExecutionReport::EntryPlaced { filled: false, .. }
    ));
    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let placed = orders(&entries, "order_request", "entry");
    assert_eq!(d(&placed[0]["limit_price"]), px("100.30"));
    assert_eq!(d(&placed[0]["bound_price"]), px("100.30"));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_approval_for_another_cycle_is_refused_and_recorded_without_an_order() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let (action, _) = entry(OrderMethod::Limit);
    let ExecutableAction::Approved {
        action,
        approval,
        record_ref,
        approving_close,
        ..
    } = action
    else {
        unreachable!()
    };
    let later = ExecutableAction::Approved {
        origin: actrader::execution::executor::EntryOrigin::Automatic,
        action,
        approval,
        cycle_id: Uuid::from_u128(0xdead),
        record_ref,
        time_exit_candles: None,
        approving_close,
    };

    let report = rig.handle.execute(later).await;
    assert_eq!(report, ExecutionReport::Refused(RefuseReason::NotBound));
    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.cash_free, px("1000"));
    assert!(!snapshot.pending_entry);
    let entries = rig.execution_entries();
    assert!(
        entries
            .iter()
            .any(|e| e["event"] == "action_refused" && e["reason"] == "not_bound")
    );
    assert!(entries.iter().all(|e| e["event"] != "order_request"));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_entry_while_one_is_pending_is_discarded_and_recorded() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let (first, _) = entry(OrderMethod::Limit);
    assert!(matches!(
        rig.handle.execute(first).await,
        ExecutionReport::EntryPlaced { .. }
    ));
    let (second, _) = entry(OrderMethod::Limit);
    let report = rig.handle.execute(second).await;
    assert!(matches!(
        report,
        ExecutionReport::Discarded {
            reason: DiscardReason::PositionExists,
            ..
        }
    ));
    let entries = rig.execution_entries();
    assert_eq!(orders(&entries, "order_request", "entry").len(), 1);
    assert!(
        entries
            .iter()
            .any(|e| e["event"] == "action_discarded" && e["reason"] == "position_exists")
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_fill_in_a_closed_candle_counts_and_chunks_respect_the_volume_share() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let (action, _) = entry(OrderMethod::Limit);
    rig.handle.execute(action).await;

    // 20 base traded through the limit: 10 % is 2, so only 2 of the 4.173 fill.
    rig.feed([MarketTick::Closed(closed_candle(
        T0,
        ["100.5", "101", "100.10", "100.4"],
        "20",
    ))])
    .await;
    let snapshot = rig.handle.snapshot().await;
    let position = snapshot
        .position
        .expect("a partial fill opens the position");
    assert_eq!(position.quantity, px("2"));
    // This candle is the one that ends the entry window (T0 + one interval): what it filled is
    // kept and the remainder is cancelled (FR-015; the window itself is `execution_partial`).
    assert!(!snapshot.pending_entry, "the remainder is cancelled");
    let entries = rig.execution_entries();
    let stops = orders(&entries, "order_request", "protective_stop");
    assert_eq!(
        d(&stops[0]["quantity"]),
        px("2"),
        "the stop covers what is held"
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn nothing_in_a_run_is_an_order_to_the_exchange() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let (action, _) = entry(OrderMethod::Market);
    rig.handle.execute(action).await;
    // The exchange adapter has no call that trades; whatever it was asked is a read.
    let calls = rig.harness.exchange.calls();
    assert!(
        calls
            .iter()
            .all(|call| format!("{call:?}").to_lowercase().find("order").is_none()),
        "unexpected exchange calls: {calls:?}"
    );
    rig.finish().await;
}

/// Feature 011: an order and a trade carry the profile they ran under (data-model.md
/// `Execution entries.strategy`), written before the venue call and after the close, and a
/// repeated submission of the same client order id adds neither an order nor an entry.
#[tokio::test(start_paused = true)]
async fn order_and_trade_entries_carry_the_strategy_and_a_resubmission_adds_nothing() {
    use actrader::audit::record::ExecutionEntry;
    use serde_json::json;

    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let (action, _) = entry(OrderMethod::Limit);
    let again = action.clone();
    rig.handle.execute(action).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    assert!(rig.handle.snapshot().await.position.is_some());

    let placed = |entries: &[Value]| {
        entries
            .iter()
            .filter(|e| {
                e["event"] == "order_request"
                    && e["operation"] == "place"
                    && e["order"]["purpose"] == "entry"
            })
            .count()
    };
    let before = rig.execution_entries();
    assert_eq!(placed(&before), 1);
    rig.handle.execute(again).await;
    let after = rig.execution_entries();
    assert_eq!(placed(&after), 1, "no second order");
    // The repeat may be recorded as refused; it places, fills and opens nothing.
    for e in &after[before.len()..] {
        assert!(
            !matches!(
                e["event"].as_str(),
                Some("order_request" | "order_update" | "fill" | "position_opened")
            ),
            "{e}"
        );
    }

    // The stop is touched: the position closes.
    rig.feed([MarketTick::Book(book(
        "98",
        "98.1",
        T0 + time::Duration::minutes(1),
    ))])
    .await;
    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let first_place = entries
        .iter()
        .position(|e| e["event"] == "order_request" && e["operation"] == "place")
        .expect("an order_request");
    let first_fill = entries.iter().position(|e| e["event"] == "fill").unwrap();
    let closed = entries
        .iter()
        .position(|e| e["event"] == "position_closed")
        .expect("a position_closed");
    assert!(first_place < first_fill && first_fill < closed);

    let expected = json!({"profile": "trend_following", "version": 1, "chosen_style": null});
    for index in [first_place, closed] {
        assert_eq!(entries[index]["strategy"], expected, "{}", entries[index]);
        // The v8 decoder reads it back and writes the same bytes.
        let entry = ExecutionEntry::from_json(&entries[index].to_string()).unwrap();
        assert_eq!(entry.strategy, Some(Default::default()));
        assert_eq!(entry.to_value().unwrap(), entries[index]);
    }
    // Only these two carry it.
    for e in &entries {
        let carries = matches!(e["event"].as_str(), Some("position_closed"))
            || (e["event"] == "order_request" && e["operation"] == "place");
        assert_eq!(e.get("strategy").is_some(), carries, "{e}");
    }
    rig.finish().await;
}
