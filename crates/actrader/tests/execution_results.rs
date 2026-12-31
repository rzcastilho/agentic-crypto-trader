//! User Story 6 (feature 006): results and costs are recorded exactly, every effect is recorded
//! before it is applied, and the Instance Risk State is fed from the trades that really happened.
//!
//! Hermetic like `execution_entry`: manual clock, paused tokio time, the `FakeExchange`, and
//! ticks the test sends. The default entry is 4.173 BTC at the 100.20 limit, stop 98, target 104.
mod common;

use std::io;
use std::time::Duration as StdDuration;

use actrader::audit::trail::TrailSink;
use actrader::execution::RecordRef;
use actrader::execution::executor::ExecutableAction;
use actrader::execution::task::ExecutionReport;
use actrader::market::MarketTick;
use actrader::policy::ResultKind;
use actrader::policy::input::OrderMethod;
use actrader::policy::risk_state::InstanceRiskState;
use common::execution::{ExecRig, approved_with, book, closed_candle, forming_candle, px};
use common::policy::{PolicyInput, T0, default_limits};
use rust_decimal::Decimal;
use serde_json::Value;
use time::Duration;

/// Writes through until its `from`-th append, then fails every write.
struct FailFrom {
    inner: Box<dyn TrailSink>,
    calls: usize,
    from: usize,
}

impl TrailSink for FailFrom {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.calls += 1;
        if self.calls >= self.from {
            return Err(io::Error::other("injected write failure"));
        }
        self.inner.append(bytes)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.inner.sync()
    }
}

/// An approved limit entry; `n` makes the action, and so the client id, different.
fn entry(n: u128) -> ExecutableAction {
    // A different cycle is a different Decision Record, and so a different client id.
    let input = PolicyInput::new().cycle(uuid::Uuid::from_u128(
        0x0193_0000_0000_7000_8000_0000_0000_0000 + n,
    ));
    let (evaluation, approval) = approved_with(&input, |evaluation| {
        evaluation.action.method = Some(OrderMethod::Limit);
        // A different target is a different action, and so a different client id.
        evaluation.action.target_price =
            Some(px("104") + Decimal::from(n - 1) / Decimal::ONE_HUNDRED);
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

fn risk(rig: &ExecRig) -> InstanceRiskState {
    rig.risk.lock().unwrap().clone()
}

/// Opens the default position and gaps the next candle below the stop: a loss, closed at `95`.
/// `hour` keeps the candle times increasing across several trades.
async fn losing_trade(rig: &ExecRig, n: u128, hour: i64) {
    let at = T0 + Duration::hours(hour);
    if hour > 0 {
        rig.harness.advance(StdDuration::from_secs(3600 - 300));
    }
    rig.feed([MarketTick::Book(book("100.1", "100.2", at))])
        .await;
    let report = rig.handle.execute(entry(n)).await;
    assert!(
        matches!(report, ExecutionReport::EntryPlaced { .. }),
        "{report:?}"
    );
    rig.feed([MarketTick::Forming(forming_candle(
        at,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    assert!(rig.handle.snapshot().await.position.is_some());
    rig.harness.advance(StdDuration::from_secs(300));
    rig.feed([MarketTick::Closed(closed_candle(
        at + Duration::minutes(5),
        ["95", "96", "94", "95.5"],
        "50",
    ))])
    .await;
    assert_eq!(rig.handle.snapshot().await.position, None);
}

#[tokio::test(start_paused = true)]
async fn a_trade_leaves_cash_fees_gross_and_net_exactly_as_recorded() {
    let rig = ExecRig::start();
    losing_trade(&rig, 1, 0).await;
    let entries = rig.execution_entries();
    let fills: Vec<&Value> = entries
        .iter()
        .filter(|e| e["event"] == "fill")
        .map(|e| &e["fill"])
        .collect();
    assert_eq!(fills.len(), 2, "one buy and one sell");
    let (buy, sell) = (fills[0], fills[1]);
    let bought = d(&buy["price"]) * d(&buy["quantity"]);
    let sold = d(&sell["price"]) * d(&sell["quantity"]);
    let fees = d(&buy["fee"]) + d(&sell["fee"]);

    let closed = entries
        .iter()
        .find(|e| e["event"] == "position_closed")
        .expect("closed");
    // 4.173 × (95 − 100.20), to the last digit.
    assert_eq!(d(&closed["gross_result"]), px("-21.6996"));
    assert_eq!(d(&closed["gross_result"]), sold - bought);
    assert_eq!(d(&closed["fees_quote"]), fees);
    assert_eq!(d(&closed["net_result"]), d(&closed["gross_result"]) - fees);
    // Flat again: everything the account gained or lost is the net result.
    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.cash_free, px("1000") + d(&closed["net_result"]));
    // And the Risk State holds the same figure.
    assert_eq!(risk(&rig).realized_today, d(&closed["net_result"]));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn the_first_entry_fill_counts_once_and_the_position_is_in_the_risk_state() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry(1)).await;
    assert!(risk(&rig).pending_entry, "an entry is resting");
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    let state = risk(&rig);
    assert_eq!(state.entries_today, 1);
    assert!(!state.pending_entry);
    let held = state.position.expect("the held position");
    assert_eq!(held.quantity, px("4.173"));
    assert_eq!(held.stop_price, px("98"));
    assert_eq!(held.target_price, Some(px("104")));
    assert_eq!(held.average_entry, px("100.20"));
    assert_eq!(held.opened_at, Some(T0));

    // A second entry is discarded; it must not count.
    rig.handle.execute(entry(2)).await;
    assert_eq!(risk(&rig).entries_today, 1);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn three_consecutive_losses_start_the_cooldown_from_recorded_results_alone() {
    let rig = ExecRig::start();
    for (n, hour) in [(1, 0), (2, 1), (3, 2)] {
        losing_trade(&rig, n, hour).await;
        assert_eq!(risk(&rig).consecutive_losses, n as u32);
    }
    let state = risk(&rig);
    assert!(state.position.is_none());
    assert_eq!(state.entries_today, 3);
    assert!(state.realized_today < Decimal::ZERO);
    let third_loss = state.third_loss_closed_at.expect("the third loss");
    assert_eq!(state.last_exit_fill_at, Some(third_loss));
    // max(12 × 5 m, 24 h) = 24 h.
    assert_eq!(state.cooldown_until, Some(third_loss + Duration::hours(24)));

    // The 005 rule rejects the next entry using only what the Executor recorded.
    let evaluation = actrader::policy::evaluate(
        &PolicyInput::new()
            .risk(|risk| *risk = state.clone())
            .build(),
    );
    let verdict = evaluation
        .results
        .iter()
        .find(|result| result.rule.as_str() == "loss-cooldown")
        .expect("the cooldown rule ran");
    assert_eq!(verdict.result, ResultKind::Fail, "{verdict:?}");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn the_daily_reset_keeps_the_position_and_resets_only_the_counters() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry(1)).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    let mut state = risk(&rig);
    let next_day = (T0 + Duration::days(1)).replace_time(time::macros::time!(00:00));
    state.assess(next_day, Some(px("100")), &default_limits());
    assert_eq!(state.entries_today, 0);
    assert_eq!(state.realized_today, Decimal::ZERO);
    assert_eq!(state.position.expect("still open").quantity, px("4.173"));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_first_append_places_no_order_and_halts_the_instance() {
    // Append 1 is `account_opened`; the 2nd is the entry's `order_request`.
    let rig = ExecRig::start_with(|writer| {
        writer.with_sink_wrapper(|inner| {
            Box::new(FailFrom {
                inner,
                calls: 0,
                from: 2,
            })
        })
    });
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let report = rig.handle.execute(entry(1)).await;
    assert!(matches!(report, ExecutionReport::Failed(_)), "{report:?}");
    assert!(
        !rig.handle.snapshot().await.pending_entry,
        "no order exists"
    );
    assert_eq!(rig.halts.lock().unwrap().len(), 1, "003 halt");
    assert!(!risk(&rig).pending_entry);
    assert_eq!(rig.handle.snapshot().await.cash_free, px("1000"));
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_unrecorded_outcome_never_becomes_a_second_order() {
    // Appends: account_opened, order_intent, order_request, then the `open` update fails (4th).
    let rig = ExecRig::start_with(|writer| {
        writer.with_sink_wrapper(|inner| {
            Box::new(FailFrom {
                inner,
                calls: 0,
                from: 4,
            })
        })
    });
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let first = rig.handle.execute(entry(1)).await;
    assert!(matches!(first, ExecutionReport::Failed(_)), "{first:?}");
    // The same action again is not sent as a new order.
    let again = rig.handle.execute(entry(1)).await;
    assert!(
        !matches!(again, ExecutionReport::EntryPlaced { .. }),
        "{again:?}"
    );
    let requests = rig
        .execution_entries()
        .iter()
        .filter(|e| e["event"] == "order_request")
        .count();
    assert_eq!(requests, 1, "one request, never re-sent");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn two_paper_instances_on_one_pair_stay_isolated() {
    let first = ExecRig::start();
    let second = ExecRig::start();
    losing_trade(&first, 1, 0).await;
    assert_eq!(risk(&first).consecutive_losses, 1);
    assert_eq!(risk(&second).consecutive_losses, 0);
    assert_eq!(second.handle.snapshot().await.cash_free, px("1000"));
    assert!(second.execution_entries().is_empty());
    first.finish().await;
    second.finish().await;
}

#[tokio::test(start_paused = true)]
async fn the_same_approved_action_twice_yields_one_order() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let first = rig.handle.execute(entry(1)).await;
    assert!(
        matches!(first, ExecutionReport::EntryPlaced { .. }),
        "{first:?}"
    );
    let second = rig.handle.execute(entry(1)).await;
    assert!(
        !matches!(second, ExecutionReport::EntryPlaced { .. }),
        "{second:?}"
    );
    let requests = rig
        .execution_entries()
        .iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == "entry")
        .count();
    assert_eq!(requests, 1, "one order on the trail");
    rig.finish().await;
}
