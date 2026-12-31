//! User Story 4 (feature 009), scenarios 4.3 and 4.4: an approval whose re-check fails cancels the
//! request, names each failing rule with what was measured and the limit, and places nothing
//! (FR-018, SC-005).
//!
//! Hermetic: scripted agents, manual clock, paused tokio time, fake exchange.
mod common;

use std::sync::Arc;
use std::time::Duration;

use actrader::approval::decision::{OperatorAction, OperatorDecision};
use actrader::approval::desk::DeskReply;
use actrader::approval::fold::fold_trail;
use actrader::approval::recheck::{LiveRecheck, RecheckSource};
use actrader::approval::request::Status;
use actrader::approval::threshold::AutonomyThreshold;
use actrader::domain::mode::Mode;
use actrader::policy::input::{Action, EvaluationInput};
use actrader::policy::risk_state::{Halt, HaltRule, ResumeCondition};
use common::gated::{GatedRig, T0, dec, entry_of_quantity};
use time::OffsetDateTime;
use uuid::Uuid;

type Tweak = Arc<dyn Fn(&mut EvaluationInput) + Send + Sync>;

/// The live re-check inputs, changed by `tweak` the way the market or the Instance would have
/// changed between the proposal and the approval.
struct Tweaked {
    live: LiveRecheck,
    tweak: Tweak,
}

impl std::fmt::Debug for Tweaked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tweaked")
    }
}

impl RecheckSource for Tweaked {
    fn input(
        &self,
        cycle_id: Uuid,
        action: &Action,
        at: OffsetDateTime,
    ) -> Option<EvaluationInput> {
        let mut input = self.live.input(cycle_id, action, at)?;
        (self.tweak)(&mut input);
        Some(input)
    }
}

async fn parked_with(tweak: impl Fn(&mut EvaluationInput) + Send + Sync + 'static) -> GatedRig {
    let tweak: Tweak = Arc::new(tweak);
    let mut rig = GatedRig::start_with(Some(AutonomyThreshold::Limit(dec("50"))), move |live| {
        Arc::new(Tweaked { live, tweak })
    });
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());
    rig
}

fn approve(at: OffsetDateTime) -> OperatorAction {
    OperatorAction {
        decision: OperatorDecision::Approve,
        session: "1f2e3d4c5b6a7988".to_owned(),
        received_at: at,
    }
}

/// Approve the waiting request and return what the desk answered.
async fn approve_it(rig: &GatedRig) -> DeskReply {
    let request_id = rig
        .desk
        .snapshot()
        .await
        .unwrap()
        .pending
        .unwrap()
        .request_id;
    rig.clock.advance(Duration::from_secs(30));
    rig.desk
        .decide(request_id, approve(rig.clock_now()))
        .await
        .unwrap()
}

fn entry_orders(rig: &GatedRig) -> usize {
    rig.bodies("execution")
        .into_iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == "entry")
        .count()
}

/// Every way the entry can have become unacceptable between the proposal and the approval, and the
/// rule that says so.
fn cases() -> Vec<(&'static str, &'static str, Tweak)> {
    let halt = Halt {
        rule: HaltRule::InstanceDailyLoss,
        measured: "5".to_owned(),
        limit: "3".to_owned(),
        since: T0,
        resume: ResumeCondition::DailyReset,
    };
    vec![
        (
            "tolerance exceeded",
            "price-move",
            Arc::new(|i: &mut EvaluationInput| i.health.best_ask = Some(dec("101.5"))),
        ),
        (
            "price below the stop",
            "price-move",
            Arc::new(|i: &mut EvaluationInput| i.health.best_ask = Some(dec("90"))),
        ),
        (
            "entry limit reached",
            "entries-per-day",
            Arc::new(|i: &mut EvaluationInput| i.risk.entries_today = 1000),
        ),
        (
            "cooldown",
            "loss-cooldown",
            Arc::new(|i: &mut EvaluationInput| {
                i.risk.cooldown_until = Some(T0 + time::Duration::days(30));
            }),
        ),
        (
            "halt active",
            "no-active-halt",
            Arc::new(move |i: &mut EvaluationInput| i.risk.active_halts.push(halt.clone())),
        ),
        (
            "stale data",
            "data-fresh",
            Arc::new(|i: &mut EvaluationInput| {
                i.health.book_age = Some(Duration::from_secs(3600));
            }),
        ),
    ]
}

#[tokio::test(start_paused = true)]
async fn a_failing_re_check_cancels_the_request_and_names_the_rule_measured_and_limit() {
    for (name, rule, tweak) in cases() {
        let rig = parked_with(move |input| tweak(input)).await;
        let reply = approve_it(&rig).await;
        let DeskReply::ReCheckFailed {
            failed_rules,
            failures,
            ..
        } = reply
        else {
            panic!("{name}: expected a failed re-check, got {reply:?}");
        };
        assert!(
            failed_rules.iter().any(|r| r == rule),
            "{name}: {failed_rules:?}"
        );
        let failure = failures.iter().find(|f| f.rule == rule).unwrap();
        assert!(!failure.measured.is_empty(), "{name}: {failure:?}");
        assert!(!failure.limit.is_empty(), "{name}: {failure:?}");
        assert!(!failure.explanation.is_empty(), "{name}: {failure:?}");

        // operator_action, then the re-check, then the cancellation; never an approval.
        let events: Vec<String> = rig
            .bodies("approval")
            .iter()
            .map(|e| match e["status"].as_str() {
                Some(status) => format!("status:{status}"),
                None => e["event"].as_str().unwrap().to_owned(),
            })
            .collect();
        assert_eq!(
            events,
            ["created", "operator_action", "re_check", "status:cancelled"],
            "{name}"
        );
        let status = rig.bodies("approval").pop().unwrap();
        assert_eq!(status["reason"], "re_check_failed", "{name}");
        assert!(status["failed_rules"].to_string().contains(rule), "{name}");
        assert_eq!(entry_orders(&rig), 0, "{name}");
        assert!(
            rig.desk.snapshot().await.unwrap().pending.is_none(),
            "{name}"
        );

        let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
        let outcome = &fold.outcomes[0];
        assert_eq!(outcome.status, Status::Cancelled, "{name}");
        assert_ne!(outcome.status, Status::Approved, "{name}");
    }
}
