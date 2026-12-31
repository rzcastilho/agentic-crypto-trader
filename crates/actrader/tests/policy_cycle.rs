//! US1 (005): an entry proposal is checked rule by rule inside the cycle, the evaluation is stored
//! in one v3 Decision Record, and an approval exists only once that record is durable (FR-001,
//! FR-009). Hermetic: `ScriptedProvider`, `ManualClock`, `SequenceIdGenerator`, tempdir trail.

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::formats::decode_decision_v3;
use actrader::audit::record::{DecisionRecordV3, NO_POLICY_EVALUATION, Outcome};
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
use actrader::policy::rules::RuleId;
use actrader::policy::{ResultKind, Verdict};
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
            .map(|line| {
                let envelope = Envelope::parse(line).unwrap();
                assert!(envelope.hash_matches());
                assert_eq!(envelope.v, 10);
                decode_decision_v3(&envelope).unwrap()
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

fn entry_with_stop(stop: &str) -> Value {
    let mut value = entry();
    value["proposal"]["stop_price"] = json!(stop);
    value
}

fn entry() -> Value {
    json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
           "reasoning":"strategist reasoning","proposal":{
           "side":"buy","entry_method":"limit","reference_price":"100.12","tolerance":"0.005",
           "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
           "rationale":"trend","evidence":[{"key":"book.best_ask","value":"100.12"}],
           "requested_quantity":null}})
}

fn declines() -> Value {
    json!({"decision":"no_action","reason":"no edge","proposal":null,"action":null,
           "invalidation":"a breakout","reasoning":"flat"})
}

fn verdict(kind: &str) -> Value {
    json!({"verdict":kind,"quantity":null,"reasons":["fine"],"concerns":[],
           "invalidation":"a gap","reasoning":"risk reasoning"})
}

fn happy(rig: &Rig, strategist: Value) {
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, strategist);
    rig.script(AgentRole::RiskManager, verdict("approve"));
}

fn failed_rules(record: &DecisionRecordV3) -> Vec<RuleId> {
    record.policy_evaluations[0]
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .map(|r| r.rule)
        .collect()
}

#[tokio::test]
async fn an_entry_inside_every_limit_is_stored_approved_and_then_approved_for_this_cycle() {
    let mut rig = rig();
    happy(&rig, entry());
    assert!(matches!(
        rig.close(1).await,
        Handled::Recorded {
            outcome: Outcome::EntryProposed,
            ..
        }
    ));
    let records = rig.records();
    assert_eq!(records.len(), 1, "one decision per close");
    let record = &records[0];
    assert!(!record.base.pending_policy);
    assert_eq!(record.policy_note, None);
    assert_eq!(record.policy_evaluations.len(), 1);
    let evaluation = &record.policy_evaluations[0];
    assert_eq!(evaluation.verdict, Verdict::Approved, "{evaluation:#?}");
    assert!(
        evaluation
            .results
            .iter()
            .all(|r| r.result == ResultKind::Pass)
    );
    assert_eq!(evaluation.cycle_id, *record.base.record_id.as_uuid());
    assert!(record.risk_state.is_some());

    // The approval exists, bound to this cycle and this action.
    let approval = rig.runner.approval().expect("an approval was issued");
    assert_eq!(approval.cycle_id(), evaluation.cycle_id);
    assert_eq!(approval.action_digest(), evaluation.action_digest);
    assert_eq!(
        approval.accepts(&evaluation.action, evaluation.cycle_id),
        Ok(())
    );

    // The next candle close ends it.
    happy(&rig, declines());
    rig.close(2).await;
    assert!(rig.runner.approval().is_none());
}

#[tokio::test]
async fn a_stop_at_point_three_atr_is_rejected_with_the_stop_distance_explanation() {
    let mut rig = rig();
    // ATR14 is 3, so a stop 0.9 below the best ask (100.12) is 0.3 ATR away.
    happy(&rig, entry_with_stop("99.22"));
    rig.close(1).await;
    let records = rig.records();
    let record = &records[0];
    assert_eq!(record.base.outcome, Outcome::EntryProposed);
    let evaluation = &record.policy_evaluations[0];
    assert_eq!(evaluation.verdict, Verdict::Rejected, "{evaluation:#?}");
    assert_eq!(failed_rules(record), [RuleId::StopDistance]);
    let result = evaluation
        .results
        .iter()
        .find(|r| r.rule == RuleId::StopDistance)
        .unwrap();
    assert_eq!(result.measured["stop_distance_atr"], "0.3");
    assert_eq!(result.limit, "0.5–4");
    assert!(result.explanation.contains("stop-distance"));
    assert!(
        rig.runner.approval().is_none(),
        "a rejected action has no approval"
    );
}

#[tokio::test]
async fn outcomes_with_nothing_to_act_on_carry_the_note() {
    let mut rig = rig();
    rig.script(AgentRole::MarketAnalyst, market("neutral"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, declines());
    rig.close(1).await;
    let records = rig.records();
    assert_eq!(records[0].base.outcome, Outcome::NoAction);
    assert!(records[0].policy_evaluations.is_empty());
    assert_eq!(
        records[0].policy_note.as_deref(),
        Some(NO_POLICY_EVALUATION)
    );
    assert_eq!(
        NO_POLICY_EVALUATION,
        "no policy evaluation: nothing to act on"
    );
}

#[tokio::test]
async fn no_approval_exists_when_the_decision_record_cannot_be_appended() {
    let switch = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut rig = rig_with(Arc::new(NoNews), Some(switch));
    happy(&rig, entry());
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::milliseconds(200));
    let result = rig.runner.handle_async(ready_close(1)).await;
    assert!(result.is_err(), "the append failed");
    assert!(rig.runner.approval().is_none());
    assert!(rig.runner.is_halted());
}

/// Three cycles in which the provider is unreachable, one close each, starting at close `from`.
async fn abandon(rig: &mut Rig, from: i64, count: i64) {
    for hours in from..from + count {
        for role in [AgentRole::MarketAnalyst, AgentRole::NewsAnalyst] {
            rig.provider.push(role, Step::Transport);
            rig.provider.push(role, Step::Transport);
        }
        rig.close(hours).await;
    }
}

#[tokio::test]
async fn three_abandoned_cycles_reject_the_next_entry_for_the_ai_failure_streak() {
    let mut rig = rig();
    abandon(&mut rig, 1, 3).await;
    assert_eq!(rig.runner.risk_state().ai_failure_streak, 3);
    happy(&rig, entry());
    rig.close(4).await;
    let records = rig.records();
    assert_eq!(records.len(), 4);
    let record = &records[3];
    assert_eq!(record.base.outcome, Outcome::EntryProposed);
    assert_eq!(failed_rules(record), [RuleId::AiHealthy]);
    assert_eq!(
        record.policy_evaluations[0].verdict,
        Verdict::Rejected,
        "{:#?}",
        record.policy_evaluations[0]
    );
    assert!(rig.runner.approval().is_none());
    // The normal outcome reset the streak after its own evaluation.
    assert_eq!(rig.runner.risk_state().ai_failure_streak, 0);
}

#[tokio::test]
async fn two_abandoned_cycles_do_not_reject_the_next_entry() {
    let mut rig = rig();
    abandon(&mut rig, 1, 2).await;
    assert_eq!(rig.runner.risk_state().ai_failure_streak, 2);
    happy(&rig, entry());
    rig.close(3).await;
    let record = &rig.records()[2];
    assert_eq!(
        record.policy_evaluations[0].verdict,
        Verdict::Approved,
        "{:#?}",
        record.policy_evaluations[0]
    );
    assert!(rig.runner.approval().is_some());
}

#[tokio::test]
async fn a_skipped_cycle_neither_counts_nor_resets_the_streak() {
    let mut rig = rig();
    abandon(&mut rig, 1, 2).await;
    // A close learned five minutes late is skipped: the streak stays at two.
    rig.clock
        .set_wall(T0 + TimeDuration::hours(3) + TimeDuration::minutes(5));
    rig.runner.handle_async(ready_close(3)).await.unwrap();
    let records = rig.records();
    assert_eq!(records[2].base.outcome, Outcome::Skipped);
    assert_eq!(rig.runner.risk_state().ai_failure_streak, 2);
    // One more failure makes three, and the next entry is rejected.
    abandon(&mut rig, 4, 1).await;
    assert_eq!(rig.runner.risk_state().ai_failure_streak, 3);
    happy(&rig, entry());
    rig.close(5).await;
    let record = rig.records().pop().unwrap();
    assert_eq!(failed_rules(&record), [RuleId::AiHealthy]);
}

#[tokio::test]
async fn a_normal_outcome_resets_the_streak() {
    let mut rig = rig();
    abandon(&mut rig, 1, 2).await;
    rig.script(AgentRole::MarketAnalyst, market("neutral"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, declines());
    rig.close(3).await;
    assert_eq!(rig.runner.risk_state().ai_failure_streak, 0);
    abandon(&mut rig, 4, 2).await;
    happy(&rig, entry());
    rig.close(6).await;
    let record = rig.records().pop().unwrap();
    assert_eq!(record.policy_evaluations[0].verdict, Verdict::Approved);
}

#[tokio::test]
async fn an_unwritable_record_store_issues_no_approval_and_records_nothing_further() {
    let switch = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut rig = rig_with(Arc::new(NoNews), Some(switch));
    happy(&rig, entry());
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::milliseconds(200));
    assert!(rig.runner.handle_async(ready_close(1)).await.is_err());
    assert!(rig.runner.approval().is_none());
    assert!(rig.runner.is_halted());
    // The halted writer takes no further decision, so nothing can be approved on a later close.
    happy(&rig, entry());
    assert!(matches!(rig.close(2).await, Handled::Ignored));
    assert!(rig.runner.approval().is_none());
    assert!(read_lines(&rig.trail).is_empty());
}
