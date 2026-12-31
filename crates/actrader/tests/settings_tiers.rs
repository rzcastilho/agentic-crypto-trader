//! US5 (011): a model tier per agent role (US5-AS1 to AS5; FR-027 to FR-029, research R11).
//! The Operator assigns `standard` or `advanced` to each role; a change applies from the next
//! cycle, and the usage records show the tier and model each role ran on. Hermetic: manual
//! clock, scripted provider, fake exchange, no network.

mod common;

use std::sync::Arc;

use actrader::agents::roles::{AgentRole, ModelTier};
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, SharedAudit};
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::decode_decision_v4;
use actrader::audit::record::{DecisionRecordV2, DecisionRecordV4};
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
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::{Gateway, GatewayConfig};
use actrader::market::agent_view::AgentSeries;
use actrader::market::driver::CandleClose;
use actrader::market::snapshot::BookView;
use actrader::market::state::{MarketState, Now};
use common::control::DeskRig;
use common::execution::ExecRig;
use common::policy::T0 as POLICY_T0;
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

fn entry() -> Value {
    json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
        "reasoning":"strategist reasoning","proposal":{
        "side":"buy","entry_method":"limit","reference_price":"100","tolerance":"0.005",
        "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
        "rationale":"trend","evidence":[],"requested_quantity":null}})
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

fn config_with(tiers: &[(AgentRole, ModelTier)]) -> ResolvedConfig {
    let mut config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    for (role, tier) in tiers {
        config
            .ai
            .tiers
            .insert(*role, Sourced::new(*tier, Source::CommandLine));
    }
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

/// `(role, tier, model)` of every usage line of a Decision Record, in request order.
fn usage_of(record: &Record) -> Vec<(AgentRole, ModelTier, String)> {
    record
        .usage
        .iter()
        .map(|u| (u.role, u.tier, u.model.clone()))
        .collect()
}

fn tier_for(usage: &[(AgentRole, ModelTier, String)], role: AgentRole) -> (ModelTier, String) {
    let (_, tier, model) = usage
        .iter()
        .find(|(r, _, _)| *r == role)
        .unwrap_or_else(|| panic!("no usage line for {role:?}"));
    (*tier, model.clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_defaults_are_standard_analysts_and_advanced_decision_makers_with_a_note_each() {
    let rig = SettingsRig::start().await;
    for (role, expected) in [
        (AgentRole::MarketAnalyst, "standard"),
        (AgentRole::NewsAnalyst, "standard"),
        (AgentRole::Strategist, "advanced"),
        (AgentRole::RiskManager, "advanced"),
    ] {
        let row = rig.row(&format!("tier.{}", role.as_str())).await;
        assert_eq!(row["value"], expected, "{role:?}");
        assert_eq!(row["default"], expected, "{role:?}");
        assert_eq!(row["source"]["kind"], "default", "{role:?}");
        assert_eq!(row["options"], json!(["standard", "advanced"]));
        assert!(
            !row["role_note"].as_str().unwrap().is_empty(),
            "a note on what the role does: {row}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_shows_a_tier_row_with_its_role_note_and_a_form_per_role() {
    let rig = SettingsRig::start().await;
    let page = rig.get("/settings").await;
    assert_eq!(page.status, 200, "{}", page.body);
    for role in AgentRole::ALL {
        let key = format!("tier.{}", role.as_str());
        assert!(
            page.body.contains(&format!("data-key=\"{key}\"")),
            "no row {key}"
        );
    }
    assert_eq!(page.body.matches("data-field=\"role-note\"").count(), 4);
    assert!(
        page.body
            .contains("<option value=\"advanced\" selected>advanced</option>")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tier_change_needs_no_confirmation_and_is_recorded_as_a_model_tier_change() {
    let rig = SettingsRig::start().await;
    let preview = rig
        .post(
            "/api/settings/tier.news_analyst/preview",
            &json!({"request_id": rig.request_id(), "value": "advanced"}),
        )
        .await;
    assert_eq!(preview.status, 200, "{}", preview.body);
    assert_eq!(json_of(&preview)["confirmation"], Value::Null);

    let response = rig.change("tier.news_analyst", "advanced").await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(json_of(&response)["outcome"], "pending");
    let actions = rig.operator_actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["action_type"], "model_tier_change");
    assert_eq!(actions[0]["settings"]["setting"], "tier.news_analyst");
    assert_eq!(actions[0]["settings"]["previous"], "standard");
    assert_eq!(actions[0]["settings"]["new"], "advanced");
    let row = rig.row("tier.news_analyst").await;
    assert_eq!(
        row["value"], "standard",
        "still in force until the next close"
    );
    assert_eq!(row["pending"]["value"], "advanced");
    // The other roles are untouched.
    assert_eq!(rig.row("tier.strategist").await["pending"], Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_tier_is_refused_with_the_role_and_the_available_tiers_and_recorded() {
    let rig = SettingsRig::start().await;
    let refused = rig.change("tier.strategist", "premium").await;
    assert_eq!(refused.status, 422, "{}", refused.body);
    let body = json_of(&refused);
    assert_eq!(body["outcome"], "refused");
    assert_eq!(body["reason"], "unknown_tier");
    assert_eq!(body["role"], "strategist");
    assert_eq!(body["available"], json!(["standard", "advanced"]));
    let actions = rig.operator_actions();
    assert_eq!(actions.len(), 1, "the refusal is on the trail");
    assert_eq!(actions[0]["action_type"], "model_tier_change");
    assert_eq!(actions[0]["outcome"], "refused");
    assert_eq!(actions[0]["settings"]["new"], "premium");
    assert_eq!(rig.row("tier.strategist").await["value"], "advanced");
    assert_eq!(rig.row("tier.strategist").await["pending"], Value::Null);
}

#[tokio::test(start_paused = true)]
async fn a_change_applies_from_the_next_cycle_and_the_usage_shows_it_for_that_role_only() {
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
            SettingKey::Tier(AgentRole::NewsAnalyst),
            SettingValue::Tier(ModelTier::Advanced),
        ))
        .await
        .expect("answer");
    assert!(
        matches!(outcome, SettingsOutcome::Pending { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        operator_actions(&desk)[0]["action_type"],
        "model_tier_change"
    );

    // US5-AS4: a cycle before the candle close keeps the tiers it began with.
    let start = clock.now();
    script(&rig.provider, &[entry()]);
    rig.cycle_at(start).await;
    // The next one, after the close, runs the news analyst on the advanced tier.
    script(&rig.provider, &[entry()]);
    rig.cycle_at(start + time::Duration::hours(1)).await;

    let records = records_of(&rig.trail);
    assert_eq!(records.len(), 2);
    let (before, after) = (usage_of(&records[0]), usage_of(&records[1]));
    assert_eq!(
        tier_for(&before, AgentRole::NewsAnalyst),
        (ModelTier::Standard, "claude-sonnet-5-5".to_owned())
    );
    assert_eq!(
        tier_for(&after, AgentRole::NewsAnalyst),
        (ModelTier::Advanced, "claude-opus-5-5".to_owned())
    );
    for role in [
        AgentRole::MarketAnalyst,
        AgentRole::Strategist,
        AgentRole::RiskManager,
    ] {
        assert_eq!(
            tier_for(&before, role),
            tier_for(&after, role),
            "{role:?} unchanged"
        );
    }
    // The request itself went to the model of the tier.
    let news_requests = rig.provider.requests_for(AgentRole::NewsAnalyst);
    assert_eq!(news_requests[0].request.model, "claude-sonnet-5-5");
    assert_eq!(news_requests[1].request.model, "claude-opus-5-5");
    // The record's `config` map shows the tier the cycle ran under.
    assert_eq!(records[1].config["tier.news_analyst"]["value"], "advanced");
}

#[tokio::test(start_paused = true)]
async fn the_policy_result_is_the_same_under_every_tier_assignment() {
    let mut results = Vec::new();
    for tier in ModelTier::ALL {
        let tiers: Vec<_> = AgentRole::ALL.into_iter().map(|r| (r, tier)).collect();
        let mut rig = rig(fresh_clock(), &config_with(&tiers), None);
        script(&rig.provider, &[entry()]);
        rig.cycle_at(POLICY_T0).await;
        let usage = usage_of(&records_of(&rig.trail)[0]);
        assert!(usage.iter().all(|(_, t, _)| *t == tier), "{usage:?}");
        let mut found = policy_results(&rig.trail);
        assert_eq!(found.len(), 1);
        assert!(!found[0].as_array().unwrap().is_empty(), "{tier}");
        results.push(found.remove(0));
    }
    assert_eq!(results[0], results[1], "{results:?}");
}

fn start_args(tiers: &[&str]) -> StartArgs {
    StartArgs {
        pair: "BTC/USDT".into(),
        interval: "1h".into(),
        mode: None,
        exchange: None,
        allocation: None,
        port: None,
        limit: Vec::new(),
        slippage: None,
        event_move: None,
        strategy_profile: None,
        tier: tiers.iter().map(|t| (*t).to_owned()).collect(),
        ai_daily_cap: None,
        profile: None,
        fresh: false,
        on_difference: None,
    }
}

#[test]
fn the_tier_flag_is_repeatable_and_wins_from_the_command_line_source() {
    let config = start_args(&["strategist=standard", "news_analyst=advanced"])
        .resolve_command_line()
        .unwrap();
    assert_eq!(
        config.ai.tier_of(AgentRole::Strategist),
        ModelTier::Standard
    );
    assert_eq!(
        config.ai.tiers[&AgentRole::Strategist].source,
        Source::CommandLine
    );
    assert_eq!(
        config.ai.tier_of(AgentRole::NewsAnalyst),
        ModelTier::Advanced
    );
    assert_eq!(
        config.ai.tier_of(AgentRole::RiskManager),
        ModelTier::Advanced
    );
    assert_eq!(
        config.ai.tiers[&AgentRole::RiskManager].source,
        Source::Default
    );
}

#[test]
fn a_bad_tier_flag_names_the_role_the_source_and_what_is_available() {
    let error = start_args(&["strategist=premium"])
        .resolve_command_line()
        .unwrap_err();
    assert_eq!(error.exit_code(), 2);
    let text = error.render();
    assert!(
        text.contains("tier.strategist (from command line)"),
        "{text}"
    );
    assert!(
        text.contains("standard") && text.contains("advanced"),
        "{text}"
    );

    let text = start_args(&["trader=standard"])
        .resolve_command_line()
        .unwrap_err()
        .render();
    for role in AgentRole::ALL {
        assert!(text.contains(role.as_str()), "{text}");
    }
    assert!(start_args(&["strategist"]).resolve_command_line().is_err());
}
