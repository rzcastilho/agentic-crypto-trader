//! US3 (004): the credential never reaches a request, the trail or the logs; a request that
//! would carry a secret is refused with no network call; one usage record per request attempt.
//! Hermetic: `ScriptedProvider` standing in for the credential holder, `ManualClock`.

mod common;

use std::sync::Arc;

use actrader::agents::roles::AgentRole;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::cycle::{AgentTeam, CycleRunner, Handled, SharedAudit};
use actrader::audit::envelope::Envelope;
use actrader::audit::formats::decode_decision;
use actrader::audit::record::{AbandonReason, DecisionRecordV2, Outcome, Reason};
use actrader::audit::trail::TrailWriter;
use actrader::clock::ManualClock;
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::gateway::fake::{ScriptedProvider, Step};
use actrader::gateway::usage::UsageOutcome;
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

fn rig_with(provider: ScriptedProvider) -> Rig {
    rig_priced(provider, GatewayConfig::default())
}

fn rig_priced(provider: ScriptedProvider, config: GatewayConfig) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(T0));
    let ids: Arc<dyn IdGenerator> = Arc::new(SequenceIdGenerator::new());
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
    let provider = Arc::new(provider);
    let gateway = Arc::new(Gateway::new(provider.clone(), clock.clone(), config));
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
            .map(|line| decode_decision(&Envelope::parse(line).unwrap()).unwrap())
            .collect()
    }

    fn script(&self, role: AgentRole, value: Value) {
        self.provider.push(role, Step::respond(value));
    }
}

const CANARY: &str = "sk-ant-canary-9f3a7c1e";

fn market(reasoning: &str) -> Value {
    json!({"view":"bullish","confidence":"medium","trend":"up","momentum":"rising",
           "volatility_regime":"normal","key_levels":[{"kind":"support","price":"99.5"}],
           "invalidation":"close below 99.5",
           "evidence":[{"key":"book.best_ask","value":"100.12"}],"reasoning":reasoning})
}

fn news() -> Value {
    json!({"view":"no_data","confidence":"low","events":[],"source_reliability":"n/a",
           "invalidation":"a headline","evidence":[],"reasoning":"news reasoning"})
}

fn declines() -> Value {
    json!({"decision":"no_action","reason":"no edge","proposal":null,"action":null,
           "invalidation":"a breakout","reasoning":"flat"})
}

#[tokio::test]
async fn a_request_carrying_the_credential_is_refused_with_no_network_call() {
    let mut rig = rig_with(ScriptedProvider::new().with_secret(CANARY));
    // The market analyst's output, with the secret in it, would flow into the Strategist's request.
    rig.script(
        AgentRole::MarketAnalyst,
        market(&format!("key is {CANARY}")),
    );
    rig.script(AgentRole::NewsAnalyst, news());
    let handled = rig.close(1).await;
    assert!(matches!(
        handled,
        Handled::Recorded {
            outcome: Outcome::Abandoned,
            ..
        }
    ));
    assert!(
        rig.provider.requests_for(AgentRole::Strategist).is_empty(),
        "no request left for the Strategist"
    );
    let r = &rig.records()[0];
    assert_eq!(
        r.outcome_reason.as_ref().unwrap().reason,
        Reason::Abandoned(AbandonReason::RequestRefusedSecretInContent)
    );
    let refused: Vec<_> = r
        .usage
        .iter()
        .filter(|u| u.outcome == UsageOutcome::RefusedSecret)
        .collect();
    assert_eq!(refused.len(), 1, "the refusal is itself a usage record");
    assert_eq!(refused[0].role, AgentRole::Strategist);
    assert_eq!(refused[0].input_units, None);
}

#[tokio::test]
async fn the_credential_is_in_no_request_and_no_trail_and_every_request_has_usage() {
    let mut rig = rig_with(ScriptedProvider::new().with_secret(CANARY));
    rig.script(AgentRole::MarketAnalyst, market("market reasoning"));
    rig.script(AgentRole::NewsAnalyst, news());
    rig.script(AgentRole::Strategist, declines());
    rig.close(1).await;
    for captured in rig.provider.captured() {
        assert!(!captured.request.system.contains(CANARY));
        assert!(!captured.request.content.contains(CANARY));
    }
    let trail = std::fs::read_to_string(&rig.trail).unwrap();
    assert!(!trail.contains(CANARY));
    let r = &rig.records()[0];
    assert_eq!(r.usage.len(), rig.provider.captured().len());
    assert_eq!(r.usage.len(), 3);
}

#[tokio::test]
async fn per_agent_costs_sum_to_the_cycle_cost_and_unknown_prices_stay_unknown() {
    // Unknown prices: every cost and the total are "unknown", never a guess.
    let mut rig = rig_with(ScriptedProvider::new());
    rig.script(AgentRole::MarketAnalyst, market("m"));
    rig.script(AgentRole::NewsAnalyst, news());
    rig.script(AgentRole::Strategist, declines());
    rig.close(1).await;
    let r = &rig.records()[0];
    assert!(r.usage.iter().all(|u| u.cost == "unknown"));
    assert_eq!(r.ai_cost, "unknown");
}

#[tokio::test]
async fn known_prices_give_per_agent_costs_that_sum_to_the_cycle_cost() {
    use actrader::gateway::usage::{PriceTable, TierPrice};
    let price = TierPrice::new(Decimal::from(3), Decimal::from(15));
    let config = GatewayConfig {
        prices: PriceTable {
            standard: price,
            advanced: price,
        },
        ..GatewayConfig::default()
    };
    let mut rig = rig_priced(ScriptedProvider::new(), config);
    rig.script(AgentRole::MarketAnalyst, market("m"));
    rig.script(AgentRole::NewsAnalyst, news());
    rig.script(AgentRole::Strategist, declines());
    rig.close(1).await;
    let r = &rig.records()[0];
    let sum: Decimal = r
        .usage
        .iter()
        .map(|u| u.cost.parse::<Decimal>().unwrap())
        .sum();
    assert!(sum > Decimal::ZERO);
    assert_eq!(r.ai_cost.parse::<Decimal>().unwrap(), sum);
}
