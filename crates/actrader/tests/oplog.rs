//! US4 (003): the operational log is a separate per-Instance JSON-lines file with per-cycle stage
//! timings; it carries injected time, never holds trail content, never holds credential-like
//! text, and a failing log never halts the Instance (FR-020, FR-025, FR-027, FR-029, SC-011).
//! Hermetic: `FakeExchange`, `ManualClock`, `SequenceIdGenerator`, tempdir home.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use actrader::audit::record::DecisionRecord;
use actrader::clock::ManualClock;
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::pair::Pair;
use actrader::domain::state::InstanceState;
use actrader::exchange::fake::FakeExchange;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, MarketEvent, TradingRules};
use actrader::ids::SequenceIdGenerator;
use actrader::instance::{self, AuditFaults, Deps, Started, StopCause};
use actrader::paths::Paths;
use rust_decimal::Decimal;
use serde_json::Value;
use time::macros::datetime;
use time::{Duration as TimeDuration, OffsetDateTime};

use common::trail::read_lines;

const T0: OffsetDateTime = datetime!(2026-12-20 16:00:00 UTC);

fn pair() -> Pair {
    "BTC/USDT".parse().unwrap()
}

fn candle(hours: i64) -> Candle {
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
        closed: true,
    })
    .unwrap()
}

struct Rig {
    _home: tempfile::TempDir,
    clock: Arc<ManualClock>,
    exchange: Arc<FakeExchange>,
    deps: Deps,
    faults: AuditFaults,
    started: Started,
}

async fn rig() -> Rig {
    let home = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let exchange = FakeExchange::new(clock.clone());
    exchange.add_pair(&pair(), true);
    exchange.set_rules(TradingRules {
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
        fetched_at: T0,
    });
    exchange.set_history(&pair(), Interval::H1, (-100..=0).map(candle).collect());
    let exchange = Arc::new(exchange);
    let deps = Deps {
        paths: Paths::from_home(home.path()),
        clock: clock.clone(),
        ids: Arc::new(SequenceIdGenerator::new()),
        startup_pause: None,
        market_load_timeout: instance::MARKET_LOAD_TIMEOUT,
        agents: None,
    };
    let faults = AuditFaults::new();
    let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    let started = instance::start_with_audit_faults(
        &deps,
        exchange.clone(),
        &config,
        None,
        Some(faults.clone()),
    )
    .await
    .unwrap();
    Rig {
        _home: home,
        clock,
        exchange,
        deps,
        faults,
        started,
    }
}

impl Rig {
    fn close(&self, hours: i64) {
        self.clock
            .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
        assert!(
            self.exchange
                .inject_event(MarketEvent::Candle(candle(hours)))
        );
    }

    fn id(&self) -> actrader::ids::InstanceId {
        self.started.snapshot().id
    }

    fn trail_len(&self) -> usize {
        read_lines(&self.deps.paths.trail_file(&self.id())).len()
    }

    fn oplog(&self) -> Vec<Value> {
        read_log(&self.deps.paths.oplog_file(&self.id()))
    }

    async fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..200 {
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for {what}");
    }
}

fn read_log(path: &Path) -> Vec<Value> {
    read_lines(path)
        .iter()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON: {l}: {e}")))
        .collect()
}

fn cycles(log: &[Value]) -> Vec<&Value> {
    log.iter()
        .filter(|e| e["message"] == "cycle complete")
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_cycle_logs_its_outcome_and_stage_timings_in_the_common_shape() {
    let rig = rig().await;
    for hours in 1..=3 {
        rig.close(hours);
    }
    rig.until("three records", |r| r.trail_len() == 3).await;
    rig.until("three cycle entries", |r| cycles(&r.oplog()).len() == 3)
        .await;

    let log = rig.oplog();
    let id = rig.id().to_string();
    let trail: Vec<DecisionRecord> = read_lines(&rig.deps.paths.trail_file(&rig.id()))
        .iter()
        .map(|l| {
            let envelope: Value = serde_json::from_str(l).unwrap();
            serde_json::from_value(envelope["entry"].clone()).unwrap()
        })
        .collect();

    for entry in &log {
        let object = entry.as_object().unwrap();
        for key in ["timestamp", "level", "component", "message", "instance_id"] {
            assert!(object.contains_key(key), "{key} missing in {entry}");
        }
        for key in ["target", "fields", "span", "spans"] {
            assert!(!object.contains_key(key), "{key} must not appear: {entry}");
        }
        assert!(
            ["error", "warning", "info", "debug"].contains(&entry["level"].as_str().unwrap()),
            "{entry}"
        );
        assert_eq!(entry["instance_id"], id.as_str());
        // FR-020: the clock is injected, so the stamp is never the system time.
        let stamp = entry["timestamp"].as_str().unwrap();
        assert!(stamp.ends_with('Z'), "{stamp}");
        let at = time::OffsetDateTime::parse(stamp, &time::format_description::well_known::Rfc3339)
            .unwrap();
        assert!(
            at >= T0 && at <= T0 + TimeDuration::hours(4),
            "{stamp} is not injected time"
        );
    }

    let cycle = cycles(&log);
    for (index, (entry, record)) in cycle.iter().zip(&trail).enumerate() {
        assert_eq!(entry["level"], "info");
        assert_eq!(entry["component"], "audit::cycle");
        assert_eq!(entry["outcome"], record.outcome.as_str());
        assert_eq!(entry["seq"], (index + 1) as u64);
        assert_eq!(
            entry["candle_close"],
            actrader::clock::format_rfc3339(record.candle_close_time).as_str()
        );
        let ms = |key: &str| {
            entry[key]
                .as_u64()
                .unwrap_or_else(|| panic!("{key} in {entry}"))
        };
        assert_eq!(ms("decision_ms"), record.cycle_duration_ms, "FR-027");
        assert_eq!(ms("total_ms"), ms("decision_ms") + ms("write_ms"), "FR-027");
        let _ = ms("snapshot_ms");
    }

    // A state change is logged too: Starting is written before the log exists, Running after.
    assert!(
        log.iter().any(|e| e["message"] == "instance state changed"
            && e["to"] == "Running"
            && e["level"] == "info"),
        "{log:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_log_and_the_trail_hold_none_of_each_other() {
    let rig = rig().await;
    rig.close(1);
    rig.until("a record and its log entry", |r| {
        r.trail_len() == 1 && !cycles(&r.oplog()).is_empty()
    })
    .await;

    let paths = &rig.deps.paths;
    let trail = std::fs::read_to_string(paths.trail_file(&rig.id())).unwrap();
    let log = std::fs::read_to_string(paths.oplog_file(&rig.id())).unwrap();
    for marker in ["cycle complete", "instance state changed", "\"component\""] {
        assert!(!trail.contains(marker), "{marker} leaked into the trail");
    }
    for marker in ["prev_hash", "record_id", "\"entry\"", "\"snapshot\""] {
        assert!(!log.contains(marker), "{marker} leaked into the log");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_halt_is_logged_at_error() {
    let rig = rig().await;
    rig.close(1);
    rig.until("the first record", |r| r.trail_len() == 1).await;
    rig.faults.trail.store(true, Ordering::SeqCst);
    rig.close(2);
    rig.until("Halted", |r| {
        r.started.snapshot().state == InstanceState::Halted
    })
    .await;
    rig.until("the halt in the log", |r| {
        r.oplog()
            .iter()
            .any(|e| e["message"] == "instance halted: audit trail could not be written")
    })
    .await;

    let log = rig.oplog();
    let halted = log
        .iter()
        .find(|e| e["message"] == "instance halted: audit trail could not be written")
        .unwrap();
    assert_eq!(halted["level"], "error");
    assert!(halted["cause"].as_str().unwrap().contains("No space left"));
    assert!(halted["path"].as_str().unwrap().ends_with("trail.jsonl"));
    let changed = log
        .iter()
        .find(|e| e["message"] == "instance state changed" && e["to"] == "Halted")
        .unwrap();
    assert_eq!(changed["level"], "error");
    assert_eq!(changed["from"], "Running");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unwritable_log_is_counted_and_never_halts_the_instance() {
    let rig = rig().await;
    rig.close(1);
    rig.until("the first record", |r| r.trail_len() == 1).await;
    assert_eq!(rig.started.oplog_write_failures(), 0);

    rig.faults.oplog.store(true, Ordering::SeqCst);
    rig.close(2);
    rig.close(3);
    rig.until("both records", |r| r.trail_len() == 3).await;
    rig.until("the failures counted", |r| {
        r.started.oplog_write_failures() >= 2
    })
    .await;

    assert_eq!(rig.started.snapshot().state, InstanceState::Running);
    // The failure count is visible to a separate `status`.
    let summary = actrader::audit::summary::summarise(&rig.deps.paths, &rig.id()).unwrap();
    assert!(summary.oplog_write_failures >= 2, "{summary:?}");
    let stopped = rig.started.stop(StopCause::Operator).await.unwrap();
    assert_eq!(stopped.state, InstanceState::Stopped);
}

/// Credential-like shapes (FR-029): none exists in this build, so none may appear anywhere.
fn credential_like(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    [
        "api_key",
        "apikey",
        "api-key",
        "secret",
        "passphrase",
        "password",
        "authorization",
        "bearer ",
        "private key",
        "x-mbx-apikey",
        "signature=",
    ]
    .into_iter()
    .find(|needle| lower.contains(needle))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_file_of_the_record_store_holds_credential_like_text() {
    let rig = rig().await;
    rig.close(1);
    rig.close(2);
    rig.until("two records and log entries", |r| {
        r.trail_len() == 2 && cycles(&r.oplog()).len() == 2
    })
    .await;

    let records = rig.deps.paths.records_dir(&rig.id());
    let mut scanned = 0;
    let mut stack = vec![records];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                assert_eq!(credential_like(&text), None, "{}", path.display());
                scanned += 1;
            }
        }
    }
    assert!(scanned >= 2, "trail and oplog at least");
}
