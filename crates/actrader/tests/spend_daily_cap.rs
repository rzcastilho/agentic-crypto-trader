//! US3 (012): spending stops at the daily cap and the position is still looked after
//! (QS9, QS10, QS11, QS12, QS13, SC-002). Hermetic: scripted provider with scripted units, manual
//! clock, tempdir trail.

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, EventStart, SharedAudit};
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{decode_ai_spend_event, decode_decision_v4};
use actrader::audit::record::{DecisionRecordV4, NoActionReason, Outcome, Reason, SkipReason};
use actrader::audit::spend_entry::{AiSpendEventEntry, CycleMode, SpendEventKind};
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::config::settings::{SettingKey, SettingValue};
use actrader::config::{ResolvedConfig, Source, Sourced};
use actrader::control::request::{Origin, SettingChange, SettingsOutcome, SettingsRefusal};
use actrader::dashboard::risk_panel::spend_pause;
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
use actrader::output::{HaltView, halt_lines};
use actrader::policy::risk_state::{InstanceRiskState, OpenPosition};
use actrader::spend::StartPlan;
use common::control::DeskRig;
use common::execution::ExecRig;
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
        news: Arc::new(actrader::news::NoNews),
    })
    .with_spend_start(&plan);
    if position {
        runner = runner.with_risk_state(holding());
    }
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

#[tokio::test]
async fn qs9_the_cap_reached_mid_cycle_runs_no_risk_review_and_one_strategist_invocation() {
    let mut rig = rig(true);
    // Cycle 1: 1.00 + 1.00 + 0.40 = 2.40 of 3.00.
    rig.script("1.00", hold(), "0.40");
    rig.close(1).await;
    assert_eq!(rig.records()[0].base.base.outcome, Outcome::NoAction);
    // Cycle 2: the analysts take the day from 2.40 to 3.02; the Strategist is the minimum set.
    rig.push(AgentRole::MarketAnalyst, market(), standard("0.31"));
    rig.push(AgentRole::NewsAnalyst, news(), standard("0.31"));
    rig.push(AgentRole::Strategist, full_exit(), advanced("0.10"));
    rig.push(AgentRole::RiskManager, approve(), advanced("0.10"));
    rig.close(2).await;
    let records = rig.records();
    let record = &records[1];
    let base = &record.base.base;
    assert_eq!(rig.calls(AgentRole::RiskManager), 0, "no Risk Manager");
    assert_eq!(rig.calls(AgentRole::Strategist), 2, "once per cycle");
    // The Position Action the Strategist decided is still carried out, and the cycle says why it
    // ended.
    assert_eq!(base.outcome, Outcome::PositionAction);
    let reason = base.outcome_reason.as_ref().unwrap();
    assert_eq!(
        reason.reason,
        Reason::NoAction(NoActionReason::DailySpendCapReached)
    );
    assert_eq!(reason.detail, "ended: daily AI spend cap reached");
    let spend = spend_of(record);
    assert_eq!(spend.cycle_mode, CycleMode::EndedBySpendCap);
    assert_eq!(spend.day.spend, "3.12");
    assert_eq!(spend.cap.as_deref(), Some("3"));
    assert_eq!(spend.agents_not_run, ["risk_manager"]);
    // While the cap holds, the panel and `status` say entries are paused and when they resume.
    let now = rig.clock.now();
    let pause = spend_pause(Some(rig.runner.risk_state()), now).expect("a spend pause");
    assert_eq!(
        pause.message,
        "Entries paused: daily AI spend cap reached, resumes at 00:00 UTC"
    );
    assert_eq!(pause.resumes_at, "2026-12-21T00:00:00Z");
    assert!(pause.what_to_do.contains("raise the daily AI spend cap"));
    let views: Vec<_> = rig
        .runner
        .risk_state()
        .active_halts
        .iter()
        .map(HaltView::of)
        .collect();
    assert!(
        halt_lines(&"i-1", &views)
            .contains("Entries paused: daily AI spend cap reached, resumes at 00:00 UTC")
    );
    // The cap event is appended, once.
    let kinds: Vec<_> = rig.events().iter().map(|e| e.event).collect();
    assert_eq!(
        kinds
            .iter()
            .filter(|k| **k == SpendEventKind::DailyCapReached)
            .count(),
        1
    );
}

#[tokio::test]
async fn qs9_a_proposal_made_before_the_cap_is_recorded_as_dropped() {
    let mut rig = rig(false);
    // 1.00 + 1.00 + the Strategist's 1.02 proposal takes the day to 3.02 before the review.
    rig.script("1.00", entry(), "1.02");
    rig.push(AgentRole::RiskManager, approve(), advanced("0.10"));
    rig.close(1).await;
    assert_eq!(rig.calls(AgentRole::RiskManager), 0);
    let records = rig.records();
    let record = &records[0];
    let base = &record.base.base;
    assert_eq!(base.outcome, Outcome::NoAction);
    assert_eq!(
        base.outcome_reason.as_ref().unwrap().reason,
        Reason::NoAction(NoActionReason::DailySpendCapReached)
    );
    let spend = spend_of(record);
    assert_eq!(spend.cycle_mode, CycleMode::EndedBySpendCap);
    let dropped = spend.dropped_proposal.as_ref().expect("a dropped proposal");
    assert_eq!(dropped.reason, "daily AI spend cap reached");
    assert_eq!(base.proposals.len(), 1, "the proposal stays on the record");
}

#[tokio::test]
async fn qs10_spend_exactly_at_the_cap_makes_no_further_invocation() {
    let mut rig = rig(false);
    // 1.00 + 1.00 + 1.00 = exactly 3.00.
    rig.push(AgentRole::MarketAnalyst, market(), standard("1.00"));
    rig.push(AgentRole::NewsAnalyst, news(), standard("1.00"));
    rig.push(AgentRole::Strategist, declines(), advanced("1.00"));
    rig.close(1).await;
    let calls = (
        rig.calls(AgentRole::MarketAnalyst),
        rig.calls(AgentRole::NewsAnalyst),
        rig.calls(AgentRole::Strategist),
    );
    // The next close invokes nothing: the day is at the cap.
    rig.push(AgentRole::MarketAnalyst, market(), standard("0.01"));
    rig.close(2).await;
    assert_eq!(
        calls,
        (
            rig.calls(AgentRole::MarketAnalyst),
            rig.calls(AgentRole::NewsAnalyst),
            rig.calls(AgentRole::Strategist)
        ),
        "the scripted analyst was never asked",
    );
    assert_eq!(rig.calls(AgentRole::MarketAnalyst), 1);
}

#[tokio::test]
async fn qs11_the_cap_reached_with_no_position_skips_the_cycle_at_zero_cost() {
    let mut rig = rig(false);
    rig.push(AgentRole::MarketAnalyst, market(), standard("1.50"));
    rig.push(AgentRole::NewsAnalyst, news(), standard("1.50"));
    rig.close(1).await;
    rig.close(2).await;
    let records = rig.records();
    let skipped = &records[1];
    let base = &skipped.base.base;
    assert_eq!(base.outcome, Outcome::Skipped);
    assert_eq!(base.skip_reason, Some(SkipReason::AiSpendCapSkipped));
    assert!(!base.agents_ran && base.usage.is_empty());
    let spend = spend_of(skipped);
    assert_eq!(spend.cycle_mode, CycleMode::SkippedBySpendCap);
    assert_eq!(spend.cycle_cost, "0");
    assert!(
        base.outcome_reason
            .as_ref()
            .unwrap()
            .detail
            .contains("00:00"),
        "the reset time is stated"
    );
    assert_eq!(rig.skips(), 1, "one ai_spend_skip entry");
    assert_eq!(
        rig.calls(AgentRole::MarketAnalyst),
        1,
        "nothing was invoked"
    );
}

#[tokio::test]
async fn qs11_a_capped_cycle_with_a_position_runs_the_strategist_alone() {
    let mut rig = rig(true);
    rig.script("1.50", hold(), "0.00");
    rig.close(1).await;
    // Capped at the next close: the Strategist alone, nothing else.
    rig.push(AgentRole::Strategist, full_exit(), advanced("0.10"));
    rig.close(2).await;
    assert_eq!(rig.calls(AgentRole::MarketAnalyst), 1);
    assert_eq!(rig.calls(AgentRole::NewsAnalyst), 1);
    assert_eq!(rig.calls(AgentRole::RiskManager), 0);
    assert_eq!(rig.calls(AgentRole::Strategist), 2);
    let records = rig.records();
    let record = &records[1];
    assert_eq!(record.base.base.outcome, Outcome::PositionAction);
    let spend = spend_of(record);
    assert_eq!(spend.cycle_mode, CycleMode::MinimumSet);
    assert_eq!(spend.agents_run, ["strategist"]);
    assert_eq!(rig.skips(), 0);
}

#[tokio::test]
async fn qs12_the_day_resets_at_midnight_utc_and_cycles_are_normal_again() {
    let mut rig = rig(false);
    rig.push(AgentRole::MarketAnalyst, market(), standard("1.50"));
    rig.push(AgentRole::NewsAnalyst, news(), standard("1.50"));
    rig.close(1).await; // 21:00, reaches the cap
    rig.close(2).await; // 22:00, skipped
    rig.close(3).await; // 23:00, skipped
    assert_eq!(rig.skips(), 2);
    // 00:00 UTC: the day starts again at zero.
    rig.script("0.10", declines(), "0.10");
    rig.close(4).await;
    let records = rig.records();
    let record = records.last().unwrap();
    assert_eq!(record.base.base.outcome, Outcome::NoAction);
    assert!(record.base.base.agents_ran);
    let spend = spend_of(record);
    assert_eq!(spend.cycle_mode, CycleMode::Full);
    assert_eq!(spend.day.spend, "0.3");
    let kinds: Vec<_> = rig.events().iter().map(|e| e.event).collect();
    assert!(kinds.contains(&SpendEventKind::DailyCapReached));
    assert!(kinds.contains(&SpendEventKind::DailyCapReset));
    assert!(!rig.runner.risk_state().is_halted());
    // The pause is gone after the reset.
    assert_eq!(
        spend_pause(Some(rig.runner.risk_state()), rig.clock.now()),
        None
    );
}

#[tokio::test]
async fn qs13_an_event_cycle_while_capped_follows_the_same_rules() {
    let mut rig = rig(true);
    rig.script("1.50", hold(), "0.00");
    rig.close(1).await;
    // A Position Monitor event 30 minutes after the 21:00 close.
    let at = T0 + time::Duration::hours(1) + time::Duration::minutes(30);
    rig.clock.set_wall(at);
    rig.push(AgentRole::Strategist, hold(), advanced("0.10"));
    let start = EventStart {
        bid: dec("103.5"),
        reference: dec("100"),
        at,
    };
    rig.runner.handle_event_async(start).await.unwrap();
    assert_eq!(rig.calls(AgentRole::MarketAnalyst), 1, "no analyst ran");
    assert_eq!(rig.calls(AgentRole::Strategist), 2);
    assert_eq!(rig.calls(AgentRole::RiskManager), 0);
}

#[tokio::test]
async fn spend_past_the_cap_is_at_most_the_analysts_in_flight() {
    // SC-002: both analysts start after one check, so the day ends above the cap by at most
    // what two analyst invocations cost.
    let mut rig = rig(false);
    rig.push(AgentRole::MarketAnalyst, market(), standard("2.90"));
    rig.push(AgentRole::NewsAnalyst, news(), standard("0.40"));
    rig.push(AgentRole::Strategist, declines(), advanced("0.10"));
    rig.close(1).await;
    let records = rig.records();
    let spend = spend_of(&records[0]);
    let day = dec(&spend.day.spend);
    assert!(day > dec("3"), "{day}");
    assert!(day - dec("3") <= dec("2.90") + dec("0.40"));
    assert_eq!(rig.calls(AgentRole::Strategist), 0);
    assert_eq!(spend.cycle_mode, CycleMode::EndedBySpendCap);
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

fn capped_config(cap: i64) -> ResolvedConfig {
    let mut config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    config.ai.daily_spend_cap = Some(Sourced::new(Decimal::from(cap), Source::CommandLine));
    config
}

fn cap_entries(desk: &DeskRig) -> Vec<Value> {
    desk.trail_entries()
        .into_iter()
        .filter(|(kind, _)| kind == "operator_action")
        .map(|(_, entry)| entry)
        .filter(|entry| entry["action_type"] == "ai_daily_cap_change")
        .collect()
}

#[tokio::test(start_paused = true)]
async fn raising_the_cap_needs_a_confirmation_that_states_old_new_and_the_most_per_day() {
    let desk = DeskRig::start_with_config(ExecRig::start(), 0, &capped_config(3));
    let raise = SettingValue::DailyCap(Some(Decimal::from(5)));
    // Unconfirmed: refused, nothing changed.
    let outcome = desk
        .desk
        .apply_setting(change(SettingKey::DailySpendCap, raise))
        .await
        .expect("answer");
    assert!(
        matches!(
            outcome,
            SettingsOutcome::Refused {
                refusal: SettingsRefusal::ConfirmationRequired,
                ..
            }
        ),
        "{outcome:?}"
    );
    // Confirmed against the cap the Operator was shown: recorded as pending, with the text.
    let confirmation = actrader::control::consequence::cap_raise(
        Decimal::from(3),
        Decimal::from(5),
        Decimal::from(1000),
        "USDT",
    );
    let mut confirmed = change(SettingKey::DailySpendCap, raise);
    confirmed.confirmed = true;
    confirmed.confirmed_against = Some(Decimal::from(3));
    confirmed.confirmation_text = confirmation.text.clone();
    let outcome = desk.desk.apply_setting(confirmed).await.expect("answer");
    assert!(
        matches!(outcome, SettingsOutcome::Pending { .. }),
        "{outcome:?}"
    );
    let entries = cap_entries(&desk);
    let last = entries.last().expect("an ai_daily_cap_change entry");
    assert_eq!(last["ai_spend"]["previous"], "3");
    assert_eq!(last["ai_spend"]["new"], "5");
    assert_eq!(last["ai_spend"]["kind"], "loosen");
    assert!(
        last["confirmation_text"]
            .as_str()
            .unwrap()
            .contains("up to 5 USDT per day")
    );
}

#[tokio::test(start_paused = true)]
async fn lowering_the_cap_needs_no_confirmation_and_bad_caps_are_refused() {
    let desk = DeskRig::start_with_config(ExecRig::start(), 0, &capped_config(3));
    let lower = SettingValue::DailyCap(Some(Decimal::from(2)));
    let outcome = desk
        .desk
        .apply_setting(change(SettingKey::DailySpendCap, lower))
        .await
        .expect("answer");
    assert!(
        matches!(outcome, SettingsOutcome::Pending { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        cap_entries(&desk).last().unwrap()["ai_spend"]["kind"],
        "tighten"
    );
    for bad in [
        Decimal::ZERO,
        Decimal::from(-1),
        dec("1.234"),
        Decimal::from(1001),
    ] {
        let outcome = desk
            .desk
            .apply_setting(change(
                SettingKey::DailySpendCap,
                SettingValue::DailyCap(Some(bad)),
            ))
            .await
            .expect("answer");
        assert!(
            matches!(
                outcome,
                SettingsOutcome::Refused {
                    refusal: SettingsRefusal::OutOfBounds { .. },
                    ..
                }
            ),
            "{bad}: {outcome:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_cap_raised_above_the_spend_clears_the_halt_only_at_the_promotion_point() {
    let desk = DeskRig::start_with_config(ExecRig::start(), 0, &priced_config(3));
    let clock = desk.rig.harness.clock.clone();
    let start = clock.now();
    let mut rig = rig_with(clock.clone(), false, Some(desk.desk.clone()));
    rig.push(AgentRole::MarketAnalyst, market(), standard("1.50"));
    rig.push(AgentRole::NewsAnalyst, news(), standard("1.50"));
    rig.close_at(start + time::Duration::hours(1)).await;
    assert!(rig.runner.risk_state().is_halted(), "the cap is reached");

    // The Operator raises the cap; it is pending, so nothing changes until the next close.
    let mut raise = change(
        SettingKey::DailySpendCap,
        SettingValue::DailyCap(Some(Decimal::from(5))),
    );
    raise.confirmed = true;
    raise.confirmed_against = Some(Decimal::from(3));
    raise.confirmation_text = "raise".to_owned();
    let outcome = desk.desk.apply_setting(raise).await.expect("answer");
    assert!(
        matches!(outcome, SettingsOutcome::Pending { .. }),
        "{outcome:?}"
    );
    assert!(rig.runner.risk_state().is_halted(), "still reached");

    // The next close promotes the cap: the halt clears and the cycle runs in full.
    rig.script("0.10", declines(), "0.10");
    rig.close_at(start + time::Duration::hours(2)).await;
    assert!(!rig.runner.risk_state().is_halted());
    let records = rig.records();
    let last = records.last().unwrap();
    assert!(last.base.base.agents_ran);
    assert_eq!(spend_of(last).cycle_mode, CycleMode::Full);
    assert_eq!(spend_of(last).cap.as_deref(), Some("5"));
    let kinds: Vec<_> = rig.events().iter().map(|e| e.event).collect();
    assert!(kinds.contains(&SpendEventKind::DailyCapReset), "{kinds:?}");
}
