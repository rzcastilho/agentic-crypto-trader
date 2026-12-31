//! User Story 5 (feature 006): with a position open, a move beyond the configured threshold starts
//! exactly one event cycle that can only manage the position (FR-023, FR-026).
//!
//! Two halves, both hermetic. The Position Monitor half runs the `ExecutionTask` over the
//! `FakeExchange` with ticks the test sends and reads the triggers it emits. The cycle half runs
//! the `CycleRunner` with a `ScriptedProvider` and reads the Decision Records it writes.
mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, EventStart, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::formats::decode_decision_v4;
use actrader::audit::record::{
    AllowedOutcomes, DecisionRecordV4, NoActionReason, OriginalDecision, Outcome, Reason, Trigger,
};
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::execution::RecordRef;
use actrader::execution::executor::ExecutableAction;
use actrader::execution::task::{CycleTrigger, ExecutionReport};
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::{Gateway, GatewayConfig};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::market::MarketTick;
use actrader::market::agent_view::AgentSeries;
use actrader::market::driver::CandleClose;
use actrader::market::indicators::IndicatorValue;
use actrader::market::snapshot::{BollingerView, BookView, IndicatorSetView, MacdView};
use actrader::market::state::{MarketState, Now};
use actrader::news::NoNews;
use actrader::policy::input::OrderMethod;
use actrader::policy::risk_state::{
    Halt, HaltRule, InstanceRiskState, OpenPosition, ResumeCondition,
};
use common::execution::{ExecRig, approved_with, book, forming_candle, px};
use common::policy::{PolicyInput, T0};
use common::trail::read_lines;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::{Duration as TimeDuration, OffsetDateTime};

// ---------------------------------------------------------------------------------------------
// The Position Monitor decides when an event cycle starts
// ---------------------------------------------------------------------------------------------

fn entry() -> ExecutableAction {
    // A stop far below the entry keeps a 3.5 % fall from firing it.
    let input = PolicyInput::new().quantity("1");
    let (evaluation, approval) = approved_with(&input, |evaluation| {
        evaluation.action.method = Some(OrderMethod::Limit);
        evaluation.action.stop_price = Some(px("90"));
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

/// A rig holding 1.0 base at 100.20 with its stop (98) and target (104) resting.
async fn rig_holding_one() -> ExecRig {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let report = rig.handle.execute(entry()).await;
    assert!(matches!(report, ExecutionReport::EntryPlaced { .. }));
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    assert!(rig.handle.snapshot().await.position.is_some());
    rig
}

fn quote(bid: &str, ask: &str) -> MarketTick {
    MarketTick::Book(book(bid, ask, T0))
}

fn triggers(rig: &mut ExecRig) -> Vec<(Decimal, Decimal)> {
    let mut found = Vec::new();
    while let Ok(trigger) = rig.cycle_in.try_recv() {
        match trigger {
            CycleTrigger::Event { bid, reference, .. } => found.push((bid, reference)),
            CycleTrigger::Scheduled(_) => panic!("a tick never starts a scheduled cycle"),
        }
    }
    found
}

#[tokio::test(start_paused = true)]
async fn a_rise_beyond_the_threshold_triggers_one_event_cycle_and_the_same_move_only_once() {
    let mut rig = rig_holding_one().await;
    rig.handle.cycle_started(px("100"));
    rig.handle.cycle_ended(px("100"));

    rig.feed([quote("103.5", "103.6")]).await;
    assert_eq!(triggers(&mut rig), [(px("103.5"), px("100"))]);

    // Price stays at the new level: the reference was reset, so the same move does not repeat.
    rig.feed([quote("103.5", "103.6"), quote("103.6", "103.7")])
        .await;
    assert!(triggers(&mut rig).is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_fall_beyond_the_threshold_triggers_an_event_cycle_as_a_rise_does() {
    let mut rig = rig_holding_one().await;
    rig.handle.cycle_started(px("100.1"));
    rig.handle.cycle_ended(px("100.1"));

    rig.feed([quote("96.5", "96.6")]).await;

    assert_eq!(triggers(&mut rig), [(px("96.5"), px("100.1"))]);
    assert!(rig.handle.snapshot().await.position.is_some());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_move_inside_the_threshold_triggers_nothing() {
    let mut rig = rig_holding_one().await;
    rig.handle.cycle_started(px("100"));
    rig.handle.cycle_ended(px("100"));

    rig.feed([quote("102.9", "103")]).await;

    assert!(triggers(&mut rig).is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn without_a_position_even_a_five_percent_move_triggers_nothing() {
    let mut rig = ExecRig::start();
    rig.handle.cycle_started(px("100"));
    rig.handle.cycle_ended(px("100"));

    rig.feed([quote("105", "105.1")]).await;

    assert!(triggers(&mut rig).is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn no_trigger_is_queued_while_a_cycle_runs_and_the_end_rechecks_the_start_price() {
    let mut rig = rig_holding_one().await;
    rig.handle.cycle_started(px("100"));

    // A 3.5 % move while a cycle runs starts nothing.
    rig.feed([quote("103.5", "103.6")]).await;
    assert!(triggers(&mut rig).is_empty());

    // When the cycle ends the price is compared with the one recorded at its start: one cycle.
    rig.handle.cycle_ended(px("103.5"));
    rig.settle().await;
    assert_eq!(triggers(&mut rig), [(px("103.5"), px("100"))]);

    // A move that came back inside the threshold by the end triggers nothing.
    rig.handle.cycle_started(px("100"));
    rig.feed([quote("103.5", "103.6")]).await;
    rig.feed([quote("101", "101.1")]).await;
    rig.handle.cycle_ended(px("101"));
    rig.settle().await;
    assert!(triggers(&mut rig).is_empty());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn the_time_of_the_last_event_cycle_is_kept_in_the_paper_account_sidecar() {
    let mut rig = rig_holding_one().await;
    rig.handle.cycle_started(px("100"));
    rig.handle.cycle_ended(px("100"));
    rig.feed([quote("103.5", "103.6")]).await;
    assert_eq!(triggers(&mut rig).len(), 1);

    let file = actrader::audit::paper_account_file::read(rig.dir.path())
        .unwrap()
        .expect("the sidecar");

    assert_eq!(file.last_event_cycle_at, Some(rig.harness.clock.now()));
    rig.finish().await;
}

// ---------------------------------------------------------------------------------------------
// The cycle runner limits an event cycle, and a Halted one, to position actions
// ---------------------------------------------------------------------------------------------

fn pair() -> Pair {
    "BTC/USDT".parse().unwrap()
}

fn rules(at: OffsetDateTime) -> TradingRules {
    TradingRules {
        pair: pair(),
        price_increment: Decimal::new(1, 2),
        quantity_increment: Decimal::new(1, 3),
        min_order_size: Decimal::new(1, 3),
        max_order_size: Decimal::from(100),
        min_order_value: Decimal::from(10),
        fees: FeeSchedule {
            maker: Decimal::new(1, 3),
            taker: Decimal::new(1, 3),
            source: FeeSource::ExchangeDefaultTier,
        },
        fetched_at: at,
    }
}

fn hourly(hours: i64) -> Candle {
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
        spread: "0.0002".parse().unwrap(),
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
    let history: Vec<Candle> = (-120..0).map(hourly).collect();
    CandleClose {
        close_time: T0 + TimeDuration::hours(hours),
        view,
        series: state.audit_series(),
        candles: [(Interval::H1, AgentSeries::of(history.iter()))].into(),
    }
}

struct Cycles {
    _dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    runner: CycleRunner,
    provider: Arc<ScriptedProvider>,
    trail: std::path::PathBuf,
}

fn cycles(risk: InstanceRiskState) -> Cycles {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let ids: Arc<dyn IdGenerator> = Arc::new(SequenceIdGenerator::new());
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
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
    .with_agents(AgentTeam {
        gateway,
        news: Arc::new(NoNews),
    })
    .with_risk_state(risk);
    Cycles {
        _dir: dir,
        clock,
        runner,
        provider,
        trail,
    }
}

/// One unit held with its stop at 900 on a 1000 Instance.
fn holding() -> InstanceRiskState {
    let mut risk = InstanceRiskState::fresh(Some(px("1000")), T0);
    risk.position = Some(OpenPosition {
        quantity: px("1"),
        cost_basis: px("990"),
        stop_price: px("900"),
        ..OpenPosition::default()
    });
    risk
}

/// An Operator-resume halt, which no later assessment clears on its own.
fn halted(mut risk: InstanceRiskState) -> InstanceRiskState {
    risk.active_halts.push(Halt {
        rule: HaltRule::InstanceDailyLoss,
        measured: "3.1".to_owned(),
        limit: "3".to_owned(),
        since: T0,
        resume: ResumeCondition::Operator,
    });
    risk
}

impl Cycles {
    async fn close(&mut self, hours: i64) -> Handled {
        self.clock
            .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
        self.runner.handle_async(ready_close(hours)).await.unwrap()
    }

    /// An event cycle `minutes` after the last scheduled close, on a 3.5 % rise from 100.
    async fn event(&mut self, hours: i64, minutes: i64) -> Handled {
        let at = T0 + TimeDuration::hours(hours) + TimeDuration::minutes(minutes);
        self.clock.set_wall(at);
        let start = EventStart {
            bid: px("103.5"),
            reference: px("100"),
            at,
        };
        self.runner.handle_event_async(start).await.unwrap()
    }

    fn records(&self) -> Vec<DecisionRecordV4> {
        read_lines(&self.trail)
            .iter()
            .map(|line| {
                let envelope = Envelope::parse(line).unwrap();
                assert!(envelope.hash_matches());
                decode_decision_v4(&envelope).unwrap()
            })
            .collect()
    }

    /// A cycle whose Strategist answers `strategist`; the Risk Manager is never reached.
    fn script(&self, strategist: Value) {
        let market = json!({"view":"bullish","confidence":"medium","trend":"up",
            "momentum":"rising","volatility_regime":"normal",
            "key_levels":[{"kind":"support","price":"99.5"}],"invalidation":"close below 99.5",
            "evidence":[{"key":"book.best_ask","value":"100.12"}],"reasoning":"market"});
        let news = json!({"view":"no_data","confidence":"low","events":[],
            "source_reliability":"n/a","invalidation":"a headline","evidence":[],
            "reasoning":"news"});
        self.provider
            .push(AgentRole::MarketAnalyst, Step::respond(market));
        self.provider
            .push(AgentRole::NewsAnalyst, Step::respond(news));
        self.provider
            .push(AgentRole::Strategist, Step::respond(strategist));
    }
}

fn entry_decision() -> Value {
    json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
           "reasoning":"strategist reasoning","proposal":{
           "side":"buy","entry_method":"limit","reference_price":"100.12","tolerance":"0.005",
           "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
           "rationale":"trend","evidence":[{"key":"book.best_ask","value":"100.12"}],
           "requested_quantity":null}})
}

fn hold_decision() -> Value {
    json!({"decision":"position_action","reason":null,"proposal":null,
           "action":{"kind":"hold","new_stop":null,"quantity":null},
           "invalidation":"n/a","reasoning":"manage the position"})
}

#[tokio::test]
async fn an_entry_in_an_event_cycle_is_discarded_and_recorded_with_no_order() {
    let mut cycles = cycles(holding());
    cycles.script(hold_decision());
    cycles.close(1).await;
    cycles.script(entry_decision());

    let handled = cycles.event(1, 10).await;

    assert!(matches!(
        handled,
        Handled::Recorded {
            outcome: Outcome::NoAction,
            ..
        }
    ));
    let records = cycles.records();
    assert_eq!(records.len(), 2);
    let event = &records[1];
    assert_eq!(event.base.base.trigger, Trigger::Event);
    assert_eq!(event.event_reference_bid, Some(px("100")));
    assert_eq!(event.allowed_outcomes, AllowedOutcomes::PositionActionsOnly);
    let discard = event.discard.as_ref().expect("the entry is recorded");
    assert_eq!(discard.reason, "entries_not_permitted_in_event_cycle");
    assert_eq!(discard.original_decision, OriginalDecision::Entry);
    let reason = event.base.base.outcome_reason.as_ref().unwrap().reason;
    assert_eq!(
        reason,
        Reason::NoAction(NoActionReason::EntryNotPermittedInEventCycle)
    );
    assert!(event.base.policy_evaluations.is_empty(), "no policy run");
    assert!(cycles.runner.approval().is_none(), "nothing to execute");
}

#[tokio::test]
async fn an_event_cycle_may_hold_and_a_scheduled_cycle_keeps_its_own_record() {
    let mut cycles = cycles(holding());
    cycles.script(hold_decision());
    cycles.close(1).await;
    cycles.script(hold_decision());
    cycles.event(1, 10).await;
    cycles.script(hold_decision());

    let next = cycles.close(2).await;

    assert!(matches!(next, Handled::Recorded { .. }));
    let records = cycles.records();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0].base.base.trigger, Trigger::Scheduled);
    assert_eq!(records[0].allowed_outcomes, AllowedOutcomes::All);
    assert_eq!(records[1].base.base.trigger, Trigger::Event);
    assert_eq!(records[1].discard, None);
    assert_eq!(records[2].base.base.trigger, Trigger::Scheduled);
    let times: Vec<_> = records
        .iter()
        .map(|r| r.base.base.candle_close_time)
        .collect();
    assert!(times.windows(2).all(|pair| pair[0] < pair[1]), "{times:?}");
}

#[tokio::test]
async fn an_event_cycle_before_any_close_or_with_no_position_does_not_run() {
    let mut first = cycles(holding());
    assert!(matches!(first.event(1, 10).await, Handled::Ignored));
    assert!(first.records().is_empty());

    let mut flat = cycles(InstanceRiskState::fresh(Some(px("1000")), T0));
    flat.script(hold_decision());
    flat.close(1).await;
    assert!(matches!(flat.event(1, 10).await, Handled::Ignored));
    assert_eq!(flat.records().len(), 1);
}

#[tokio::test]
async fn a_halted_instance_with_a_position_runs_cycles_limited_to_position_actions() {
    let mut cycles = cycles(halted(holding()));
    cycles.script(entry_decision());

    let handled = cycles.close(1).await;

    assert!(matches!(handled, Handled::Recorded { .. }));
    let records = cycles.records();
    let record = records.last().unwrap();
    assert_eq!(record.base.base.trigger, Trigger::Scheduled);
    assert_eq!(
        record.allowed_outcomes,
        AllowedOutcomes::PositionActionsOnly
    );
    let discard = record.discard.as_ref().expect("the entry is recorded");
    assert_eq!(discard.reason, "entries_not_permitted_while_halted");
    assert_eq!(discard.original_decision, OriginalDecision::Entry);
    assert!(cycles.runner.approval().is_none());
}

#[tokio::test]
async fn a_halted_instance_without_a_position_runs_no_cycle() {
    let mut cycles = cycles(halted(InstanceRiskState::fresh(Some(px("1000")), T0)));

    assert!(matches!(cycles.close(1).await, Handled::Ignored));
    assert!(cycles.records().is_empty());
}
