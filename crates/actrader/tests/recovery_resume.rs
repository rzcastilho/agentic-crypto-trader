//! US1 (feature 014): a crashed Instance is resumed by the next `start` with the same key — same
//! id, its offline period replayed as skipped cycles, a summary, Running — and nothing is
//! replayed afterwards (quickstart `recovery_resume.rs`; SC-001, SC-004). Hermetic: paused tokio
//! time, `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::alerts::store::AccountStore;
use actrader::alerts::{AlertType, Severity};
use actrader::domain::state::InstanceState;
use actrader::exchange::MarketEvent;
use actrader::exchange::types::RawCandle;
use actrader::instance::StopCause;
use common::execution::{ExecRig, approved_with, book, forming_candle};
use common::policy::{PolicyInput, T0};
use common::recovery::{INTERVAL, PAIR, RecoveryHarness, START, first_four_lines};
use rust_decimal::Decimal;
use serde_json::Value;

fn skipped(entries: &[Value]) -> Vec<Value> {
    entries
        .iter()
        .filter(|e| e["entry"]["outcome"] == "skipped")
        .cloned()
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_crashed_instance_resumes_with_its_identity_and_three_skipped_cycles() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;

    // Three candle closes pass while it is down.
    h.serve_history(3);
    h.advance(Duration::from_secs(16 * 60));
    tokio::time::advance(Duration::from_secs(16 * 60)).await;

    let second = h
        .restart()
        .await
        .expect("the same key resumes the Instance");
    assert_eq!(second.snapshot().id, id, "the identity is kept");
    assert_eq!(second.snapshot().state, InstanceState::Running);

    let trail = h.read_trail(&id);
    let skipped = skipped(&trail);
    assert_eq!(skipped.len(), 3, "{skipped:?}");
    for entry in &skipped {
        assert_eq!(
            entry["entry"]["skip_reason"], "instance_not_running",
            "{entry}"
        );
    }
    let periods = h.trail_entries(&id, "recovery");
    let events: Vec<&str> = periods
        .iter()
        .filter_map(|e| e["entry"]["event"].as_str())
        .collect();
    assert_eq!(events, ["offline_period", "reconciliation", "summary"]);

    let recovered = second
        .recovery()
        .expect("a resumed start carries its summary");
    let printed = actrader::output::recovery_summary(&recovered.summary, Some(&recovered.offline));
    let lines = first_four_lines(&printed);
    assert!(lines[0].starts_with("offline:"), "{lines:?}");
    assert!(lines[1].starts_with("position:"), "{lines:?}");
    assert!(lines[2].starts_with("state:"), "{lines:?}");
    assert!(lines[3].starts_with("action needed:"), "{lines:?}");
    assert_eq!(recovered.summary.skipped.total, 3);

    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn recovery_leaves_one_record_and_no_gap_for_the_next_start() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;
    h.serve_history(3);
    h.advance(Duration::from_secs(16 * 60));
    tokio::time::advance(Duration::from_secs(16 * 60)).await;
    let second = h.restart().await.expect("resumed");
    second.stop(StopCause::Signal).await.expect("the stop");

    // A normal stop and a start again: resumed by the same path, nothing skipped twice.
    let third = h.restart().await.expect("resumed after a normal stop");
    assert_eq!(third.snapshot().id, id);
    let all = skipped(&h.read_trail(&id));
    assert_eq!(all.len(), 3, "no skipped record is written twice: {all:?}");
    third.stop(StopCause::Signal).await.expect("the stop");
}

// ---- a position open when the process died -------------------------------------------------

/// The paper account an Instance leaves behind with the default position open and protected
/// (4.173 at 100.20, stop 98, target 104, no time exit): the sidecar of an executor rig.
async fn account_with_open_position() -> Vec<u8> {
    use actrader::execution::executor::{EntryOrigin, ExecutableAction};
    let rig = ExecRig::start();
    rig.feed([actrader::market::MarketTick::Book(book(
        "100.1", "100.2", T0,
    ))])
    .await;
    let (evaluation, approval) = approved_with(&PolicyInput::new(), |evaluation| {
        evaluation.action.method = Some(actrader::policy::input::OrderMethod::Limit);
    });
    let cycle_id = evaluation.cycle_id;
    rig.handle
        .execute(ExecutableAction::Approved {
            origin: EntryOrigin::Automatic,
            action: evaluation.action,
            approval,
            cycle_id,
            record_ref: actrader::execution::RecordRef {
                cycle_id,
                record_seq: 3,
            },
            time_exit_candles: None,
            approving_close: T0,
        })
        .await;
    rig.feed([actrader::market::MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    assert!(rig.handle.snapshot().await.position.is_some());
    let bytes = std::fs::read(rig.dir.path().join("paper_account.json"))
        .expect("the paper account sidecar");
    rig.finish().await;
    bytes
}

/// A closed candle of the harness interval ending `n` steps after `START`, at `price`.
fn candle_at(n: i64, price: &str, low: &str, high: &str) -> actrader::exchange::Candle {
    let open_time = START + time::Duration::minutes(5 * (n - 1));
    actrader::exchange::Candle::new(RawCandle {
        interval: INTERVAL,
        open_time,
        close_time: open_time + time::Duration::minutes(5),
        open: price.parse().unwrap(),
        high: high.parse().unwrap(),
        low: low.parse().unwrap(),
        close: price.parse().unwrap(),
        volume: Decimal::from(10),
        closed: true,
    })
    .expect("a candle")
}

/// The venue history: the warm-up, then closes 1..=`through` at 100.5 inside the stop and target.
fn serve_in_band(h: &RecoveryHarness, through: i64) {
    let mut candles = h.candles_after_start(-100..=0);
    candles.extend((1..=through).map(|n| candle_at(n, "100.5", "100", "101")));
    h.exchange
        .set_history(&PAIR.parse().expect("a pair"), INTERVAL, candles);
}

#[tokio::test(start_paused = true)]
async fn an_open_position_comes_back_with_its_stop_and_the_next_close_runs_one_cycle() {
    let h = RecoveryHarness::new();
    serve_in_band(&h, 0);
    let first = h.restart_with_team().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;
    std::fs::write(
        h.paths.records_dir(&id).join("paper_account.json"),
        account_with_open_position().await,
    )
    .expect("the position the Instance died holding");

    serve_in_band(&h, 3);
    h.advance(Duration::from_secs(16 * 60));
    tokio::time::advance(Duration::from_secs(16 * 60)).await;
    let second = h.restart_with_team().await.expect("resumed");
    assert_eq!(second.snapshot().id, id);
    assert_eq!(second.snapshot().state, InstanceState::Running);

    let recovered = second.recovery().expect("a summary");
    assert!(
        recovered
            .summary
            .position_change
            .starts_with("unchanged: 4.173 BTC open (stop 98"),
        "{}",
        recovered.summary.position_change
    );
    assert!(recovered.summary.fills_found.is_empty());
    assert_eq!(recovered.summary.skipped.total, 3);
    assert_eq!(skipped(&h.read_trail(&id)).len(), 3);

    // The stop, the target and the quantity are the ones it died with, and both orders rest.
    let account = actrader::audit::paper_account_file::read(&h.paths.records_dir(&id))
        .expect("readable")
        .expect("the paper account");
    let position = account.position.expect("the position");
    for (field, want) in [
        ("quantity", "4.173"),
        ("stop_price", "98"),
        ("target_price", "104"),
    ] {
        let found: Decimal = position[field].as_str().expect(field).parse().unwrap();
        assert_eq!(found, want.parse::<Decimal>().unwrap(), "{field}");
    }
    assert_eq!(account.open_orders.len(), 2, "the stop and the target rest");

    // Exactly one `instance_recovered` alert: Info, born resolved.
    let store = AccountStore::open(&h.paths, h.clock.clone()).expect("the account store");
    let state = store.snapshot().expect("the alert state");
    let recovered_alerts: Vec<_> = state
        .alerts
        .values()
        .filter(|a| a.key.alert_type == AlertType::InstanceRecovered)
        .collect();
    assert_eq!(recovered_alerts.len(), 1);
    assert_eq!(recovered_alerts[0].severity, Severity::Info);
    assert!(recovered_alerts[0].cleared_at.is_some());

    // The next close runs one normal cycle: no replay, no gap in the series.
    h.advance(Duration::from_secs(4 * 60) + Duration::from_millis(300));
    assert!(
        h.exchange
            .inject_event(MarketEvent::Candle(candle_at(4, "100.5", "100", "101")))
    );
    let trail_before = h.read_trail(&id).len();
    for _ in 0..200 {
        if h.read_trail(&id).len() > trail_before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let decisions: Vec<Value> = h
        .read_trail(&id)
        .into_iter()
        .filter(|e| e["kind"] == "decision")
        .collect();
    let closes: Vec<String> = decisions
        .iter()
        .map(|e| e["entry"]["candle_close_time"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        closes.len(),
        4,
        "three skipped and one live cycle, none twice: {closes:?}"
    );
    let live = decisions.last().unwrap();
    assert_ne!(live["entry"]["outcome"], "skipped");
    assert_eq!(
        live["entry"]["candle_close_time"], "2026-12-30T08:20:00Z",
        "the series has no gap"
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_stop_hit_while_down_is_filled_on_restart_and_the_summary_says_so() {
    let h = RecoveryHarness::new();
    serve_in_band(&h, 0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;
    std::fs::write(
        h.paths.records_dir(&id).join("paper_account.json"),
        account_with_open_position().await,
    )
    .expect("the position");

    // The second close gaps through the stop.
    let mut candles = h.candles_after_start(-100..=0);
    candles.push(candle_at(1, "100.5", "100", "101"));
    candles.push(candle_at(2, "95.5", "94", "97"));
    h.exchange
        .set_history(&PAIR.parse().expect("a pair"), INTERVAL, candles);
    h.advance(Duration::from_secs(11 * 60));
    tokio::time::advance(Duration::from_secs(11 * 60)).await;
    let second = h.restart().await.expect("resumed");

    let recovered = second.recovery().expect("a summary");
    assert!(
        recovered.summary.position_change.ends_with("-> flat"),
        "{}",
        recovered.summary.position_change
    );
    assert_eq!(recovered.summary.fills_found.len(), 1);
    let fill = &recovered.summary.fills_found[0];
    assert_eq!(fill.close_time, START + time::Duration::minutes(10));
    assert_eq!(
        fill.price,
        "95.5".parse::<Decimal>().unwrap(),
        "at the gap open"
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}
