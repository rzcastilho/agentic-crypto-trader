//! A cycle runner, an approval desk and an Executor over one trail (feature 009).
//!
//! The runner runs the scripted agent team on hourly closes; an entry the threshold does not admit
//! goes to the desk, and an approval goes to the Executor over the fake exchange. Hermetic: manual
//! clock, paused tokio time, fakes only. Run inside `#[tokio::test(start_paused = true)]`.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use actrader::agents::roles::AgentRole;
use actrader::approval::desk::{ApprovalDesk, DeskConfig, DeskHandle};
use actrader::approval::recheck::{LiveRecheck, RecheckSource};
use actrader::approval::threshold::{
    AutonomyThreshold, SequenceTokenSource, ThresholdChange, ThresholdState,
};
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, Handled, SharedAudit};
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::mode::{Exchange, Mode};
use actrader::domain::pair::Pair;
use actrader::exchange::fake::FakeExchange;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::execution::task::{ExecutionHandle, HaltFn};
use actrader::execution::{ExecutionConfig, FaultPlan};
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::{Gateway, GatewayConfig};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::market::agent_view::AgentSeries;
use actrader::market::driver::CandleClose;
use actrader::market::indicators::IndicatorValue;
use actrader::market::snapshot::{BollingerView, BookView, IndicatorSetView, MacdView};
use actrader::market::state::{MarketState, Now};
use actrader::news::NoNews;
use actrader::policy::risk_state::InstanceRiskState;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::macros::datetime;
use time::{Duration as TimeDuration, OffsetDateTime};

pub const T0: OffsetDateTime = datetime!(2026-12-20 16:00:00 UTC);

pub fn pair() -> Pair {
    "BTC/USDT".parse().unwrap()
}

pub fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

pub fn rules(at: OffsetDateTime) -> TradingRules {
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
        volume: Decimal::from(10_000),
        closed: true,
    })
    .unwrap()
}

/// A close the cycle may decide on: warm, fresh, with a book (bid 100.10, ask 100.12).
pub fn ready_close(hours: i64) -> CandleClose {
    let clock = ManualClock::new(T0);
    let state = MarketState::new(Exchange::Binance, pair(), Interval::H1, rules(T0));
    let now = Now {
        wall: clock.now(),
        mono: clock.monotonic(),
    };
    let mut view = state.view(now);
    view.warm_up.complete = true;
    view.stale.stale = false;
    view.stale.reasons.clear();
    view.book = Some(BookView {
        bid: dec("100.10"),
        ask: dec("100.12"),
        spread: dec("0.0002"),
    });
    view.last_received.bid_ask = Some(T0 + TimeDuration::hours(hours));
    view.clock.offset_ms = Some(0);
    view.volume.last_24h = Some(Decimal::from(12_345));
    let none = IndicatorValue::Unavailable;
    view.indicators.insert(
        Interval::H1,
        IndicatorSetView {
            as_of: None,
            sma20: none,
            sma50: none,
            sma200: none,
            ema12: none,
            ema26: none,
            rsi14: none,
            macd: MacdView {
                line: none,
                signal: none,
                histogram: none,
            },
            atr14: IndicatorValue::Available(Decimal::from(3)),
            bollinger: BollingerView {
                middle: none,
                upper: none,
                lower: none,
            },
            avg_volume20: none,
        },
    );
    let history: Vec<Candle> = (-120..0).map(candle).collect();
    CandleClose {
        close_time: T0 + TimeDuration::hours(hours),
        view,
        series: state.audit_series(),
        candles: [(Interval::H1, AgentSeries::of(history.iter()))].into(),
    }
}

/// A Strategist `entry` asking for exactly `quantity` at the 100.12 reference.
pub fn entry_of_quantity(quantity: &str) -> Value {
    json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
        "reasoning":"strategist reasoning","proposal":{
        "side":"buy","entry_method":"limit","reference_price":"100.12","tolerance":"0.005",
        "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
        "rationale":"Trend is up. Volume confirms. The stop is below support. Target is near.",
        "evidence":[{"key":"book.best_ask","value":"100.12"}],
        "requested_quantity":quantity}})
}

pub struct GatedRig {
    pub dir: tempfile::TempDir,
    pub clock: Arc<ManualClock>,
    pub runner: CycleRunner,
    pub provider: Arc<ScriptedProvider>,
    pub desk: DeskHandle,
    pub execution: ExecutionHandle,
    pub exchange: Arc<FakeExchange>,
    pub halts: Arc<Mutex<Vec<String>>>,
    pub trail_path: std::path::PathBuf,
    pub failing: Arc<std::sync::atomic::AtomicBool>,
    pub ticks: tokio::sync::mpsc::Sender<actrader::market::MarketTick>,
    // Kept open: the execution task ends when its closes channel does.
    _closes: tokio::sync::mpsc::UnboundedSender<CandleClose>,
    _cycle_in: tokio::sync::mpsc::UnboundedReceiver<actrader::execution::task::CycleTrigger>,
}

impl GatedRig {
    /// An Instance whose desk starts with `threshold` (`None`: unlimited, as in paper mode).
    pub fn start(threshold: Option<AutonomyThreshold>) -> Self {
        Self::start_with(threshold, |live| Arc::new(live) as Arc<dyn RecheckSource>)
    }

    /// As [`Self::start`], with the desk re-checking against `recheck(live)`: a test can change
    /// what the re-check sees (the price moved, the data went stale) without touching the cycle.
    pub fn start_with(
        threshold: Option<AutonomyThreshold>,
        recheck: impl FnOnce(LiveRecheck) -> Arc<dyn RecheckSource>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::new(T0));
        let ids = Arc::new(SequenceIdGenerator::new());
        let trail_path = dir.path().join("trail.jsonl");
        let checkpoint = dir.path().join("checkpoint.json");
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
        let failing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = TrailWriter::open(&trail_path, &checkpoint, clock.clone())
            .unwrap()
            .with_failing_sink(failing.clone(), std::io::ErrorKind::Other);
        let provider = Arc::new(ScriptedProvider::new());
        let gateway = Arc::new(Gateway::new(
            provider.clone(),
            clock.clone(),
            GatewayConfig::default(),
        ));
        let instance_id: InstanceId = ids.next_id();
        let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
        let runner = CycleRunner::new(
            instance_id,
            writer,
            clock.clone(),
            ids.clone(),
            &config,
            SharedAudit::default(),
        )
        .with_agents(AgentTeam {
            gateway,
            news: Arc::new(NoNews),
        });

        let dyn_clock: Arc<dyn Clock> = clock.clone();
        let exchange = Arc::new(FakeExchange::new(dyn_clock));
        exchange.add_pair(&pair(), true);
        exchange.set_rules(rules(T0));
        let (ticks, ticks_in) = tokio::sync::mpsc::channel(64);
        let (closes, closes_in) = tokio::sync::mpsc::unbounded_channel();
        let (cycle_out, cycle_in) = tokio::sync::mpsc::unbounded_channel();
        let halts: Arc<Mutex<Vec<String>>> = Arc::default();
        let recorded = Arc::clone(&halts);
        let halt: HaltFn =
            Arc::new(move |reason: &str| recorded.lock().unwrap().push(reason.to_owned()));
        let risk = Arc::new(Mutex::new(InstanceRiskState::fresh(Some(dec("1000")), T0)));
        let (execution, _task) = actrader::execution::task::spawn_observed(
            ExecutionConfig {
                pair: pair(),
                interval: Interval::H1,
                allocation: dec("1000"),
                slippage: dec("0.001"),
                event_move: dec("0.03"),
            },
            instance_id,
            runner.shared_trail(),
            risk,
            exchange.clone(),
            clock.clone(),
            ids.clone(),
            FaultPlan::none(),
            halt,
            ticks_in,
            closes_in,
            cycle_out,
            None,
        );
        let live = LiveRecheck::new().with_executor_risk(Arc::clone(execution.risk()));
        let runner = runner.with_execution(execution.clone());
        let (desk, inbox) = DeskHandle::channel();
        let runner = runner.with_approval_desk(desk.clone(), live.clone());
        let mut state = ThresholdState::new(Mode::Paper);
        if let Some(value) = threshold {
            state.apply(ThresholdChange {
                at: T0,
                previous: state.current,
                new: value,
                initiator: "Operator",
                session: "test".to_owned(),
                confirmed: false,
            });
        }
        let recheck = recheck(live);
        let _desk_task = ApprovalDesk::spawn_with(
            inbox,
            DeskConfig {
                instance_id,
                mode: Mode::Paper,
                clock: clock.clone(),
                ids,
                tokens: Arc::new(SequenceTokenSource::new()),
                trail: runner.shared_trail(),
                recheck: Some(recheck),
                execution: Some(execution.clone()),
            },
            state,
        );
        Self {
            dir,
            clock,
            runner,
            provider,
            desk,
            execution,
            exchange,
            halts,
            trail_path,
            failing,
            ticks,
            _closes: closes,
            _cycle_in: cycle_in,
        }
    }

    /// Script one full cycle whose Strategist proposes `strategist`.
    pub fn script(&self, strategist: Value) {
        let step = |value: Value| Step::respond(value);
        self.provider.push(
            AgentRole::MarketAnalyst,
            step(
                json!({"view":"bullish","confidence":"medium","trend":"up","momentum":"rising",
                "volatility_regime":"normal","key_levels":[{"kind":"support","price":"99.5"}],
                "invalidation":"close below 99.5",
                "evidence":[{"key":"book.best_ask","value":"100.12"}],"reasoning":"market"}),
            ),
        );
        self.provider.push(
            AgentRole::NewsAnalyst,
            step(
                json!({"view":"no_data","confidence":"low","events":[],"source_reliability":"n/a",
                "invalidation":"a headline","evidence":[],"reasoning":"news"}),
            ),
        );
        self.provider.push(AgentRole::Strategist, step(strategist));
        self.provider.push(
            AgentRole::RiskManager,
            step(json!({"verdict":"approve","quantity":null,"reasons":["fine"],
                "concerns":["spread is wider than usual"],"invalidation":"a gap","reasoning":"risk"})),
        );
    }

    /// Run the cycle of the close `hours` after [`T0`].
    pub async fn close(&mut self, hours: i64) -> Handled {
        self.clock
            .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
        self.runner.handle_async(ready_close(hours)).await.unwrap()
    }

    pub fn clock_now(&self) -> OffsetDateTime {
        self.clock.now()
    }

    /// Send market ticks to the Executor and let it run until idle.
    pub async fn feed(&self, ticks: impl IntoIterator<Item = actrader::market::MarketTick>) {
        for tick in ticks {
            self.ticks.send(tick).await.expect("the task is running");
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }

    /// Every entry on the trail as JSON, in order.
    pub fn entries(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.trail_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The bodies of the entries of `kind`, in order.
    pub fn bodies(&self, kind: &str) -> Vec<Value> {
        self.entries()
            .into_iter()
            .filter(|e| e["kind"] == kind)
            .map(|e| e["entry"].clone())
            .collect()
    }
}

/// What [`run_parked`] leaves behind.
pub struct ParkedRun {
    pub trail: std::path::PathBuf,
    pub checkpoint: std::path::PathBuf,
    /// The Decision Record of the cycle, and the request it names (when it parked).
    pub record_id: String,
    pub request_id: Option<String>,
    _dir: tempfile::TempDir,
}

/// Run one entry cycle under `threshold` on a private paused-time runtime (so a test with a real
/// clock can use it), approve the request when `approve` and there is one, and hand back the
/// trail it wrote.
pub fn run_parked(threshold: Option<AutonomyThreshold>, approve: bool) -> ParkedRun {
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async move {
                let mut rig = GatedRig::start(threshold);
                rig.script(entry_of_quantity("1"));
                rig.close(1).await;
                let record = rig.bodies("decision").remove(0);
                let pending = rig.desk.snapshot().await.unwrap().pending;
                if let (true, Some(request)) = (approve, &pending) {
                    rig.clock.advance(std::time::Duration::from_secs(30));
                    let action = actrader::approval::decision::OperatorAction {
                        decision: actrader::approval::decision::OperatorDecision::Approve,
                        session: "1f2e3d4c5b6a7988".to_owned(),
                        received_at: rig.clock_now(),
                    };
                    rig.desk.decide(request.request_id, action).await.unwrap();
                }
                let checkpoint = rig.trail_path.with_file_name("checkpoint.json");
                ParkedRun {
                    trail: rig.trail_path.clone(),
                    checkpoint,
                    record_id: record["record_id"].as_str().unwrap().to_owned(),
                    request_id: pending.map(|p| p.request_id.to_string()),
                    _dir: rig.dir,
                }
            })
    })
    .join()
    .unwrap()
}
