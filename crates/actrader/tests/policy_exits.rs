//! US2 (005): exposure-reducing actions are never blocked, except by the exchange constraint the
//! order itself breaches (FR-006, FR-007, FR-024). Rule tests, then the engine-level behaviour.

mod common;

use actrader::policy::input::{ActionType, EvaluationInput};
use actrader::policy::risk_state::{Halt, HaltRule, OpenPosition, ResumeCondition};
use actrader::policy::rules::{RuleId, check};
use actrader::policy::{ResultKind, RuleResult, Verdict, evaluate};
use common::policy::{PolicyInput, T0, dec};

/// A position of 2 units with its stop at 98, held by the Instance.
fn held() -> OpenPosition {
    OpenPosition {
        quantity: dec("2"),
        cost_basis: dec("200"),
        stop_price: dec("98"),
        ..OpenPosition::default()
    }
}

/// A reducing action of `kind` on the held position, with a healthy market (bid 99.99).
fn exit(kind: ActionType, quantity: Option<&str>) -> EvaluationInput {
    let mut input = PolicyInput::new()
        .action_type(kind)
        .risk(|r| r.position = Some(held()))
        .build();
    input.action.quantity = quantity.map(dec);
    input
}

fn stop_adjust(new_stop: &str) -> EvaluationInput {
    let mut input = exit(ActionType::StopAdjust, None);
    input.action.stop_price = Some(dec(new_stop));
    input
}

fn run(rule: RuleId, input: &EvaluationInput) -> RuleResult {
    check(rule, input).expect("the rule is implemented")
}

fn passes(rule: RuleId, input: &EvaluationInput) -> bool {
    let result = run(rule, input);
    result.result == ResultKind::Pass
}

#[test]
fn an_exit_within_the_held_quantity_passes_and_beyond_it_fails() {
    let rule = RuleId::ExitWithinHeld;
    assert!(passes(rule, &exit(ActionType::PartialExit, Some("2"))));
    assert!(passes(rule, &exit(ActionType::PartialExit, Some("0.5"))));
    let beyond = run(rule, &exit(ActionType::PartialExit, Some("2.001")));
    assert_eq!(beyond.result, ResultKind::Fail);
    assert_eq!(beyond.measured["held"], "2");
    assert!(beyond.explanation.contains("exit-within-held"));
}

#[test]
fn a_missing_held_quantity_passes_with_the_input_unavailable_text() {
    let mut input = exit(ActionType::PartialExit, Some("1"));
    input.risk.position = None;
    let result = run(RuleId::ExitWithinHeld, &input);
    assert_eq!(result.result, ResultKind::Pass);
    assert_eq!(
        result.unavailable.as_deref(),
        Some("input unavailable: held quantity")
    );
    assert!(result.measured.is_empty());
}

#[test]
fn an_exit_at_the_minimum_quantity_passes_and_just_below_fails() {
    let rule = RuleId::ExitMinQuantity;
    assert!(passes(rule, &exit(ActionType::PartialExit, Some("0.001"))));
    assert_eq!(
        run(rule, &exit(ActionType::PartialExit, Some("0.0009"))).result,
        ResultKind::Fail
    );
}

#[test]
fn a_missing_quantity_passes_the_quantity_rules() {
    for rule in [
        RuleId::ExitMinQuantity,
        RuleId::ExitMinValue,
        RuleId::ExitQuantityIncrement,
    ] {
        let result = run(rule, &exit(ActionType::PartialExit, None));
        assert_eq!(result.result, ResultKind::Pass, "{rule:?}");
        assert!(result.unavailable.is_some(), "{rule:?}");
    }
}

#[test]
fn an_exit_at_the_minimum_value_passes_and_just_below_fails() {
    let rule = RuleId::ExitMinValue;
    // The bid is 99.99; 0.1 × 99.99 = 9.999 < 10, 0.1001 × 99.99 = 10.008999 ≥ 10.
    assert!(passes(rule, &exit(ActionType::PartialExit, Some("0.1001"))));
    let below = run(rule, &exit(ActionType::PartialExit, Some("0.1")));
    assert_eq!(below.result, ResultKind::Fail);
    assert_eq!(below.measured["order_value"], "9.999");
    // Exactly the minimum is allowed (inclusive bound).
    let mut at_minimum = exit(ActionType::PartialExit, Some("0.1"));
    at_minimum.health.best_bid = Some(dec("100"));
    assert!(passes(rule, &at_minimum));
}

#[test]
fn a_missing_bid_passes_the_value_rule_with_the_input_unavailable_text() {
    let mut input = exit(ActionType::PartialExit, Some("0.01"));
    input.health.best_bid = None;
    let result = run(RuleId::ExitMinValue, &input);
    assert_eq!(result.result, ResultKind::Pass);
    assert_eq!(
        result.unavailable.as_deref(),
        Some("input unavailable: best bid")
    );
}

#[test]
fn a_quantity_on_the_increment_passes_and_off_it_fails() {
    let rule = RuleId::ExitQuantityIncrement;
    assert!(passes(rule, &exit(ActionType::PartialExit, Some("1.234"))));
    let off = run(rule, &exit(ActionType::PartialExit, Some("1.2345")));
    assert_eq!(off.result, ResultKind::Fail);
    assert!(off.explanation.contains("exit-quantity-increment"));
}

#[test]
fn a_full_exit_of_a_holding_with_dust_rounds_down_and_is_not_blocked() {
    let mut input = exit(ActionType::FullExit, None);
    input.risk.position.as_mut().unwrap().quantity = dec("1.2345");
    let evaluation = evaluate(&input);
    assert_eq!(evaluation.verdict, Verdict::Approved, "{evaluation:#?}");
    assert_eq!(evaluation.action.quantity, Some(dec("1.2345")));
}

#[test]
fn a_dust_remainder_after_a_partial_exit_does_not_block() {
    // Selling 1.9995 of 2 leaves 0.0005, below the minimum quantity of 0.001.
    let mut input = exit(ActionType::PartialExit, Some("1.999"));
    input.rules.min_quantity = dec("0.001");
    assert_eq!(evaluate(&input).verdict, Verdict::Approved);
}

#[test]
fn a_stop_that_loosens_fails_one_that_tightens_passes_and_an_equal_one_says_unchanged() {
    let rule = RuleId::StopTightensOnly;
    let loosen = run(rule, &stop_adjust("97.99"));
    assert_eq!(loosen.result, ResultKind::Fail);
    assert_eq!(loosen.measured["current_stop"], "98");
    assert_eq!(loosen.measured["new_stop"], "97.99");
    let tighten = run(rule, &stop_adjust("98.01"));
    assert_eq!(tighten.result, ResultKind::Pass);
    assert_eq!(tighten.note, None);
    let equal = run(rule, &stop_adjust("98"));
    assert_eq!(equal.result, ResultKind::Pass);
    assert_eq!(equal.note.as_deref(), Some("unchanged"));
}

#[test]
fn a_missing_current_stop_passes_the_direction_rule() {
    let mut input = stop_adjust("90");
    input.risk.position = None;
    let result = run(RuleId::StopTightensOnly, &input);
    assert_eq!(result.result, ResultKind::Pass);
    assert_eq!(
        result.unavailable.as_deref(),
        Some("input unavailable: current stop")
    );
}

#[test]
fn a_stop_at_the_bid_fails_and_below_it_passes() {
    let rule = RuleId::StopBelowBid;
    let at_bid = run(rule, &stop_adjust("99.99"));
    assert_eq!(at_bid.result, ResultKind::Fail);
    assert_eq!(at_bid.measured["best_bid"], "99.99");
    assert!(passes(rule, &stop_adjust("99.98")));
    let mut no_bid = stop_adjust("99.99");
    no_bid.health.best_bid = None;
    let result = run(rule, &no_bid);
    assert_eq!(result.result, ResultKind::Pass);
    assert_eq!(
        result.unavailable.as_deref(),
        Some("input unavailable: best bid")
    );
}

#[test]
fn a_reducing_evaluation_carries_the_note_and_only_reducing_rules() {
    let evaluation = evaluate(&exit(ActionType::PartialExit, Some("1")));
    assert_eq!(evaluation.verdict, Verdict::Approved);
    assert_eq!(
        evaluation.note.as_deref(),
        Some("entry-only conditions do not apply")
    );
    let ids: Vec<RuleId> = evaluation.results.iter().map(|r| r.rule).collect();
    assert_eq!(
        ids,
        [
            RuleId::ExitWithinHeld,
            RuleId::ExitMinQuantity,
            RuleId::ExitMinValue,
            RuleId::ExitQuantityIncrement
        ]
    );
    assert_eq!(evaluation.validate(), Ok(()));
    let stops = evaluate(&stop_adjust("98.5"));
    let ids: Vec<RuleId> = stops.results.iter().map(|r| r.rule).collect();
    assert_eq!(ids, [RuleId::StopTightensOnly, RuleId::StopBelowBid]);
}

#[test]
fn a_full_exit_without_a_quantity_sells_the_held_quantity() {
    let evaluation = evaluate(&exit(ActionType::FullExit, None));
    assert_eq!(evaluation.action.quantity, Some(dec("2")));
    assert_eq!(evaluation.verdict, Verdict::Approved);
}

#[test]
fn an_exit_below_the_minimum_size_is_rejected_for_that_rule_alone() {
    let mut input = exit(ActionType::PartialExit, Some("0.005"));
    input.rules.min_quantity = dec("0.01");
    input.rules.min_order_value = dec("0.1");
    let evaluation = evaluate(&input);
    assert_eq!(evaluation.verdict, Verdict::Rejected);
    let failed: Vec<RuleId> = evaluation
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .map(|r| r.rule)
        .collect();
    assert_eq!(failed, [RuleId::ExitMinQuantity]);
}

/// Every health reading unavailable or bad, and an active halt.
fn hostile(mut input: EvaluationInput) -> EvaluationInput {
    input.health = actrader::policy::input::HealthInputs {
        best_bid: input.health.best_bid,
        spread: Some(dec("0.5")),
        book_age: Some(std::time::Duration::from_secs(600)),
        candle_missed: Some(true),
        clock_offset_ms: Some(60_000),
        pair_trading: Some(false),
        records_writable: Some(false),
        ..Default::default()
    };
    input.risk.active_halts.push(Halt {
        rule: HaltRule::InstanceDrawdown,
        measured: "12".to_owned(),
        limit: "10".to_owned(),
        since: T0,
        resume: ResumeCondition::Operator,
    });
    input
}

#[test]
fn stale_data_and_a_halt_do_not_block_an_exit_but_the_same_state_fails_an_entry() {
    let evaluation = evaluate(&hostile(exit(ActionType::FullExit, None)));
    assert_eq!(evaluation.verdict, Verdict::Approved);
    assert_eq!(
        evaluation.note.as_deref(),
        Some("entry-only conditions do not apply")
    );
    let mut entry = hostile(PolicyInput::new().build());
    entry.health.best_bid = None;
    entry.health.atr14 = None;
    assert_eq!(evaluate(&entry).verdict, Verdict::Rejected);
}

/// The cycle group: `CycleRunner` with a held position, driven by scripted agents.
mod cycle_group {
    use std::sync::Arc;

    use actrader::agents::roles::AgentRole;
    use actrader::audit::checkpoint::Checkpoint;
    use actrader::audit::cycle::{AgentTeam, CycleRunner, Handled, SharedAudit};
    use actrader::audit::envelope::Envelope;
    use actrader::audit::formats::decode_decision_v3;
    use actrader::audit::record::{DecisionRecordV3, NO_POLICY_EVALUATION, Outcome};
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
    use actrader::market::indicators::IndicatorValue;
    use actrader::market::snapshot::{BollingerView, BookView, IndicatorSetView, MacdView};
    use actrader::market::state::{MarketState, Now};
    use actrader::news::NoNews;
    use actrader::policy::rules::RuleId;
    use actrader::policy::{ResultKind, Verdict};
    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use time::macros::datetime;
    use time::{Duration as TimeDuration, OffsetDateTime};

    use crate::common::trail::read_lines;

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
        let none = IndicatorValue::Unavailable;
        view.indicators.insert(
            Interval::H1,
            IndicatorSetView {
                as_of: None,
                sma20: none,
                sma50: none,
                sma200: none,
                ema12: none,
                ema26: none,
                rsi14: none,
                macd: MacdView {
                    line: none,
                    signal: none,
                    histogram: none,
                },
                atr14: IndicatorValue::Available(Decimal::from(3)),
                bollinger: BollingerView {
                    middle: none,
                    upper: none,
                    lower: none,
                },
                avg_volume20: none,
            },
        );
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

    fn rig_with(
        news: Arc<dyn actrader::news::NewsSource>,
        failing: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::new(T0));
        let ids: Arc<dyn IdGenerator> = Arc::new(SequenceIdGenerator::new());
        let trail = dir.path().join("trail.jsonl");
        let checkpoint = dir.path().join("checkpoint.json");
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
        let writer = TrailWriter::open(&trail, &checkpoint, clock.clone()).unwrap();
        let writer = match &failing {
            Some(switch) => writer.with_failing_sink(switch.clone(), std::io::ErrorKind::Other),
            None => writer,
        };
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
        rig_with(Arc::new(NoNews), None)
    }

    impl Rig {
        async fn close(&mut self, hours: i64) -> Handled {
            self.clock
                .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
            self.runner.handle_async(ready_close(hours)).await.unwrap()
        }

        fn records(&self) -> Vec<DecisionRecordV3> {
            read_lines(&self.trail)
                .iter()
                .map(|line| {
                    let envelope = Envelope::parse(line).unwrap();
                    assert!(envelope.hash_matches());
                    assert_eq!(envelope.v, 10);
                    decode_decision_v3(&envelope).unwrap()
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

    fn failed_rules(record: &DecisionRecordV3) -> Vec<RuleId> {
        record.policy_evaluations[0]
            .results
            .iter()
            .filter(|r| r.result == ResultKind::Fail)
            .map(|r| r.rule)
            .collect()
    }

    use actrader::market::snapshot::StaleReasonView;
    use actrader::policy::risk_state::{Halt, OpenPosition, ResumeCondition};

    /// The Instance holds half a unit with its stop at 95; an Operator-resume halt is active.
    fn holding_with_halt() -> actrader::policy::risk_state::InstanceRiskState {
        let mut risk =
            actrader::policy::risk_state::InstanceRiskState::fresh(Some(Decimal::from(1000)), T0);
        risk.position = Some(OpenPosition {
            quantity: "0.5".parse().unwrap(),
            cost_basis: Decimal::from(50),
            stop_price: Decimal::from(95),
            ..OpenPosition::default()
        });
        risk.active_halts.push(Halt {
            rule: actrader::policy::risk_state::HaltRule::InstanceDrawdown,
            measured: "12".to_owned(),
            limit: "10".to_owned(),
            since: T0,
            resume: ResumeCondition::Operator,
        });
        risk
    }

    /// A close with a wide spread, a missed candle and a skewed clock.
    fn unhealthy_close(hours: i64) -> CandleClose {
        let mut close = ready_close(hours);
        let book = close.view.book.as_mut().unwrap();
        book.spread = Decimal::from(5);
        close.view.stale.reasons.push(StaleReasonView::CandleMissed);
        close.view.clock.offset_ms = Some(60_000);
        close
    }

    impl Rig {
        fn holding(mut self) -> Self {
            self.runner = self.runner.with_risk_state(holding_with_halt());
            self
        }

        async fn unhealthy_close(&mut self, hours: i64) -> Handled {
            self.clock
                .set_wall(T0 + TimeDuration::hours(hours) + TimeDuration::milliseconds(200));
            self.runner
                .handle_async(unhealthy_close(hours))
                .await
                .unwrap()
        }
    }

    fn action(kind: &str, new_stop: Option<&str>, quantity: Option<&str>) -> Value {
        json!({"decision":"position_action","reason":null,"proposal":null,
               "action":{"kind":kind,"new_stop":new_stop,"quantity":quantity},
               "invalidation":"n/a","reasoning":"manage the position"})
    }

    fn analysts(rig: &Rig, strategist: Value) {
        rig.script(AgentRole::MarketAnalyst, market("bullish"));
        rig.script(AgentRole::NewsAnalyst, news("no_data"));
        rig.script(AgentRole::Strategist, strategist);
    }

    #[tokio::test]
    async fn exits_are_approved_while_data_is_unhealthy_and_a_halt_is_active() {
        for (kind, new_stop, quantity) in [
            ("full_exit", None, None),
            ("partial_exit", None, Some("0.25")),
            ("adjust_stop", Some("96"), None),
        ] {
            let mut rig = rig().holding();
            analysts(&rig, action(kind, new_stop, quantity));
            assert!(matches!(
                rig.unhealthy_close(1).await,
                Handled::Recorded {
                    outcome: Outcome::PositionAction,
                    ..
                }
            ));
            let records = rig.records();
            let record = &records[0];
            assert_eq!(record.policy_note, None, "{kind}");
            let evaluation = &record.policy_evaluations[0];
            assert_eq!(
                evaluation.verdict,
                Verdict::Approved,
                "{kind}: {evaluation:#?}"
            );
            assert_eq!(
                evaluation.note.as_deref(),
                Some("entry-only conditions do not apply")
            );
            assert!(failed_rules(record).is_empty(), "{kind}");
            let approval = rig.runner.approval().expect("an approval was issued");
            assert_eq!(
                approval.accepts(&evaluation.action, evaluation.cycle_id),
                Ok(()),
                "{kind}"
            );
            // The risk summary of the record shows the halt the exit passed through.
            assert_eq!(record.risk_state.as_ref().unwrap().active_halts.len(), 1);
        }
    }

    #[tokio::test]
    async fn a_full_exit_is_recorded_with_the_whole_holding_as_its_quantity() {
        let mut rig = rig().holding();
        analysts(&rig, action("full_exit", None, None));
        rig.unhealthy_close(1).await;
        let records = rig.records();
        let evaluation = &records[0].policy_evaluations[0];
        assert_eq!(evaluation.action.quantity, Some("0.5".parse().unwrap()));
    }

    #[tokio::test]
    async fn a_loosening_stop_is_rejected_and_no_approval_exists() {
        let mut rig = rig().holding();
        analysts(&rig, action("adjust_stop", Some("90"), None));
        rig.close(1).await;
        let records = rig.records();
        assert_eq!(failed_rules(&records[0]), [RuleId::StopTightensOnly]);
        assert_eq!(records[0].policy_evaluations[0].verdict, Verdict::Rejected);
        assert!(rig.runner.approval().is_none());
    }

    #[tokio::test]
    async fn a_hold_records_no_rule_failure_and_no_evaluation() {
        let mut rig = rig().holding();
        analysts(&rig, action("hold", None, None));
        assert!(matches!(
            rig.unhealthy_close(1).await,
            Handled::Recorded {
                outcome: Outcome::NoAction,
                ..
            }
        ));
        let records = rig.records();
        assert!(records[0].policy_evaluations.is_empty());
        assert_eq!(
            records[0].policy_note.as_deref(),
            Some(NO_POLICY_EVALUATION)
        );
        assert!(rig.runner.approval().is_none());
    }

    #[tokio::test]
    async fn an_exit_below_the_minimum_value_is_rejected_for_that_rule_alone() {
        let mut rig = rig().holding();
        // 0.00001 × 100.10 is far below the minimum order value of 5.
        analysts(&rig, action("partial_exit", None, Some("0.00001")));
        rig.unhealthy_close(1).await;
        let records = rig.records();
        assert_eq!(failed_rules(&records[0]), [RuleId::ExitMinValue]);
        assert!(rig.runner.approval().is_none());
    }
}
