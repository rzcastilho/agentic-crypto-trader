//! US3 (005): activity and loss limits stop entries and the Operator sees the halt. Cycle tests
//! with a held position: loss halts, the daily reset, the drawdown halt across midnight, resume,
//! an unrecordable halt, and the sidecar. Hermetic: `ScriptedProvider`, `ManualClock`,
//! `SequenceIdGenerator`, tempdir trail (FR-029, FR-030, FR-038, FR-039, SC-003, SC-007, SC-008).

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::formats::decode_decision_v3;
use actrader::audit::record::DecisionRecordV3;
use actrader::audit::trail::TrailWriter;
use actrader::clock::ManualClock;
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::{Gateway, GatewayConfig};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::market::agent_view::AgentSeries;
use actrader::market::driver::CandleClose;
use actrader::market::indicators::IndicatorValue;
use actrader::market::snapshot::{BollingerView, BookView, IndicatorSetView, MacdView};
use actrader::market::state::{MarketState, Now};
use actrader::news::NoNews;
use actrader::policy::ResultKind;
use actrader::policy::rules::RuleId;
use rust_decimal::Decimal;
use serde_json::{Value, json};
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

/// A close the cycle may decide on: warm, fresh, with a book and 120 candles.
fn ready_close(hours: i64) -> CandleClose {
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
        bid: "100.10".parse().unwrap(),
        ask: "100.12".parse().unwrap(),
        spread: "0.02".parse().unwrap(),
    });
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

use actrader::clock::Clock;

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    runner: CycleRunner,
    provider: Arc<ScriptedProvider>,
    trail: std::path::PathBuf,
}

fn rig_with(
    news: Arc<dyn actrader::news::NewsSource>,
    failing: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let ids: Arc<dyn IdGenerator> = Arc::new(SequenceIdGenerator::new());
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
    let writer = match &failing {
        Some(switch) => writer.with_failing_sink(switch.clone(), std::io::ErrorKind::Other),
        None => writer,
    };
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
        ids,
        &config,
        SharedAudit::default(),
    )
    .with_agents(AgentTeam { gateway, news });
    Rig {
        _dir: dir,
        clock,
        runner,
        provider,
        trail,
    }
}

fn rig() -> Rig {
    rig_with(Arc::new(NoNews), None)
}

impl Rig {
    async fn close(&mut self, hours: i64) -> Handled {
        self.clock
            .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
        self.runner.handle_async(ready_close(hours)).await.unwrap()
    }

    fn records(&self) -> Vec<DecisionRecordV3> {
        read_lines(&self.trail)
            .iter()
            .filter_map(|line| {
                let envelope = Envelope::parse(line).unwrap();
                assert!(envelope.hash_matches());
                (envelope.kind != actrader::audit::envelope::EntryKind::RiskEvent).then(|| {
                    assert_eq!(envelope.v, 10);
                    decode_decision_v3(&envelope).unwrap()
                })
            })
            .collect()
    }

    fn script(&self, role: AgentRole, value: Value) {
        self.provider.push(role, Step::respond(value));
    }
}

fn market(view: &str) -> Value {
    json!({"view":view,"confidence":"medium","trend":"up","momentum":"rising",
           "volatility_regime":"normal","key_levels":[{"kind":"support","price":"99.5"}],
           "invalidation":"close below 99.5",
           "evidence":[{"key":"book.best_ask","value":"100.12"}],"reasoning":"market reasoning"})
}

fn news(view: &str) -> Value {
    json!({"view":view,"confidence":"low","events":[],"source_reliability":"n/a",
           "invalidation":"a headline","evidence":[],"reasoning":"news reasoning"})
}

#[allow(dead_code)]
fn failed_rules(record: &DecisionRecordV3) -> Vec<RuleId> {
    record.policy_evaluations[0]
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .map(|r| r.rule)
        .collect()
}

// ---- helpers for the halt tests -------------------------------------------------------------

use std::sync::Mutex;

use actrader::audit::cycle::Lifecycle;
use actrader::audit::envelope::EntryKind;
use actrader::audit::record::RiskEventEntry;
use actrader::audit::risk_state_file;
use actrader::policy::input::{EvaluationInput, Phase};
use actrader::policy::risk_state::RiskEventKind as Kind;
use actrader::policy::risk_state::{
    HaltRule, InstanceRiskState, OpenPosition, PeakChoice, ResumeCondition,
};
use actrader::policy::{Verdict as V, evaluate};

/// Records what the runner tells the Instance's lifecycle.
#[derive(Default)]
struct Recording(Mutex<Vec<String>>);

impl Recording {
    fn calls(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl Lifecycle for Recording {
    fn policy_halted(&self, reason: &str) {
        self.0.lock().unwrap().push(format!("halted: {reason}"));
    }
    fn policy_resumed(&self, reason: &str) {
        self.0.lock().unwrap().push(format!("resumed: {reason}"));
    }
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

/// The close the rig's candles end on: every `ready_close` marks the position at 999.
const MARK: &str = "999";

/// One unit held with its stop at 900, bought for `cost`, on a 1000 Instance that started the day
/// at T0 with a peak of `peak`.
fn holding(cost: &str, peak: &str) -> InstanceRiskState {
    let mut risk = InstanceRiskState::fresh(Some(dec("1000")), T0);
    risk.position = Some(OpenPosition {
        quantity: dec("1"),
        cost_basis: dec(cost),
        stop_price: dec("900"),
        ..OpenPosition::default()
    });
    risk.peak_equity = dec(peak);
    risk
}

/// 999 − 1030 = −31: a 3.1 % loss on 1000, inside the 8 % drawdown limit.
fn losing_3_1_percent() -> InstanceRiskState {
    holding("1030", "1000")
}

/// Equity 1000 on a peak of 1100: a 9.1 % drawdown with no loss today.
fn drawn_down() -> InstanceRiskState {
    holding(MARK, "1100")
}

fn hold() -> Value {
    json!({"decision":"position_action","reason":null,"proposal":null,
           "action":{"kind":"hold","new_stop":null,"quantity":null},
           "invalidation":"n/a","reasoning":"manage the position"})
}

impl Rig {
    fn with_risk(mut self, risk: InstanceRiskState) -> Self {
        self.runner = self.runner.with_risk_state(risk);
        self
    }

    fn with_lifecycle(mut self) -> (Self, Arc<Recording>) {
        let lifecycle = Arc::new(Recording::default());
        self.runner = self.runner.with_lifecycle(lifecycle.clone());
        (self, lifecycle)
    }

    /// Script a cycle that looks at the held position and holds.
    fn script_hold(&self) {
        self.script(AgentRole::MarketAnalyst, market("bullish"));
        self.script(AgentRole::NewsAnalyst, news("no_data"));
        self.script(AgentRole::Strategist, hold());
    }

    fn records_dir(&self) -> &std::path::Path {
        self.trail.parent().unwrap()
    }

    fn risk_events(&self) -> Vec<RiskEventEntry> {
        read_lines(&self.trail)
            .iter()
            .filter_map(|line| {
                let envelope = Envelope::parse(line).unwrap();
                (envelope.kind == EntryKind::RiskEvent)
                    .then(|| serde_json::from_str(envelope.entry_bytes()).unwrap())
            })
            .collect()
    }
}

fn kinds(events: &[RiskEventEntry]) -> Vec<Kind> {
    events.iter().map(|e| e.event).collect()
}

// ---- first group: the sidecar ---------------------------------------------------------------

#[tokio::test]
async fn the_risk_state_is_written_beside_the_trail_and_read_back_by_a_new_runner() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut rig = rig().with_risk(losing_3_1_percent());
    rig.script_hold();
    rig.close(1).await;
    let on_file = risk_state_file::read(rig.records_dir()).unwrap().unwrap();
    assert_eq!(&on_file, rig.runner.risk_state());
    assert_eq!(on_file.active_halts.len(), 1);
    let mode = std::fs::metadata(risk_state_file::file(rig.records_dir()))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // A runner started over the same directory finds the halt again.
    let dir = rig.records_dir().to_path_buf();
    let Rig {
        runner,
        clock,
        _dir,
        ..
    } = rig;
    drop(runner);
    let writer = TrailWriter::open(
        &dir.join("trail.jsonl"),
        &dir.join("checkpoint.json"),
        clock.clone(),
    )
    .unwrap();
    let ids: Arc<dyn IdGenerator> = Arc::new(SequenceIdGenerator::new());
    let again = CycleRunner::new(
        ids.next_id(),
        writer,
        clock,
        ids,
        &ResolvedConfig::with_defaults(pair(), Interval::H1),
        SharedAudit::default(),
    );
    assert_eq!(again.risk_state().active_halts, on_file.active_halts);
}

// ---- second group: halts in the cycle -------------------------------------------------------

#[tokio::test]
async fn a_daily_loss_at_the_close_halts_cancels_the_pending_entry_and_leaves_the_stop() {
    let mut risk = losing_3_1_percent();
    risk.pending_entry = true;
    let (mut rig, lifecycle) = rig().with_risk(risk).with_lifecycle();
    rig.script_hold();
    assert!(matches!(rig.close(1).await, Handled::Recorded { .. }));
    let events = rig.risk_events();
    assert_eq!(
        kinds(&events),
        [Kind::HaltTripped, Kind::PendingEntryCancelled]
    );
    let tripped = &events[0];
    assert_eq!(tripped.rule, Some(HaltRule::InstanceDailyLoss));
    assert_eq!(tripped.measured.as_deref(), Some("3.1"));
    assert_eq!(tripped.limit.as_deref(), Some("3"));
    assert_eq!(tripped.resume, Some(ResumeCondition::DailyReset));
    assert_eq!(
        (tripped.state_before.as_str(), tripped.state_after.as_str()),
        ("Running", "Halted")
    );
    let state = rig.runner.risk_state();
    assert!(!state.pending_entry);
    assert_eq!(state.position.as_ref().unwrap().stop_price, dec("900"));
    let calls = lifecycle.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("halted: entries halted: instance-daily-loss measured 3.1"));
    // The record carries the halt, and the decision is still written while a position is held.
    let records = rig.records();
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].risk_state.as_ref().unwrap().active_halts.len(),
        1
    );
}

#[tokio::test]
async fn crossing_midnight_clears_the_daily_halt_and_resets_the_day() {
    let (mut rig, lifecycle) = rig().with_risk(losing_3_1_percent()).with_lifecycle();
    rig.script_hold();
    rig.close(1).await;
    rig.script_hold();
    // 2026-12-21 00:00 UTC.
    rig.close(8).await;
    let events = rig.risk_events();
    assert_eq!(
        kinds(&events),
        [Kind::HaltTripped, Kind::HaltCleared, Kind::DailyReset]
    );
    let state = rig.runner.risk_state();
    assert!(state.active_halts.is_empty());
    assert_eq!(state.entries_today, 0);
    let calls = lifecycle.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[1].starts_with("resumed:"), "{calls:?}");
    assert_eq!(events[2].state_after, "Running");
}

#[tokio::test]
async fn a_drawdown_halt_survives_midnight_and_the_instance_stays_halted() {
    let (mut rig, lifecycle) = rig().with_risk(drawn_down()).with_lifecycle();
    rig.script_hold();
    rig.close(1).await;
    let events = rig.risk_events();
    assert_eq!(kinds(&events), [Kind::HaltTripped]);
    assert_eq!(events[0].rule, Some(HaltRule::InstanceDrawdown));
    assert_eq!(events[0].resume, Some(ResumeCondition::Operator));
    rig.script_hold();
    rig.close(8).await;
    assert_eq!(
        kinds(&rig.risk_events()),
        [Kind::HaltTripped, Kind::DailyReset]
    );
    assert_eq!(rig.runner.risk_state().active_halts.len(), 1);
    assert_eq!(lifecycle.calls().len(), 1, "no resume was reported");
}

#[tokio::test]
async fn a_halted_instance_with_a_position_runs_cycles_and_the_entry_fails_no_active_halt() {
    let mut rig = rig().with_risk(drawn_down());
    rig.script_hold();
    rig.close(1).await;
    let input = EvaluationInput {
        cycle_id: uuid::Uuid::nil(),
        phase: Phase::Initial,
        evaluated_at: T0,
        action: common::policy::PolicyInput::new().build().action,
        limits: actrader::policy::input::PolicyLimits::from_resolved(
            &ResolvedConfig::with_defaults(pair(), Interval::H1),
        ),
        rules: common::policy::default_rules(),
        health: common::policy::healthy(),
        risk: rig.runner.risk_state().clone(),
        interval: Interval::H1,
    };
    let evaluation = evaluate(&input);
    assert_eq!(evaluation.verdict, V::Rejected);
    assert!(
        evaluation
            .results
            .iter()
            .any(|r| r.rule == RuleId::NoActiveHalt && r.result == ResultKind::Fail)
    );
}

#[tokio::test]
async fn a_halted_instance_without_a_position_runs_no_cycle_and_writes_no_decision() {
    let mut risk = drawn_down();
    risk.position = None;
    risk.peak_equity = dec("1000");
    risk.realized_today = dec("-90");
    let mut rig = rig().with_risk(risk);
    // Nothing is scripted: a cycle that ran would find no agent output.
    assert_eq!(rig.close(1).await, Handled::Ignored);
    assert!(rig.records().is_empty());
    assert!(rig.runner.risk_state().is_halted());
    assert!(rig.runner.approval().is_none());
}

#[tokio::test]
async fn the_audit_write_halt_is_never_cleared_by_reset_or_resume() {
    let switch = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (rig, lifecycle) = rig_with(Arc::new(NoNews), Some(switch.clone()))
        .with_risk(drawn_down())
        .with_lifecycle();
    let mut rig = rig;
    switch.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.script_hold();
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::milliseconds(200));
    assert!(rig.runner.handle_async(ready_close(1)).await.is_err());
    assert!(rig.runner.is_halted());
    switch.store(false, std::sync::atomic::Ordering::SeqCst);
    let before = lifecycle.calls();
    rig.runner.resume(PeakChoice::Reset).unwrap();
    assert!(
        rig.runner.is_halted(),
        "resume does not clear the audit halt"
    );
    assert_eq!(lifecycle.calls(), before, "no state change was asked for");
    assert!(rig.runner.risk_state().is_halted());
}

// ---- third group: resume --------------------------------------------------------------------

#[tokio::test]
async fn a_resume_after_a_drawdown_halt_records_the_operator_action_and_runs_again() {
    // A kept peak is only accepted once the drawdown is back under the limit (feature 010,
    // `control_resume_drawdown.rs`); here equity is still 9.1 % under the peak.
    for (choice, peak) in [(PeakChoice::Reset, "reset")] {
        let (mut rig, lifecycle) = rig().with_risk(drawn_down()).with_lifecycle();
        rig.script_hold();
        rig.close(1).await;
        rig.runner.resume(choice).unwrap();
        let events = rig.risk_events();
        assert_eq!(
            kinds(&events),
            [Kind::HaltTripped, Kind::OperatorResume],
            "{peak}"
        );
        let resume = &events[1];
        let action = resume.operator_action.as_ref().unwrap();
        assert_eq!(action.origin, "command_line");
        assert!(action.acknowledged);
        assert_eq!(action.peak, choice);
        assert_eq!(
            (resume.state_before.as_str(), resume.state_after.as_str()),
            ("Halted", "Running")
        );
        assert!(rig.runner.risk_state().active_halts.is_empty());
        let calls = lifecycle.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[1].starts_with("resumed:"));
    }
}

#[tokio::test]
async fn a_keep_peak_resume_beyond_the_limit_is_refused_not_accepted_and_retripped() {
    let (mut rig, lifecycle) = rig().with_risk(drawn_down()).with_lifecycle();
    rig.script_hold();
    rig.close(1).await;
    rig.runner.resume(PeakChoice::Keep).unwrap();
    assert_eq!(
        kinds(&rig.risk_events()),
        [Kind::HaltTripped, Kind::ResumeRefused]
    );
    assert_eq!(rig.runner.risk_state().active_halts.len(), 1);
    assert_eq!(lifecycle.calls().len(), 1, "no resume was reported");
}

#[tokio::test]
async fn a_resume_with_no_drawdown_halt_is_refused_and_changes_nothing() {
    // A daily-loss halt only: resume does not clear it.
    let (mut rig, lifecycle) = rig().with_risk(losing_3_1_percent()).with_lifecycle();
    rig.script_hold();
    rig.close(1).await;
    rig.runner.resume(PeakChoice::Reset).unwrap();
    assert_eq!(
        kinds(&rig.risk_events()),
        [Kind::HaltTripped, Kind::ResumeRefused]
    );
    assert_eq!(rig.runner.risk_state().active_halts.len(), 1);
    assert_eq!(lifecycle.calls().len(), 1);
}

#[test]
fn the_store_carries_a_resume_request_to_the_owner_and_clears_it() {
    use actrader::domain::state::InstanceState;
    use actrader::paths::Paths;
    use actrader::store::{OwnedInstance, Store};
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(home.path());
    let clock = Arc::new(ManualClock::new(T0));
    let ids = SequenceIdGenerator::new();
    let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    let owned = OwnedInstance::create(&paths, clock.clone(), &ids, &config, None).unwrap();
    owned
        .persist_transition(InstanceState::Running, "startup complete")
        .unwrap();
    assert_eq!(owned.resume_request(), None);
    let store = Store::new(paths.clone(), clock);
    assert!(
        store
            .request_resume(&owned.snapshot(), PeakChoice::Keep)
            .unwrap()
    );
    let request = owned.resume_request().expect("a request is on file");
    assert_eq!(request.peak, PeakChoice::Keep);
    assert!(request.acknowledged);
    owned.clear_resume_request();
    assert_eq!(owned.resume_request(), None);
}

// ---- fourth group: a halt that cannot be recorded -------------------------------------------

#[tokio::test]
async fn a_halt_that_cannot_be_recorded_is_still_effective_and_surfaced() {
    let switch = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut rig = rig_with(Arc::new(NoNews), Some(switch)).with_risk(losing_3_1_percent());
    rig.script_hold();
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::milliseconds(200));
    let error = rig
        .runner
        .handle_async(ready_close(1))
        .await
        .expect_err("the append fails, so the failure is returned for the Instance to surface");
    assert!(!error.halt_reason().is_empty());
    // The halt is effective in memory, nothing was approved, and the stop is untouched.
    assert!(rig.runner.is_halted());
    let state = rig.runner.risk_state();
    assert_eq!(state.active_halts.len(), 1);
    assert_eq!(state.active_halts[0].rule, HaltRule::InstanceDailyLoss);
    assert_eq!(state.position.as_ref().unwrap().stop_price, dec("900"));
    assert!(rig.runner.approval().is_none());
    let mut input = common::policy::PolicyInput::new().build();
    input.risk = state.clone();
    let evaluation = evaluate(&input);
    assert_eq!(evaluation.verdict, V::Rejected);
    assert!(
        evaluation
            .results
            .iter()
            .any(|r| r.rule == RuleId::NoActiveHalt && r.result == ResultKind::Fail)
    );
}
