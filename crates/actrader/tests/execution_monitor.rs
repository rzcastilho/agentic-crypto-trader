//! User Story 3 (feature 006): between cycles the Position Monitor enforces stops, targets, and
//! time exits from live prices and candles, with no agent involved.
//!
//! Hermetic like `execution_entry`: manual clock, paused tokio time, the `FakeExchange`, and ticks
//! the test sends. Every test opens the default position (4.173 at 100.20, stop 98, target 104,
//! time exit 12 candles after `T0`) and then replays what the market does next.
mod common;

use std::io::Write as _;

use actrader::audit::checkpoint::Checkpoint;
use actrader::clock::ManualClock;
use actrader::paths::write_private_file_atomic;
use std::time::Duration as StdDuration;

use actrader::audit::verify::{VerifyResult, verify};
use actrader::execution::executor::ExecutableAction;
use actrader::execution::fill_model::Observation;
use actrader::execution::monitor::{MonitorContext, MonitorState, on_tick};
use actrader::execution::{
    ClientOrderId, Costs, FaultPlan, Fill, FillDraft, FillTrigger, Liquidity, NewOrder, Order,
    OrderKind, OrderPurpose, Origin, PaperVenue, Position, RecordRef,
};
use actrader::market::MarketTick;
use actrader::policy::input::OrderMethod;
use common::execution::{
    ExecRig, approved_with, book, closed_candle, forming_candle, px, test_rules,
};
use common::policy::{PolicyInput, T0};
use rust_decimal::Decimal;
use serde_json::Value;
use time::Duration;
use uuid::Uuid;

fn entry(time_exit_candles: Option<u32>) -> ExecutableAction {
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
        time_exit_candles,
        approving_close: T0,
    }
}

fn d(value: &Value) -> Decimal {
    value.as_str().expect("a decimal string").parse().unwrap()
}

/// A rig with the default position open and protected.
async fn open_position(time_exit_candles: Option<u32>) -> ExecRig {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry(time_exit_candles)).await;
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

/// The sale fills (taker or maker target) and the closing record, from the trail.
fn sale(entries: &[Value]) -> Value {
    entries
        .iter()
        .filter(|e| e["event"] == "fill")
        .map(|e| e["fill"].clone())
        .next_back()
        .expect("a sale fill")
}

fn closed(entries: &[Value]) -> Value {
    entries
        .iter()
        .find(|e| e["event"] == "position_closed")
        .expect("the position closed")
        .clone()
}

fn cancels(entries: &[Value], purpose: &str) -> usize {
    entries
        .iter()
        .filter(|e| {
            e["event"] == "order_request"
                && e["operation"] == "cancel"
                && e["order"]["purpose"] == purpose
        })
        .count()
}

fn at(minutes: i64) -> time::OffsetDateTime {
    T0 + Duration::minutes(minutes)
}

#[tokio::test(start_paused = true)]
async fn a_candle_that_opens_below_the_stop_fills_at_the_open_and_records_the_gap_risk() {
    let rig = open_position(Some(12)).await;
    rig.harness.advance(StdDuration::from_secs(300));
    rig.feed([MarketTick::Closed(closed_candle(
        at(5),
        ["95", "96", "94", "95.5"],
        "50",
    ))])
    .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let fill = sale(&entries);
    assert_eq!(d(&fill["price"]), px("95"));
    assert_eq!(d(&fill["quantity"]), px("4.173"));
    assert_eq!(fill["liquidity"], "taker");
    // (98 − 95) × 4.173
    assert_eq!(d(&fill["gap_risk_quote"]), px("12.519"));
    // 4.173 × 95 × 0.2 % taker.
    assert_eq!(d(&fill["fee"]), px("0.792870"));
    let position = closed(&entries);
    assert_eq!(position["exit_type"], "stop");
    assert_eq!(d(&position["gap_risk_quote"]), px("12.519"));
    assert!(d(&position["net_result"]) < Decimal::ZERO);
    assert_eq!(cancels(&entries, "profit_target"), 1, "the partner goes");
    assert!(rig.harness.provider.captured().is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_stop_touched_by_the_bid_fills_less_slippage_at_the_taker_rate_with_no_gap_risk() {
    let rig = open_position(Some(12)).await;
    rig.feed([MarketTick::Book(book("98", "98.1", at(1)))])
        .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let fill = sale(&entries);
    // 98 × 0.999 = 97.902, floored to 97.90.
    assert_eq!(d(&fill["price"]), px("97.90"));
    assert_eq!(fill["liquidity"], "taker");
    assert!(fill["gap_risk_quote"].is_null());
    // The reference is the stop, so the slippage is what was given up against it.
    assert_eq!(d(&fill["slippage_quote"]), px("0.4173"));
    let position = closed(&entries);
    assert_eq!(position["exit_type"], "stop");
    assert_eq!(d(&position["gap_risk_quote"]), Decimal::ZERO);
    assert_eq!(cancels(&entries, "profit_target"), 1);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_target_is_filled_only_strictly_through_and_cancels_the_stop() {
    let rig = open_position(Some(12)).await;
    rig.harness.advance(StdDuration::from_secs(300));
    // High equal to the target: a touch, no fill.
    rig.feed([MarketTick::Forming(forming_candle(
        at(5),
        ["102", "104", "101.5", "103"],
        "1000",
    ))])
    .await;
    assert!(rig.handle.snapshot().await.position.is_some());

    rig.feed([MarketTick::Closed(closed_candle(
        at(5),
        ["102", "104.2", "101.5", "104.1"],
        "2000",
    ))])
    .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let fill = sale(&entries);
    assert_eq!(d(&fill["price"]), px("104"));
    assert_eq!(fill["liquidity"], "maker");
    assert_eq!(d(&fill["quantity"]), px("4.173"));
    assert_eq!(closed(&entries)["exit_type"], "target");
    assert_eq!(cancels(&entries, "protective_stop"), 1);
    // Gross: 4.173 × (104 − 100.20); net takes both maker fees off it.
    let result = closed(&entries);
    assert_eq!(d(&result["gross_result"]), px("15.8574"));
    assert_eq!(d(&result["fees_quote"]), px("0.8521266"));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_candle_through_both_the_stop_and_the_target_takes_the_stop() {
    let rig = open_position(Some(12)).await;
    rig.harness.advance(StdDuration::from_secs(300));
    rig.feed([MarketTick::Closed(closed_candle(
        at(5),
        ["100", "111", "94", "105"],
        "5000",
    ))])
    .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let fills: Vec<Value> = entries
        .iter()
        .filter(|e| e["event"] == "fill")
        .map(|e| e["fill"].clone())
        .collect();
    // The entry fill and exactly one sale: the stop.
    assert_eq!(fills.len(), 2);
    assert_eq!(fills[1]["liquidity"], "taker");
    assert_eq!(closed(&entries)["exit_type"], "stop");
    assert_eq!(cancels(&entries, "profit_target"), 1);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn the_time_exit_sells_at_market_when_its_time_arrives() {
    let rig = open_position(Some(12)).await;
    // Twelve 5-minute candles after T0 is T0 + 60 minutes.
    rig.harness.advance(StdDuration::from_secs(59 * 60));
    rig.feed([MarketTick::Book(book("101", "101.1", at(59)))])
        .await;
    assert!(rig.handle.snapshot().await.position.is_some());

    rig.harness.advance(StdDuration::from_secs(60));
    rig.feed([MarketTick::Book(book("101", "101.1", at(60)))])
        .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let fill = sale(&entries);
    // 101 × 0.999 = 100.899, floored to 100.89.
    assert_eq!(d(&fill["price"]), px("100.89"));
    assert_eq!(fill["liquidity"], "taker");
    assert_eq!(closed(&entries)["exit_type"], "time");
    assert_eq!(cancels(&entries, "protective_stop"), 1);
    assert_eq!(cancels(&entries, "profit_target"), 1);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_time_exit_already_past_closes_at_the_first_monitoring_step() {
    // Due at the approving close itself: the position opens already past its exit.
    let rig = open_position(Some(0)).await;
    assert!(rig.handle.snapshot().await.position.is_some());
    rig.feed([MarketTick::Book(book("100.5", "100.6", at(1)))])
        .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    assert_eq!(closed(&entries)["exit_type"], "time");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_time_exit_due_at_a_candle_close_is_applied_by_the_closing_candle() {
    let rig = open_position(Some(1)).await;
    // The clock lags: only the candle's close time says the exit is due.
    rig.feed([MarketTick::Closed(closed_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    assert_eq!(closed(&rig.execution_entries())["exit_type"], "time");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn stale_quotes_are_not_evaluated_but_the_next_closed_candle_is_by_its_full_range() {
    let rig = open_position(Some(12)).await;
    rig.feed([MarketTick::Stale { since: at(1) }]).await;
    rig.feed([MarketTick::Book(book("90", "90.1", at(2)))])
        .await;
    assert!(
        rig.handle.snapshot().await.position.is_some(),
        "a stale quote does not stop the position out"
    );

    // The outage hid a drop: the next candle opens below the stop, so it is still a gap.
    rig.harness.advance(StdDuration::from_secs(300));
    rig.feed([MarketTick::Closed(closed_candle(
        at(5),
        ["96", "97", "89", "92"],
        "300",
    ))])
    .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    let entries = rig.execution_entries();
    let fill = sale(&entries);
    assert_eq!(d(&fill["price"]), px("96"));
    // (98 − 96) × 4.173
    assert_eq!(d(&fill["gap_risk_quote"]), px("8.346"));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn the_time_exit_is_still_allowed_while_quotes_are_stale() {
    let rig = open_position(Some(12)).await;
    rig.feed([MarketTick::Book(book("101", "101.1", at(1)))])
        .await;
    rig.feed([MarketTick::Stale { since: at(2) }]).await;
    rig.harness.advance(StdDuration::from_secs(61 * 60));
    rig.feed([MarketTick::Book(book("101", "101.1", at(61)))])
        .await;

    assert_eq!(rig.handle.snapshot().await.position, None);
    assert_eq!(closed(&rig.execution_entries())["exit_type"], "time");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_day_without_a_provider_still_leaves_the_position_protected_and_the_chain_intact() {
    let rig = open_position(None).await;
    // 24 h of manual clock with the agents unreachable: the stop and target keep resting and
    // supervision finds nothing to repair.
    for _ in 0..24 {
        rig.harness.advance_all(StdDuration::from_secs(3600)).await;
        rig.settle().await;
    }
    let snapshot = rig.handle.snapshot().await;
    let position = snapshot.position.expect("still open and protected");
    assert_eq!(position.stop_price, px("98"));
    assert!(
        rig.harness.provider.captured().is_empty(),
        "execution never calls a provider"
    );
    let entries = rig.execution_entries();
    assert!(!entries.iter().any(|e| e["event"] == "protection_corrected"));

    // Then the market takes the stop, still with no agent involved.
    rig.feed([MarketTick::Book(book("97.5", "97.6", at(24 * 60 + 1)))])
        .await;
    assert_eq!(rig.handle.snapshot().await.position, None);
    assert_eq!(closed(&rig.execution_entries())["exit_type"], "stop");
    assert!(rig.harness.provider.captured().is_empty());
    let trail = rig.dir.path().join("trail.jsonl");
    let first: Value = serde_json::from_str(
        std::fs::read_to_string(&trail)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let instance = first["entry"]["instance_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let report = verify(
        &instance,
        &trail,
        &rig.dir.path().join("checkpoint.json"),
        None,
    );
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    rig.finish().await;
}

// -- performance goals (plan.md "Performance Goals"), wall-clock and in-process --------------

/// A venue holding the protective stop and the target of a 4.173 position, and that position.
fn protected_position() -> (PaperVenue, Position) {
    let rules = test_rules();
    let mut venue = PaperVenue::new(actrader::execution::FaultPlan::none());
    let entry = Order::new(
        NewOrder {
            order_id: Uuid::from_u128(100),
            client_id: ClientOrderId::derive("i", "p", OrderPurpose::Entry, 0),
            purpose: OrderPurpose::Entry,
            kind: OrderKind::Limit,
            entry_method: None,
            limit_price: Some(px("100.20")),
            bound_price: None,
            stop_price: None,
            reference_price: px("100.20"),
            quantity: px("4.173"),
            origin: Origin::SystemRule {
                rule: "perf".to_owned(),
                entry_order_id: Uuid::from_u128(1),
            },
            oco_group: None,
            window_ends_at: None,
            reservation: Decimal::ZERO,
        },
        T0,
    );
    let fill = Fill::from_draft(
        Uuid::from_u128(9),
        &entry,
        &FillDraft {
            price: px("100.20"),
            quantity: px("4.173"),
            liquidity: Liquidity::Maker,
            trigger: FillTrigger::ClosedCandle,
            gap_risk_quote: None,
        },
        px("0.1"),
        "USDT",
        T0,
    );
    let position = Position::open(
        Uuid::from_u128(2),
        entry.order_id,
        &fill,
        px("98"),
        Some(px("104")),
        None,
    );
    for (purpose, kind, limit, stop, seed) in [
        (
            OrderPurpose::ProtectiveStop,
            OrderKind::StopMarket,
            None,
            Some(px("98")),
            1,
        ),
        (
            OrderPurpose::ProfitTarget,
            OrderKind::Limit,
            Some(px("104")),
            None,
            2,
        ),
    ] {
        let order = Order::new(
            NewOrder {
                order_id: Uuid::from_u128(u128::from(seed) + 100),
                client_id: ClientOrderId::derive(
                    "i",
                    &format!("p:{}", purpose.as_str()),
                    purpose,
                    seed,
                ),
                purpose,
                kind,
                entry_method: None,
                limit_price: limit,
                bound_price: None,
                stop_price: stop,
                reference_price: px("100"),
                quantity: px("4.173"),
                origin: Origin::SystemRule {
                    rule: "place_protection".to_owned(),
                    entry_order_id: Uuid::from_u128(1),
                },
                oco_group: None,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            T0,
        );
        venue.place(order, &rules, T0);
    }
    (venue, position)
}

/// Plan: a tick evaluation over every resting order of one Instance (at most three) takes under
/// 1 ms. Averaged over many evaluations so one scheduler hiccup cannot fail it.
#[test]
fn a_tick_evaluation_over_the_resting_orders_takes_under_a_millisecond() {
    let (venue, position) = protected_position();
    let rules = test_rules();
    let context = MonitorContext {
        rules: &rules,
        costs: Costs {
            maker: px("0.001"),
            taker: px("0.002"),
            slippage: px("0.001"),
        },
        now: T0,
        position: Some(&position),
        halted: false,
    };
    let mut state = MonitorState::new(px("0.03"));
    let tick = Observation::Book {
        bid: px("100.1"),
        ask: px("100.2"),
        at: T0,
    };
    const ROUNDS: u32 = 2_000;
    let started = std::time::Instant::now();
    for _ in 0..ROUNDS {
        let effects = on_tick(&mut state, &venue, std::hint::black_box(&tick), &context);
        assert!(effects.is_empty(), "a quiet tick decides nothing");
    }
    let each = started.elapsed() / ROUNDS;
    assert!(
        each < StdDuration::from_millis(1),
        "tick evaluation took {each:?} on average, plan goal < 1 ms"
    );
}

/// What the disk takes to make `entries` trail entries and the two snapshots a fill rewrites (paper
/// account, risk state) durable, each done the way the program does it.
fn disk_cost(entries: u32) -> StdDuration {
    const ROUNDS: u32 = 10;
    let dir = tempfile::tempdir().expect("temp dir");
    let mut trail = std::fs::File::create(dir.path().join("trail")).expect("probe file");
    let checkpoint = dir.path().join("checkpoint.json");
    let clock = ManualClock::new(T0);
    let started = std::time::Instant::now();
    for seq in 1..=ROUNDS {
        trail.write_all(&[b'x'; 1024]).expect("probe write");
        trail.sync_data().expect("probe sync");
        Checkpoint::replace(&checkpoint, seq.into(), &"0".repeat(64), &clock)
            .expect("probe checkpoint");
    }
    let append = started.elapsed() / ROUNDS;
    let snapshot = dir.path().join("snapshot.json");
    let started = std::time::Instant::now();
    for _ in 0..ROUNDS {
        write_private_file_atomic(&snapshot, &[b'x'; 1024]).expect("probe snapshot");
    }
    append * entries + started.elapsed() / ROUNDS * 2
}

/// Plan: from the triggering tick to the recorded fill takes under 100 ms in-process. The time
/// the disk needs to make the written entries durable is measured and allowed on top: it is tens
/// of milliseconds where a sync flushes the drive's cache (macOS).
#[tokio::test(start_paused = true)]
async fn a_stop_reacts_within_a_hundred_milliseconds_in_process() {
    let rig = open_position(Some(12)).await;
    let entries_before = rig.execution_entries().len();
    let started = std::time::Instant::now();
    rig.feed([MarketTick::Book(book("98", "98.1", at(1)))])
        .await;
    assert_eq!(rig.handle.snapshot().await.position, None);
    let took = started.elapsed();
    let written = u32::try_from(rig.execution_entries().len() - entries_before).unwrap();
    let disk = disk_cost(written);
    assert!(
        took < StdDuration::from_millis(100) + disk,
        "stop reaction took {took:?} for {written} entries ({disk:?} of it the disk's), \
         plan goal < 100 ms"
    );
    assert_eq!(closed(&rig.execution_entries())["exit_type"], "stop");
    rig.finish().await;
}

// -- Placement window per entry (feature 011, research R6) -----------------------------------
//
// The placement window is how long a filled entry may stand without a confirmed protective stop.
// The cycle's snapshot hands it to the Executor before the entry; the entry keeps it. A window
// that is promoted while the entry is in flight changes the next entry, never this one.

/// The window the cycle that decides the entry runs under, then the one promoted after it.
const WINDOW_AT_ENTRY: StdDuration = StdDuration::from_secs(30);
const WINDOW_AFTER_PROMOTION: StdDuration = StdDuration::from_secs(10);

/// An entry placed under a 30 s window, a promotion to 10 s while it rests, then its fill.
async fn entry_in_flight_across_a_promotion(rig: &ExecRig) {
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.cycle_placement_window(WINDOW_AT_ENTRY);
    rig.handle.execute(entry(Some(12))).await;
    // The next cycle's snapshot carries the promoted value; the entry is still resting.
    rig.handle.cycle_placement_window(WINDOW_AFTER_PROMOTION);
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_window_promoted_while_an_entry_rests_does_not_disturb_its_protection() {
    let rig = ExecRig::start();
    entry_in_flight_across_a_promotion(&rig).await;

    let position = rig
        .handle
        .snapshot()
        .await
        .position
        .expect("the entry filled");
    assert_eq!(position.quantity, px("4.173"));
    // The stop was confirmed in the fill's own step, so no deadline stands, whichever window.
    rig.harness.advance_all(WINDOW_AT_ENTRY * 2).await;
    rig.settle().await;
    assert!(rig.handle.snapshot().await.position.is_some());
    assert!(rig.halts.lock().unwrap().is_empty(), "nothing halted");
    let entries = rig.execution_entries();
    assert_eq!(
        entries
            .iter()
            .filter(|e| e["event"] == "order_request"
                && e["operation"] == "place"
                && e["order"]["purpose"] == "forced_exit")
            .count(),
        0,
        "no market sale"
    );
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_stop_not_confirmed_still_sells_at_market_and_halts_whatever_the_window() {
    // Unchanged from 006 (Constitution II): a stop rejected twice is not waited for.
    let rig = ExecRig::start_with_faults(FaultPlan::none().reject(OrderPurpose::ProtectiveStop, 2));
    entry_in_flight_across_a_promotion(&rig).await;

    assert_eq!(
        rig.handle.snapshot().await.position,
        None,
        "the position was sold"
    );
    let entries = rig.execution_entries();
    assert_eq!(closed(&entries)["exit_type"], "forced");
    let halts = rig.halts.lock().unwrap().clone();
    assert_eq!(halts.len(), 1);
    assert!(halts[0].contains("protection"), "reason: {}", halts[0]);
    rig.finish().await;
}
