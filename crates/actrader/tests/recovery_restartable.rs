//! FR-015, SC-011 (feature 014, quickstart): recovery interrupted at any step and run again, also
//! by a second process start with a new `run_id`, ends in the same state as an uninterrupted one
//! and duplicates nothing: no fill, correction, cancellation, order, skipped record, offline
//! period or summary. Later phases add the intent-resolution step.
//!
//! Hermetic: a recording environment that fails at the chosen effect, `ManualClock`-free pure
//! times, a sequence id generator, and the executor rig for the replay step.

mod common;

use std::collections::{BTreeMap, HashSet};
use std::time::Duration as StdDuration;

use actrader::audit::execution_entry::IntentOutcome;
use actrader::audit::record::{
    DetectedBy, RecoveryEvent, ResolvedIntent, SkipReason, SummaryApprovals,
};
use actrader::audit::trail::TrailError;
use actrader::domain::interval::Interval;
use actrader::exchange::types::Candle;
use actrader::execution::executor::{EntryOrigin, ExecutableAction};
use actrader::execution::task::{
    IntentResolution, ReplayOutcome, ReplayProtection, ReplayProtectionAction, ReplayedFill,
};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::market::MarketTick;
use actrader::recovery::{Recovery, RecoveryEnv, RecoveryInputs};
use common::execution::{ExecRig, approved_with, book, closed_candle};
use common::policy::{PolicyInput, T0};
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

const SINCE: OffsetDateTime = datetime!(2026-12-30 08:00:00 UTC);

/// The durable world recovery writes to: what a crash does not undo.
#[derive(Default)]
struct World {
    /// Every record written, as (record id, what it is), in order.
    written: Vec<(InstanceId, String)>,
    stored: HashSet<InstanceId>,
    /// The offline fills were applied to the executor (a replay finds them gone).
    replayed: bool,
    cleared: bool,
    /// Order intents the stop left open: step 1 settles each once (feature 014, user story 2).
    open_intents: Vec<InstanceId>,
}

/// One process start's view: it fails at its `crash_at`-th effect, as a process death would.
struct Env<'a> {
    world: &'a mut World,
    effects: usize,
    crash_at: Option<usize>,
    /// The process died while settling intents: nothing more is written.
    dead: bool,
}

impl Env<'_> {
    fn effect(&mut self, record_id: InstanceId, what: &str) -> Result<(), TrailError> {
        if self.dead || self.crash_at == Some(self.effects) {
            // The process dies here: whatever error ends the run will do.
            return Err(TrailError::Locked {
                path: std::path::PathBuf::from("crash"),
            });
        }
        self.effects += 1;
        self.world.stored.insert(record_id);
        self.world.written.push((record_id, what.to_owned()));
        Ok(())
    }
}

impl RecoveryEnv for Env<'_> {
    fn stored(&self, record_id: &InstanceId) -> bool {
        self.world.stored.contains(record_id)
    }

    fn write_skipped(
        &mut self,
        _close_time: OffsetDateTime,
        record_id: InstanceId,
        _reason: SkipReason,
    ) -> Result<(), TrailError> {
        self.effect(record_id, "skipped")
    }

    fn write_abandoned(
        &mut self,
        _close_time: OffsetDateTime,
        record_id: InstanceId,
    ) -> Result<(), TrailError> {
        self.effect(record_id, "abandoned")
    }

    fn clear_in_flight(&mut self) {
        self.world.cleared = true;
    }

    fn append(&mut self, record_id: InstanceId, event: RecoveryEvent) -> Result<(), TrailError> {
        self.effect(record_id, &format!("recovery/{}", event.name()))
    }

    async fn resolve_intents(&mut self) -> IntentResolution {
        let mut resolution = IntentResolution::default();
        for intent_id in self.world.open_intents.clone() {
            // An intent already settled by an earlier run is found settled, not settled again.
            if self.world.stored.contains(&intent_id) {
                continue;
            }
            if self.effect(intent_id, "intent_resolved").is_err() {
                self.dead = true;
                break;
            }
            resolution.resolved.push(ResolvedIntent {
                intent_id,
                client_id: format!("act-{intent_id}"),
                outcome: IntentOutcome::NotPlaced,
            });
        }
        resolution
    }

    async fn replay(&mut self, candles: Vec<Candle>) -> ReplayOutcome {
        if self.dead {
            return ReplayOutcome::default();
        }
        let _ = candles;
        // The first replay fills the stop; a rerun finds the order gone and the position flat.
        if std::mem::replace(&mut self.world.replayed, true) {
            return ReplayOutcome::default();
        }
        ReplayOutcome {
            fills: vec![ReplayedFill {
                client_id: "act-stop".to_owned(),
                close_time: SINCE + Duration::minutes(5),
                quantity: "1".parse().unwrap(),
                price: "95".parse().unwrap(),
            }],
            protection: Some(ReplayProtection {
                action: ReplayProtectionAction::Confirmed,
                client_id: "act-stop".to_owned(),
            }),
            cancelled_orphans: Vec::new(),
            sold: None,
        }
    }

    fn settle_approvals(&mut self, _now: OffsetDateTime) -> SummaryApprovals {
        SummaryApprovals {
            expired: Vec::new(),
            cancelled: Vec::new(),
        }
    }

    fn position_after(&self) -> String {
        "flat".to_owned()
    }
}

fn inputs(ids: &SequenceIdGenerator, instance: InstanceId, attempt: u32) -> RecoveryInputs {
    let candle = |n: i64| {
        let open_time = SINCE + Duration::minutes(5 * n);
        Candle {
            interval: Interval::M5,
            open_time,
            close_time: open_time + Duration::minutes(5),
            open: "100".parse().unwrap(),
            high: "101".parse().unwrap(),
            low: "99".parse().unwrap(),
            close: "100".parse().unwrap(),
            volume: "10".parse().unwrap(),
            closed: true,
        }
    };
    RecoveryInputs {
        settings_not_applied: Vec::new(),
        instance_id: instance,
        run_id: ids.next_id(),
        interval: Interval::M5,
        since: SINCE,
        // 300 closes pass: 288 individual skipped records and one aggregate.
        now: SINCE + Duration::minutes(5 * 300 + 1),
        stopped_normally: false,
        detected_by: DetectedBy::Start,
        last_cycle_close: None,
        // One of the closes was running when the process died.
        interrupted_close: Some(SINCE + Duration::minutes(5)),
        candles: vec![candle(0), candle(1)],
        reset_while_down: false,
        killed: false,
        halted: false,
        halt_reason: None,
        position_before: "1 BTC open (stop 98)".to_owned(),
        attempt,
        unsure: Vec::new(),
    }
}

/// One recovery attempt against `world`; `Err` when it was cut off.
async fn attempt(
    world: &mut World,
    ids: &SequenceIdGenerator,
    instance: InstanceId,
    number: u32,
    crash_at: Option<usize>,
) -> Result<usize, TrailError> {
    let mut env = Env {
        world,
        effects: 0,
        crash_at,
        dead: false,
    };
    Recovery::run(&inputs(ids, instance, number), &mut env, ids).await?;
    Ok(env.effects)
}

fn tally(world: &World) -> BTreeMap<String, usize> {
    let mut found = BTreeMap::new();
    for (_, what) in &world.written {
        *found.entry(what.clone()).or_insert(0) += 1;
    }
    found
}

#[tokio::test]
async fn an_interrupted_recovery_run_again_ends_where_an_uninterrupted_one_does() {
    let ids = SequenceIdGenerator::new();
    let instance = ids.next_id();
    let mut control = World::default();
    let effects = attempt(&mut control, &ids, instance, 1, None)
        .await
        .expect("the control run completes");
    let wanted = tally(&control);
    assert_eq!(wanted["skipped"], 288, "{wanted:?}");
    assert_eq!(wanted["abandoned"], 1);
    assert_eq!(wanted["recovery/skipped_aggregate"], 1);
    assert_eq!(wanted["recovery/offline_period"], 1);
    assert_eq!(wanted["recovery/summary"], 1);

    for crash_at in 0..effects {
        let mut world = World::default();
        // The first process start dies at its `crash_at`-th effect; the second, with a new
        // run_id, finishes the job.
        attempt(&mut world, &ids, instance, 1, Some(crash_at))
            .await
            .expect_err("cut off");
        attempt(&mut world, &ids, instance, 2, None)
            .await
            .expect("the rerun completes");

        let mut found = tally(&world);
        // Each attempt that got as far as its reconciliation entry wrote one; nothing else may
        // appear more often than in the control run.
        let reconciliations = found.remove("recovery/reconciliation").unwrap_or(0);
        assert!((1..=2).contains(&reconciliations), "crash at {crash_at}");
        let mut expected = wanted.clone();
        expected.remove("recovery/reconciliation");
        assert_eq!(found, expected, "crash at {crash_at}");
        let distinct: HashSet<_> = world.written.iter().map(|(id, _)| *id).collect();
        assert_eq!(distinct.len(), world.written.len(), "crash at {crash_at}");
    }
}

#[tokio::test]
async fn an_interruption_while_settling_intents_settles_each_once_and_places_nothing_twice() {
    let ids = SequenceIdGenerator::new();
    let instance = ids.next_id();
    let open: Vec<InstanceId> = (0..3).map(|_| ids.next_id()).collect();

    for crash_at in 0..open.len() {
        let mut world = World {
            open_intents: open.clone(),
            ..World::default()
        };
        // Step 1 comes first: the first start dies at its `crash_at`-th settling.
        attempt(&mut world, &ids, instance, 1, Some(crash_at))
            .await
            .expect_err("cut off");
        let settled_first = tally(&world).get("intent_resolved").copied().unwrap_or(0);
        assert_eq!(settled_first, crash_at, "crash at {crash_at}");

        // The second start settles what is left and reports only that.
        let mut env = Env {
            world: &mut world,
            effects: 0,
            crash_at: None,
            dead: false,
        };
        let outcome = Recovery::run(&inputs(&ids, instance, 2), &mut env, &ids)
            .await
            .expect("the rerun completes");
        assert_eq!(
            outcome.summary.orders.len(),
            open.len() - crash_at,
            "crash at {crash_at}"
        );
        assert!(
            outcome
                .summary
                .orders
                .iter()
                .all(|line| line.contains("not retried")),
            "{:?}",
            outcome.summary.orders
        );
        // Every intent is settled exactly once and nothing was sent: the recorded effects hold
        // no placement, only the settlements.
        let found = tally(&world);
        assert_eq!(found["intent_resolved"], open.len(), "crash at {crash_at}");
        let settled: Vec<_> = world
            .written
            .iter()
            .filter(|(_, what)| what == "intent_resolved")
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(settled.len(), open.len());
        let distinct: HashSet<_> = settled.iter().collect();
        assert_eq!(distinct.len(), open.len(), "crash at {crash_at}");
    }
}

#[tokio::test]
async fn a_third_run_after_a_completed_one_writes_nothing_twice() {
    let ids = SequenceIdGenerator::new();
    let instance = ids.next_id();
    let mut world = World::default();
    attempt(&mut world, &ids, instance, 1, None).await.unwrap();
    let after_first = tally(&world);
    attempt(&mut world, &ids, instance, 2, None).await.unwrap();
    let after_second = tally(&world);
    // The per-attempt entries (the reconciliation result and the summary) are new; the rest is
    // found already stored.
    for key in [
        "skipped",
        "abandoned",
        "recovery/skipped_aggregate",
        "recovery/offline_period",
    ] {
        assert_eq!(after_second[key], after_first[key], "{key}");
    }
}

// ---- the executor steps: offline fills, stop placement, orphan cancellation ------------------

fn entry() -> ExecutableAction {
    let (evaluation, approval) = approved_with(&PolicyInput::new(), |evaluation| {
        evaluation.action.method = Some(actrader::policy::input::OrderMethod::Limit);
    });
    let cycle_id = evaluation.cycle_id;
    ExecutableAction::Approved {
        origin: EntryOrigin::Automatic,
        action: evaluation.action,
        approval,
        cycle_id,
        record_ref: actrader::execution::RecordRef {
            cycle_id,
            record_seq: 3,
        },
        time_exit_candles: Some(12),
        approving_close: T0,
    }
}

#[tokio::test(start_paused = true)]
async fn replaying_the_same_offline_candles_twice_duplicates_no_fill_order_or_cancellation() {
    // An entry that fills while down gets one stop; a second replay changes nothing.
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry()).await;
    let candles = vec![
        closed_candle(T0, ["100.5", "101", "100.19", "100.4"], "200"),
        closed_candle(
            T0 + Duration::minutes(5),
            ["97", "98.5", "94", "95.5"],
            "500",
        ),
    ];
    let first = rig.handle.replay_offline_outcome(candles.clone()).await;
    assert_eq!(
        first.fills.len(),
        2,
        "the entry and the stop sale: {first:?}"
    );
    let events = rig.events();
    rig.harness.advance(StdDuration::from_secs(1));
    let second = rig.handle.replay_offline_outcome(candles).await;
    assert!(second.fills.is_empty(), "{second:?}");
    assert!(second.cancelled_orphans.is_empty());
    assert_eq!(rig.events(), events, "the trail gained nothing");
    rig.finish().await;

    // An entry that rests past its window is cancelled once.
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry()).await;
    let quiet: Vec<_> = (0..12)
        .map(|n| {
            closed_candle(
                T0 + Duration::minutes(5 * n),
                ["101", "102", "100.5", "101.5"],
                "100",
            )
        })
        .collect();
    let first = rig.handle.replay_offline_outcome(quiet.clone()).await;
    assert_eq!(first.cancelled_orphans.len(), 1, "{first:?}");
    let events = rig.events();
    let second = rig.handle.replay_offline_outcome(quiet).await;
    assert!(second.cancelled_orphans.is_empty(), "{second:?}");
    assert_eq!(rig.events(), events);
    rig.finish().await;
}
