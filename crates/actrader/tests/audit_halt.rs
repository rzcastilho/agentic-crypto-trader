//! US3 (003): when the audit trail cannot be written the Instance halts instead of carrying on
//! without a record (FR-021/022/024, SC-004/005). Hermetic: `FakeExchange`, `ManualClock`, a
//! `FailingSink` switch, tempdir home. Nothing here depends on file modes, so it holds as root.

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use actrader::audit::checkpoint::Checkpoint;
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
use actrader::store::{Record, Store, read_record};
use rust_decimal::Decimal;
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
    rig_failing_with(std::io::ErrorKind::StorageFull).await
}

async fn rig_failing_with(kind: std::io::ErrorKind) -> Rig {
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
    let faults = AuditFaults {
        kind,
        ..AuditFaults::new()
    };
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
    /// Deliver the close `hours` after T0, a fifth of a second after it happened.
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

    /// Entries the checkpoint vouches for: an append is complete once it is counted here.
    fn checkpointed(&self) -> u64 {
        Checkpoint::read(&self.deps.paths.checkpoint_file(&self.id())).map_or(0, |c| c.count)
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

    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    fn halted(&self) -> bool {
        self.started.snapshot().state == InstanceState::Halted
    }

    fn disk(&self) -> Record {
        read_record(&self.deps.paths.record_file(&self.id())).unwrap()
    }
}

const NO_RESUME: &str = "No automatic resume in this version: stop this Instance, fix the cause, and start a new Instance.";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trail_write_failure_halts_within_the_cycle_and_nothing_more_is_written() {
    let rig = rig().await;
    rig.close(1);
    // The checkpoint, not the line: the line is there before it is synced, and a switch turned
    // on in between would fail this first append.
    rig.until("the first record", |r| r.checkpointed() == 1)
        .await;
    assert_eq!(rig.started.snapshot().state, InstanceState::Running);

    rig.faults.trail.store(true, Ordering::SeqCst);
    rig.close(2);
    rig.until("Halted", Rig::halted).await;

    let record = rig.started.snapshot();
    let reason = &record.state_reason;
    assert!(
        reason.starts_with("the audit trail could not be written: No space left on device"),
        "{reason}"
    );
    assert!(
        reason.contains(&rig.deps.paths.trail_file(&rig.id()).display().to_string()),
        "{reason}"
    );
    assert!(
        reason.contains("No further cycles ran and nothing was changed."),
        "{reason}"
    );
    assert!(reason.ends_with(NO_RESUME), "{reason}");
    // The reason is on disk too, and the history keeps Running -> Halted.
    let disk = rig.disk();
    assert_eq!(disk.state, InstanceState::Halted);
    assert_eq!(&disk.state_reason, reason);
    assert!(disk.dashboard_address.is_some(), "Halted still serves");

    // SC-004/005: later closes start no cycle and write nothing, even once the cause is gone.
    let checkpoint = Checkpoint::read(&rig.deps.paths.checkpoint_file(&rig.id())).unwrap();
    assert_eq!(checkpoint.count, 1);
    rig.faults.trail.store(false, Ordering::SeqCst);
    rig.close(3);
    rig.close(4);
    rig.settle().await;
    assert_eq!(rig.trail_len(), 1, "no record after the halt");
    assert_eq!(
        Checkpoint::read(&rig.deps.paths.checkpoint_file(&rig.id()))
            .unwrap()
            .count,
        1
    );
    assert!(rig.halted(), "never resumes by itself");
    assert_eq!(rig.started.audit_head().entries, 1);

    // The dashboard keeps serving and says why.
    let address: std::net::SocketAddr = rig.started.address();
    let page = common::request(address, "GET", "/");
    assert_eq!(page.field("state"), "Halted");
    assert!(page.body.contains("No automatic resume in this version"));

    // `stop` works on a Halted Instance: Stopping, then Stopped.
    let id = rig.id();
    let paths = rig.deps.paths.clone();
    let stopped = rig.started.stop(StopCause::Operator).await.unwrap();
    assert_eq!(stopped.state, InstanceState::Stopped);
    let path: Vec<_> = stopped.transitions.iter().map(|t| t.to).collect();
    assert_eq!(
        path,
        [
            InstanceState::Starting,
            InstanceState::Running,
            InstanceState::Halted,
            InstanceState::Stopping,
            InstanceState::Stopped
        ]
    );
    assert_eq!(
        read_record(&paths.record_file(&id)).unwrap().state,
        InstanceState::Stopped
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checkpoint_write_failure_halts_too() {
    let rig = rig().await;
    rig.faults.checkpoint.store(true, Ordering::SeqCst);
    rig.close(1);
    rig.until("Halted", Rig::halted).await;
    let reason = rig.started.snapshot().state_reason;
    assert!(
        reason.starts_with("the audit trail could not be written:"),
        "{reason}"
    );
    assert!(reason.contains("checkpoint.json"), "{reason}");
    assert!(reason.ends_with(NO_RESUME), "{reason}");
    rig.close(2);
    rig.settle().await;
    assert_eq!(
        rig.trail_len(),
        1,
        "the failed cycle's entry is the last one"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_denied_is_reported_with_its_cause() {
    let rig = rig_failing_with(std::io::ErrorKind::PermissionDenied).await;
    rig.faults.trail.store(true, Ordering::SeqCst);
    rig.close(1);
    rig.until("Halted", Rig::halted).await;
    let reason = rig.started.snapshot().state_reason;
    assert!(reason.contains("Permission denied"), "{reason}");
    assert_eq!(rig.trail_len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn when_the_lifecycle_record_cannot_be_written_the_reason_still_reaches_the_dashboard() {
    let rig = rig().await;
    // An unwritable lifecycle record: a directory where the file belongs, so the atomic replace
    // fails whatever the user's privileges.
    let record_path = rig.deps.paths.record_file(&rig.id());
    std::fs::remove_file(&record_path).unwrap();
    std::fs::create_dir(&record_path).unwrap();

    rig.faults.trail.store(true, Ordering::SeqCst);
    rig.close(1);
    rig.until("Halted in memory", Rig::halted).await;
    let reason = rig.started.snapshot().state_reason;
    assert!(reason.ends_with(NO_RESUME), "{reason}");
    assert!(record_path.is_dir(), "the lifecycle file was not touched");

    let page = common::request(rig.started.address(), "GET", "/");
    assert_eq!(page.field("state"), "Halted");
    assert!(page.body.contains("No automatic resume in this version"));
}

#[test]
fn a_halted_process_that_dies_is_found_failed_with_the_halt_reason_kept() {
    // The Instance gets a runtime of its own: dropping it ends every task the Instance spawned,
    // and with them the lifecycle lock, as the end of the process would.
    let process = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let rig = process.block_on(async {
        let rig = rig().await;
        rig.faults.trail.store(true, Ordering::SeqCst);
        rig.close(1);
        rig.until("Halted", Rig::halted).await;
        rig
    });
    let id = rig.id();
    let reason = rig.started.snapshot().state_reason;
    let paths = rig.deps.paths.clone();
    let clock = rig.clock.clone();

    // The process goes away without a clean stop.
    let Rig {
        _home: home,
        started,
        ..
    } = rig;
    drop(started);
    drop(process);
    let found = Store::new(paths, clock).get(&id).unwrap();
    assert_eq!(found.state, InstanceState::Failed);
    assert_eq!(found.state_reason, "process exited without a clean stop");
    let history: Vec<_> = found
        .transitions
        .iter()
        .map(|t| (t.to, t.reason.clone()))
        .collect();
    assert!(
        history.contains(&(InstanceState::Halted, reason)),
        "{history:?}"
    );
    drop(home);
}
