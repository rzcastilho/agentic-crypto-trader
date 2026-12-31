//! A change is recorded and pending until the next candle close; a running cycle keeps what it
//! started with; the next cycle's Decision Record carries the new value (feature 011, user story 1:
//! US1-AS3, AS4, AS8).
//!
//! Hermetic: manual clock, loopback only, no network.
mod common;

use std::time::Duration;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{CycleRunner, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::trail::TrailWriter;
use actrader::clock::Clock;
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::domain::state::InstanceState;
use actrader::exchange::{FeeSchedule, FeeSource, TradingRules};
use actrader::ids::IdGenerator;
use actrader::market::driver::CandleClose;
use actrader::market::state::{MarketState, Now};
use common::control::DeskRig;
use common::execution::ExecRig;
use common::settings::{SettingsRig, json_of};
use rust_decimal::Decimal;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn a_tightening_is_recorded_and_pending_with_the_time_it_takes_effect() {
    let rig = SettingsRig::start().await;
    let response = rig.change("risk_per_trade", "0.5").await;
    assert_eq!(response.status, 200, "{}", response.body);
    let body = json_of(&response);
    assert_eq!(body["outcome"], "pending");
    assert_eq!(body["kind"], "tighten");
    assert!(body["takes_effect"].as_str().unwrap().starts_with("about "));

    let row = rig.row("risk_per_trade").await;
    assert_eq!(row["value"], "1", "still in force");
    assert_eq!(row["pending"]["value"], "0.5");

    let actions = rig.operator_actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["action_type"], "limit_change");
    assert_eq!(actions[0]["outcome"], "pending");
    assert_eq!(actions[0]["settings"]["previous"], "1%");
    assert_eq!(actions[0]["settings"]["new"], "0.5%");
    assert_eq!(actions[0]["settings"]["kind"], "tighten");
    // The trail never holds the session secret.
    assert!(!actions[0].to_string().contains(&rig.client.headers()[2].1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_accepted_on_a_killed_instance_without_changing_its_state() {
    let rig = SettingsRig::start().await;
    *rig.desk.env.state.lock().unwrap() = InstanceState::Killed;
    let response = rig.change("risk_per_trade", "0.5").await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(*rig.desk.env.state.lock().unwrap(), InstanceState::Killed);
    assert!(rig.desk.env.transitions.lock().unwrap().is_empty());
}

fn pair() -> Pair {
    "BTC/USDT".parse().unwrap()
}

fn close_at(close_time: time::OffsetDateTime, clock: &impl Clock) -> CandleClose {
    let rules = TradingRules {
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
        fetched_at: clock.now(),
    };
    let state = MarketState::new(Exchange::Binance, pair(), Interval::H1, rules);
    let now = Now {
        wall: clock.now(),
        mono: clock.monotonic(),
    };
    CandleClose {
        close_time,
        view: state.view(now),
        series: state.audit_series(),
        candles: Default::default(),
    }
}

/// The `config` map of every Decision Record on `trail`.
fn recorded_configs(trail: &std::path::Path) -> Vec<Value> {
    common::trail::read_lines(trail)
        .iter()
        .filter_map(|line| {
            let envelope = Envelope::parse(line).ok()?;
            let entry: Value = serde_json::from_str(envelope.entry.get()).ok()?;
            entry.get("config").cloned()
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn the_next_decision_record_carries_the_promoted_value_and_the_running_one_keeps_its_own() {
    let rig = DeskRig::start(ExecRig::start(), 0);
    let clock = rig.rig.harness.clock.clone();
    let dir = tempfile::tempdir().unwrap();
    let (trail, checkpoint) = (
        dir.path().join("trail.jsonl"),
        dir.path().join("checkpoint.json"),
    );
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
    let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    let mut runner = CycleRunner::new(
        rig.ids.next_id(),
        writer,
        clock.clone(),
        rig.ids.clone(),
        &config,
        SharedAudit::default(),
    )
    .with_settings(rig.desk.clone());

    let start = clock.now();
    let first_close = start + time::Duration::hours(1);
    let change = actrader::control::request::SettingChange {
        request_id: *rig.ids.next_id().as_uuid(),
        key: actrader::config::settings::SettingKey::Limit(
            actrader::config::limits::LimitKey::RiskPerTrade,
        ),
        value: actrader::config::settings::SettingValue::Limit("0.5".parse().unwrap()),
        origin: actrader::control::request::Origin::CommandLine,
        confirmed: false,
        confirmation_text: String::new(),
        confirmed_against: None,
        figures_used: Vec::new(),
    };
    rig.desk.apply_setting(change).await.expect("answer");

    // A cycle that starts before the candle close the change waits for runs under 1 %.
    rig.rig.harness.advance(Duration::from_secs(60));
    runner
        .handle_async(close_at(
            start + time::Duration::seconds(60),
            clock.as_ref(),
        ))
        .await
        .unwrap();
    // The next cycle, after the close, runs under 0.5 %.
    rig.rig.harness.advance(Duration::from_secs(3600));
    runner
        .handle_async(close_at(
            first_close + time::Duration::seconds(1),
            clock.as_ref(),
        ))
        .await
        .unwrap();

    let configs = recorded_configs(&trail);
    assert_eq!(configs.len(), 2, "{configs:?}");
    assert_eq!(configs[0]["risk_per_trade"]["value"], json!("1%"));
    assert_eq!(configs[1]["risk_per_trade"]["value"], json!("0.5%"));
    assert_eq!(configs[1]["risk_per_trade"]["source"]["kind"], "operator");
}
