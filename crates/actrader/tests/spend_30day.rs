//! US4 (012): a warning, then a halt, when AI costs eat too much of the allocation (QS14, QS16).
//! Hermetic: scripted provider with scripted units, manual clock, tempdir trail. The allocation is
//! 1,000, so the warning is above 20.00 and the halt above 50.00.
#![allow(dead_code)]

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, SharedAudit};
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{decode_ai_spend_event, decode_decision_v4};
use actrader::audit::record::DecisionRecordV4;
use actrader::audit::spend_entry::{AiSpendEventEntry, CycleMode, SpendEventKind};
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

#[tokio::test]
async fn qs14_the_warning_and_the_halt_come_only_at_strict_crossings() {
    let mut rig = rig(false);
    // 19.99: below both.
    spend_cycle(&rig, "19.99");
    rig.close(1).await;
    assert!(!rig.runner.risk_state().ai_spend_warning);
    assert_eq!(count(&rig, SpendEventKind::WarningRaised), 0);
    // 20.00 exactly: not above 2 %.
    spend_cycle(&rig, "0.01");
    rig.close(2).await;
    assert!(
        !rig.runner.risk_state().ai_spend_warning,
        "20.00 is not above 2 %"
    );
    // 20.01: the warning is raised, once.
    spend_cycle(&rig, "0.01");
    rig.close(3).await;
    assert!(rig.runner.risk_state().ai_spend_warning);
    assert_eq!(count(&rig, SpendEventKind::WarningRaised), 1);
    assert!(!halted_by_spend(&rig));
    // 50.00 exactly: not above 5 %.
    spend_cycle(&rig, "29.99");
    rig.close(4).await;
    assert!(!halted_by_spend(&rig), "50.00 is not above 5 %");
    assert_eq!(count(&rig, SpendEventKind::HaltTripped), 0);
    // 50.01: the halt is latched.
    spend_cycle(&rig, "0.01");
    rig.close(5).await;
    assert!(halted_by_spend(&rig));
    assert_eq!(count(&rig, SpendEventKind::HaltTripped), 1);
    assert_eq!(
        count(&rig, SpendEventKind::WarningRaised),
        1,
        "the warning is edge-triggered"
    );
    let records = rig.records();
    assert_eq!(spend_of(&records[4]).rolling_30d.spend, "50.01");
    assert_eq!(spend_of(&records[4]).rolling_30d_pct, "5.001");
    // The halt names its reason and says only the Operator clears it.
    let halt = &rig.runner.risk_state().active_halts[0];
    assert_eq!(halt.rule.as_str(), "ai-spend-30-day");
    assert_eq!(
        halt.resume,
        actrader::policy::risk_state::ResumeCondition::Operator
    );
}

#[tokio::test]
async fn the_halt_stays_latched_when_the_spend_falls_and_the_warning_clears() {
    let mut rig = rig(false);
    spend_cycle(&rig, "50.01");
    rig.close(1).await;
    assert!(halted_by_spend(&rig));
    assert!(rig.runner.risk_state().ai_spend_warning);
    // Thirty-one days later the window holds none of it: spend is back to zero.
    rig.close_at(T0 + time::Duration::days(31)).await;
    assert!(halted_by_spend(&rig), "only a resume clears the halt");
    assert!(
        !rig.runner.risk_state().ai_spend_warning,
        "cleared at <= 2 %"
    );
    assert_eq!(count(&rig, SpendEventKind::WarningCleared), 1);
    // A halted Instance with no position runs no cycle: nothing was spent.
    assert_eq!(rig.calls(AgentRole::MarketAnalyst), 1);
}

#[tokio::test]
async fn an_open_position_keeps_its_stop_and_gets_the_minimum_set_while_halted() {
    let mut rig = rig(true);
    rig.push(AgentRole::MarketAnalyst, market(), 0);
    rig.push(AgentRole::NewsAnalyst, news(), 0);
    rig.push(AgentRole::Strategist, hold(), advanced("50.01"));
    rig.close(1).await;
    assert!(halted_by_spend(&rig));
    // The next cycle looks after the position with the Strategist alone.
    rig.push(AgentRole::Strategist, hold(), advanced("0.01"));
    rig.close(2).await;
    assert_eq!(
        rig.calls(AgentRole::MarketAnalyst),
        1,
        "no analysts while halted"
    );
    assert_eq!(rig.calls(AgentRole::RiskManager), 0);
    assert_eq!(rig.calls(AgentRole::Strategist), 2);
    let records = rig.records();
    assert_eq!(spend_of(&records[1]).cycle_mode, CycleMode::MinimumSet);
    // The position and its stop are untouched.
    let position = rig
        .runner
        .risk_state()
        .position
        .as_ref()
        .expect("still held");
    assert_eq!(position.stop_price, Decimal::from(900));
}

#[tokio::test]
async fn qs16_a_resume_above_the_limit_does_not_trip_again_until_it_falls_and_passes() {
    let mut rig = rig(false);
    spend_cycle(&rig, "50.01");
    rig.close(1).await;
    assert!(halted_by_spend(&rig));
    // The Operator resumes while the spend is still above 5 %.
    rig.runner.resume_ai_spend().unwrap();
    assert!(!halted_by_spend(&rig));
    assert!(
        !rig.runner.risk_state().ai_spend_30d_armed,
        "disarmed above the limit"
    );
    assert_eq!(count(&rig, SpendEventKind::HaltResumed), 1);
    // Still above: more spend does not trip it.
    spend_cycle(&rig, "1.00");
    rig.close(2).await;
    assert!(!halted_by_spend(&rig), "no re-trip while above");
    assert_eq!(count(&rig, SpendEventKind::HaltTripped), 1);
    // Thirty-one days on, the spend is low: armed again.
    spend_cycle(&rig, "1.00");
    rig.close_at(T0 + time::Duration::days(31)).await;
    assert!(rig.runner.risk_state().ai_spend_30d_armed);
    assert!(!halted_by_spend(&rig));
    // Passing 5 % again trips it again.
    spend_cycle(&rig, "50.01");
    rig.close_at(T0 + time::Duration::days(31) + time::Duration::hours(1))
        .await;
    assert!(halted_by_spend(&rig));
    assert_eq!(count(&rig, SpendEventKind::HaltTripped), 2);
}

#[test]
fn the_warning_and_halt_banners_show_only_while_each_holds() {
    use actrader::dashboard::instance_page;
    use actrader::dashboard::risk_panel::spend_warning;
    use actrader::dashboard::view;
    use actrader::policy::risk_state::{Halt, ResumeCondition};
    let now = T0;
    let mut state = InstanceRiskState::fresh(Some(Decimal::from(1000)), now);
    assert_eq!(spend_warning(Some(&state)), None);
    state.ai_spend_warning = true;
    let warning = spend_warning(Some(&state)).expect("a warning");
    assert!(warning.message.contains("above 2 %") && warning.message.contains("5 %"));
    // A daily-cap halt and the 30-day halt are listed side by side.
    state.active_halts.push(Halt {
        rule: HaltRule::AiSpendDailyCap,
        measured: "3.02".to_owned(),
        limit: "3".to_owned(),
        since: now,
        resume: ResumeCondition::DailyReset,
    });
    state.active_halts.push(Halt {
        rule: HaltRule::AiSpend30Day,
        measured: "5.001".to_owned(),
        limit: "5".to_owned(),
        since: now,
        resume: ResumeCondition::Operator,
    });
    let banners = view::halts(Some(&state));
    let halts = instance_page::halts(&banners);
    assert!(halts.contains("ai_spend_daily_cap") && halts.contains("ai_spend_30_day"));
    let resume = instance_page::resume_ai_spend(&banners);
    assert!(resume.contains("ai-spend-30-day"));
    assert!(resume.contains("resume-ai-spend-button"));
    assert!(
        !resume.contains("role=\"alert\" hidden"),
        "visible while the halt holds: {resume}"
    );
    // Cleared: the warning and the halt banner are gone.
    state.ai_spend_warning = false;
    state
        .active_halts
        .retain(|h| h.rule != HaltRule::AiSpend30Day);
    assert_eq!(spend_warning(Some(&state)), None);
    assert!(
        instance_page::resume_ai_spend(&view::halts(Some(&state)))
            .contains("role=\"alert\" hidden")
    );
}
