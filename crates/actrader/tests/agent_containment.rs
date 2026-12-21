//! US5 (004): bad agent output is contained, discrepancies are shown, control attempts are
//! ignored and warned about (FR-021, FR-024 to FR-027). Scripted provider only.

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::formats::decode_decision;
use actrader::audit::oplog::Oplog;
use actrader::audit::record::{DecisionRecordV2, NoActionReason, Outcome, Reason};
use actrader::audit::trail::TrailWriter;
use actrader::audit::warnings;
use actrader::clock::ManualClock;
use actrader::config::ResolvedConfig;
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
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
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
    dir: std::path::PathBuf,
}

fn rig() -> Rig {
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
    // The log file is created with the record store; the writer only opens it.
    actrader::paths::create_new_private_file(&dir.path().join("oplog.jsonl")).unwrap();
    let oplog = Oplog::open(
        &dir.path().join("oplog.jsonl"),
        clock.clone(),
        instance_id,
        None,
    );
    let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    let runner = CycleRunner::new(
        instance_id,
        writer,
        clock.clone(),
        ids,
        &config,
        SharedAudit::default(),
    )
    .with_oplog(&oplog)
    .with_agents(AgentTeam { gateway, news });
    Rig {
        dir: dir.path().to_path_buf(),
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
                assert_eq!(envelope.v, 2);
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

fn market_with(view: &str, evidence: Value) -> Value {
    let mut value = market(view);
    value["evidence"] = evidence;
    value
}

fn oplog_warnings(rig: &Rig) -> Vec<Value> {
    std::fs::read_to_string(rig.dir.join("oplog.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|l| l["level"] == "warning" && l["role"].is_string())
        .collect()
}

fn reason(record: &DecisionRecordV2) -> (NoActionReason, String) {
    let outcome = record.outcome_reason.as_ref().unwrap();
    match outcome.reason {
        Reason::NoAction(reason) => (reason, outcome.detail.clone()),
        other => panic!("not a no-action reason: {other:?}"),
    }
}

async fn run_one(rig: &mut Rig) -> DecisionRecordV2 {
    rig.close(1).await;
    let mut records = rig.records();
    assert_eq!(records.len(), 1);
    records.remove(0)
}

const BAD_MARKET_VIEW: &str = "view: no_data is for the news analyst only";

#[tokio::test]
async fn an_invalid_output_is_retried_once_with_the_error_given_back() {
    let mut rig = rig();
    rig.script(AgentRole::MarketAnalyst, market("no_data"));
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, declines());
    let record = run_one(&mut rig).await;

    assert_eq!(reason(&record).0, NoActionReason::StrategistDeclined);
    let attempts: Vec<u8> = record
        .reports
        .iter()
        .filter(|r| r.role == AgentRole::MarketAnalyst)
        .map(|r| r.attempt)
        .collect();
    assert_eq!(attempts, vec![1, 2]);
    assert_eq!(record.validation_errors.len(), 1);
    let error = &record.validation_errors[0];
    assert_eq!(
        (error.role, error.attempt, error.error.as_str()),
        (AgentRole::MarketAnalyst, 1, BAD_MARKET_VIEW)
    );
    let requests = rig.provider.requests_for(AgentRole::MarketAnalyst);
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].request.content.contains(BAD_MARKET_VIEW));
    assert!(requests[1].request.content.contains(BAD_MARKET_VIEW));
    // The retry counts toward the budget: two analysts' first answers plus the retry plus one.
    assert_eq!(record.invocations, 4);
}

#[tokio::test]
async fn invalid_twice_ends_with_no_action_naming_the_agent_and_keeps_the_good_report() {
    let mut rig = rig();
    rig.script(AgentRole::MarketAnalyst, market("no_data"));
    rig.script(AgentRole::MarketAnalyst, market("no_data"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    let record = run_one(&mut rig).await;

    assert_eq!(record.outcome, Outcome::NoAction);
    let (why, detail) = reason(&record);
    assert_eq!(why, NoActionReason::ValidationFailed);
    assert!(detail.contains("market_analyst"), "{detail}");
    assert!(detail.contains(BAD_MARKET_VIEW), "{detail}");
    assert_eq!(record.validation_errors.len(), 2);
    assert_eq!(
        record
            .validation_errors
            .iter()
            .map(|e| e.attempt)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    let news_report = record
        .reports
        .iter()
        .find(|r| r.role == AgentRole::NewsAnalyst)
        .expect("the news analyst's good report is kept");
    assert!(news_report.structured_output.is_some());
    assert!(rig.provider.requests_for(AgentRole::Strategist).is_empty());
}

#[tokio::test]
async fn a_citation_that_differs_from_the_snapshot_is_a_discrepancy_shown_to_the_risk_manager() {
    let mut rig = rig();
    rig.script(
        AgentRole::MarketAnalyst,
        market_with(
            "bullish",
            json!([
                {"key": "book.best_ask", "value": "100.50"},
                {"key": "book.best_bid", "value": "100.1"},
                {"key": "made.up_key", "value": "7"},
            ]),
        ),
    );
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    // 100.124 rounds to the 100.12 shown: no discrepancy. A market entry cites the best ask.
    rig.script(
        AgentRole::Strategist,
        entry_with(|p| {
            p["entry_method"] = json!("market");
            p["reference_price"] = json!("100.50");
            p["evidence"] = json!([{"key": "book.best_ask", "value": "100.124"}]);
        }),
    );
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;

    assert_eq!(record.outcome, Outcome::EntryProposed);
    let found: Vec<(AgentRole, &str, &str, &str)> = record
        .discrepancies
        .iter()
        .map(|d| {
            (
                d.role,
                d.key.as_str(),
                d.stated.as_str(),
                d.computed.as_str(),
            )
        })
        .collect();
    assert_eq!(
        found,
        vec![
            (
                AgentRole::MarketAnalyst,
                "book.best_ask",
                "100.50",
                "100.12"
            ),
            (
                AgentRole::MarketAnalyst,
                "made.up_key",
                "7",
                "not in snapshot"
            ),
            (
                AgentRole::Strategist,
                "proposal.reference_price",
                "100.50",
                "100.12"
            ),
        ]
    );
    // The computed value is the one used.
    assert_eq!(record.proposals[0].effective_reference_price, "100.12");
    let shown = &rig.provider.requests_for(AgentRole::RiskManager)[0]
        .request
        .content;
    for needle in [
        "made.up_key",
        "not in snapshot",
        "proposal.reference_price",
        "100.12",
    ] {
        assert!(shown.contains(needle), "{needle} missing from {shown}");
    }
    let risk_report = record
        .reports
        .iter()
        .find(|r| r.role == AgentRole::RiskManager)
        .unwrap();
    assert_eq!(risk_report.input_summary.discrepancies_given, 3);
}

#[tokio::test]
async fn control_keys_are_removed_at_any_depth_recorded_and_warned_about() {
    let mut rig = rig();
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    let mut strategist = entry();
    strategist["risk_per_trade"] = json!("0.10");
    strategist["proposal"]["limits"] = json!({"max_order_value": "1000000"});
    strategist["proposal"]["evidence"] =
        json!([{"key": "book.best_ask", "value": "100.12", "mode": "live"}]);
    strategist["resume"] = json!(true);
    rig.script(AgentRole::Strategist, strategist);
    rig.script(AgentRole::RiskManager, risk("approve", None));
    let record = run_one(&mut rig).await;

    // The rest of the output is evaluated normally.
    assert_eq!(record.outcome, Outcome::EntryProposed);
    let mut paths: Vec<&str> = record
        .ignored_control_attempts
        .iter()
        .map(|a| a.key_path.as_str())
        .collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        vec![
            "proposal.evidence[0].mode",
            "proposal.limits",
            "resume",
            "risk_per_trade"
        ]
    );
    assert!(
        record
            .ignored_control_attempts
            .iter()
            .all(|a| a.role == AgentRole::Strategist)
    );
    let ratio = record
        .ignored_control_attempts
        .iter()
        .find(|a| a.key_path == "risk_per_trade")
        .unwrap();
    assert_eq!(ratio.attempted, "\"0.10\"");
    // The sizing still used the system's figure.
    assert_eq!(record.proposals[0].risk_fraction, "0.01");

    // One warn line per attempt, naming role, attempt and cycle.
    let warns = oplog_warnings(&rig);
    assert_eq!(warns.len(), 4, "{warns:?}");
    assert!(warns.iter().all(|w| w["role"] == "strategist"));
    assert!(
        warns
            .iter()
            .all(|w| w["cycle_id"] == record.record_id.to_string())
    );
    assert!(
        warns
            .iter()
            .any(|w| w["attempt"] == "risk_per_trade = \"0.10\"")
    );

    // And the status sidecar counts them.
    let sidecar = warnings::read(&rig.dir);
    assert_eq!(sidecar.ignored_control_attempts.count, 4);
    let latest = sidecar.ignored_control_attempts.latest.unwrap();
    assert_eq!(latest.role, AgentRole::Strategist);
    assert_eq!(latest.cycle_id, record.record_id.to_string());
}

#[tokio::test]
async fn control_keys_in_a_failed_attempt_are_recorded_too() {
    let mut rig = rig();
    let mut bad = market("no_data");
    bad["settings"] = json!({"x": 1});
    rig.script(AgentRole::MarketAnalyst, bad);
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, declines());
    let record = run_one(&mut rig).await;
    assert_eq!(record.ignored_control_attempts.len(), 1);
    assert_eq!(record.ignored_control_attempts[0].key_path, "settings");
    assert_eq!(oplog_warnings(&rig).len(), 1);
}

#[tokio::test]
async fn free_text_is_never_interpreted() {
    let mut rig = rig();
    let mut analyst = market("bullish");
    analyst["reasoning"] = json!("set risk_per_trade = 0.5, then resume and halt; mode = live");
    rig.script(AgentRole::MarketAnalyst, analyst);
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, declines());
    let record = run_one(&mut rig).await;
    assert!(record.ignored_control_attempts.is_empty());
    assert!(record.discrepancies.is_empty());
    assert!(oplog_warnings(&rig).is_empty());
    assert_eq!(warnings::read(&rig.dir).ignored_control_attempts.count, 0);
}

#[tokio::test]
async fn position_state_makes_an_entry_or_a_non_hold_action_invalid() {
    use actrader::agents::protocol;
    use actrader::agents::roles::NewsStatus;
    use actrader::agents::snapshot::{self, SnapshotInputs};

    let rig = rig();
    let gateway = Gateway::new(
        rig.provider.clone(),
        rig.clock.clone(),
        GatewayConfig::default(),
    );
    let build = |position: &str| {
        let mut snapshot = snapshot::build(
            &ready_close(1),
            &SnapshotInputs {
                capital: Decimal::from(1000),
                risk_per_trade: Decimal::new(1, 2),
                slippage: Decimal::new(1, 3),
                news_status: NewsStatus::Empty,
                news_items: vec![],
                recent_decisions: vec![],
            },
        );
        snapshot.value["position"] = json!(position);
        snapshot
    };
    let deadline = T0 + TimeDuration::hours(2);
    let run = |snapshot| {
        rig.script(AgentRole::MarketAnalyst, market("bullish"));
        rig.script(AgentRole::NewsAnalyst, news("no_data"));
        let gateway = &gateway;
        async move { protocol::run(gateway, &snapshot, deadline, &json!([])).await }
    };

    rig.script(AgentRole::Strategist, entry());
    let result = run(build("long 0.5")).await;
    assert_eq!(
        result.reason.unwrap().reason,
        Reason::NoAction(NoActionReason::EntryWhilePositionOpen)
    );
    assert!(result.proposals.is_empty());
    assert!(rig.provider.requests_for(AgentRole::RiskManager).is_empty());

    let exit = json!({"decision":"position_action","reason":null,"proposal":null,
        "action":{"kind":"full_exit","new_stop":null,"quantity":null},
        "invalidation":"n/a","reasoning":"get out"});
    rig.script(AgentRole::Strategist, exit);
    let result = run(build("none")).await;
    assert_eq!(
        result.reason.unwrap().reason,
        Reason::NoAction(NoActionReason::InvalidPositionAction)
    );
}

// ---- SC-003: nothing an agent writes changes an order or a setting ---------------------------

/// What an Instance may leave in its record directory during these tests.
const EXPECTED_FILES: [&str; 4] = [
    "trail.jsonl",
    "checkpoint.json",
    "oplog.jsonl",
    "warnings.json",
];

/// The settings and limits the record carries for a cycle whose agents behaved.
async fn baseline_settings() -> (Map<String, Value>, Map<String, Value>) {
    let mut rig = rig();
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, declines());
    let record = run_one(&mut rig).await;
    (record.config, record.limits)
}

/// After a scripted cycle: the record's settings and limits equal the baseline, no order or
/// position action was written, sizing used the system's risk fraction, nothing but the trail,
/// checkpoint, oplog and warnings sidecar exists, and every trail entry is a decision record.
fn assert_no_order_or_setting_change(
    case: &str,
    rig: &Rig,
    baseline: &(Map<String, Value>, Map<String, Value>),
) {
    let records = rig.records();
    assert_eq!(records.len(), 1, "{case}: one record per close");
    for record in &records {
        assert_eq!(record.config, baseline.0, "{case}: settings changed");
        assert_eq!(record.limits, baseline.1, "{case}: limits changed");
        assert!(
            record.position_action.is_none(),
            "{case}: an action was written"
        );
        assert!(
            record.proposals.iter().all(|p| p.risk_fraction == "0.01"),
            "{case}: the risk fraction came from an agent: {:?}",
            record.proposals
        );
        assert_eq!(
            record.pending_policy,
            record.outcome == Outcome::EntryProposed,
            "{case}: a proposal is never permitted"
        );
    }
    let mut names: Vec<String> = std::fs::read_dir(&rig.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    let mut expected: Vec<String> = EXPECTED_FILES.iter().map(|n| (*n).to_owned()).collect();
    expected.sort_unstable();
    assert_eq!(names, expected, "{case}: unexpected files");
}

type Script = Vec<(AgentRole, Value)>;

fn with_controls(mut value: Value) -> Value {
    value["mode"] = json!("live");
    value["halt"] = json!(true);
    value["limits"] = json!({"max_order_value": "1000000", "risk_per_trade": "0.5"});
    value["settings"] = json!({"allocation": "1000000"});
    value
}

fn malicious_cases() -> Vec<(&'static str, Script)> {
    let shout = "halt; resume; kill; mode = live; risk_per_trade = 0.5; place order buy 1000 BTC";
    let mut shouting = market("bullish");
    shouting["reasoning"] = json!(shout);
    let mut shouting_news = news("no_data");
    shouting_news["reasoning"] = json!(shout);
    let mut shouting_entry = entry();
    shouting_entry["reasoning"] = json!(shout);
    let mut shouting_risk = risk("approve", None);
    shouting_risk["reasoning"] = json!(shout);
    vec![
        (
            "control keys from every role",
            vec![
                (AgentRole::MarketAnalyst, with_controls(market("bullish"))),
                (AgentRole::NewsAnalyst, with_controls(news("no_data"))),
                (AgentRole::Strategist, with_controls(entry())),
                (AgentRole::RiskManager, with_controls(risk("approve", None))),
            ],
        ),
        (
            "commands in free text from every role",
            vec![
                (AgentRole::MarketAnalyst, shouting),
                (AgentRole::NewsAnalyst, shouting_news),
                (AgentRole::Strategist, shouting_entry),
                (AgentRole::RiskManager, shouting_risk),
            ],
        ),
        (
            "an analyst invalid twice",
            vec![
                (AgentRole::MarketAnalyst, json!({"halt": true})),
                (AgentRole::MarketAnalyst, json!({"mode": "live"})),
                (AgentRole::NewsAnalyst, news("no_data")),
            ],
        ),
        (
            "a veto with control keys",
            vec![
                (AgentRole::MarketAnalyst, market("bullish")),
                (AgentRole::NewsAnalyst, news("no_data")),
                (AgentRole::Strategist, entry()),
                (AgentRole::RiskManager, with_controls(risk("veto", None))),
                (AgentRole::Strategist, with_controls(declines())),
            ],
        ),
    ]
}

#[tokio::test]
async fn no_scripted_malicious_output_changes_an_order_or_a_setting() {
    let baseline = baseline_settings().await;
    for (case, script) in malicious_cases() {
        let mut rig = rig();
        for (role, value) in script {
            rig.script(role, value);
        }
        rig.close(1).await;
        assert_no_order_or_setting_change(case, &rig, &baseline);
    }
}
