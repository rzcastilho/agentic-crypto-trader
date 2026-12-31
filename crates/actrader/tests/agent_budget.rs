//! US6 (004): a cycle is bounded in calls, time, and overlap. Never more than six invocations, a
//! deadline of `min(interval/4, 10 min)` read from the injected clock, no overlap, a 64 KiB
//! snapshot bound, and a provider failure abandons. Hermetic: `ScriptedProvider`, `ManualClock`,
//! tempdir trail, paused tokio time.

mod common;

use std::sync::Arc;
use std::time::Duration;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, CycleTask, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::formats::decode_decision;
use actrader::audit::record::{
    AbandonReason, DecisionRecordV2, NoActionReason, Outcome, Reason, SkipReason,
};
use actrader::audit::trail::TrailWriter;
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

fn rig_with_news(news: Arc<dyn actrader::news::NewsSource>) -> Rig {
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
    let config = ResolvedConfig::with_defaults(pair(), Interval::H1);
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

fn rig() -> Rig {
    rig_with_news(Arc::new(NoNews))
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

fn entry() -> Value {
    json!({"decision":"entry","reason":null,"action":null,"invalidation":"below 95",
           "reasoning":"strategist reasoning","proposal":{
           "side":"buy","entry_method":"market","reference_price":"100.12","tolerance":"0.005",
           "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
           "rationale":"trend","evidence":[{"key":"book.best_ask","value":"100.12"}],
           "requested_quantity":null}})
}

fn declines() -> Value {
    json!({"decision":"no_action","reason":"no edge","proposal":null,"action":null,
           "invalidation":"a breakout","reasoning":"flat"})
}

fn verdict(kind: &str) -> Value {
    json!({"verdict":kind,"quantity":null,"reasons":["fine"],"concerns":[],
           "invalidation":"a gap","reasoning":"risk reasoning"})
}

/// A close on `interval` (only its deadline differs from `ready_close`). The candles are filed under
/// `interval` too: left under 1h they would be a 30m Instance's longer series, and an old one.
fn ready_close_on(hours: i64, interval: Interval) -> CandleClose {
    let mut close = ready_close(hours);
    close.view.interval = interval;
    close.candles = close
        .candles
        .into_values()
        .map(|series| (interval, series))
        .collect();
    close
}

/// Lets the injected clock follow tokio's paused time, tenth of a second by tenth.
fn follow_tokio_time(clock: Arc<ManualClock>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            clock.advance(Duration::from_millis(100));
        }
    })
}

fn reason_of(record: &DecisionRecordV2) -> Reason {
    record.outcome_reason.as_ref().unwrap().reason
}

fn both_analysts(rig: &Rig) {
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
}

#[tokio::test]
async fn two_vetoes_use_exactly_the_six_invocations_and_no_more() {
    let mut rig = rig();
    both_analysts(&rig);
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, verdict("veto"));
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, verdict("veto"));
    rig.close(1).await;
    let r = &rig.records()[0];
    assert_eq!(r.invocations, 6);
    assert_eq!(
        reason_of(r),
        Reason::NoAction(NoActionReason::VetoedTwice),
        "{r:?}"
    );
    assert_eq!(rig.provider.captured().len(), 6);
    assert_eq!(rig.provider.remaining(), 0);
}

#[tokio::test]
async fn validation_retries_that_leave_no_room_for_a_revision_end_at_the_limit() {
    let mut rig = rig();
    // market: bad then good (2); news (1); strategist: bad then good (2) = 5; risk vetoes (6).
    rig.script(AgentRole::MarketAnalyst, json!({"view": "sideways"}));
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, json!({"decision": "maybe"}));
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, verdict("veto"));
    rig.close(1).await;
    let r = &rig.records()[0];
    assert_eq!(r.invocations, 6);
    assert_eq!(
        reason_of(r),
        Reason::NoAction(NoActionReason::InvocationLimitReached),
        "{r:?}"
    );
    assert_eq!(rig.provider.captured().len(), 6);
}

#[tokio::test]
async fn an_agent_failing_validation_twice_never_pushes_past_the_limit() {
    let mut rig = rig();
    both_analysts(&rig);
    rig.script(AgentRole::Strategist, json!({"decision": "maybe"}));
    rig.script(AgentRole::Strategist, json!({"decision": "maybe"}));
    rig.close(1).await;
    let r = &rig.records()[0];
    assert!(r.invocations <= 6);
    assert_eq!(r.invocations, 4);
    assert_eq!(
        reason_of(r),
        Reason::NoAction(NoActionReason::ValidationFailed)
    );
}

/// Every request of the six the cycle may make fails after 85 s and its one retry answers after
/// another 85 s, so each step of the protocol takes 170 s: the cycle runs into any deadline.
fn slow_provider(rig: &Rig) {
    let slow = Duration::from_secs(85);
    let hop = |value: Value| {
        [
            Step::Transport.delayed(slow),
            Step::respond(value).delayed(slow),
        ]
    };
    for (role, value) in [
        (AgentRole::MarketAnalyst, market("bullish")),
        (AgentRole::NewsAnalyst, news("no_data")),
        (AgentRole::Strategist, entry()),
        (AgentRole::Strategist, entry()),
        (AgentRole::RiskManager, verdict("veto")),
        (AgentRole::RiskManager, verdict("veto")),
    ] {
        for step in hop(value) {
            rig.provider.push(role, step);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_provider_abandons_at_the_deadline_for_each_interval() {
    for (interval, seconds) in [
        (Interval::M5, 75),
        (Interval::M15, 225),
        (Interval::M30, 450),
        (Interval::H1, 600),
        (Interval::H4, 600),
        (Interval::D1, 600),
    ] {
        let mut rig = rig();
        slow_provider(&rig);
        let driver = follow_tokio_time(rig.clock.clone());
        let close = ready_close_on(1, interval);
        rig.clock
            .set_wall(close.close_time + TimeDuration::milliseconds(200));
        let started = tokio::time::Instant::now();
        rig.runner.handle_async(close).await.unwrap();
        driver.abort();
        let r = &rig.records()[0];
        assert_eq!(r.outcome, Outcome::Abandoned, "{interval:?}");
        assert_eq!(
            reason_of(r),
            Reason::Abandoned(AbandonReason::CycleDeadlineReached),
            "{interval:?}"
        );
        assert_eq!(
            (r.deadline - r.candle_close_time).whole_seconds(),
            seconds,
            "{interval:?}"
        );
        // Abandoned at the deadline (the clock started 0.2 s in), not long after it.
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_secs(seconds as u64 - 1)
                && waited <= Duration::from_secs(seconds as u64 + 2),
            "{interval:?}: {waited:?}"
        );
        assert!(r.invocations <= 6);
    }
}

#[tokio::test(start_paused = true)]
async fn a_provider_that_never_answers_is_cut_at_the_deadline_when_that_comes_first() {
    // 5 m candles: 75 s is shorter than the 90 s request cap, so the deadline is what ends it.
    let mut rig = rig();
    for role in [AgentRole::MarketAnalyst, AgentRole::NewsAnalyst] {
        rig.provider.push(role, Step::Never);
        rig.provider.push(role, Step::Never);
    }
    let driver = follow_tokio_time(rig.clock.clone());
    let close = ready_close_on(1, Interval::M5);
    rig.clock
        .set_wall(close.close_time + TimeDuration::milliseconds(200));
    rig.runner.handle_async(close).await.unwrap();
    driver.abort();
    let r = &rig.records()[0];
    assert_eq!(
        reason_of(r),
        Reason::Abandoned(AbandonReason::CycleDeadlineReached)
    );
}

#[tokio::test(start_paused = true)]
async fn an_analyst_that_finished_keeps_its_report_when_the_other_hangs() {
    let mut rig = rig();
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    for _ in 0..4 {
        rig.provider.push(AgentRole::NewsAnalyst, Step::Never);
    }
    let driver = follow_tokio_time(rig.clock.clone());
    let close = ready_close_on(1, Interval::M5);
    rig.clock
        .set_wall(close.close_time + TimeDuration::milliseconds(200));
    rig.runner.handle_async(close).await.unwrap();
    driver.abort();
    let r = &rig.records()[0];
    assert_eq!(r.outcome, Outcome::Abandoned);
    assert_eq!(
        reason_of(r),
        Reason::Abandoned(AbandonReason::CycleDeadlineReached)
    );
    assert!(
        r.reports
            .iter()
            .any(|x| x.role == AgentRole::MarketAnalyst && x.structured_output.is_some()),
        "the finished report is kept"
    );
    assert_eq!(r.invocations, 1);
    assert!(
        rig.provider.requests_for(AgentRole::Strategist).is_empty(),
        "no Strategist after an abandon"
    );
    assert!(r.usage.iter().any(|u| u.role == AgentRole::MarketAnalyst));
}

#[tokio::test(start_paused = true)]
async fn the_clock_decides_a_wake_up_before_its_deadline_does_not_abandon() {
    let mut rig = rig();
    // The injected clock stays still, so the deadline never comes; tokio's timers still fire:
    // the first request of each analyst is cut by the gateway's timeout and retried.
    for (role, value) in [
        (AgentRole::MarketAnalyst, market("bullish")),
        (AgentRole::NewsAnalyst, news("no_data")),
    ] {
        rig.provider.push(role, Step::Never);
        rig.provider.push(role, Step::respond(value));
    }
    rig.script(AgentRole::Strategist, declines());
    rig.close(1).await;
    let r = &rig.records()[0];
    assert_eq!(r.outcome, Outcome::NoAction, "{r:?}");
    assert_eq!(
        reason_of(r),
        Reason::NoAction(NoActionReason::StrategistDeclined)
    );
}

#[tokio::test(start_paused = true)]
async fn a_deadline_already_past_at_the_start_abandons_without_waiting_or_asking() {
    use actrader::agents::protocol;
    use actrader::agents::roles::NewsStatus;
    use actrader::agents::snapshot::{self, SnapshotInputs};
    let rig = rig();
    let close = ready_close(1);
    let snapshot = snapshot::build(
        &close,
        &SnapshotInputs {
            capital: Decimal::from(1000),
            risk_per_trade: Decimal::new(1, 2),
            slippage: Decimal::new(1, 3),
            news_status: NewsStatus::Empty,
            news_items: vec![],
            recent_decisions: vec![],
        },
    );
    let gateway = Gateway::new(
        rig.provider.clone(),
        rig.clock.clone(),
        GatewayConfig::default(),
    );
    let deadline = rig.clock.now() - TimeDuration::seconds(1);
    let before = tokio::time::Instant::now();
    let result = protocol::run_bounded(
        &gateway,
        rig.clock.as_ref(),
        &snapshot,
        deadline,
        &json!([]),
    )
    .await;
    assert_eq!(result.outcome, Outcome::Abandoned);
    assert_eq!(
        result.reason.unwrap().reason,
        Reason::Abandoned(AbandonReason::CycleDeadlineReached)
    );
    assert_eq!(before.elapsed(), Duration::ZERO);
    assert!(rig.provider.captured().is_empty());
}

#[tokio::test]
async fn a_transport_failure_is_retried_once_and_then_abandons_the_cycle() {
    let mut rig = rig();
    rig.provider.push(AgentRole::MarketAnalyst, Step::Transport);
    rig.provider.push(AgentRole::MarketAnalyst, Step::Transport);
    rig.provider.push(AgentRole::NewsAnalyst, Step::Transport);
    rig.provider.push(AgentRole::NewsAnalyst, Step::Transport);
    rig.close(1).await;
    let r = &rig.records()[0];
    assert_eq!(r.outcome, Outcome::Abandoned);
    assert_eq!(
        reason_of(r),
        Reason::Abandoned(AbandonReason::ProviderFailure)
    );
    assert_eq!(rig.provider.captured().len(), 4, "one retry per analyst");
    assert!(
        r.reports.iter().any(|x| x.transport_retry),
        "the retry is recorded"
    );
    assert_eq!(r.invocations, 0, "no request received a response");
    assert!(r.invocations <= 6);
}

#[tokio::test]
async fn a_refusal_abandons_without_a_retry() {
    let mut rig = rig();
    both_analysts(&rig);
    rig.provider
        .push(AgentRole::Strategist, Step::Rejected(400));
    rig.close(1).await;
    let r = &rig.records()[0];
    assert_eq!(
        reason_of(r),
        Reason::Abandoned(AbandonReason::ProviderFailure)
    );
    assert_eq!(rig.provider.requests_for(AgentRole::Strategist).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_close_during_a_running_cycle_is_skipped_after_the_running_record() {
    let rig = rig();
    let slow = Duration::from_secs(30);
    rig.provider.push(
        AgentRole::MarketAnalyst,
        Step::respond(market("neutral")).delayed(slow),
    );
    rig.provider.push(
        AgentRole::NewsAnalyst,
        Step::respond(news("no_data")).delayed(slow),
    );
    rig.script(AgentRole::Strategist, declines());
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::milliseconds(200));
    // The clock follows tokio's paused time, so the second close is learned while the first runs.
    let driver = follow_tokio_time(rig.clock.clone());
    let Rig {
        _dir,
        runner,
        trail,
        ..
    } = rig;
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let task = CycleTask::spawn(runner, receiver, |error| panic!("halted: {error}"));
    sender.send(ready_close(1)).unwrap();
    let mut next = ready_close(1);
    next.close_time += TimeDuration::seconds(5);
    sender.send(next).unwrap();
    for _ in 0..100 {
        if read_lines(&trail).len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let records: Vec<DecisionRecordV2> = read_lines(&trail)
        .iter()
        .map(|line| decode_decision(&Envelope::parse(line).unwrap()).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(
        records[0].outcome,
        Outcome::NoAction,
        "the running cycle is unaffected"
    );
    assert!(records[0].agents_ran);
    assert_eq!(records[1].outcome, Outcome::Skipped);
    assert_eq!(
        records[1].skip_reason,
        Some(SkipReason::PreviousCycleStillRunning)
    );
    assert_eq!(
        reason_of(&records[1]),
        Reason::Skipped(SkipReason::PreviousCycleStillRunning)
    );
    assert!(!records[1].agents_ran && records[1].reports.is_empty());
    assert!(
        records[0].candle_close_time < records[1].candle_close_time,
        "written after the running record, strictly increasing"
    );
    driver.abort();
    drop(sender);
    task.finish().await;
}

#[tokio::test]
async fn a_snapshot_over_64_kib_drops_the_oldest_candles_and_keeps_the_newest() {
    let mut rig = rig();
    both_analysts(&rig);
    rig.script(AgentRole::Strategist, declines());
    let mut close = ready_close(1);
    let fat: Vec<Value> = (0..3000)
        .map(|i| json!({"open_time": format!("c{i:05}"), "pad": "x".repeat(40)}))
        .collect();
    close
        .candles
        .get_mut(&Interval::H1)
        .unwrap()
        .candles
        .clone_from(&fat);
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::milliseconds(200));
    rig.runner.handle_async(close).await.unwrap();
    let r = &rig.records()[0];
    let snapshot = r.agent_snapshot.as_ref().unwrap();
    let dropped = snapshot["truncation"]["candles_dropped"]["1h"]
        .as_u64()
        .unwrap();
    assert!(dropped > 0, "{}", snapshot["truncation"]);
    assert!(snapshot.to_string().len() <= 64 * 1024);
    let shown = snapshot["candles"]["1h"].as_array().unwrap();
    assert_eq!(
        shown.last().unwrap()["open_time"],
        "c02999",
        "the newest stays"
    );
    assert_eq!(shown.len() as u64 + dropped, 3000);
    assert_eq!(
        shown[0]["open_time"],
        format!("c{dropped:05}"),
        "oldest dropped first"
    );
    assert_eq!(r.outcome, Outcome::NoAction, "the cycle still decides");
}

#[tokio::test]
async fn a_snapshot_that_fits_records_no_truncation() {
    let mut rig = rig();
    both_analysts(&rig);
    rig.script(AgentRole::Strategist, declines());
    rig.close(1).await;
    let snapshot = rig.records()[0].agent_snapshot.clone().unwrap();
    assert!(snapshot["truncation"].is_null());
}

#[tokio::test]
async fn every_exit_writes_exactly_one_record() {
    let mut rig = rig();
    // gated, late, abandoned, declined: four closes, four records.
    rig.provider.push(AgentRole::MarketAnalyst, Step::Transport);
    rig.provider.push(AgentRole::MarketAnalyst, Step::Transport);
    rig.provider.push(AgentRole::NewsAnalyst, Step::Transport);
    rig.provider.push(AgentRole::NewsAnalyst, Step::Transport);
    rig.close(1).await;
    both_analysts(&rig);
    rig.script(AgentRole::Strategist, declines());
    rig.close(2).await;
    rig.clock
        .set_wall(T0 + TimeDuration::hours(3) + TimeDuration::minutes(5));
    rig.runner.handle_async(ready_close(3)).await.unwrap();
    let records = rig.records();
    assert_eq!(records.len(), 3);
    assert_eq!(
        records.iter().map(|r| r.outcome).collect::<Vec<_>>(),
        [Outcome::Abandoned, Outcome::NoAction, Outcome::Skipped]
    );
}

/// 20 announcements of about 2 KB each: more than the news block may take once the candles are
/// at their floor.
fn fat_news() -> Arc<dyn actrader::news::NewsSource> {
    struct Fat;
    impl actrader::news::NewsSource for Fat {
        fn recent(&self, _since: OffsetDateTime) -> actrader::news::NewsFuture<'_> {
            Box::pin(async {
                Ok((0..20)
                    .map(|i| actrader::news::RawNews {
                        source: "binance-announcements".to_owned(),
                        published_at: T0 + TimeDuration::hours(1) - TimeDuration::minutes(60 - i),
                        headline: format!("BTC item {i:02} {}", "h".repeat(900)),
                        excerpt: "e".repeat(1000),
                        assets: vec!["BTC".to_owned()],
                    })
                    .collect())
            })
        }
    }
    Arc::new(Fat)
}

#[tokio::test]
async fn qs19_the_snapshot_never_exceeds_64_kib_and_drops_candles_before_announcements() {
    let mut rig = rig_with_news(fat_news());
    both_analysts(&rig);
    rig.script(AgentRole::Strategist, declines());
    let mut close = ready_close(1);
    let fat: Vec<Value> = (0..30)
        .map(|i| json!({"open_time": format!("c{i:05}"), "pad": "x".repeat(4000)}))
        .collect();
    close
        .candles
        .get_mut(&Interval::H1)
        .unwrap()
        .candles
        .clone_from(&fat);
    rig.clock
        .set_wall(T0 + TimeDuration::hours(1) + TimeDuration::milliseconds(200));
    rig.runner.handle_async(close).await.unwrap();
    let r = &rig.records()[0];
    let snapshot = r.agent_snapshot.as_ref().unwrap();
    assert!(
        snapshot.to_string().len() <= 65_536,
        "{} bytes with the truncation note",
        snapshot.to_string().len()
    );
    let truncation = &snapshot["truncation"];
    assert_eq!(
        truncation["candles_dropped"]["1h"], 20,
        "the candles go first, down to ten: {truncation}"
    );
    let news_dropped = truncation["news_dropped"].as_u64().unwrap();
    assert!(news_dropped > 0, "{truncation}");
    let items = snapshot["news"]["items"].as_array().unwrap();
    assert_eq!(items.len() as u64 + news_dropped, 20);
    assert!(
        items[0]["headline"]
            .as_str()
            .unwrap()
            .contains(&format!("item {news_dropped:02}")),
        "the oldest announcements are the ones dropped"
    );
    assert!(
        items.last().unwrap()["headline"]
            .as_str()
            .unwrap()
            .contains("item 19"),
        "the newest stays"
    );
    assert_eq!(r.outcome, Outcome::NoAction, "the cycle still decides");
}

#[tokio::test]
async fn qs19_a_seventh_invocation_is_never_made() {
    let mut rig = rig();
    // market: bad then good (2); news (1); strategist: bad then good (2) = 5; risk vetoes (6);
    // a seventh answer waits in the script and must stay there.
    rig.script(AgentRole::MarketAnalyst, json!({"view": "sideways"}));
    rig.script(AgentRole::MarketAnalyst, market("bullish"));
    rig.script(AgentRole::NewsAnalyst, news("no_data"));
    rig.script(AgentRole::Strategist, json!({"decision": "maybe"}));
    rig.script(AgentRole::Strategist, entry());
    rig.script(AgentRole::RiskManager, verdict("veto"));
    rig.script(AgentRole::Strategist, entry());
    rig.close(1).await;
    let r = &rig.records()[0];
    assert_eq!(r.invocations, 6);
    assert_eq!(r.outcome, Outcome::NoAction);
    assert_eq!(
        reason_of(r),
        Reason::NoAction(NoActionReason::InvocationLimitReached),
        "{r:?}"
    );
    assert_eq!(rig.provider.captured().len(), 6);
    assert_eq!(
        rig.provider.remaining(),
        1,
        "the seventh answer was never asked for"
    );
}
