//! US2 (004): the system sizes the entry and the Risk Manager challenges it: figures, reduce,
//! veto, one revision, the invocation budget. Hermetic: `ScriptedProvider`, `ManualClock`,
//! `SequenceIdGenerator`, tempdir trail.

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::agents::roles::VerdictKind;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::formats::decode_decision;
use actrader::audit::record::{DecisionRecordV2, NoActionReason, Outcome, Reason};
use actrader::audit::trail::TrailWriter;
use actrader::clock::ManualClock;
use actrader::config::limits::LimitKey;
use actrader::config::resolve::{Layer, resolve, validation_errors};
use actrader::config::{ResolvedConfig, SettingsLayer, Source};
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
use actrader::market::snapshot::BookView;
use actrader::market::state::{MarketState, Now};
use actrader::news::NoNews;
use actrader::policy::input::PolicyLimits;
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

fn rig() -> Rig {
    rig_with(ResolvedConfig::with_defaults(pair(), Interval::H1))
}

fn rig_with(config: ResolvedConfig) -> Rig {
    let news: Arc<dyn actrader::news::NewsSource> = Arc::new(NoNews);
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

impl Rig {
    async fn close(&mut self, hours: i64) -> Handled {
        self.clock
            .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
        self.runner.handle_async(ready_close(hours)).await.unwrap()
    }

    fn records(&self) -> Vec<DecisionRecordV2> {
        read_lines(&self.trail)
            .iter()
            .map(|line| {
                let envelope = Envelope::parse(line).unwrap();
                assert!(envelope.hash_matches());
                assert_eq!(envelope.v, 10);
                decode_decision(&envelope).unwrap()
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

fn content(rig: &Rig, role: AgentRole) -> Value {
    let captured = rig.provider.requests_for(role);
    serde_json::from_str(&captured[0].request.content).unwrap()
}

fn entry_with(change: impl FnOnce(&mut Value)) -> Value {
    let mut value = json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
        "reasoning":"strategist reasoning","proposal":{
        "side":"buy","entry_method":"limit","reference_price":"100","tolerance":"0.005",
        "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
        "rationale":"trend","evidence":[],"requested_quantity":null}});
    change(&mut value["proposal"]);
    value
}

fn entry() -> Value {
    entry_with(|_| {})
}

fn declines() -> Value {
    json!({"decision":"no_action","reason":"not convinced","proposal":null,"action":null,
           "invalidation":"a breakout","reasoning":"flat"})
}

fn risk(kind: &str, quantity: Option<&str>) -> Value {
    json!({"verdict":kind,"quantity":quantity,"reasons":["because"],"concerns":["watch the gap"],
           "invalidation":"a gap","reasoning":"risk reasoning"})
}

fn analysts(rig: &Rig) {
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

/// The figures of SC-004, computed here independently of the crate's `sizing` module.
fn expected_quantity(record: &DecisionRecordV2) -> (Decimal, Decimal) {
    let p = &record.proposals[0];
    let snapshot = record.agent_snapshot.as_ref().unwrap();
    let capital = dec(snapshot["capital"].as_str().unwrap());
    let increment = dec(snapshot["rules"]["quantity_increment"].as_str().unwrap());
    let (reference, stop) = (dec(&p.effective_reference_price), dec(&p.stop_price));
    let costs = dec(&p.fee_rate) + dec(&p.slippage);
    let per_unit = (reference - stop) + reference * costs + stop * costs;
    let raw = dec(&p.risk_fraction) * capital / per_unit;
    ((raw / increment).floor() * increment, per_unit)
}

async fn run_one(rig: &mut Rig) -> DecisionRecordV2 {
    rig.close(1).await;
    let mut records = rig.records();
    assert_eq!(records.len(), 1);
    records.remove(0)
}

fn reason(record: &DecisionRecordV2) -> NoActionReason {
    match record.outcome_reason.as_ref().unwrap().reason {
        Reason::NoAction(reason) => reason,
        other => panic!("not a no-action reason: {other:?}"),
    }
}

#[tokio::test]
async fn the_system_sizes_the_entry_and_the_figures_match_an_independent_computation() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;
    assert_eq!(record.outcome, Outcome::EntryProposed);
    let p = &record.proposals[0];
    let (quantity, per_unit) = expected_quantity(&record);
    assert!(quantity > Decimal::ZERO);
    assert_eq!(dec(&p.computed_quantity), quantity);
    assert_eq!(dec(&p.quantity), quantity);
    assert_eq!(dec(&p.per_unit_risk), per_unit);
    assert_eq!(dec(&p.order_value), quantity * dec("100"));
    assert_eq!(dec(&p.max_loss), quantity * per_unit);
    let capital = dec(record.agent_snapshot.as_ref().unwrap()["capital"]
        .as_str()
        .unwrap());
    assert!(
        dec(&p.max_loss) <= capital / Decimal::from(100),
        "at most 1% of capital"
    );
    assert_eq!(p.reward_to_risk, "2.0000", "(110 - 100) / (100 - 95)");
    assert_eq!(p.revision, 0);
    assert_eq!(record.verdicts[0].verdict, VerdictKind::Approve);
    // The agent never states a quantity: the Strategist's request holds none to size from.
    assert!(record.discrepancies.is_empty());
}

#[tokio::test]
async fn a_requested_quantity_above_the_computed_one_is_not_used_and_is_a_discrepancy() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(
        AgentRole::Strategist,
        entry_with(|p| p["requested_quantity"] = json!("1000")),
    );
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;
    let p = &record.proposals[0];
    assert_eq!(p.quantity, p.computed_quantity);
    assert_eq!(p.requested_quantity.as_deref(), Some("1000"));
    assert_eq!(record.discrepancies.len(), 1);
    let d = &record.discrepancies[0];
    assert_eq!(
        (d.role, d.key.as_str()),
        (AgentRole::Strategist, "requested_quantity")
    );
    assert_eq!(
        (d.stated.as_str(), d.computed.as_str()),
        ("1000", p.computed_quantity.as_str())
    );
    let sent: Value = serde_json::from_str(
        &rig.provider.requests_for(AgentRole::RiskManager)[0]
            .request
            .content,
    )
    .unwrap();
    assert_eq!(sent["discrepancies"][0]["key"], "requested_quantity");
}

#[tokio::test]
async fn a_smaller_requested_quantity_is_used() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(
        AgentRole::Strategist,
        entry_with(|p| p["requested_quantity"] = json!("0.5")),
    );
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;
    let p = &record.proposals[0];
    assert_eq!(dec(&p.quantity), dec("0.5"));
    assert!(dec(&p.computed_quantity) > dec("0.5"));
    assert_eq!(dec(&p.order_value), dec("50"));
    assert!(record.discrepancies.is_empty());
}

#[tokio::test]
async fn a_reduce_recomputes_value_and_loss_and_the_entry_is_proposed() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("reduce", Some("0.77777")));
    let record = run_one(&mut rig).await;
    assert_eq!(record.outcome, Outcome::EntryProposed);
    assert!(!record.pending_policy);
    let p = record.proposals.last().unwrap();
    assert_eq!(dec(&p.quantity), dec("0.77777"));
    assert_eq!(dec(&p.order_value), dec("77.777"));
    assert_eq!(dec(&p.max_loss), dec("0.77777") * dec(&p.per_unit_risk));
    assert!(
        dec(&p.computed_quantity) > dec("0.77777"),
        "the original sizing is kept"
    );
    assert_eq!(record.verdicts[0].verdict, VerdictKind::Reduce);
    assert_eq!(record.verdicts[0].quantity.as_deref(), Some("0.77777"));
}

#[tokio::test]
async fn a_reduce_below_the_minimum_value_is_a_veto_reduced_below_minimum() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("reduce", Some("0.00002")));
    rig.script(AgentRole::Strategist, declines());
    let record = run_one(&mut rig).await;
    assert_eq!(record.outcome, Outcome::NoAction);
    // It counted as the first veto: the Strategist was asked for a revision and declined.
    assert_eq!(reason(&record), NoActionReason::NoRevisionOfferedAfterVeto);
    assert_eq!(
        record.verdicts[0].verdict,
        VerdictKind::Reduce,
        "stored as given"
    );
    assert!(!record.pending_policy);

    let mut rig = self::rig();
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("reduce", Some("0.00002")));
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("reduce", Some("0.00002")));
    let record = run_one(&mut rig).await;
    assert_eq!(reason(&record), NoActionReason::ReducedBelowMinimum);
}

#[tokio::test]
async fn a_veto_then_a_revision_then_a_veto_ends_with_vetoed_twice_and_both_vetoes_kept() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("veto", None));
    rig.script(
        AgentRole::Strategist,
        entry_with(|p| p["stop_price"] = json!("97")),
    );
    rig.script(AgentRole::RiskManager, risk("veto", None));
    let record = run_one(&mut rig).await;
    assert_eq!(record.outcome, Outcome::NoAction);
    assert_eq!(reason(&record), NoActionReason::VetoedTwice);
    assert_eq!(record.invocations, 6);
    assert_eq!(record.verdicts.len(), 2);
    assert_eq!(record.proposals.len(), 2);
    assert_eq!(
        (record.proposals[0].revision, record.proposals[1].revision),
        (0, 1)
    );
    assert_eq!(
        record.proposals[1].stop_price, "97",
        "the revision was re-sized"
    );
    assert_ne!(record.proposals[0].quantity, record.proposals[1].quantity);
    // The revision request carries the vetoed proposal and the veto's concerns.
    let strategist = rig.provider.requests_for(AgentRole::Strategist);
    assert_eq!(strategist.len(), 2);
    let body: Value = serde_json::from_str(&strategist[1].request.content).unwrap();
    assert_eq!(body["vetoed_proposal"]["stop_price"], "95");
    assert_eq!(body["veto_feedback"]["concerns"][0], "watch the gap");
}

#[tokio::test]
async fn a_revision_that_the_risk_manager_approves_is_proposed() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("veto", None));
    rig.script(
        AgentRole::Strategist,
        entry_with(|p| p["stop_price"] = json!("98")),
    );
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;
    assert_eq!(record.outcome, Outcome::EntryProposed);
    assert_eq!(record.proposals.len(), 2);
    assert_eq!(record.proposals[1].revision, 1);
    assert_eq!(record.verdicts.len(), 2);
}

#[tokio::test]
async fn a_declined_revision_ends_with_no_revision_offered_after_veto() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("veto", None));
    rig.script(AgentRole::Strategist, declines());
    let record = run_one(&mut rig).await;
    assert_eq!(reason(&record), NoActionReason::NoRevisionOfferedAfterVeto);
    assert_eq!(record.verdicts.len(), 1);
    assert_eq!(rig.provider.requests_for(AgentRole::RiskManager).len(), 1);
}

#[tokio::test]
async fn a_first_veto_without_room_for_a_revision_and_its_review_ends_at_the_limit() {
    let mut rig = rig();
    analysts(&rig);
    // Two invalid answers burn the budget: 2 analysts + 2 strategist attempts + 1 risk = 5 used.
    rig.script(AgentRole::Strategist, json!({"decision":"entry"}));
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("veto", None));
    let record = run_one(&mut rig).await;
    assert_eq!(record.invocations, 5);
    assert_eq!(reason(&record), NoActionReason::InvocationLimitReached);
    assert_eq!(
        rig.provider.requests_for(AgentRole::Strategist).len(),
        2,
        "no revision asked"
    );
}

#[tokio::test]
async fn a_position_too_small_to_trade_ends_without_a_risk_manager_call() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(
        AgentRole::Strategist,
        entry_with(|p| p["requested_quantity"] = json!("0.00001")),
    );
    let record = run_one(&mut rig).await;
    assert_eq!(reason(&record), NoActionReason::PositionTooSmallToTrade);
    assert!(rig.provider.requests_for(AgentRole::RiskManager).is_empty());
    assert_eq!(record.proposals.len(), 1, "the sized proposal is kept");
    assert!(record.verdicts.is_empty());
}

#[tokio::test]
async fn a_risk_manager_output_that_touches_the_proposal_fails_validation() {
    for key in [
        "price",
        "stop_price",
        "target_price",
        "entry_method",
        "tolerance",
        "order_quantity",
    ] {
        let mut rig = rig();
        analysts(&rig);
        rig.script(AgentRole::Strategist, entry());
        let mut bad = risk("approve", None);
        bad[key] = json!("90");
        rig.script(AgentRole::RiskManager, bad.clone());
        rig.script(AgentRole::RiskManager, bad);
        let record = run_one(&mut rig).await;
        assert_eq!(reason(&record), NoActionReason::ValidationFailed, "{key}");
        assert_eq!(record.validation_errors.len(), 2, "{key}");
    }
}

#[tokio::test]
async fn a_reduce_that_does_not_lower_the_quantity_fails_validation() {
    let mut rig = rig();
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("reduce", Some("500")));
    rig.script(AgentRole::RiskManager, risk("reduce", Some("0.5")));
    let record = run_one(&mut rig).await;
    assert_eq!(record.validation_errors.len(), 1);
    assert!(
        record.validation_errors[0]
            .error
            .contains("below the proposed quantity")
    );
    assert_eq!(
        record.outcome,
        Outcome::EntryProposed,
        "the retry reduced it properly"
    );
}

#[tokio::test]
async fn a_strong_disagreement_reaches_the_strategist_and_the_risk_manager() {
    let mut rig = rig();
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    let mut bearish = news("bearish");
    bearish["confidence"] = json!("high");
    rig.script(AgentRole::NewsAnalyst, bearish);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;
    let d = record.disagreement.as_ref().unwrap();
    assert!(d.present && d.strong);
    assert_eq!(
        content(&rig, AgentRole::RiskManager)["disagreement"]["strong"],
        true
    );
    assert_eq!(
        content(&rig, AgentRole::Strategist)["disagreement"]["present"],
        true
    );
}

#[tokio::test]
async fn an_order_value_above_capital_is_flagged() {
    let mut rig = rig();
    analysts(&rig);
    // A one-unit stop distance makes the 1% risk buy more than the capital is worth.
    rig.script(
        AgentRole::Strategist,
        entry_with(|p| p["stop_price"] = json!("99.9")),
    );
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;
    let p = &record.proposals[0];
    assert!(
        dec(&p.order_value)
            > dec(record.agent_snapshot.as_ref().unwrap()["capital"]
                .as_str()
                .unwrap())
    );
    assert_eq!(p.flags, ["order_value_exceeds_capital"]);
}

#[tokio::test]
async fn every_structurally_impossible_proposal_is_discarded_as_invalid() {
    type Change = fn(&mut Value);
    let cases: [(&str, Change); 8] = [
        ("stop at the reference", |p| p["stop_price"] = json!("100")),
        ("stop above the reference", |p| {
            p["stop_price"] = json!("101")
        }),
        ("target at the reference", |p| {
            p["target_price"] = json!("100")
        }),
        ("target below the reference", |p| {
            p["target_price"] = json!("99")
        }),
        ("tolerance zero", |p| p["tolerance"] = json!("0")),
        ("tolerance above 5%", |p| p["tolerance"] = json!("0.06")),
        ("no target and no time exit", |p| {
            p["target_price"] = Value::Null
        }),
        ("time exit of zero candles", |p| {
            p["target_price"] = Value::Null;
            p["time_exit_candles"] = json!(0);
        }),
    ];
    let mut more: Vec<(&str, Change)> = cases.into_iter().collect();
    more.push(("time exit of 201 candles", |p| {
        p["target_price"] = Value::Null;
        p["time_exit_candles"] = json!(201);
    }));
    more.push(("missing element", |p| {
        p.as_object_mut().unwrap().remove("stop_price");
    }));
    for (name, change) in more {
        let mut rig = rig();
        analysts(&rig);
        rig.script(AgentRole::Strategist, entry_with(change));
        rig.script(AgentRole::Strategist, entry_with(change));
        let record = run_one(&mut rig).await;
        assert_eq!(reason(&record), NoActionReason::ValidationFailed, "{name}");
        assert!(record.proposals.is_empty(), "{name}: nothing is sized");
        assert!(
            rig.provider.requests_for(AgentRole::RiskManager).is_empty(),
            "{name}"
        );
    }
}

fn configured(limit: LimitKey, value: Decimal) -> ResolvedConfig {
    let mut settings = SettingsLayer::default();
    settings.limits.insert(limit, value);
    resolve(
        pair(),
        Interval::H1,
        &[Layer::new(Source::CommandLine, settings)],
    )
}

#[tokio::test]
async fn sizing_uses_the_configured_risk_per_trade_not_a_constant_one_percent() {
    let config = configured(LimitKey::RiskPerTrade, Decimal::new(5, 1));
    assert!(validation_errors(&config).is_empty());
    assert_eq!(
        PolicyLimits::from_resolved(&config).risk_per_trade,
        Decimal::new(5, 1)
    );
    let mut rig = rig_with(config);
    analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;
    assert_eq!(record.outcome, Outcome::EntryProposed);
    let p = &record.proposals[0];
    assert_eq!(
        dec(&p.risk_fraction),
        Decimal::new(5, 3),
        "0.5 % as a fraction"
    );
    let (quantity, _) = expected_quantity(&record);
    assert_eq!(dec(&p.quantity), quantity);
    let capital = dec(record.agent_snapshot.as_ref().unwrap()["capital"]
        .as_str()
        .unwrap());
    assert!(
        dec(&p.max_loss) <= capital * Decimal::new(5, 3),
        "at most 0.5% of capital"
    );
}

#[test]
fn out_of_bounds_limits_are_rejected_and_the_defaults_stay_in_force() {
    for (key, value) in [
        (LimitKey::RiskPerTrade, Decimal::from(3)),
        (LimitKey::RiskPerTrade, Decimal::new(5, 2)),
        (LimitKey::LiquidityFraction, Decimal::from(6)),
        (LimitKey::PositionValueCap, Decimal::from(5)),
    ] {
        let errors = validation_errors(&configured(key, value));
        assert_eq!(errors.len(), 1, "{} = {value}", key.key());
        let text = errors[0].render();
        assert!(text.contains("outside the allowed range"), "{text}");
        assert!(text.contains("no Instance was started"), "{text}");
    }
    let defaults =
        PolicyLimits::from_resolved(&ResolvedConfig::with_defaults(pair(), Interval::H1));
    assert_eq!(defaults.risk_per_trade, Decimal::ONE);
    assert_eq!(defaults.position_value_cap, Decimal::ONE_HUNDRED);
    assert_eq!(defaults.min_reward_to_risk, Decimal::new(15, 1));
    assert_eq!(defaults.liquidity_fraction, Decimal::ONE);
}
