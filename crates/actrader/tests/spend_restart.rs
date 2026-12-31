//! US4 (012): a restart rebuilds the 30-day figures, the warning, the armed state and the latched
//! halt from the trail alone (QS22 first half, SC-009). Hermetic: scripted provider with scripted
//! units, manual clock, tempdir trail.
#![allow(dead_code)]

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, SharedAudit};
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{decode_ai_spend_event, decode_decision_v4};
use actrader::audit::record::DecisionRecordV4;
use actrader::audit::spend_entry::{AiSpendEventEntry, SpendEventKind};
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
use actrader::policy::risk_state::{HaltRule, InstanceRiskState, OpenPosition};
use actrader::spend::StartPlan;
use common::spend::price_table;
use common::trail::read_lines;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::macros::datetime;

/// Four hours before midnight UTC; the closes below fall on 21:00, 22:00, 23:00 and 00:00.
const T0: OffsetDateTime = datetime!(2026-12-20 20:00:00 UTC);

fn pair() -> Pair {
    "BTC/USDT".parse().unwrap()
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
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

fn declines() -> Value {
    json!({"decision":"no_action","reason":"no edge","proposal":null,"action":null,
           "invalidation":"a breakout","reasoning":"flat"})
}

fn hold() -> Value {
    json!({"decision":"position_action","reason":null,"proposal":null,
           "action":{"kind":"hold","new_stop":null,"quantity":null},
           "invalidation":"n/a","reasoning":"manage the position"})
}

fn full_exit() -> Value {
    json!({"decision":"position_action","reason":null,"proposal":null,
           "action":{"kind":"full_exit","new_stop":null,"quantity":null},
           "invalidation":"n/a","reasoning":"get out"})
}

fn entry() -> Value {
    json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
        "reasoning":"strategist reasoning","proposal":{
        "side":"buy","entry_method":"limit","reference_price":"100","tolerance":"0.005",
        "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
        "rationale":"trend","evidence":[],"requested_quantity":null}})
}

fn approve() -> Value {
    json!({"verdict":"approve","quantity":null,"reasons":["because"],"concerns":[],
           "invalidation":"a gap","reasoning":"risk reasoning"})
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    runner: CycleRunner,
    provider: Arc<ScriptedProvider>,
    trail: std::path::PathBuf,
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

/// The configuration the tests run under: both tiers priced (1/4 and 5/25), `cap` a day.
fn priced_config(cap: i64) -> ResolvedConfig {
    let mut config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    for (tier, input, output) in [
        (actrader::agents::roles::ModelTier::Standard, 1, 4),
        (actrader::agents::roles::ModelTier::Advanced, 5, 25),
    ] {
        for (kind, value) in [
            (actrader::config::ai::PriceKind::InputPerMtok, input),
            (actrader::config::ai::PriceKind::OutputPerMtok, output),
        ] {
            config.ai.prices.insert(
                (tier, kind),
                Sourced::new(Some(Decimal::from(value)), Source::CommandLine),
            );
        }
    }
    config.ai.daily_spend_cap = Some(Sourced::new(Decimal::from(cap), Source::CommandLine));
    config
}

/// A runner with both tiers priced (1/4 and 5/25) and a daily cap of 100, out of the way.
fn rig(position: bool) -> Rig {
    rig_with(Arc::new(ManualClock::new(T0)), position)
}

fn rig_with(clock: Arc<ManualClock>, position: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let ids: Arc<dyn actrader::ids::IdGenerator> =
        Arc::new(actrader::ids::SequenceIdGenerator::new());
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
    let provider = Arc::new(ScriptedProvider::new());
    let gateway = Arc::new(Gateway::new(
        provider.clone(),
        clock.clone(),
        GatewayConfig {
            prices: price_table(),
            ..GatewayConfig::default()
        },
    ));
    let config = priced_config(100);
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
    Rig {
        _dir: dir,
        clock,
        runner,
        provider,
        trail,
    }
}

/// Input units that cost `amount` on the standard tier (1 per million).
fn standard(amount: &str) -> u64 {
    (dec(amount) * Decimal::from(1_000_000)).try_into().unwrap()
}

/// Input units that cost `amount` on the advanced tier (5 per million).
fn advanced(amount: &str) -> u64 {
    (dec(amount) * Decimal::from(200_000)).try_into().unwrap()
}

impl Rig {
    fn push(&self, role: AgentRole, value: Value, units: u64) {
        self.provider
            .push(role, Step::respond_with_units(value, units, 0));
    }

    /// Script the analysts at `analysts` each and the Strategist at `strategist`.
    fn script(&self, analysts: &str, strategist: Value, strategist_cost: &str) {
        self.push(AgentRole::MarketAnalyst, market(), standard(analysts));
        self.push(AgentRole::NewsAnalyst, news(), standard(analysts));
        self.push(AgentRole::Strategist, strategist, advanced(strategist_cost));
    }

    async fn close_at(&mut self, close_time: OffsetDateTime) {
        self.clock
            .set_wall(close_time + time::Duration::milliseconds(200));
        self.runner
            .handle_async(ready_close(close_time, self.clock.as_ref()))
            .await
            .unwrap();
    }

    async fn close(&mut self, hours: i64) {
        self.close_at(T0 + time::Duration::hours(hours)).await;
    }

    fn records(&self) -> Vec<DecisionRecordV4> {
        read_lines(&self.trail)
            .iter()
            .map(|line| Envelope::parse(line).unwrap())
            .filter(|envelope| envelope.kind == EntryKind::Decision)
            .map(|envelope| decode_decision_v4(&envelope).unwrap())
            .collect()
    }

    fn events(&self) -> Vec<AiSpendEventEntry> {
        read_lines(&self.trail)
            .iter()
            .map(|line| Envelope::parse(line).unwrap())
            .filter(|envelope| envelope.kind == EntryKind::AiSpendEvent)
            .map(|envelope| decode_ai_spend_event(&envelope).unwrap())
            .collect()
    }

    fn skips(&self) -> usize {
        read_lines(&self.trail)
            .iter()
            .map(|line| Envelope::parse(line).unwrap())
            .filter(|envelope| envelope.kind == EntryKind::AiSpendSkip)
            .count()
    }

    fn calls(&self, role: AgentRole) -> usize {
        self.provider.requests_for(role).len()
    }
}

fn spend_of(record: &DecisionRecordV4) -> &actrader::audit::spend_entry::AiSpend {
    record.ai_spend.as_ref().expect("an ai_spend block")
}

/// A cycle in which the analysts cost nothing and the Strategist costs `total`: the cycle's whole
/// cost is exact and the Strategist declines.
fn spend_cycle(rig: &Rig, total: &str) {
    rig.push(AgentRole::MarketAnalyst, market(), 0);
    rig.push(AgentRole::NewsAnalyst, news(), 0);
    rig.push(AgentRole::Strategist, declines(), advanced(total));
}

fn kinds(rig: &Rig) -> Vec<SpendEventKind> {
    rig.events().iter().map(|event| event.event).collect()
}

fn count(rig: &Rig, kind: SpendEventKind) -> usize {
    kinds(rig).iter().filter(|k| **k == kind).count()
}

fn halted_by_spend(rig: &Rig) -> bool {
    rig.runner
        .risk_state()
        .active_halts
        .iter()
        .any(|halt| halt.rule == HaltRule::AiSpend30Day)
}

/// Close the runner and open a new one over the same trail and checkpoint: a restart.
fn restart(rig: Rig) -> Rig {
    let Rig {
        _dir,
        clock,
        runner,
        provider,
        trail,
    } = rig;
    drop(runner);
    let ids: Arc<dyn actrader::ids::IdGenerator> =
        Arc::new(actrader::ids::SequenceIdGenerator::new());
    let checkpoint = _dir.path().join("checkpoint.json");
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
    let config = priced_config(100);
    let plan = StartPlan::build(&config, &[]);
    let runner = CycleRunner::new(
        ids.next_id(),
        writer,
        clock.clone(),
        ids,
        &config,
        SharedAudit::default(),
    )
    .with_agents(AgentTeam {
        gateway: Arc::new(Gateway::new(
            provider.clone(),
            clock.clone(),
            GatewayConfig {
                prices: price_table(),
                ..GatewayConfig::default()
            },
        )),
        news: Arc::new(actrader::news::NoNews),
    })
    .with_spend_start(&plan);
    Rig {
        _dir,
        clock,
        runner,
        provider,
        trail,
    }
}

#[tokio::test]
async fn qs22_a_restart_rebuilds_the_warning_and_the_latched_halt_from_the_trail() {
    let mut rig = rig(false);
    spend_cycle(&rig, "20.01");
    rig.close(1).await;
    assert!(rig.runner.risk_state().ai_spend_warning);
    assert!(!halted_by_spend(&rig));
    spend_cycle(&rig, "30.00");
    rig.close(2).await;
    assert!(halted_by_spend(&rig));
    let before = rig.runner.risk_state().clone();
    let figures_before = rig
        .records()
        .last()
        .map(|r| spend_of(r).rolling_30d.clone());
    // The risk-state sidecar is absent: the trail alone says what holds.
    let sidecar = rig.trail.parent().unwrap().join("risk_state.json");
    let _ = std::fs::remove_file(&sidecar);
    let rig = restart(rig);
    let after = rig.runner.risk_state();
    assert!(after.ai_spend_warning, "the warning is rebuilt");
    assert!(after.ai_spend_30d_armed);
    assert!(halted_by_spend(&rig), "the latched halt is rebuilt");
    let (was, now) = (
        before
            .active_halts
            .iter()
            .find(|h| h.rule == HaltRule::AiSpend30Day)
            .unwrap(),
        after
            .active_halts
            .iter()
            .find(|h| h.rule == HaltRule::AiSpend30Day)
            .unwrap(),
    );
    assert_eq!(was.since, now.since);
    assert_eq!(was.limit, now.limit);
    assert!(figures_before.is_some());
}

#[tokio::test]
async fn a_stale_sidecar_is_overruled_by_the_trail() {
    let mut rig = rig(false);
    spend_cycle(&rig, "50.01");
    rig.close(1).await;
    assert!(halted_by_spend(&rig));
    let sidecar = rig.trail.parent().unwrap().join("risk_state.json");
    let stale = std::fs::read(&sidecar).expect("a sidecar");
    // The Operator resumes while above the limit: disarmed, halt cleared.
    rig.runner.resume_ai_spend().unwrap();
    assert!(!halted_by_spend(&rig));
    // The sidecar from before the resume is put back: it still says halted.
    std::fs::write(&sidecar, stale).unwrap();
    let rig = restart(rig);
    assert!(!halted_by_spend(&rig), "the trail says it was resumed");
    assert!(
        !rig.runner.risk_state().ai_spend_30d_armed,
        "disarmed above the limit"
    );
    assert!(rig.runner.risk_state().ai_spend_warning);
}

#[tokio::test]
async fn a_restart_with_nothing_on_the_trail_starts_clear_and_armed() {
    let rig = restart(rig(false));
    let state = rig.runner.risk_state();
    assert!(!state.ai_spend_warning);
    assert!(state.ai_spend_30d_armed);
    assert!(!halted_by_spend(&rig));
}
