//! US2 (012): the Operator knows the expected spend before starting (QS7, QS8, QS26).
//! The start refuses what cannot be capped, says how far the cap is enforced, records the cap and
//! prices in force before the first cycle, and puts the proposal in force when prices arrive
//! later. Hermetic: manual clock, scripted provider, fake exchange, stand-in programs.

mod common;

use std::sync::Arc;

use actrader::agents::roles::{AgentRole, ModelTier};
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, SharedAudit};
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::decode_decision_v4;
use actrader::audit::record::DecisionRecordV4;
use actrader::audit::trail::TrailWriter;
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
use common::trail::read_lines;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::OffsetDateTime;

use actrader::audit::formats::decode_ai_spend_event;
use actrader::audit::spend_entry::{AiSpendEventEntry, SpendEventKind};
use actrader::config::ai::PriceKind;
use actrader::spend::StartPlan;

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

fn records_of(trail: &std::path::Path) -> Vec<Record> {
    read_lines(trail)
        .iter()
        .map(|line| Envelope::parse(line).unwrap())
        .filter(|envelope| envelope.kind == EntryKind::Decision)
        .map(|envelope| Record(decode_decision_v4(&envelope).unwrap()))
        .collect()
}

struct Record(DecisionRecordV4);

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
    let plan = StartPlan::build(config, &[]);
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
    })
    .with_spend_start(&plan);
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

fn events_of(trail: &std::path::Path) -> Vec<AiSpendEventEntry> {
    read_lines(trail)
        .iter()
        .map(|line| Envelope::parse(line).unwrap())
        .filter(|envelope| envelope.kind == EntryKind::AiSpendEvent)
        .map(|envelope| decode_ai_spend_event(&envelope).unwrap())
        .collect()
}

fn kinds(events: &[AiSpendEventEntry]) -> Vec<SpendEventKind> {
    events.iter().map(|e| e.event).collect()
}

fn claude_code_config() -> ResolvedConfig {
    let mut config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    config.ai.provider = Sourced::new("claude_code".to_owned(), Source::CommandLine);
    config
}

async fn set_prices(desk: &DeskRig, tier: ModelTier, input: i64, output: i64) {
    for (kind, value) in [
        (PriceKind::InputPerMtok, input),
        (PriceKind::OutputPerMtok, output),
    ] {
        let outcome = desk
            .desk
            .apply_setting(change(
                SettingKey::Price(tier, kind),
                SettingValue::Price(Some(Decimal::from(value))),
            ))
            .await
            .expect("answer");
        assert!(
            matches!(outcome, SettingsOutcome::Pending { .. }),
            "{outcome:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn every_start_records_the_cap_and_prices_in_force_before_the_first_cycle() {
    let mut config = claude_code_config();
    config.ai.prices.insert(
        (ModelTier::Standard, PriceKind::InputPerMtok),
        Sourced::new(Some(Decimal::from(1)), Source::CommandLine),
    );
    config.ai.prices.insert(
        (ModelTier::Standard, PriceKind::OutputPerMtok),
        Sourced::new(Some(Decimal::from(4)), Source::CommandLine),
    );
    config.ai.daily_spend_cap = Some(Sourced::new(Decimal::from(5), Source::CommandLine));
    let rig = rig(fresh_clock(), &config, None);
    let events = events_of(&rig.trail);
    assert_eq!(kinds(&events), [SpendEventKind::SettingsAtStart]);
    let figures = &events[0].figures;
    assert_eq!(figures["cap"], "5");
    assert_eq!(figures["cap_source"], "command line");
    assert_eq!(
        figures["prices"]["standard"],
        json!({"input_per_mtok": "1", "output_per_mtok": "4", "source": "command line"})
    );
    assert_eq!(figures["prices"]["advanced"], "unknown");
}

#[tokio::test(start_paused = true)]
async fn a_start_without_cap_or_prices_records_the_cap_as_none() {
    let rig = rig(fresh_clock(), &claude_code_config(), None);
    let events = events_of(&rig.trail);
    assert_eq!(kinds(&events), [SpendEventKind::SettingsAtStart]);
    assert_eq!(events[0].figures["cap"], Value::Null);
    assert_eq!(events[0].figures["cap_source"], "none");
    assert_eq!(events[0].figures["prices"]["standard"], "unknown");
}

/// QS26: a Claude Code Instance started `NotEnforced` with no cap goes `Partial`, then `Full`:
/// at the promotion that makes every tier priced the proposal is put in force and the next cycle
/// is guarded by that cap.
#[tokio::test(start_paused = true)]
async fn prices_set_later_put_the_proposal_in_force_when_every_tier_is_priced() {
    let desk = DeskRig::start(ExecRig::start(), 0);
    let clock = desk.rig.harness.clock.clone();
    let mut rig = rig(
        clock.clone(),
        &claude_code_config(),
        Some(desk.desk.clone()),
    );
    let start = clock.now();

    set_prices(&desk, ModelTier::Standard, 1, 4).await;
    script(&rig.provider, &[entry()]);
    rig.cycle_at(start).await;
    assert_eq!(
        kinds(&events_of(&rig.trail)),
        [SpendEventKind::SettingsAtStart],
        "nothing changes before the candle close"
    );
    script(&rig.provider, &[entry()]);
    rig.cycle_at(start + time::Duration::hours(1)).await;
    let events = events_of(&rig.trail);
    assert_eq!(
        kinds(&events),
        [
            SpendEventKind::SettingsAtStart,
            SpendEventKind::EnforcementChanged
        ],
        "partly priced: enforcement changes, no cap is proposed"
    );
    assert_eq!(events[1].figures["enforcement"], "partial");

    set_prices(&desk, ModelTier::Advanced, 5, 25).await;
    script(&rig.provider, &[entry()]);
    rig.cycle_at(start + time::Duration::hours(2)).await;
    script(&rig.provider, &[entry()]);
    rig.cycle_at(start + time::Duration::hours(3)).await;
    let events = events_of(&rig.trail);
    assert_eq!(
        kinds(&events),
        [
            SpendEventKind::SettingsAtStart,
            SpendEventKind::EnforcementChanged,
            SpendEventKind::EnforcementChanged,
            SpendEventKind::ProposedCapInForce
        ]
    );
    assert_eq!(events[2].figures["enforcement"], "full");
    // 5 % of 1,000 over 30 days, rounded up, is below 1.5 × the worst-case daily spend.
    assert_eq!(events[3].figures["cap"], "1.67");
    assert_eq!(events[3].figures["cap_source"], "proposed from interval");
    let records = records_of(&rig.trail);
    let last = records.last().unwrap().0.ai_spend.clone().expect("block");
    assert_eq!(last.cap.as_deref(), Some("1.67"));
    assert_eq!(last.enforcement, "full");
    let first = records.first().unwrap().0.ai_spend.clone().expect("block");
    assert_eq!(first.cap, None);
}

#[tokio::test(start_paused = true)]
async fn a_cap_already_in_force_is_kept_when_prices_arrive() {
    let desk = DeskRig::start(ExecRig::start(), 0);
    let clock = desk.rig.harness.clock.clone();
    let mut config = claude_code_config();
    config.ai.daily_spend_cap = Some(Sourced::new(Decimal::from(5), Source::CommandLine));
    let mut rig = rig(clock.clone(), &config, Some(desk.desk.clone()));
    let start = clock.now();

    set_prices(&desk, ModelTier::Standard, 1, 4).await;
    set_prices(&desk, ModelTier::Advanced, 5, 25).await;
    script(&rig.provider, &[entry()]);
    rig.cycle_at(start).await;
    script(&rig.provider, &[entry()]);
    rig.cycle_at(start + time::Duration::hours(1)).await;
    let events = events_of(&rig.trail);
    assert_eq!(
        kinds(&events),
        [
            SpendEventKind::SettingsAtStart,
            SpendEventKind::EnforcementChanged
        ],
        "only the enforcement change: the cap stays"
    );
    assert_eq!(events[0].figures["cap"], "5");
    assert_eq!(events[1].figures["enforcement"], "full");
    let records = records_of(&rig.trail);
    let last = records.last().unwrap().0.ai_spend.clone().expect("block");
    assert_eq!(last.cap.as_deref(), Some("5"));
}

// ---- the binary: refusals, notices, the summary and the event on a real start ----

use common::Home;
use common::fake_claude::FakeClaude;
use std::process::{Output, Stdio};

const PRICED: &str = "[ai.price.standard]\ninput_per_mtok = \"1\"\noutput_per_mtok = \"4\"\n\
                      [ai.price.advanced]\ninput_per_mtok = \"5\"\noutput_per_mtok = \"25\"\n";

fn write_config(home: &Home, text: &str) {
    let dir = home.path().join("config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), text).unwrap();
}

fn run_start(home: &Home, extra: &[&str]) -> Output {
    home.command()
        .args(["start", "BTC/USDT", "1h"])
        .args(extra)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn find_trail(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_trail(&path) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n == "trail.jsonl") {
            return Some(path);
        }
    }
    None
}

fn started_events(home: &Home) -> Vec<AiSpendEventEntry> {
    events_of(&find_trail(home.path()).expect("a trail"))
}

#[test]
fn an_unpriced_tier_on_the_anthropic_provider_refuses_the_start() {
    let home = Home::new();
    write_config(&home, "[ai]\nprovider = \"anthropic\"\n");
    let out = run_start(&home, &[]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty(), "nothing started");
    let stderr = String::from_utf8_lossy(&out.stderr);
    for expected in [
        "ai.price.standard.input_per_mtok",
        "ai.price.advanced.output_per_mtok",
        "settings page",
    ] {
        assert!(stderr.contains(expected), "{expected}: {stderr}");
    }
    assert!(find_trail(home.path()).is_none(), "no Instance was created");
}

#[test]
fn an_invalid_cap_refuses_the_start_naming_the_option_and_the_accepted_form() {
    for cap in ["0", "-1", "1.234", "1000.01", "abc"] {
        let home = Home::new();
        write_config(&home, PRICED);
        let out = run_start(&home, &[&format!("--ai-daily-cap={cap}")]);
        assert!(!out.status.success(), "{cap}");
        assert!(out.stdout.is_empty(), "{cap}: nothing started");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--ai-daily-cap") || stderr.contains("ai.daily_spend_cap"),
            "{cap}: {stderr}"
        );
        assert!(find_trail(home.path()).is_none(), "{cap}: nothing created");
    }
}

fn claude_home(fake: &FakeClaude, config: &str) -> Home {
    let home = Home::new().with_ai_key(None).with_env(
        "ACTRADER_CLAUDE_CODE_PATH",
        &fake.path().display().to_string(),
    );
    write_config(
        &home,
        &format!("[ai]\nprovider = \"claude_code\"\n{config}"),
    );
    home
}

#[test]
fn claude_code_without_prices_starts_with_the_caps_not_enforced() {
    let fake = FakeClaude::new();
    let home = claude_home(&fake, "");
    let started = home.start(&["BTC/USDT", "1h"]);
    let summary = &started.summary;
    assert!(
        summary.contains("Expected AI spend: unknown (no prices configured); no cap proposed"),
        "{summary}"
    );
    assert!(
        summary.contains(
            "AI spend caps are not enforced: no prices configured; set prices to enable them"
        ),
        "{summary}"
    );
    let events = started_events(&home);
    assert_eq!(kinds(&events), [SpendEventKind::SettingsAtStart]);
    assert_eq!(events[0].figures["cap"], Value::Null);
}

#[test]
fn claude_code_with_some_tiers_priced_says_which_is_not() {
    let fake = FakeClaude::new();
    let home = claude_home(
        &fake,
        "[ai.price.standard]\ninput_per_mtok = \"1\"\noutput_per_mtok = \"4\"\n",
    );
    let started = home.start(&["BTC/USDT", "1h"]);
    let summary = &started.summary;
    assert!(
        summary.contains("AI spend caps partly enforced: tier advanced has no price"),
        "{summary}"
    );
    assert!(summary.contains("Daily cap: "), "{summary}");
    assert!(summary.contains("(proposed from interval)"), "{summary}");
}

#[test]
fn a_priced_start_shows_the_estimate_the_proposal_and_the_fixed_thresholds() {
    let home = Home::new();
    write_config(&home, PRICED);
    let started = home.start(&["BTC/USDT", "1h"]);
    let summary = &started.summary;
    // 6 × (65,536 × 5 + 16,000 × 25) / 1e6 = 4.36608 a cycle, 24 cycles a day.
    assert!(
        summary.contains(
            "Expected AI spend: 104.79 USDT/day (24 cycles × 4.36608, basis: worst-case estimate)"
        ),
        "{summary}"
    );
    // 5 % of 1,000 is 50, over 30 days 1.67: below 1.5 × the daily spend.
    assert!(
        summary.contains("Daily cap: 1.67 USDT (proposed from interval)   proposal: 1.67"),
        "{summary}"
    );
    assert!(
        summary.contains(
            "30-day thresholds (fixed): warning above 2 % (20.00 USDT), halt above 5 % (50.00 USDT)"
        ),
        "{summary}"
    );
    assert!(
        summary.contains(
            "warning: expected 30-day spend 3143.58 exceeds the 30-day halt amount 50.00"
        ),
        "{summary}"
    );
    assert!(
        summary.contains("Prices (USDT per 1M units): standard 1 / 4 (config file), advanced 5 / 25 (config file)"),
        "{summary}"
    );
    let events = started_events(&home);
    assert_eq!(kinds(&events), [SpendEventKind::SettingsAtStart]);
    assert_eq!(events[0].figures["cap"], "1.67");
    assert_eq!(events[0].figures["cap_source"], "proposed from interval");
}

#[test]
fn an_explicit_cap_overrides_the_proposal_which_is_still_shown() {
    let home = Home::new();
    write_config(&home, PRICED);
    let started = home.start(&["BTC/USDT", "1h", "--ai-daily-cap", "5"]);
    assert!(
        started
            .summary
            .contains("Daily cap: 5.00 USDT (command line)   proposal: 1.67"),
        "{}",
        started.summary
    );
    let events = started_events(&home);
    assert_eq!(events[0].figures["cap"], "5");
    assert_eq!(events[0].figures["cap_source"], "command line");
}
