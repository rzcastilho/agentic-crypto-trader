//! Shared helpers for paper-execution tests (feature 006).
//!
//! Scripted book and candle sequences, approved-action builders on top of the 005 `Approval`, and
//! a hermetic harness: a manual clock, a deterministic id generator, a `FakeExchange`, and a
//! `ScriptedProvider`, all under paused tokio time. No network, no system clock.
//!
//! The harness holds the collaborators `ExecutionTask` and `CycleRunner` are built from. The
//! constructors that start them are added with the tasks that introduce those types.
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration as StdDuration;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::record::DecisionRecordV3;
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::domain::interval::Interval;
use actrader::exchange::fake::FakeExchange;
use actrader::exchange::types::{BookTop, Candle};
use actrader::gateway::fake::ScriptedProvider;
use actrader::ids::SequenceIdGenerator;
use actrader::policy::approval::{AppendReceipt, Approval};
use actrader::policy::input::Action;
use actrader::policy::{PolicyEvaluation, evaluate};
use rust_decimal::Decimal;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::policy::{PolicyInput, T0, dec};
use super::trail::{V2Kind, decision_v2};
use actrader::ids::IdGenerator;

/// The Instance interval every execution test runs on.
pub const INTERVAL: Interval = Interval::M5;

/// One scripted observation, in feed order. Maps onto the driver's tick variants once they exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scripted {
    Book(BookTop),
    /// The forming Instance candle, volume cumulative.
    Forming(Candle),
    Closed(Candle),
}

/// A book top at `at`; panics on a crossed or non-positive book.
pub fn book(bid: &str, ask: &str, at: OffsetDateTime) -> BookTop {
    BookTop::new(dec(bid), dec(ask), at).expect("a valid book")
}

/// A candle opening at `open_time`, spanning [`INTERVAL`].
pub fn candle(open_time: OffsetDateTime, ohlc: [&str; 4], volume: &str, closed: bool) -> Candle {
    Candle {
        interval: INTERVAL,
        open_time,
        close_time: open_time + Duration::seconds(INTERVAL.duration().as_secs() as i64),
        open: dec(ohlc[0]),
        high: dec(ohlc[1]),
        low: dec(ohlc[2]),
        close: dec(ohlc[3]),
        volume: dec(volume),
        closed,
    }
}

/// A closed candle opening at `open_time`.
pub fn closed_candle(open_time: OffsetDateTime, ohlc: [&str; 4], volume: &str) -> Candle {
    candle(open_time, ohlc, volume, true)
}

/// A forming candle opening at `open_time`.
pub fn forming_candle(open_time: OffsetDateTime, ohlc: [&str; 4], volume: &str) -> Candle {
    candle(open_time, ohlc, volume, false)
}

/// Consecutive closed candles from `first_open`, one per `ohlc` row, each with `volume`.
pub fn closed_run(first_open: OffsetDateTime, rows: &[[&str; 4]], volume: &str) -> Vec<Candle> {
    let span = Duration::seconds(INTERVAL.duration().as_secs() as i64);
    rows.iter()
        .enumerate()
        .map(|(i, row)| closed_candle(first_open + span * i as i32, *row, volume))
        .collect()
}

/// A flat book (`bid`/`ask`) at each of `times`, as scripted ticks.
pub fn book_at(bid: &str, ask: &str, times: &[OffsetDateTime]) -> Vec<Scripted> {
    times
        .iter()
        .map(|at| Scripted::Book(book(bid, ask, *at)))
        .collect()
}

/// Everything a record store append needs, in a temporary directory.
struct Store {
    _dir: tempfile::TempDir,
    writer: TrailWriter,
}

fn store(clock: Arc<ManualClock>) -> Store {
    let dir = tempfile::tempdir().expect("temp dir");
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).expect("checkpoint");
    let writer = TrailWriter::open(&trail, &checkpoint, clock)
        .expect("trail")
        .with_failing_sink(Arc::new(AtomicBool::new(false)), std::io::ErrorKind::Other);
    Store { _dir: dir, writer }
}

/// An approved evaluation of `input` and the `Approval` issued once its record is stored: the
/// same path production takes, through a real trail append.
pub fn approved(input: &PolicyInput) -> (PolicyEvaluation, Approval) {
    approved_with(input, |_| {})
}

/// Like [`approved`], after `change` rewrote the evaluation. The Policy Engine of 005 does not
/// approve a `market` entry, so a test of the market path states its own approved action here;
/// the digest is recomputed so the approval binds to the changed action.
pub fn approved_with(
    input: &PolicyInput,
    change: impl FnOnce(&mut PolicyEvaluation),
) -> (PolicyEvaluation, Approval) {
    let ids = SequenceIdGenerator::new();
    let mut base = decision_v2(&ids, ids.next_id(), 0, V2Kind::EntryProposed);
    // A caller that names its own cycle gets a Decision Record of that id, so two such entries do
    // not share a record id (and, since 014, a client id).
    let named = input.build().cycle_id;
    if named != PolicyInput::new().build().cycle_id {
        base.record_id = named.to_string().parse().expect("a record id");
    }
    let built = input.clone().cycle(*base.record_id.as_uuid()).build();
    let mut evaluation = evaluate(&built);
    change(&mut evaluation);
    evaluation.action_digest = actrader::policy::approval::action_digest(&evaluation.action);
    let record = DecisionRecordV3::new(base, vec![evaluation.clone()], None, None);
    let mut s = store(Arc::new(ManualClock::new(T0)));
    let (_, receipt): (_, AppendReceipt) = s.writer.append_decision_v3(&record).expect("append");
    let approval = Approval::issue(&evaluation, &receipt).expect("the evaluation is approved");
    (evaluation, approval)
}

/// The action and approval of a default entry (`PolicyInput::new()`): reference 100, stop 98,
/// target 104.
pub fn approved_entry() -> (Action, Approval, Uuid) {
    let (evaluation, approval) = approved(&PolicyInput::new());
    (evaluation.action.clone(), approval, evaluation.cycle_id)
}

/// The hermetic collaborators of an execution test.
pub struct Harness {
    pub clock: Arc<ManualClock>,
    pub ids: Arc<SequenceIdGenerator>,
    pub exchange: Arc<FakeExchange>,
    pub provider: Arc<ScriptedProvider>,
}

impl Harness {
    /// Starts at [`T0`] with an empty fake exchange and an empty scripted provider.
    pub fn new() -> Self {
        let clock = Arc::new(ManualClock::new(T0));
        let dyn_clock: Arc<dyn Clock> = clock.clone();
        Self {
            exchange: Arc::new(FakeExchange::new(dyn_clock)),
            clock,
            ids: Arc::new(SequenceIdGenerator::new()),
            provider: Arc::new(ScriptedProvider::new()),
        }
    }

    /// Move the manual clock forward by `by`.
    pub fn advance(&self, by: StdDuration) {
        self.clock.advance(by);
    }

    /// Move the manual clock forward and let paused tokio time catch up to it.
    pub async fn advance_all(&self, by: StdDuration) {
        self.clock.advance(by);
        tokio::time::advance(by).await;
    }
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

/// A price as `Decimal` (shorthand for assertions).
pub fn px(text: &str) -> Decimal {
    dec(text)
}

// ---------------------------------------------------------------------------------------------
// A running ExecutionTask
// ---------------------------------------------------------------------------------------------

use actrader::audit::trail::TrailWriter as Writer;
use actrader::exchange::types::{FeeSchedule, FeeSource, TradingRules};
use actrader::execution::task::{CycleTrigger, ExecutionHandle, HaltFn, SharedTrail};
use actrader::execution::{ExecutionConfig, FaultPlan};
use actrader::market::MarketTick;
use actrader::market::driver::CandleClose;
use actrader::policy::risk_state::InstanceRiskState;
use serde_json::Value;
use std::sync::Mutex;
use tokio::sync::mpsc;

/// Trading rules every execution test runs on: 0.01 price and 0.001 quantity increments, a 10
/// minimum value, fees of 0.1 % maker and 0.2 % taker.
pub fn test_rules() -> TradingRules {
    TradingRules {
        pair: "BTC/USDT".parse().expect("a pair"),
        price_increment: dec("0.01"),
        quantity_increment: dec("0.001"),
        min_order_size: dec("0.001"),
        max_order_size: dec("100"),
        min_order_value: dec("10"),
        fees: FeeSchedule {
            maker: dec("0.001"),
            taker: dec("0.002"),
            source: FeeSource::ExchangeDefaultTier,
        },
        fetched_at: T0,
    }
}

/// An `ExecutionTask` running over a temporary trail, fed by channels the test holds.
pub struct ExecRig {
    pub harness: Harness,
    pub handle: ExecutionHandle,
    pub task: tokio::task::JoinHandle<()>,
    pub ticks: mpsc::Sender<MarketTick>,
    /// Kept open: the task ends when the closes channel does.
    pub closes: mpsc::UnboundedSender<CandleClose>,
    pub cycle_in: mpsc::UnboundedReceiver<CycleTrigger>,
    pub halts: Arc<Mutex<Vec<String>>>,
    pub trail: SharedTrail,
    /// The Instance Risk State the Executor writes.
    pub risk: Arc<Mutex<InstanceRiskState>>,
    pub dir: tempfile::TempDir,
}

impl ExecRig {
    /// Starts the task with an allocation of 1000 USDT, slippage 0.1 %, and the 5 m interval.
    pub fn start() -> Self {
        Self::start_with(|writer| writer)
    }

    /// As [`Self::start`], with the trail writer passed through `adjust` (to inject a failing
    /// write, for one).
    pub fn start_with(adjust: impl FnOnce(Writer) -> Writer) -> Self {
        Self::start_full(adjust, FaultPlan::none())
    }

    /// As [`Self::start`], with scripted venue rejections (research E12).
    pub fn start_with_faults(faults: FaultPlan) -> Self {
        Self::start_full(|writer| writer, faults)
    }

    /// As [`Self::start`], with an observer told of fills and position changes (feature 007).
    pub fn start_observed(activity: Option<actrader::dashboard::activity::ActivitySink>) -> Self {
        Self::start_inner(
            |writer| writer,
            FaultPlan::none().without_decision_check(),
            activity,
        )
    }

    fn start_full(adjust: impl FnOnce(Writer) -> Writer, faults: FaultPlan) -> Self {
        // These tests' entries carry synthetic record sequence numbers, with no Decision Record on
        // the trail; the strict constructors below keep the check (feature 014, FR-006).
        Self::start_inner(adjust, faults.without_decision_check(), None)
    }

    /// As [`Self::start`], with the Executor requiring an entry's Decision Record to be stored.
    pub fn start_strict() -> Self {
        Self::start_inner(|writer| writer, FaultPlan::none(), None)
    }

    /// As [`Self::start_strict`], with the trail writer passed through `adjust`.
    pub fn start_strict_with(adjust: impl FnOnce(Writer) -> Writer) -> Self {
        Self::start_inner(adjust, FaultPlan::none(), None)
    }

    /// As [`Self::start_strict`], with scripted venue faults.
    pub fn start_strict_with_faults(faults: FaultPlan) -> Self {
        Self::start_inner(|writer| writer, faults, None)
    }

    fn start_inner(
        adjust: impl FnOnce(Writer) -> Writer,
        faults: FaultPlan,
        activity: Option<actrader::dashboard::activity::ActivitySink>,
    ) -> Self {
        let harness = Harness::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let pair: actrader::domain::pair::Pair = "BTC/USDT".parse().expect("a pair");
        harness.exchange.add_pair(&pair, true);
        harness.exchange.set_rules(test_rules());
        Self::spawn_over(harness, dir, adjust, faults, activity)
    }

    /// Opens the trail in `dir` and runs a task over it. The venue log beside the trail is
    /// whatever `dir` already holds, so a second call over the same directory is a restart.
    fn spawn_over(
        harness: Harness,
        dir: tempfile::TempDir,
        adjust: impl FnOnce(Writer) -> Writer,
        faults: FaultPlan,
        activity: Option<actrader::dashboard::activity::ActivitySink>,
    ) -> Self {
        let writer = adjust(
            Writer::open(
                &dir.path().join("trail.jsonl"),
                &dir.path().join("checkpoint.json"),
                harness.clock.clone(),
            )
            .expect("trail"),
        );
        let trail: SharedTrail = Arc::new(Mutex::new(writer));
        let pair: actrader::domain::pair::Pair = "BTC/USDT".parse().expect("a pair");
        let (ticks, ticks_in) = mpsc::channel(64);
        let (closes, closes_in) = mpsc::unbounded_channel();
        let (cycle_out, cycle_in) = mpsc::unbounded_channel();
        let halts: Arc<Mutex<Vec<String>>> = Arc::default();
        let recorded = Arc::clone(&halts);
        let halt: HaltFn = Arc::new(move |reason: &str| {
            recorded.lock().unwrap().push(reason.to_owned());
        });
        let risk = Arc::new(Mutex::new(InstanceRiskState::fresh(Some(dec("1000")), T0)));
        let (handle, task) = actrader::execution::task::spawn_observed(
            ExecutionConfig {
                pair,
                interval: INTERVAL,
                allocation: dec("1000"),
                slippage: dec("0.001"),
                event_move: dec("0.03"),
            },
            harness.ids.next_id(),
            Arc::clone(&trail),
            Arc::clone(&risk),
            harness.exchange.clone(),
            harness.clock.clone(),
            harness.ids.clone(),
            faults,
            halt,
            ticks_in,
            closes_in,
            cycle_out,
            activity,
        );
        Self {
            harness,
            handle,
            task,
            ticks,
            closes,
            cycle_in,
            halts,
            trail,
            risk,
            dir,
        }
    }

    /// The process dies and starts again over the same records (feature 014): the old task is
    /// aborted and its trail lock released, then a new task opens the same trail and venue log
    /// with `faults`. The decision check is off, as in [`Self::start`].
    pub async fn restart(self, faults: FaultPlan) -> Self {
        self.restart_with(faults, |writer| writer).await
    }

    /// As [`Self::restart`], with the reopened trail writer passed through `adjust`.
    pub async fn restart_with(
        self,
        faults: FaultPlan,
        adjust: impl FnOnce(Writer) -> Writer,
    ) -> Self {
        let Self {
            harness,
            handle,
            task,
            ticks,
            closes,
            cycle_in,
            trail,
            dir,
            ..
        } = self;
        task.abort();
        let _ = task.await;
        drop((handle, ticks, closes, cycle_in, trail));
        Self::spawn_over(harness, dir, adjust, faults.without_decision_check(), None)
    }

    /// Sends ticks in order and lets the task, which runs under paused time, process them.
    pub async fn feed(&self, ticks: impl IntoIterator<Item = MarketTick>) {
        for tick in ticks {
            self.ticks.send(tick).await.expect("the task is running");
        }
        self.settle().await;
    }

    /// Lets every task run until it is idle.
    pub async fn settle(&self) {
        tokio::time::sleep(StdDuration::from_millis(1)).await;
    }

    /// Every `execution` entry body on the trail, in order.
    pub fn execution_entries(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.path().join("trail.jsonl")).expect("the trail");
        text.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|line| line["kind"] == "execution")
            .map(|line| line["entry"].clone())
            .collect()
    }

    /// The `event` names of [`Self::execution_entries`].
    pub fn events(&self) -> Vec<String> {
        self.execution_entries()
            .iter()
            .map(|e| e["event"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    /// Stops the task by closing its channels and waits for it.
    pub async fn finish(self) {
        drop(self.closes);
        drop(self.ticks);
        let _ = self.task.await;
    }
}

/// Runs `future` on a current-thread runtime with paused time, for tests that are not async.
pub fn run_paused<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a runtime")
        .block_on(future)
}

/// A finished paper session on disk: a limit entry that filled through the limit (4.173 BTC at
/// 100.20, stop 98, target 104) and a second entry discarded as `position_exists`.
pub struct TradedSession {
    pub dir: tempfile::TempDir,
}

impl TradedSession {
    pub fn run() -> Self {
        Self::run_with(false)
    }

    /// As [`Self::run`], then the next candle gaps below the stop: the position closes at 95
    /// (exit type `stop`, with gap risk) and the session ends flat.
    pub fn run_closed() -> Self {
        Self::run_with(true)
    }

    fn run_with(close: bool) -> Self {
        run_paused(async {
            let rig = ExecRig::start();
            rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
                .await;
            let first = entry_action();
            rig.handle.execute(first).await;
            rig.feed([MarketTick::Forming(forming_candle(
                T0,
                ["100.5", "101", "100.19", "100.4"],
                "200",
            ))])
            .await;
            let second = entry_action();
            rig.handle.execute(second).await;
            if close {
                rig.harness.advance(StdDuration::from_secs(300));
                rig.feed([MarketTick::Closed(closed_candle(
                    T0 + Duration::minutes(5),
                    ["95", "96", "94", "95.5"],
                    "50",
                ))])
                .await;
            }
            // `finish` drops the writer; copy nothing before the task has stopped writing.
            let dir = rig.dir.path().to_path_buf();
            let copy = tempfile::tempdir().expect("temp dir");
            for name in ["trail.jsonl", "checkpoint.json", "paper_account.json"] {
                std::fs::copy(dir.join(name), copy.path().join(name)).expect("copy");
            }
            rig.finish().await;
            Self { dir: copy }
        })
    }

    pub fn file(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(name)
    }
}

/// The default approved limit entry, executable as it is.
pub fn entry_action() -> actrader::execution::executor::ExecutableAction {
    let (action, approval, cycle_id) = approved_entry();
    actrader::execution::executor::ExecutableAction::Approved {
        origin: actrader::execution::executor::EntryOrigin::Automatic,
        action,
        approval,
        cycle_id,
        record_ref: actrader::execution::RecordRef {
            cycle_id,
            record_seq: 3,
        },
        time_exit_candles: Some(12),
        approving_close: T0,
    }
}
