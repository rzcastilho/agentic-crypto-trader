//! US4 (011): a strategy profile per Instance (US4-AS1 to AS8; FR-023 to FR-026, research R9,
//! R10). Four embedded profiles feed only the Strategist; the discretionary profile states a
//! typed style; every record carries the choice. Hermetic: manual clock, scripted provider,
//! fake exchange, no network.

mod common;

use std::sync::Arc;
use std::time::Duration;

use actrader::agents::roles::AgentRole;
use actrader::agents::strategy_profiles::{StrategyChoice, StrategyProfile, Style};
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, SharedAudit};
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::decode_decision_v4;
use actrader::audit::record::{DecisionRecordV2, DecisionRecordV4, Outcome};
use actrader::audit::trail::TrailWriter;
use actrader::cli::StartArgs;
use actrader::clock::Clock;
use actrader::config::settings::{SettingKey, SettingValue};
use actrader::config::{ResolvedConfig, Source, Sourced};
use actrader::control::request::{Origin, SettingChange, SettingsOutcome};
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::execution::RecordRef;
use actrader::execution::executor::{EntryOrigin, ExecutableAction};
use actrader::execution::task::ExecutionReport;
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::{Gateway, GatewayConfig};
use actrader::market::MarketTick;
use actrader::market::agent_view::AgentSeries;
use actrader::market::driver::CandleClose;
use actrader::market::snapshot::BookView;
use actrader::market::state::{MarketState, Now};
use actrader::policy::input::OrderMethod;
use common::control::DeskRig;
use common::execution::{ExecRig, approved_with, book, closed_candle, forming_candle};
use common::policy::{PolicyInput, T0 as POLICY_T0};
use common::settings::{SettingsRig, json_of, operator_actions};
use common::trail::read_lines;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::OffsetDateTime;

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

/// A close the cycle may decide on, at `close_time`: warm, fresh, with a book and 120 candles.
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

fn entry(style: Option<&str>) -> Value {
    let mut value = json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
        "reasoning":"strategist reasoning","proposal":{
        "side":"buy","entry_method":"limit","reference_price":"100","tolerance":"0.005",
        "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
        "rationale":"trend","evidence":[],"requested_quantity":null}});
    if let Some(style) = style {
        value["chosen_style"] = json!(style);
    }
    value
}

fn approve() -> Value {
    json!({"verdict":"approve","quantity":null,"reasons":["because"],"concerns":["watch the gap"],
           "invalidation":"a gap","reasoning":"risk reasoning"})
}

/// Scripts the two analysts, then the Strategist's answers, then an approving Risk Manager.
fn script(provider: &ScriptedProvider, strategist: &[Value]) {
    provider.push(AgentRole::MarketAnalyst, Step::respond(market()));
    provider.push(AgentRole::NewsAnalyst, Step::respond(news()));
    for answer in strategist {
        provider.push(AgentRole::Strategist, Step::respond(answer.clone()));
    }
    provider.push(AgentRole::RiskManager, Step::respond(approve()));
}

/// A format-8 Decision Record: the v2 fields by deref, the strategy choice by method.
struct Record(DecisionRecordV4);

impl std::ops::Deref for Record {
    type Target = DecisionRecordV2;
    fn deref(&self) -> &DecisionRecordV2 {
        &self.0.base.base
    }
}

impl Record {
    fn strategy_choice(&self) -> StrategyChoice {
        self.0.strategy_choice()
    }
}

fn records_of(trail: &std::path::Path) -> Vec<Record> {
    read_lines(trail)
        .iter()
        .map(|line| Envelope::parse(line).unwrap())
        .filter(|envelope| envelope.kind == EntryKind::Decision)
        .map(|envelope| Record(decode_decision_v4(&envelope).unwrap()))
        .collect()
}

/// The `policy_evaluations` of every Decision Record: verdict and rule results only.
fn policy_results(trail: &std::path::Path) -> Vec<Value> {
    read_lines(trail)
        .iter()
        .map(|line| Envelope::parse(line).unwrap())
        .filter(|envelope| envelope.kind == EntryKind::Decision)
        .map(|envelope| {
            let entry: Value = serde_json::from_str(envelope.entry.get()).unwrap();
            let evaluations = entry["policy_evaluations"].as_array().cloned();
            Value::Array(
                evaluations
                    .into_iter()
                    .flatten()
                    .map(|e| json!({"verdict": e["verdict"], "results": e["results"]}))
                    .collect(),
            )
        })
        .collect()
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<actrader::clock::ManualClock>,
    runner: CycleRunner,
    provider: Arc<ScriptedProvider>,
    trail: std::path::PathBuf,
}

fn rig(
    clock: Arc<actrader::clock::ManualClock>,
    config: &ResolvedConfig,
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
        GatewayConfig::default(),
    ));
    let instance_id = ids.next_id();
    let mut runner = CycleRunner::new(
        instance_id,
        writer,
        clock.clone(),
        ids,
        config,
        SharedAudit::default(),
    )
    .with_agents(AgentTeam {
        gateway,
        news: Arc::new(actrader::news::NoNews),
    });
    if let Some(desk) = desk {
        runner = runner.with_settings(desk);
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
    /// One cycle for the candle that closed at `close_time`, learned 200 ms later.
    async fn cycle_at(&mut self, close_time: OffsetDateTime) {
        self.clock
            .set_wall(close_time + time::Duration::milliseconds(200));
        self.runner
            .handle_async(ready_close(close_time, self.clock.as_ref()))
            .await
            .unwrap();
    }
}

/// A clock at the start of an hour; a runner ignores a close from before it was built.
fn fresh_clock() -> Arc<actrader::clock::ManualClock> {
    Arc::new(actrader::clock::ManualClock::new(POLICY_T0))
}

fn config_under(profile: StrategyProfile) -> ResolvedConfig {
    let mut config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    config.strategy_profile = Sourced::new(profile, Source::CommandLine);
    config
}

fn change(key: SettingKey, value: SettingValue) -> SettingChange {
    SettingChange {
        request_id: uuid::Uuid::now_v7(),
        key,
        value,
        origin: Origin::CommandLine,
        confirmed: false,
        confirmation_text: String::new(),
        confirmed_against: None,
        figures_used: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_default_is_trend_following_from_the_default_source_with_four_options() {
    let rig = SettingsRig::start().await;
    let row = rig.row("strategy_profile").await;
    assert_eq!(row["value"], "trend_following");
    assert_eq!(row["source"]["kind"], "default");
    assert_eq!(row["version"], 1);
    let profiles = row["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 4);
    for profile in profiles {
        assert!(!profile["summary"].as_str().unwrap().is_empty());
        assert!(!profile["description"].as_str().unwrap().is_empty());
        assert!(!profile["parameters"].as_array().unwrap().is_empty());
    }
    assert!(
        row["open_position_note"]
            .as_str()
            .unwrap()
            .contains("open position")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_needs_no_confirmation_is_recorded_with_both_ids_and_an_unknown_name_is_refused() {
    let rig = SettingsRig::start().await;
    let preview = rig
        .post(
            "/api/settings/strategy_profile/preview",
            &json!({"request_id": rig.request_id(), "value": "breakout"}),
        )
        .await;
    assert_eq!(preview.status, 200, "{}", preview.body);
    assert_eq!(json_of(&preview)["confirmation"], Value::Null);

    let response = rig.change("strategy_profile", "breakout").await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(json_of(&response)["outcome"], "pending");
    let actions = rig.operator_actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["action_type"], "strategy_profile_change");
    assert_eq!(actions[0]["settings"]["previous"], "trend_following@1");
    assert_eq!(actions[0]["settings"]["new"], "breakout@1");
    let row = rig.row("strategy_profile").await;
    assert_eq!(row["value"], "trend_following", "still in force");
    assert_eq!(row["pending"]["value"], "breakout@1");

    // US4-AS8: a name outside the four changes nothing and names the four.
    let refused = rig.change("strategy_profile", "momentum").await;
    assert_eq!(refused.status, 422, "{}", refused.body);
    let body = json_of(&refused);
    let accepted = body["accepted"].as_str().unwrap();
    for name in StrategyProfile::names() {
        assert!(accepted.contains(name), "{accepted}");
    }
    assert_eq!(rig.operator_actions().len(), 1, "nothing more was recorded");
}

#[tokio::test(start_paused = true)]
async fn the_next_record_carries_the_new_profile_and_the_strategist_is_given_its_text() {
    let desk = DeskRig::start(ExecRig::start(), 0);
    let clock = desk.rig.harness.clock.clone();
    let mut rig = rig(
        clock.clone(),
        &ResolvedConfig::with_defaults(pair(), Interval::H1),
        Some(desk.desk.clone()),
    );
    let outcome = desk
        .desk
        .apply_setting(change(
            SettingKey::StrategyProfile,
            SettingValue::Strategy(StrategyProfile::Breakout),
        ))
        .await
        .expect("answer");
    assert!(
        matches!(outcome, SettingsOutcome::Pending { .. }),
        "{outcome:?}"
    );
    let actions = operator_actions(&desk);
    assert_eq!(actions[0]["action_type"], "strategy_profile_change");

    // A cycle before the candle close runs under the profile in force.
    let start = clock.now();
    script(&rig.provider, &[entry(None)]);
    rig.cycle_at(start).await;
    // The next one, after the close, runs under the new profile.
    script(&rig.provider, &[entry(None)]);
    rig.cycle_at(start + time::Duration::hours(1)).await;

    let records = records_of(&rig.trail);
    assert_eq!(records.len(), 2);
    let choices: Vec<_> = records.iter().map(|r| r.strategy_choice()).collect();
    assert_eq!(choices[0].profile(), StrategyProfile::TrendFollowing);
    assert_eq!(choices[1].profile(), StrategyProfile::Breakout);
    assert_eq!(choices[1].version(), 1);
    assert_eq!(records[1].versions.strategy_profile, "breakout@1");
    assert_eq!(records[1].config["strategy_profile"]["value"], "breakout@1");

    let given: Vec<String> = rig
        .provider
        .requests_for(AgentRole::Strategist)
        .iter()
        .map(|c| format!("{:?}", c.request))
        .collect();
    assert!(given[0].contains("trend_following@1"), "{}", given[0]);
    assert!(!given[0].contains("breakout@1"));
    assert!(
        given[1].contains(
            StrategyProfile::Breakout
                .content()
                .description
                .lines()
                .next()
                .unwrap()
        )
    );
    // The market and news analysts are never told the profile.
    for role in [
        AgentRole::MarketAnalyst,
        AgentRole::NewsAnalyst,
        AgentRole::RiskManager,
    ] {
        for captured in rig.provider.requests_for(role) {
            assert!(!format!("{:?}", captured.request).contains("breakout@1"));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn discretionary_must_state_a_valid_style_and_a_fixed_profile_must_not() {
    // No style: invalid, one retry with the error, and no order when the retry is no better.
    let mut rig = rig(
        fresh_clock(),
        &config_under(StrategyProfile::Discretionary),
        None,
    );
    script(&rig.provider, &[entry(None), entry(Some("scalping"))]);
    rig.cycle_at(POLICY_T0).await;
    let record = records_of(&rig.trail).remove(0);
    assert_eq!(rig.provider.requests_for(AgentRole::Strategist).len(), 2);
    assert_ne!(record.outcome, Outcome::EntryProposed);
    assert!(record.proposals.is_empty());
    assert_eq!(
        record.strategy_choice().profile(),
        StrategyProfile::Discretionary
    );
    assert_eq!(record.strategy_choice().chosen_style(), None);

    // A valid style on the retry is recorded with the choice.
    let mut rig = self::rig(
        fresh_clock(),
        &config_under(StrategyProfile::Discretionary),
        None,
    );
    script(&rig.provider, &[entry(None), entry(Some("mean_reversion"))]);
    rig.cycle_at(POLICY_T0).await;
    let record = records_of(&rig.trail).remove(0);
    assert_eq!(record.outcome, Outcome::EntryProposed);
    assert_eq!(
        record.strategy_choice(),
        StrategyChoice::new(StrategyProfile::Discretionary, Some(Style::MeanReversion)).unwrap()
    );

    // A fixed profile with any style: invalid output.
    let mut rig = self::rig(
        fresh_clock(),
        &config_under(StrategyProfile::Breakout),
        None,
    );
    script(
        &rig.provider,
        &[entry(Some("breakout")), entry(Some("breakout"))],
    );
    rig.cycle_at(POLICY_T0).await;
    let record = records_of(&rig.trail).remove(0);
    assert_ne!(record.outcome, Outcome::EntryProposed);
    assert_eq!(record.strategy_choice().chosen_style(), None);
    assert_eq!(rig.provider.requests_for(AgentRole::Strategist).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn the_policy_result_is_the_same_under_every_profile() {
    let mut results = Vec::new();
    for profile in StrategyProfile::ALL {
        let mut rig = rig(fresh_clock(), &config_under(profile), None);
        let style = (profile == StrategyProfile::Discretionary).then_some("breakout");
        script(&rig.provider, &[entry(style)]);
        rig.cycle_at(POLICY_T0).await;
        let mut found = policy_results(&rig.trail);
        assert_eq!(found.len(), 1);
        assert!(!found[0].as_array().unwrap().is_empty(), "{profile}");
        results.push(found.remove(0));
    }
    assert!(
        results.windows(2).all(|pair| pair[0] == pair[1]),
        "{results:?}"
    );
}

/// An approved limit entry like the one `execution_results` opens.
fn approved_entry() -> (ExecutableAction, uuid::Uuid) {
    let (evaluation, approval) = approved_with(&PolicyInput::new(), |evaluation| {
        evaluation.action.method = Some(OrderMethod::Limit);
    });
    let cycle_id = evaluation.cycle_id;
    let action = ExecutableAction::Approved {
        origin: EntryOrigin::Automatic,
        action: evaluation.action,
        approval,
        cycle_id,
        record_ref: RecordRef {
            cycle_id,
            record_seq: 3,
        },
        time_exit_candles: Some(12),
        approving_close: POLICY_T0,
    };
    (action, cycle_id)
}

#[tokio::test(start_paused = true)]
async fn orders_and_the_closing_trade_carry_the_profile_the_entry_was_decided_under() {
    let rig = ExecRig::start();
    let (action, cycle_id) = approved_entry();
    let breakout = StrategyChoice::new(StrategyProfile::Breakout, None).unwrap();
    rig.handle.cycle_strategy(cycle_id, breakout);
    let at = POLICY_T0;
    rig.feed([MarketTick::Book(book("100.1", "100.2", at))])
        .await;
    let report = rig.handle.execute(action).await;
    assert!(
        matches!(report, ExecutionReport::EntryPlaced { .. }),
        "{report:?}"
    );
    rig.feed([MarketTick::Forming(forming_candle(
        at,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    assert!(rig.handle.snapshot().await.position.is_some());
    // The profile in force changes before the trade closes: the trade keeps the entry's.
    let (_, other_cycle) = approved_entry();
    rig.handle.cycle_strategy(
        other_cycle,
        StrategyChoice::new(StrategyProfile::MeanReversion, None).unwrap(),
    );
    rig.harness.advance(Duration::from_secs(300));
    rig.feed([MarketTick::Closed(closed_candle(
        at + time::Duration::minutes(5),
        ["95", "96", "94", "95.5"],
        "50",
    ))])
    .await;
    assert_eq!(rig.handle.snapshot().await.position, None);

    let entries = rig.execution_entries();
    let stamped = |event: &str| -> Vec<String> {
        entries
            .iter()
            .filter(|e| e["event"] == event && !e["strategy"].is_null())
            .map(|e| {
                let choice: StrategyChoice = serde_json::from_value(e["strategy"].clone()).unwrap();
                choice.profile().id()
            })
            .collect()
    };
    // The entry order and the stop and target orders placed for it.
    let orders = stamped("order_request");
    assert!(
        !orders.is_empty() && orders.iter().all(|id| id == "breakout@1"),
        "{orders:?}"
    );
    assert_eq!(stamped("position_closed"), ["breakout@1"]);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_open_position_keeps_its_stop_and_target_when_the_profile_changes() {
    let desk = DeskRig::start(ExecRig::start(), 0);
    let (action, _) = approved_entry();
    let at = POLICY_T0;
    desk.rig
        .feed([MarketTick::Book(book("100.1", "100.2", at))])
        .await;
    let report = desk.rig.handle.execute(action).await;
    assert!(
        matches!(report, ExecutionReport::EntryPlaced { .. }),
        "{report:?}"
    );
    desk.rig
        .feed([MarketTick::Forming(forming_candle(
            at,
            ["100.5", "101", "100.19", "100.4"],
            "200",
        ))])
        .await;
    let before = desk.rig.handle.snapshot().await;
    assert!(before.position.is_some());

    desk.desk
        .apply_setting(change(
            SettingKey::StrategyProfile,
            SettingValue::Strategy(StrategyProfile::Discretionary),
        ))
        .await
        .expect("answer");
    let _ = desk.desk.promote_due().await;
    assert_eq!(desk.rig.handle.snapshot().await, before);
}

#[test]
fn an_unknown_profile_name_at_start_is_refused_naming_the_setting_the_source_and_the_four() {
    let args = StartArgs {
        pair: "BTC/USDT".into(),
        interval: "1h".into(),
        mode: None,
        exchange: None,
        allocation: None,
        port: None,
        limit: Vec::new(),
        slippage: None,
        event_move: None,
        strategy_profile: Some("momentum".into()),
        tier: Vec::new(),
        ai_daily_cap: None,
        profile: None,
        fresh: false,
        on_difference: None,
    };
    let error = args.resolve_command_line().unwrap_err();
    assert_eq!(error.exit_code(), 2);
    let text = error.render();
    assert!(
        text.contains("setting: strategy_profile (from command line)"),
        "{text}"
    );
    for name in StrategyProfile::names() {
        assert!(text.contains(name), "{text}");
    }

    let mut ok = StartArgs {
        strategy_profile: Some("breakout".into()),
        tier: Vec::new(),
        ..args
    };
    let config = ok.resolve_command_line().unwrap();
    assert_eq!(config.strategy_profile.value, StrategyProfile::Breakout);
    assert_eq!(config.strategy_profile.source, Source::CommandLine);
    ok.strategy_profile = None;
    let config = ok.resolve_command_line().unwrap();
    assert_eq!(
        config.strategy_profile.value,
        StrategyProfile::TrendFollowing
    );
    assert_eq!(config.strategy_profile.source, Source::Default);
}
