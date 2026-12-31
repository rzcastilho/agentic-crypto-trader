//! US3 (012): when a usage record cannot be written no further agent is invoked for an entry,
//! the position is still looked after, and the Operator is told what happened, what the system
//! did, and what to do (QS23, FR-028). Hermetic: a failing trail sink, scripted provider, manual
//! clock.

mod common;

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, SharedAudit, USAGE_UNWRITABLE_MESSAGE};
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::decode_decision_v4;
use actrader::audit::record::{DecisionRecordV4, Outcome, SkipReason};
use actrader::audit::spend_entry::CycleMode;
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::config::{ResolvedConfig, Source, Sourced};
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::{Gateway, GatewayConfig};
use actrader::market::agent_view::AgentSeries;
use actrader::market::driver::CandleClose;
use actrader::market::snapshot::BookView;
use actrader::market::state::{MarketState, Now};
use actrader::policy::risk_state::{InstanceRiskState, OpenPosition};
use actrader::spend::StartPlan;
use common::spend::price_table;
use common::trail::read_lines;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::macros::datetime;

const T0: OffsetDateTime = datetime!(2026-12-20 20:00:00 UTC);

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

fn ready_close(close_time: OffsetDateTime, clock: &dyn Clock) -> CandleClose {
    let state = MarketState::new(Exchange::Binance, pair(), Interval::H1, rules(clock.now()));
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
    let history: Vec<Candle> = (1..=120)
        .rev()
        .map(|back| {
            let close = close_time - time::Duration::hours(back);
            let price = Decimal::from(1000 - back);
            Candle::new(RawCandle {
                interval: Interval::H1,
                open_time: close - time::Duration::hours(1),
                close_time: close,
                open: price,
                high: price + Decimal::ONE,
                low: price - Decimal::ONE,
                close: price,
                volume: Decimal::from(10),
                closed: true,
            })
            .unwrap()
        })
        .collect();
    CandleClose {
        close_time,
        view,
        series: state.audit_series(),
        candles: [(Interval::H1, AgentSeries::of(history.iter()))].into(),
    }
}

fn market() -> Value {
    json!({"view":"bullish","confidence":"medium","trend":"up","momentum":"rising",
           "volatility_regime":"normal","key_levels":[{"kind":"support","price":"99.5"}],
           "invalidation":"close below 99.5",
           "evidence":[{"key":"book.best_ask","value":"100.12"}],"reasoning":"market reasoning"})
}

fn news() -> Value {
    json!({"view":"no_data","confidence":"low","events":[],"source_reliability":"n/a",
           "invalidation":"a headline","evidence":[],"reasoning":"news reasoning"})
}

fn hold() -> Value {
    json!({"decision":"position_action","reason":null,"proposal":null,
           "action":{"kind":"hold","new_stop":null,"quantity":null},
           "invalidation":"n/a","reasoning":"manage the position"})
}

fn holding() -> InstanceRiskState {
    let mut risk = InstanceRiskState::fresh(Some(Decimal::from(1000)), T0);
    risk.position = Some(OpenPosition {
        quantity: Decimal::ONE,
        cost_basis: Decimal::from(990),
        stop_price: Decimal::from(900),
        ..OpenPosition::default()
    });
    risk
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    runner: CycleRunner,
    provider: Arc<ScriptedProvider>,
    trail: std::path::PathBuf,
}

/// A runner with a cap of 3.00 and a trail whose writes fail while `fail` is on.
fn rig(position: bool, blocked: bool, fail: Arc<AtomicBool>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let ids: Arc<dyn actrader::ids::IdGenerator> =
        Arc::new(actrader::ids::SequenceIdGenerator::new());
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone())
        .unwrap()
        .with_failing_sink(fail, io::ErrorKind::StorageFull);
    let provider = Arc::new(ScriptedProvider::new());
    let gateway = Arc::new(Gateway::new(
        provider.clone(),
        clock.clone(),
        GatewayConfig {
            prices: price_table(),
            ..GatewayConfig::default()
        },
    ));
    let mut config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    config.ai.daily_spend_cap = Some(Sourced::new(Decimal::from(3), Source::CommandLine));
    let plan = StartPlan::build(&config, &[]);
    let mut runner = CycleRunner::new(
        ids.next_id(),
        writer,
        clock.clone(),
        ids,
        &config,
        SharedAudit::default(),
    )
    .with_agents(AgentTeam {
        gateway,
        news: Arc::new(actrader::news::NoNews),
    })
    .with_spend_start(&plan);
    if position {
        runner = runner.with_risk_state(holding());
    }
    if blocked {
        runner = runner.with_blocked_entry_invocations();
    }
    Rig {
        _dir: dir,
        clock,
        runner,
        provider,
        trail,
    }
}

impl Rig {
    fn script_cycle(&self, strategist: Value) {
        self.provider
            .push(AgentRole::MarketAnalyst, Step::respond(market()));
        self.provider
            .push(AgentRole::NewsAnalyst, Step::respond(news()));
        self.provider
            .push(AgentRole::Strategist, Step::respond(strategist));
    }

    async fn close(
        &mut self,
        hours: i64,
    ) -> Result<actrader::audit::cycle::Handled, actrader::audit::trail::TrailError> {
        let close_time = T0 + time::Duration::hours(hours);
        self.clock
            .set_wall(close_time + time::Duration::milliseconds(200));
        self.runner
            .handle_async(ready_close(close_time, self.clock.as_ref()))
            .await
    }

    fn records(&self) -> Vec<DecisionRecordV4> {
        read_lines(&self.trail)
            .iter()
            .map(|line| Envelope::parse(line).unwrap())
            .filter(|envelope| envelope.kind == EntryKind::Decision)
            .map(|envelope| decode_decision_v4(&envelope).unwrap())
            .collect()
    }

    fn calls(&self, role: AgentRole) -> usize {
        self.provider.requests_for(role).len()
    }
}

#[tokio::test]
async fn an_unwritable_usage_record_blocks_every_later_entry_invocation() {
    let fail = Arc::new(AtomicBool::new(false));
    let mut rig = rig(true, false, fail.clone());
    rig.script_cycle(hold());
    rig.close(1).await.unwrap();
    assert!(!rig.runner.entry_invocations_blocked());

    // The write of the next record, which carries the cycle's usage, fails.
    fail.store(true, Ordering::SeqCst);
    rig.script_cycle(hold());
    assert!(
        rig.close(2).await.is_err(),
        "the record could not be written"
    );
    assert!(rig.runner.entry_invocations_blocked());
    let calls = (
        rig.calls(AgentRole::MarketAnalyst),
        rig.calls(AgentRole::Strategist),
    );

    // Nothing more is invoked at the next close, whatever the writer does.
    fail.store(false, Ordering::SeqCst);
    rig.script_cycle(hold());
    let _ = rig.close(3).await;
    assert_eq!(
        calls,
        (
            rig.calls(AgentRole::MarketAnalyst),
            rig.calls(AgentRole::Strategist)
        )
    );
    assert_eq!(rig.records().len(), 1, "no record after the failure");
}

#[tokio::test]
async fn the_message_says_what_happened_what_the_system_did_and_what_to_do() {
    let message = USAGE_UNWRITABLE_MESSAGE;
    assert!(message.contains("could not be written"), "what happened");
    assert!(
        message.contains("No further agent will be invoked for an entry"),
        "what the system did"
    );
    assert!(message.contains("position is still looked after"));
    assert!(
        message.contains("Free disk space or fix permissions"),
        "what to do"
    );
}

#[tokio::test]
async fn with_entry_invocations_blocked_a_position_is_managed_with_the_minimum_set() {
    let mut rig = rig(true, true, Arc::new(AtomicBool::new(false)));
    rig.provider
        .push(AgentRole::Strategist, Step::respond(hold()));
    rig.close(1).await.unwrap();
    assert_eq!(rig.calls(AgentRole::MarketAnalyst), 0);
    assert_eq!(rig.calls(AgentRole::NewsAnalyst), 0);
    assert_eq!(rig.calls(AgentRole::RiskManager), 0);
    assert_eq!(rig.calls(AgentRole::Strategist), 1);
    let records = rig.records();
    let spend = records[0].ai_spend.as_ref().unwrap();
    assert_eq!(spend.cycle_mode, CycleMode::MinimumSet);
    assert_eq!(spend.agents_run, ["strategist"]);
}

#[tokio::test]
async fn with_entry_invocations_blocked_and_no_position_the_cycle_is_skipped() {
    let mut rig = rig(false, true, Arc::new(AtomicBool::new(false)));
    rig.close(1).await.unwrap();
    assert_eq!(rig.calls(AgentRole::MarketAnalyst), 0);
    let records = rig.records();
    assert_eq!(records[0].base.base.outcome, Outcome::Skipped);
    assert_eq!(
        records[0].base.base.skip_reason,
        Some(SkipReason::AiSpendCapSkipped)
    );
}
