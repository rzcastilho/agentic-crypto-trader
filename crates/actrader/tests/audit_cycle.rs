//! US1 (003): every closed candle of the Instance's own interval leaves exactly one durable,
//! chained Decision Record, written before the cycle completes (FR-001/002/005, SC-001).
//! Hermetic: `ManualClock`, `SequenceIdGenerator`, `FakeExchange`, tempdir home.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AuditHead, CycleRunner, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::record::{DecisionRecord, Outcome};
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::fake::FakeExchange;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, MarketEvent, TradingRules};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::instance::{self, Deps};
use actrader::market::driver::CandleClose;
use actrader::market::state::{MarketInput, MarketState, Now};
use actrader::paths::Paths;
use rust_decimal::Decimal;
use time::macros::datetime;
use time::{Duration as TimeDuration, OffsetDateTime};

use common::trail::read_lines;

const T0: OffsetDateTime = datetime!(2026-12-20 16:00:00 UTC);

fn pair() -> Pair {
    "BTC/USDT".parse().unwrap()
}

fn rules(at: OffsetDateTime) -> TradingRules {
    TradingRules {
        pair: pair(),
        price_increment: Decimal::new(1, 2),
        quantity_increment: Decimal::new(1, 5),
        min_order_size: Decimal::new(1, 5),
        max_order_size: Decimal::from(9000),
        min_order_value: Decimal::from(5),
        fees: FeeSchedule {
            maker: Decimal::new(1, 3),
            taker: Decimal::new(1, 3),
            source: FeeSource::ExchangeDefaultTier,
        },
        fetched_at: at,
    }
}

/// The candle of `Interval::H1` that closes `hours` after [`T0`].
fn candle(hours: i64, closed: bool) -> Candle {
    let open_time = T0 + TimeDuration::hours(hours - 1);
    let price = Decimal::from(1000 + hours);
    Candle::new(RawCandle {
        interval: Interval::H1,
        open_time,
        close_time: open_time + TimeDuration::hours(1),
        open: price,
        high: price + Decimal::ONE,
        low: price - Decimal::ONE,
        close: price,
        volume: Decimal::from(10),
        closed,
    })
    .unwrap()
}

/// A close of the 1h candle `hours` after [`T0`], with a market view that has seen `history`
/// closed candles (none → no data yet, so stale and not warmed up).
fn close(hours: i64, history: i64) -> CandleClose {
    let clock = ManualClock::new(T0);
    let mut state = MarketState::new(Exchange::Binance, pair(), Interval::H1, rules(T0));
    let candles: Vec<Candle> = (1..=history).map(|h| candle(h - 100, true)).collect();
    if !candles.is_empty() {
        let exchange_now = candles.last().unwrap().close_time;
        state.apply(
            MarketInput::History {
                interval: Interval::H1,
                candles,
                exchange_now,
            },
            Now {
                wall: clock.now(),
                mono: clock.monotonic(),
            },
        );
    }
    let now = Now {
        wall: clock.now(),
        mono: clock.monotonic(),
    };
    CandleClose {
        close_time: T0 + TimeDuration::hours(hours),
        view: state.view(now),
        series: state.audit_series(),
        candles: Default::default(),
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    runner: CycleRunner,
    head: SharedAudit,
    trail: std::path::PathBuf,
    checkpoint: std::path::PathBuf,
}

fn open_runner(
    dir: &Path,
    clock: &Arc<ManualClock>,
    ids: Arc<dyn IdGenerator>,
) -> (CycleRunner, SharedAudit) {
    let trail = dir.join("trail.jsonl");
    let checkpoint = dir.join("checkpoint.json");
    if !checkpoint.exists() {
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    }
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
    let head = SharedAudit::default();
    let instance_id: InstanceId = ids.next_id();
    let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    let runner = CycleRunner::new(
        instance_id,
        writer,
        clock.clone(),
        ids,
        &config,
        head.clone(),
    );
    (runner, head)
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let (runner, head) = open_runner(dir.path(), &clock, Arc::new(SequenceIdGenerator::new()));
    Rig {
        trail: dir.path().join("trail.jsonl"),
        checkpoint: dir.path().join("checkpoint.json"),
        _dir: dir,
        clock,
        runner,
        head,
    }
}

impl Rig {
    /// Learn of the close `hours` after T0 a fifth of a second after it happened.
    fn on_time(&mut self, hours: i64, history: i64) -> Handled {
        self.clock
            .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
        self.runner.handle(close(hours, history)).unwrap()
    }

    fn records(&self) -> Vec<DecisionRecord> {
        read_lines(&self.trail)
            .iter()
            .map(|line| {
                let envelope = Envelope::parse(line).unwrap();
                assert!(envelope.hash_matches());
                serde_json::from_str(envelope.entry.get()).unwrap()
            })
            .collect()
    }
}

#[test]
fn three_closes_make_three_ordered_no_action_records_with_snapshots() {
    let mut rig = rig();
    for hours in 1..=3 {
        assert!(matches!(
            rig.on_time(hours, 60),
            Handled::Recorded {
                outcome: Outcome::NoAction,
                ..
            }
        ));
    }
    let records = rig.records();
    assert_eq!(records.len(), 3);
    let times: Vec<_> = records.iter().map(|r| r.candle_close_time).collect();
    assert_eq!(
        times,
        (1..=3)
            .map(|h| T0 + TimeDuration::hours(h))
            .collect::<Vec<_>>()
    );
    let mut ids: Vec<_> = records.iter().map(|r| r.record_id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 3, "record ids are unique");
    for record in &records {
        assert_eq!(record.outcome, Outcome::NoAction);
        assert!(!record.written_late);
        assert_eq!(record.snapshot.pair, "BTC/USDT");
        let series = &record.snapshot.series[0];
        assert_eq!(series.interval, "1h");
        assert!(series.latest_closed.is_some());
        assert_eq!(series.range.count, 60);
        assert!(record.snapshot.indicators.contains_key("1h.sma_20"));
        assert!(record.cycle_time >= record.candle_close_time);
        assert!(record.config.contains_key("pair"));
        assert!(!record.limits.is_empty());
    }
    let head = rig.head.read().unwrap().clone();
    assert_eq!(head.entries, 3);
    assert!(head.last_written_at.is_some());
    let checkpoint = Checkpoint::read(&rig.checkpoint).unwrap();
    assert_eq!(checkpoint.count, 3);
}

#[test]
fn a_hundred_closes_leave_no_gap_and_no_duplicate_even_when_replayed() {
    let mut rig = rig();
    for hours in 1..=100 {
        rig.on_time(hours, 60);
        // The same close seen again (a replayed or re-polled candle) writes nothing.
        assert_eq!(
            rig.runner.handle(close(hours, 60)).unwrap(),
            Handled::Ignored
        );
    }
    let records = rig.records();
    assert_eq!(records.len(), 100);
    for (i, record) in records.iter().enumerate() {
        assert_eq!(
            record.candle_close_time,
            T0 + TimeDuration::hours(i64::try_from(i).unwrap() + 1)
        );
    }
}

#[test]
fn flagged_and_incomplete_market_states_are_recorded_with_their_reasons() {
    let mut rig = rig();
    // No history at all: warm-up incomplete, data stale, no bid/ask.
    assert!(matches!(rig.on_time(1, 0), Handled::Recorded { .. }));
    let record = &rig.records()[0];
    assert_eq!(record.outcome, Outcome::NoAction);
    assert!(!record.snapshot.warm_up.complete);
    assert!(record.snapshot.freshness.stale);
    assert!(
        record
            .snapshot
            .freshness
            .reasons
            .contains(&"no data yet".to_owned()),
        "{:?}",
        record.snapshot.freshness.reasons
    );
    assert!(
        record.snapshot.clock_flagged,
        "an unknown clock offset blocks"
    );
    assert_eq!(record.snapshot.best_bid, None);
}

#[test]
fn a_late_close_is_skipped_and_every_missed_candle_gets_its_own_record_in_order() {
    let mut rig = rig();
    // The Instance learns of closes 1..=3 only 30 s after the third one.
    rig.clock
        .set_wall(T0 + TimeDuration::hours(3) + TimeDuration::seconds(30));
    for hours in 1..=3 {
        rig.runner.handle(close(hours, 60)).unwrap();
    }
    let records = rig.records();
    assert_eq!(records.len(), 3);
    for (i, record) in records.iter().enumerate() {
        assert_eq!(record.outcome, Outcome::Skipped, "close {}", i + 1);
        assert_eq!(
            record.skip_reason.as_deref(),
            Some("candle_close_learned_late")
        );
        assert!(record.written_late);
        assert!(record.written_at >= record.cycle_time);
        assert_eq!(
            record.candle_close_time,
            T0 + TimeDuration::hours(i64::try_from(i).unwrap() + 1)
        );
    }
}

#[test]
fn a_close_exactly_at_the_grace_is_on_time_and_one_past_it_is_late() {
    let mut rig = rig();
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::seconds(10));
    rig.runner.handle(close(1, 60)).unwrap();
    rig.clock
        .set_wall(T0 + TimeDuration::hours(2) + TimeDuration::milliseconds(10_001));
    rig.runner.handle(close(2, 60)).unwrap();
    let outcomes: Vec<_> = rig.records().iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, vec![Outcome::NoAction, Outcome::Skipped]);
}

#[test]
fn closes_before_running_get_no_record() {
    let mut rig = rig();
    rig.clock.set_wall(T0 + TimeDuration::minutes(5));
    let before = CandleClose {
        close_time: T0 - TimeDuration::hours(1),
        ..close(1, 60)
    };
    assert_eq!(rig.runner.handle(before).unwrap(), Handled::Ignored);
    assert!(read_lines(&rig.trail).is_empty());
}

#[test]
fn the_chain_continues_after_a_restart_and_earlier_records_are_untouched() {
    let mut rig = rig();
    rig.on_time(1, 60);
    rig.on_time(2, 60);
    let before = read_lines(&rig.trail);
    let dir = rig.trail.parent().unwrap().to_owned();
    let clock = rig.clock.clone();
    drop(rig.runner);

    // "Restart": a new runner over the same trail, with fresh ids.
    let (mut runner, _) = open_runner(&dir, &clock, Arc::new(SequenceIdGenerator::new()));
    clock.set_wall(T0 + TimeDuration::hours(3) + TimeDuration::milliseconds(200));
    runner.handle(close(3, 60)).unwrap();
    let after = read_lines(&dir.join("trail.jsonl"));
    assert_eq!(after.len(), 3);
    assert_eq!(&after[..2], &before[..], "earlier records are unchanged");
    let third = Envelope::parse(&after[2]).unwrap();
    let second = Envelope::parse(&after[1]).unwrap();
    assert_eq!(third.seq, 3);
    assert_eq!(third.prev, second.hash, "the chain continues");
}

#[test]
fn a_write_failure_halts_the_runner_and_nothing_more_is_written() {
    let mut rig = rig();
    rig.on_time(1, 60);
    // Take the trail away from under the writer by making the next entry unacceptable: a close
    // not later than the last recorded one is a replay, so use a poisoned path instead.
    std::fs::remove_file(&rig.checkpoint).ok();
    std::fs::create_dir(&rig.checkpoint).unwrap();
    rig.clock
        .set_wall(T0 + TimeDuration::hours(2) + TimeDuration::milliseconds(200));
    let error = rig.runner.handle(close(2, 60));
    assert!(error.is_err(), "the checkpoint could not be replaced");
    assert!(rig.runner.is_halted());
    assert_eq!(rig.runner.handle(close(3, 60)).unwrap(), Handled::Ignored);
}

// ---- end to end through the Instance ----------------------------------------------------------

#[tokio::test]
async fn a_started_instance_records_each_live_close_and_stops_cleanly() {
    let home = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let exchange = FakeExchange::new(clock.clone());
    exchange.add_pair(&pair(), true);
    exchange.set_rules(rules(T0));
    exchange.set_history(
        &pair(),
        Interval::H1,
        (-100..=0).map(|h| candle(h, true)).collect(),
    );
    let exchange = Arc::new(exchange);
    let deps = Deps {
        paths: Paths::from_home(home.path()),
        clock: clock.clone(),
        ids: Arc::new(SequenceIdGenerator::new()),
        startup_pause: None,
        market_load_timeout: instance::MARKET_LOAD_TIMEOUT,
        agents: None,
    };
    let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    let started = instance::start(&deps, exchange.clone(), &config, None)
        .await
        .unwrap();
    let id = started.snapshot().id;
    let trail = deps.paths.trail_file(&id);
    assert!(trail.exists(), "the store exists once the Instance runs");
    assert_eq!(
        Checkpoint::read(&deps.paths.checkpoint_file(&id))
            .unwrap()
            .count,
        0
    );

    for hours in 1..=3 {
        clock.set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(300));
        assert!(exchange.inject_event(MarketEvent::Candle(candle(hours, true))));
        let wanted = usize::try_from(hours).unwrap();
        for _ in 0..100 {
            if read_lines(&trail).len() >= wanted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(read_lines(&trail).len(), wanted, "one record per close");
    }
    // Delivering the same close again changes nothing.
    exchange.inject_event(MarketEvent::Candle(candle(3, true)));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(read_lines(&trail).len(), 3);
    let head: AuditHead = started.audit_head();
    assert_eq!(head.entries, 3);

    started.stop(instance::StopCause::Operator).await.unwrap();
    assert_eq!(read_lines(&trail).len(), 3, "records survive the stop");
    assert_eq!(
        Checkpoint::read(&deps.paths.checkpoint_file(&id))
            .unwrap()
            .count,
        3
    );
}

/// The exchange's clock decides when a candle closes; this machine's may run a little behind it.
#[test]
fn a_machine_clock_behind_the_close_still_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let (mut runner, _head) = open_runner(dir.path(), &clock, Arc::new(SequenceIdGenerator::new()));
    let close_time = T0 + TimeDuration::hours(1);
    clock.set_wall(close_time - TimeDuration::milliseconds(300));
    let handled = runner.handle(close(1, 0)).unwrap();
    assert!(matches!(
        handled,
        Handled::Recorded {
            outcome: Outcome::NoAction,
            ..
        }
    ));
    let line = &read_lines(&dir.path().join("trail.jsonl"))[0];
    let entry: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(
        entry["entry"]["cycle_time"],
        entry["entry"]["candle_close_time"]
    );
}
