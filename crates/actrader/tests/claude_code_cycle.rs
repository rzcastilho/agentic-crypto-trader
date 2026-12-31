//! Full cycles with the Claude Code provider against the stand-in program (feature 008 US1):
//! reports and usage recorded, one validation retry, the API provider unchanged. Hermetic.

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, CycleTask, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::formats::decode_decision_v4;
use actrader::audit::record::{AbandonReason, DecisionRecordV2, NoActionReason, Outcome, Reason};
use actrader::audit::trail::TrailWriter;
use actrader::clock::{Clock, ManualClock};
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::fake::FakeExchange;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::execution::task::{CycleTrigger, ExecutionHandle, HaltFn};
use actrader::execution::{ExecutionConfig, FaultPlan};
use actrader::gateway::claude_code::{ClaudeCodeProvider, ProviderReadiness, start_check};
use actrader::gateway::provider::{ModelProvider, ProviderFuture, ProviderRequest};
use actrader::gateway::{Gateway, GatewayConfig, PriorKind};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::market::MarketTick;
use actrader::market::agent_view::AgentSeries;
use actrader::market::driver::CandleClose;
use actrader::market::snapshot::BookView;
use actrader::market::state::{MarketState, Now};
use actrader::news::NoNews;
use common::Home;
use common::execution::{INTERVAL, book, closed_candle, entry_action, forming_candle, test_rules};
use common::fake_claude::{FakeClaude, INPUT_UNITS, Scenario, all_gone};
use common::policy::dec;
use common::trail::read_lines;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::sync::mpsc;

const T0: OffsetDateTime = common::policy::T0;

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

fn entry() -> Value {
    json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
           "reasoning":"strategist reasoning","proposal":{
           "side":"buy","entry_method":"market","reference_price":"100.12","tolerance":"0.005",
           "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
           "rationale":"trend","evidence":[{"key":"book.best_ask","value":"100.12"}],
           "requested_quantity":null}})
}

fn verdict(kind: &str) -> Value {
    json!({"verdict":kind,"quantity":null,"reasons":["fine"],"concerns":[],
           "invalidation":"a gap","reasoning":"risk reasoning"})
}

struct Rig {
    _dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    runner: CycleRunner,
    fake: FakeClaude,
    trail: std::path::PathBuf,
}

/// The adapter with its time limit cut short, so that a hang does not take ninety seconds.
struct Capped(ClaudeCodeProvider, Duration);

impl ModelProvider for Capped {
    fn name(&self) -> &'static str {
        self.0.name()
    }

    fn complete(&self, req: ProviderRequest, timeout: Duration) -> ProviderFuture<'_> {
        self.0.complete(req, timeout.min(self.1))
    }
}

/// The longest one request may take in these tests, unless a hang is wanted.
const WHOLE: Duration = Duration::from_secs(90);

async fn rig() -> Rig {
    rig_capped(WHOLE).await
}

async fn rig_capped(cap: Duration) -> Rig {
    let fake = FakeClaude::new();
    let env = fake.env();
    let Ok(ProviderReadiness::Ready(program)) = start_check(|n| env.get(n).cloned()).await else {
        panic!("the stand-in is not ready");
    };
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let ids: Arc<dyn IdGenerator> = Arc::new(SequenceIdGenerator::new());
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
    let gateway = Arc::new(Gateway::new(
        Arc::new(Capped(ClaudeCodeProvider::new(program), cap)),
        clock.clone(),
        GatewayConfig::default(),
    ));
    let instance_id: InstanceId = ids.next_id();
    let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
    let runner = CycleRunner::new(
        instance_id,
        writer,
        clock.clone(),
        ids,
        &config,
        SharedAudit::default(),
    )
    .with_agents(AgentTeam {
        gateway,
        news: Arc::new(NoNews),
    });
    Rig {
        _dir: dir,
        clock,
        runner,
        fake,
        trail,
    }
}

impl Rig {
    async fn close(&mut self, hours: i64) -> Handled {
        self.clock
            .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
        self.runner.handle_async(ready_close(hours)).await.unwrap()
    }

    fn record(&self) -> DecisionRecordV2 {
        let lines: Vec<String> = read_lines(&self.trail)
            .into_iter()
            .filter(|l| Envelope::parse(l).unwrap().v == 10 && l.contains("\"outcome\""))
            .collect();
        assert_eq!(lines.len(), 1, "exactly one outcome per close");
        let envelope = Envelope::parse(&lines[0]).unwrap();
        assert!(envelope.hash_matches());
        assert_eq!(envelope.v, 10);
        decode_decision_v4(&envelope).unwrap().base.base
    }

    fn script(&self, role: AgentRole, n: u32, output: Value) {
        self.fake.script(role, n, Scenario::Success(output));
    }
}

#[tokio::test]
async fn a_full_cycle_records_every_output_and_names_the_provider() {
    let mut rig = rig().await;
    rig.script(AgentRole::MarketAnalyst, 1, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, 1, news("no_data"));
    rig.script(AgentRole::Strategist, 1, entry());
    rig.script(AgentRole::RiskManager, 1, verdict("approve"));
    assert!(matches!(
        rig.close(1).await,
        Handled::Recorded {
            outcome: Outcome::EntryProposed,
            ..
        }
    ));
    let r = rig.record();
    assert_eq!(r.invocations, 4);
    assert!(r.reports.iter().all(|x| x.structured_output.is_some()));
    assert_eq!(r.usage.len(), 4);
    for usage in &r.usage {
        assert_eq!(usage.provider.as_deref(), Some("claude_code"));
        assert_eq!(usage.cost, "unknown");
        assert_eq!(usage.input_units, Some(INPUT_UNITS));
    }
    assert_eq!(rig.fake.runs().len(), 4);
    // Each role's stdin holds only the parts permitted for it (FR-013).
    for run in rig.fake.runs() {
        let role = AgentRole::ALL
            .into_iter()
            .find(|r| r.as_str() == run.role)
            .unwrap();
        let sent: Value = serde_json::from_str(&run.stdin).unwrap();
        for key in sent.as_object().unwrap().keys() {
            let kind = [
                PriorKind::Snapshot,
                PriorKind::MarketReport,
                PriorKind::NewsReport,
                PriorKind::Disagreement,
                PriorKind::StrategyProfile,
                PriorKind::SizedProposal,
                PriorKind::RiskState,
                PriorKind::RecentDecisions,
                PriorKind::ClosedTrades,
                PriorKind::Discrepancies,
            ]
            .into_iter()
            .find(|k| k.key() == key)
            .unwrap_or_else(|| panic!("unknown part {key}"));
            assert!(kind.permitted_for(role), "{key} sent to {role}");
        }
    }
}

#[tokio::test]
async fn an_invalid_answer_is_retried_once_and_then_no_action() {
    let mut rig = rig().await;
    rig.script(AgentRole::MarketAnalyst, 1, json!({"view": "sideways?"}));
    rig.script(AgentRole::MarketAnalyst, 2, json!({"view": "sideways?"}));
    rig.script(AgentRole::NewsAnalyst, 1, news("no_data"));
    rig.close(1).await;
    let r = rig.record();
    assert_eq!(r.outcome, Outcome::NoAction);
    assert_eq!(
        r.outcome_reason.as_ref().map(|o| o.reason),
        Some(Reason::NoAction(NoActionReason::ValidationFailed))
    );
    let market: Vec<_> = rig
        .fake
        .runs()
        .into_iter()
        .filter(|run| run.role == "market_analyst")
        .collect();
    assert_eq!(market.len(), 2);
    assert!(market[1].stdin.contains("validation_error"));
}

#[tokio::test(flavor = "multi_thread")]
async fn start_without_an_api_key_reaches_running() {
    let fake = FakeClaude::new();
    let home = Home::new().with_ai_key(None).with_env(
        "ACTRADER_CLAUDE_CODE_PATH",
        &fake.path().display().to_string(),
    );
    let dir = home.path().join("config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[ai]\nprovider = \"claude_code\"\n",
    )
    .unwrap();
    let started = home.start(&["BTC/USDT", "1h"]);
    let out = home.command().args(["list"]).output().unwrap();
    let listed = String::from_utf8_lossy(&out.stdout);
    assert!(
        listed.contains(&started.id) && listed.to_lowercase().contains("running"),
        "{listed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_secret_store_is_not_read_and_no_secret_is_written_anywhere() {
    const MARKER: &str = "SECRET-MARKER-7f3a";
    let fake = FakeClaude::new();
    let home = Home::new()
        .with_ai_key(Some(MARKER))
        .with_env("ANTHROPIC_API_KEY", MARKER)
        .with_env("ACTRADER_BINANCE_API_SECRET", MARKER)
        .with_env(
            "ACTRADER_CLAUDE_CODE_PATH",
            &fake.path().display().to_string(),
        );
    let dir = home.path().join("config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[ai]\nprovider = \"claude_code\"\n",
    )
    .unwrap();
    // A store that would fail the start if it were opened: not TOML, and open to everyone.
    let secrets = dir.join("secrets.toml");
    std::fs::write(&secrets, format!("not toml {MARKER}")).unwrap();
    std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o644)).unwrap();

    let started = home.start(&["BTC/USDT", "1h"]);
    assert!(!started.summary.contains(MARKER));
    let mut files = vec![home.path().join("state")];
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
        } else {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            assert!(!text.contains(MARKER), "{}", path.display());
        }
    }
}

#[test]
fn the_default_provider_still_requires_the_api_key() {
    let home = Home::new().with_ai_key(None);
    let out = home
        .command()
        .args(["start", "BTC/USDT", "1h"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("credential"), "{stderr}");
}

// ---- US3: failures with an open position (SC-004) -------------------------------------------

/// The execution task beside the rig's cycle runner, holding a position: bought through a limit
/// of 100.20, stop 98, target 104.
struct Exec {
    handle: ExecutionHandle,
    ticks: mpsc::Sender<MarketTick>,
    _closes: mpsc::UnboundedSender<CandleClose>,
    _cycles: mpsc::UnboundedReceiver<CycleTrigger>,
}

impl Exec {
    async fn feed(&self, tick: MarketTick) {
        self.ticks.send(tick).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn open_position(rig: &mut Rig) -> Exec {
    let exchange = FakeExchange::new(rig.clock.clone());
    exchange.add_pair(&pair(), true);
    exchange.set_rules(test_rules());
    let (ticks, ticks_in) = mpsc::channel(64);
    let (closes, closes_in) = mpsc::unbounded_channel();
    let (cycle_out, cycles) = mpsc::unbounded_channel();
    let halt: HaltFn = Arc::new(|reason: &str| panic!("halted: {reason}"));
    let (handle, _task) = actrader::execution::task::spawn_observed(
        ExecutionConfig {
            pair: pair(),
            interval: INTERVAL,
            allocation: dec("1000"),
            slippage: dec("0.001"),
            event_move: dec("0.03"),
        },
        SequenceIdGenerator::new().next_id(),
        rig.runner.shared_trail(),
        Arc::new(Mutex::new(rig.runner.risk_state().clone())),
        Arc::new(exchange),
        rig.clock.clone(),
        Arc::new(SequenceIdGenerator::new()),
        // The entry's record reference is synthetic: no Decision Record is stored (FR-006).
        FaultPlan::none().without_decision_check(),
        halt,
        ticks_in,
        closes_in,
        cycle_out,
        None,
    );
    let exec = Exec {
        handle,
        ticks,
        _closes: closes,
        _cycles: cycles,
    };
    exec.feed(MarketTick::Book(book("100.1", "100.2", T0)))
        .await;
    exec.handle.execute(entry_action()).await;
    exec.feed(MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    )))
    .await;
    assert!(
        rig.trail_text().contains("\"event\":\"position_opened\""),
        "{}",
        rig.trail_text()
    );
    exec
}

impl Rig {
    fn trail_text(&self) -> String {
        std::fs::read_to_string(&self.trail).unwrap()
    }

    fn runs_of(&self, role: &str) -> usize {
        self.fake.runs().iter().filter(|r| r.role == role).count()
    }
}

enum Exit {
    Stop,
    Target,
}

/// One failing cycle with a position open: no entry, the reason on the record, the expected
/// number of attempts, and the position's exit still happening.
async fn failing_cycle(
    failure: Scenario,
    cap: Duration,
    attempts: usize,
    detail: &str,
    exit: Exit,
) {
    let mut rig = rig_capped(cap).await;
    let exec = open_position(&mut rig).await;
    rig.fake.otherwise(failure);
    let handled = rig.close(1).await;
    assert!(
        matches!(
            handled,
            Handled::Recorded {
                outcome: Outcome::Abandoned,
                ..
            }
        ),
        "{handled:?}"
    );
    let r = rig.record();
    let reason = r.outcome_reason.as_ref().unwrap();
    assert_eq!(
        reason.reason,
        Reason::Abandoned(AbandonReason::ProviderFailure)
    );
    assert!(reason.detail.contains(detail), "{}", reason.detail);
    assert_eq!(rig.runs_of("market_analyst"), attempts);
    assert_eq!(rig.runs_of("strategist"), 0);
    assert!(
        r.usage
            .iter()
            .all(|u| u.provider.as_deref() == Some("claude_code"))
    );
    assert!(all_gone(&rig.fake.pids()).await);

    rig.clock.set_wall(T0 + TimeDuration::minutes(75));
    let (ohlc, kind) = match exit {
        Exit::Stop => (["95", "96", "94", "95.5"], "stop"),
        Exit::Target => (["104.5", "105", "104.2", "104.8"], "target"),
    };
    exec.feed(MarketTick::Closed(closed_candle(
        T0 + TimeDuration::minutes(70),
        ohlc,
        "500",
    )))
    .await;
    let trail = rig.trail_text();
    assert!(
        trail.contains(&format!("\"exit_type\":\"{kind}\"")),
        "{trail}"
    );
}

#[tokio::test]
async fn a_reached_limit_makes_no_entry_and_the_stop_still_exits() {
    failing_cycle(
        Scenario::Error {
            status: 429,
            category: "rate_limit",
            text: "limit",
        },
        WHOLE,
        1,
        "Claude plan limit reached",
        Exit::Stop,
    )
    .await;
}

#[tokio::test]
async fn a_lost_login_makes_no_entry_and_the_target_still_exits() {
    failing_cycle(
        Scenario::Error {
            status: 401,
            category: "authentication_failed",
            text: "expired",
        },
        WHOLE,
        1,
        "not signed in to Claude Code",
        Exit::Target,
    )
    .await;
}

#[tokio::test]
async fn a_crash_is_retried_once_and_the_stop_still_exits() {
    failing_cycle(
        Scenario::Crash,
        WHOLE,
        2,
        "gave no readable answer",
        Exit::Stop,
    )
    .await;
}

#[tokio::test]
async fn a_hang_is_retried_once_leaves_nothing_running_and_the_stop_still_exits() {
    failing_cycle(
        Scenario::HangWithGrandchild,
        Duration::from_secs(3),
        2,
        "the request timed out",
        Exit::Stop,
    )
    .await;
}

#[tokio::test]
async fn stopping_the_instance_during_a_request_leaves_no_process() {
    let rig = rig().await;
    rig.fake.otherwise(Scenario::HangWithGrandchild);
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::milliseconds(200));
    let Rig { runner, fake, .. } = rig;
    let (closes, closes_in) = mpsc::unbounded_channel();
    let task = CycleTask::spawn(runner, closes_in, |e| panic!("halted: {e}"));
    closes.send(ready_close(1)).unwrap();
    // Both analysts are in flight, each with a grandchild.
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while fake.pids().len() < 4 {
        assert!(std::time::Instant::now() < until, "{:?}", fake.pids());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    task.finish().await;
    assert!(all_gone(&fake.pids()).await, "{:?}", fake.pids());
}
