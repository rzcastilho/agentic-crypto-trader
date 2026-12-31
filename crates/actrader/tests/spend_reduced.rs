//! US6 (012): quiet markets cost less (QS18, SC-006). Hermetic: scripted provider with scripted
//! units, manual clock, scripted news, tempdir trail.

#![allow(dead_code)]

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, SharedAudit};
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{decode_ai_spend_event, decode_decision_v4};
use actrader::audit::latest;
use actrader::audit::record::{DecisionRecordV4, NoActionReason, Outcome, Reason};
use actrader::audit::spend_entry::{AiSpendEventEntry, CycleMode, PrecheckNews, PrecheckVerdict};
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::config::{ResolvedConfig, Source, Sourced};
use actrader::dashboard::instance_page;
use actrader::dashboard::view::CycleModeNote;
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
use actrader::news::{NewsError, NewsFuture, NewsSource, RawNews};
use actrader::policy::risk_state::{InstanceRiskState, OpenPosition};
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

/// How the newest candle of a close differs from the quiet history around it.
#[derive(Clone, Copy)]
struct Shape {
    /// Closed candles in the series.
    len: i64,
    /// Added to the newest candle's close (the history closes at 999 and 1000 - back).
    close_shift: &'static str,
    /// The newest candle's volume (the others trade 10).
    volume: &'static str,
}

const QUIET: Shape = Shape {
    len: 120,
    close_shift: "0",
    volume: "10",
};

fn ready_close(close_time: OffsetDateTime, clock: &dyn Clock) -> CandleClose {
    shaped_close(close_time, clock, QUIET)
}

fn shaped_close(close_time: OffsetDateTime, clock: &dyn Clock, shape: Shape) -> CandleClose {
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
    let history: Vec<Candle> = (1..=shape.len)
        .rev()
        .map(|back| {
            let close = close_time - time::Duration::hours(back);
            let newest = back == 1;
            let price = Decimal::from(1000 - back)
                + if newest {
                    dec(shape.close_shift)
                } else {
                    Decimal::ZERO
                };
            Candle::new(RawCandle {
                interval: Interval::H1,
                open_time: close - time::Duration::hours(1),
                close_time: close,
                open: price,
                high: price + Decimal::ONE,
                low: price - Decimal::ONE,
                close: price,
                volume: if newest {
                    dec(shape.volume)
                } else {
                    Decimal::from(10)
                },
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

/// A news source whose answer the test changes between cycles.
struct Switch(std::sync::Mutex<Result<Vec<RawNews>, NewsError>>);

impl Switch {
    fn set(&self, answer: Result<Vec<RawNews>, NewsError>) {
        *self.0.lock().unwrap() = answer;
    }
}

impl NewsSource for Switch {
    fn recent(&self, _since: OffsetDateTime) -> NewsFuture<'_> {
        let answer = self.0.lock().unwrap().clone();
        Box::pin(async move { answer })
    }
}

fn headline(at: OffsetDateTime, text: &str) -> RawNews {
    RawNews {
        source: "binance-announcements".to_owned(),
        published_at: at,
        headline: format!("BTC {text}"),
        excerpt: "BTC listing news".to_owned(),
        assets: vec!["BTC".to_owned()],
    }
}

struct Rig {
    news: Arc<Switch>,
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

/// A runner with both tiers priced (1/4 and 5/25) and a daily cap of 3.00.
fn rig(position: bool) -> Rig {
    rig_with(Arc::new(ManualClock::new(T0)), position, None)
}

fn rig_with(
    clock: Arc<ManualClock>,
    position: bool,
    desk: Option<actrader::control::desk::DeskHandle>,
) -> Rig {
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
    let news = Arc::new(Switch(std::sync::Mutex::new(Ok(Vec::new()))));
    let config = priced_config(3);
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
        news: news.clone(),
    })
    .with_spend_start(&plan);
    if position {
        runner = runner.with_risk_state(holding());
    }
    if let Some(desk) = desk {
        runner = runner.with_settings(desk);
    }
    Rig {
        news,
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
        self.close_shaped(close_time, QUIET).await;
    }

    async fn close_shaped(&mut self, close_time: OffsetDateTime, shape: Shape) {
        self.clock
            .set_wall(close_time + time::Duration::milliseconds(200));
        self.runner
            .handle_async(shaped_close(close_time, self.clock.as_ref(), shape))
            .await
            .unwrap();
    }

    async fn close_with(&mut self, hours: i64, shape: Shape) {
        self.close_shaped(T0 + time::Duration::hours(hours), shape)
            .await;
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

fn neutral() -> Value {
    json!({"view":"neutral","confidence":"medium","trend":"flat","momentum":"flat",
           "volatility_regime":"low","key_levels":[{"kind":"support","price":"99.5"}],
           "invalidation":"close below 99.5",
           "evidence":[{"key":"book.best_ask","value":"100.12"}],"reasoning":"nothing moves"})
}

fn bearish() -> Value {
    let mut value = market();
    value["view"] = json!("bearish");
    value
}

/// The first, full cycle after the start: it ends with no action, so the next one may be reduced.
async fn first_cycle(rig: &mut Rig) {
    rig.script("0.10", declines(), "0.10");
    rig.close(1).await;
    let records = rig.records();
    assert_eq!(spend_of(&records[0]).cycle_mode, CycleMode::Full);
}

/// A full cycle's three scripted answers, for a cycle that must not be reduced.
fn script_full(rig: &Rig) {
    rig.script("0.10", declines(), "0.10");
}

fn last_reasons(rig: &Rig) -> Vec<String> {
    match spend_of(rig.records().last().unwrap())
        .precheck
        .as_ref()
        .expect("the pre-check was considered")
        .verdict
        .clone()
    {
        PrecheckVerdict::Full { reasons } => reasons,
        PrecheckVerdict::Reduce => vec![],
    }
}

fn assert_full_for(rig: &Rig, reason: &str, before: [usize; 3]) {
    let record = rig.records().pop().unwrap();
    assert_eq!(spend_of(&record).cycle_mode, CycleMode::Full, "{reason}");
    assert_eq!(record.base.base.invocations, 3, "{reason}");
    let reasons = last_reasons(rig);
    assert!(reasons.iter().any(|r| r == reason), "{reason}: {reasons:?}");
    assert_eq!(
        rig.calls(AgentRole::MarketAnalyst),
        before[0] + 1,
        "{reason}"
    );
    assert_eq!(rig.calls(AgentRole::NewsAnalyst), before[1] + 1, "{reason}");
    assert_eq!(rig.calls(AgentRole::Strategist), before[2] + 1, "{reason}");
}

fn counts(rig: &Rig) -> [usize; 3] {
    [
        rig.calls(AgentRole::MarketAnalyst),
        rig.calls(AgentRole::NewsAnalyst),
        rig.calls(AgentRole::Strategist),
    ]
}

#[tokio::test]
async fn qs18_a_quiet_market_runs_the_market_analyst_alone_and_ends_with_no_action() {
    let mut rig = rig(false);
    first_cycle(&mut rig).await;
    // The first cycle after the start is full whatever the market does.
    assert!(last_reasons(&rig).contains(&"first_after_start".to_owned()));
    rig.push(AgentRole::MarketAnalyst, neutral(), standard("0.10"));
    rig.close(2).await;
    let record = rig.records().pop().unwrap();
    let spend = spend_of(&record);
    assert_eq!(spend.cycle_mode, CycleMode::Reduced);
    assert_eq!(record.base.base.invocations, 1);
    assert_eq!(record.base.base.outcome, Outcome::NoAction);
    assert_eq!(
        record.base.base.outcome_reason.as_ref().map(|r| r.reason),
        Some(Reason::NoAction(NoActionReason::QuietMarket))
    );
    assert_eq!(spend.agents_run, vec!["market_analyst".to_owned()]);
    let precheck = spend.precheck.as_ref().expect("the pre-check is stored");
    assert_eq!(precheck.verdict, PrecheckVerdict::Reduce);
    assert!(precheck.price_quiet && precheck.volume_quiet && precheck.state_quiet);
    assert_eq!(precheck.avg_range_14.as_deref(), Some("2"));
    assert_eq!(precheck.volume_ratio.as_deref(), Some("1"));
    assert_eq!(precheck.news, PrecheckNews::Quiet);
    assert_eq!(
        precheck.compared_cycle,
        rig.records()[0].base.base.record_id.as_uuid().to_string()
    );
    assert!(spend.escalation_reason.is_none());
    // Only the Market Analyst was asked this cycle: one more call, none for the others.
    assert_eq!(counts(&rig), [2, 1, 1]);
}

#[tokio::test]
async fn qs18_a_view_other_than_neutral_goes_on_as_a_full_cycle_with_the_answer_reused() {
    for (view, label) in [(market(), "bullish"), (bearish(), "bearish")] {
        let mut rig = rig(false);
        first_cycle(&mut rig).await;
        let before = counts(&rig);
        rig.push(AgentRole::MarketAnalyst, view, standard("0.10"));
        rig.push(AgentRole::NewsAnalyst, news(), standard("0.10"));
        rig.push(AgentRole::Strategist, declines(), advanced("0.10"));
        rig.close(2).await;
        let record = rig.records().pop().unwrap();
        let spend = spend_of(&record);
        assert_eq!(spend.cycle_mode, CycleMode::ReducedEscalated, "{label}");
        // The Market Analyst's answer counts once toward the bound, and is not asked for twice.
        assert_eq!(record.base.base.invocations, 3, "{label}");
        assert_eq!(
            rig.calls(AgentRole::MarketAnalyst),
            before[0] + 1,
            "{label}"
        );
        assert_eq!(rig.calls(AgentRole::NewsAnalyst), before[1] + 1, "{label}");
        assert_eq!(rig.calls(AgentRole::Strategist), before[2] + 1, "{label}");
        assert!(
            spend
                .escalation_reason
                .as_deref()
                .is_some_and(|r| r.contains(label)),
            "{label}: {:?}",
            spend.escalation_reason
        );
        assert_eq!(
            spend.precheck.as_ref().map(|p| p.verdict.clone()),
            Some(PrecheckVerdict::Reduce)
        );
    }
}

#[tokio::test]
async fn qs18_an_invalid_market_answer_goes_on_as_a_full_cycle() {
    let mut rig = rig(false);
    first_cycle(&mut rig).await;
    // Invalid twice: the retry is the second invocation of the Market Analyst.
    rig.push(
        AgentRole::MarketAnalyst,
        json!({"view": "sideways"}),
        standard("0.10"),
    );
    rig.push(
        AgentRole::MarketAnalyst,
        json!({"view": "sideways"}),
        standard("0.10"),
    );
    rig.push(AgentRole::NewsAnalyst, news(), standard("0.10"));
    rig.close(2).await;
    let record = rig.records().pop().unwrap();
    let spend = spend_of(&record);
    assert_eq!(spend.cycle_mode, CycleMode::ReducedEscalated);
    assert_eq!(record.base.base.outcome, Outcome::NoAction);
    assert_eq!(
        record.base.base.outcome_reason.as_ref().map(|r| r.reason),
        Some(Reason::NoAction(NoActionReason::ValidationFailed))
    );
    assert!(spend.escalation_reason.is_some());
}

#[tokio::test]
async fn qs18_each_non_quiet_signal_alone_forces_a_full_cycle() {
    // The price moves by half the average range (1 of 2) or more.
    let mut rig = rig(false);
    first_cycle(&mut rig).await;
    let before = counts(&rig);
    script_full(&rig);
    rig.close_with(
        2,
        Shape {
            close_shift: "1",
            ..QUIET
        },
    )
    .await;
    assert_full_for(&rig, "price_move", before);

    // Volume under half or over twice the average.
    for (volume, case) in [("4.99", "low"), ("20.01", "high")] {
        let mut rig = rig_after_first().await;
        let before = counts(&rig);
        script_full(&rig);
        rig.close_with(2, Shape { volume, ..QUIET }).await;
        assert_full_for(&rig, "volume", before);
        let _ = case;
    }

    // A news item the previous cycle did not see.
    let mut rig = rig_after_first().await;
    let before = counts(&rig);
    rig.news.set(Ok(vec![headline(
        T0 + time::Duration::hours(1),
        "will list a new pair",
    )]));
    script_full(&rig);
    rig.close(2).await;
    assert_full_for(&rig, "news_new_item", before);

    // A news fetch that failed.
    let mut rig = rig_after_first().await;
    let before = counts(&rig);
    rig.news.set(Err(NewsError("down".to_owned())));
    script_full(&rig);
    rig.close(2).await;
    assert_full_for(&rig, "news_fetch_failed", before);

    // Fewer than 14 prior candles.
    let mut rig = rig_after_first().await;
    let before = counts(&rig);
    script_full(&rig);
    rig.close_with(2, Shape { len: 14, ..QUIET }).await;
    assert_full_for(&rig, "insufficient_history", before);
    assert!(
        spend_of(rig.records().last().unwrap())
            .precheck
            .as_ref()
            .unwrap()
            .avg_range_14
            .is_none()
    );
}

async fn rig_after_first() -> Rig {
    let mut rig = rig(false);
    first_cycle(&mut rig).await;
    rig
}

#[tokio::test]
async fn qs18_an_open_position_or_a_pending_order_forces_a_full_cycle() {
    // An open position: the Strategist looks after it every cycle.
    let mut rig = rig(true);
    rig.script("0.10", hold(), "0.10");
    rig.close(1).await;
    let before = counts(&rig);
    rig.script("0.10", hold(), "0.10");
    rig.close(2).await;
    let record = rig.records().pop().unwrap();
    assert_eq!(spend_of(&record).cycle_mode, CycleMode::Full);
    assert!(last_reasons(&rig).contains(&"position_open".to_owned()));
    assert_eq!(counts(&rig), [before[0] + 1, before[1] + 1, before[2] + 1]);

    // An entry order resting.
    let mut pending = holding();
    pending.position = None;
    pending.pending_entry = true;
    let mut rig = rig_without_position();
    rig.runner = rig.runner.with_risk_state(pending);
    rig.script("0.10", declines(), "0.10");
    rig.close(1).await;
    let before = counts(&rig);
    script_full(&rig);
    rig.close(2).await;
    assert!(last_reasons(&rig).contains(&"pending_order".to_owned()));
    assert_eq!(counts(&rig), [before[0] + 1, before[1] + 1, before[2] + 1]);
}

fn rig_without_position() -> Rig {
    rig(false)
}

#[tokio::test]
async fn qs18_a_previous_cycle_that_did_not_end_quietly_forces_a_full_cycle() {
    let mut rig = rig(false);
    // The first cycle's Strategist proposes an entry, so it did not end with no action.
    rig.script("0.10", entry(), "0.10");
    rig.push(AgentRole::RiskManager, approve(), standard("0.10"));
    rig.close(1).await;
    assert_ne!(rig.records()[0].base.base.outcome, Outcome::NoAction);
    let before = counts(&rig);
    script_full(&rig);
    rig.close(2).await;
    assert!(last_reasons(&rig).contains(&"previous_cycle_not_quiet".to_owned()));
    assert_eq!(counts(&rig)[0], before[0] + 1);
    assert_eq!(counts(&rig)[1], before[1] + 1);
}

#[tokio::test]
async fn qs18_the_seventh_consecutive_reduced_cycle_is_full() {
    let mut rig = rig(false);
    first_cycle(&mut rig).await;
    for hours in 2..=7 {
        rig.push(AgentRole::MarketAnalyst, neutral(), standard("0.10"));
        rig.close(hours).await;
        let record = rig.records().pop().unwrap();
        assert_eq!(
            spend_of(&record).cycle_mode,
            CycleMode::Reduced,
            "cycle {hours}"
        );
    }
    let before = counts(&rig);
    script_full(&rig);
    rig.close(8).await;
    let record = rig.records().pop().unwrap();
    assert_eq!(spend_of(&record).cycle_mode, CycleMode::Full);
    assert!(last_reasons(&rig).contains(&"consecutive_reduced_limit".to_owned()));
    assert_eq!(counts(&rig), [before[0] + 1, before[1] + 1, before[2] + 1]);
    // And the one after it may be reduced again.
    rig.push(AgentRole::MarketAnalyst, neutral(), standard("0.10"));
    rig.close(9).await;
    assert_eq!(
        spend_of(&rig.records().pop().unwrap()).cycle_mode,
        CycleMode::Reduced
    );
}

#[tokio::test]
async fn qs18_the_first_cycle_after_a_start_or_a_restart_is_full() {
    // A runner built anew (a restart) remembers nothing of the cycle before.
    let mut fresh = rig(false);
    fresh.script("0.10", declines(), "0.10");
    fresh.close(1).await;
    let record = fresh.records().pop().unwrap();
    assert_eq!(spend_of(&record).cycle_mode, CycleMode::Full);
    assert!(
        spend_of(&record)
            .precheck
            .as_ref()
            .unwrap()
            .first_after_start
    );
    assert_eq!(record.base.base.invocations, 3);
}

#[tokio::test]
async fn the_daily_cap_still_applies_to_a_reduced_cycle() {
    let mut rig = rig(false);
    first_cycle(&mut rig).await;
    // A cap of 3.00: this analyst answer alone costs 3.00 and reaches it.
    rig.push(AgentRole::MarketAnalyst, neutral(), standard("3.00"));
    rig.close(2).await;
    assert_eq!(
        spend_of(&rig.records().pop().unwrap()).cycle_mode,
        CycleMode::Reduced
    );
    // The cap is reached: the next close is skipped at zero cost.
    rig.close(3).await;
    assert_eq!(rig.skips(), 1);
}

#[tokio::test]
async fn the_instance_page_marks_reduced_cycles_and_leaves_full_ones_unmarked() {
    let mut rig = rig(false);
    first_cycle(&mut rig).await;
    let mode = |rig: &Rig| {
        latest::latest_cycle_mode(&rig.trail)
            .unwrap()
            .map(|(mode, why)| CycleModeNote::of(mode, why.as_deref()))
            .unwrap()
    };
    assert_eq!(instance_page::cycle_mode_note(mode(&rig).as_ref()), "");

    rig.push(AgentRole::MarketAnalyst, neutral(), standard("0.10"));
    rig.close(2).await;
    let page = instance_page::cycle_mode_note(mode(&rig).as_ref());
    assert!(
        page.contains("id=\"cycle-mode\"") && page.contains("data-mode=\"reduced\""),
        "{page}"
    );
    assert!(!page.contains("cycle-mode-reason"));

    rig.push(AgentRole::MarketAnalyst, bearish(), standard("0.10"));
    rig.push(AgentRole::NewsAnalyst, news(), standard("0.10"));
    rig.push(AgentRole::Strategist, declines(), advanced("0.10"));
    rig.close(3).await;
    let page = instance_page::cycle_mode_note(mode(&rig).as_ref());
    assert!(page.contains("data-mode=\"reduced_escalated\""), "{page}");
    assert!(
        page.contains("data-field=\"cycle-mode-reason\"") && page.contains("bearish"),
        "{page}"
    );

    // A material move: the pre-check asks for a full cycle.
    script_full(&rig);
    rig.close_with(
        4,
        Shape {
            close_shift: "1",
            ..QUIET
        },
    )
    .await;
    let after = mode(&rig);
    assert_eq!(
        instance_page::cycle_mode_note(after.as_ref()),
        "",
        "a full cycle is unmarked"
    );
}
