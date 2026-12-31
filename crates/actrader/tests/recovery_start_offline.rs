//! US4 scenario 4 (feature 014, FR-010, quickstart): a start with no connectivity. The pending
//! pass settles what the venue log alone can settle and records the reconciliation as
//! `pending_no_connectivity` with a part 1 summary that says so; it writes no skipped cycle and no
//! offline period, and no entry is possible before a pass that reached the venue finishes it:
//! part 2 writes the closed period, the skipped cycles and the summary.
//!
//! Hermetic: a recording environment (no exchange), sequence ids, pure times.

use std::collections::HashSet;

use actrader::audit::record::{
    DetectedBy, ReconciliationStatus, RecoveryEvent, SkipReason, SummaryApprovals,
};
use actrader::audit::trail::TrailError;
use actrader::domain::interval::Interval;
use actrader::exchange::types::Candle;
use actrader::execution::task::ReplayOutcome;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::recovery::{Reached, Recovery, RecoveryEnv, RecoveryInputs, RunMode};
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

const SINCE: OffsetDateTime = datetime!(2026-12-30 08:00:00 UTC);

#[derive(Default)]
struct World {
    written: Vec<(InstanceId, String)>,
    stored: HashSet<InstanceId>,
    replays: usize,
}

struct Env<'a>(&'a mut World);

impl RecoveryEnv for Env<'_> {
    fn stored(&self, record_id: &InstanceId) -> bool {
        self.0.stored.contains(record_id)
    }
    fn write_skipped(
        &mut self,
        _close_time: OffsetDateTime,
        record_id: InstanceId,
        _reason: SkipReason,
    ) -> Result<(), TrailError> {
        self.0.stored.insert(record_id);
        self.0.written.push((record_id, "skipped".into()));
        Ok(())
    }
    fn write_abandoned(
        &mut self,
        _c: OffsetDateTime,
        record_id: InstanceId,
    ) -> Result<(), TrailError> {
        self.0.written.push((record_id, "abandoned".into()));
        Ok(())
    }
    fn clear_in_flight(&mut self) {}
    fn append(&mut self, record_id: InstanceId, event: RecoveryEvent) -> Result<(), TrailError> {
        let what = match &event {
            RecoveryEvent::Reconciliation(r) => format!("reconciliation/{:?}", r.status),
            RecoveryEvent::Summary(s) => format!("summary/{}", s.part),
            other => other.name().to_owned(),
        };
        self.0.stored.insert(record_id);
        self.0.written.push((record_id, what));
        Ok(())
    }
    async fn replay(&mut self, _candles: Vec<Candle>) -> ReplayOutcome {
        self.0.replays += 1;
        ReplayOutcome::default()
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
    RecoveryInputs {
        settings_not_applied: Vec::new(),
        instance_id: instance,
        run_id: ids.next_id(),
        interval: Interval::M5,
        since: SINCE,
        now: SINCE + Duration::minutes(21),
        stopped_normally: false,
        detected_by: DetectedBy::Start,
        last_cycle_close: None,
        interrupted_close: None,
        candles: Vec::new(),
        reset_while_down: false,
        killed: false,
        halted: false,
        halt_reason: None,
        position_before: "flat".to_owned(),
        attempt,
        unsure: Vec::new(),
    }
}

fn count(world: &World, what: &str) -> usize {
    world.written.iter().filter(|(_, w)| w == what).count()
}

#[tokio::test]
async fn a_start_with_no_connectivity_is_running_with_entries_held_and_part_two_finishes_it() {
    let ids = SequenceIdGenerator::new();
    let instance = ids.next_id();
    let mut world = World::default();

    // The pending pass: nothing needing the exchange is written.
    let pending = Recovery::run_with(
        &inputs(&ids, instance, 1),
        &mut Env(&mut world),
        &ids,
        RunMode {
            part: 1,
            pending: true,
            woke_at: None,
        },
    )
    .await
    .expect("the pending pass");
    assert_eq!(
        pending.reached,
        Reached::Running,
        "within the budget, Running"
    );
    assert!(
        pending.unsure.is_none(),
        "no connectivity is not an unsure halt"
    );
    assert_eq!(pending.summary.part, 1);
    assert_eq!(
        pending.summary.state_reason,
        "reconciliation pending, no connectivity"
    );
    assert_eq!(pending.summary.pending.len(), 1);
    assert_eq!(pending.summary.skipped.total, 0);
    assert_eq!(world.replays, 0, "nothing is replayed without the candles");
    assert_eq!(count(&world, "skipped"), 0);
    assert_eq!(count(&world, "offline_period"), 0);
    assert_eq!(
        count(
            &world,
            &format!(
                "reconciliation/{:?}",
                ReconciliationStatus::PendingNoConnectivity
            )
        ),
        1
    );
    assert_eq!(count(&world, "summary/1"), 1);

    // The retry that reaches the venue finishes it: the closed period, the skipped cycles, part 2.
    let done = Recovery::run_with(
        &inputs(&ids, instance, 2),
        &mut Env(&mut world),
        &ids,
        RunMode {
            part: 2,
            pending: false,
            woke_at: None,
        },
    )
    .await
    .expect("part 2");
    assert_eq!(done.reached, Reached::Running);
    assert_eq!(done.summary.part, 2);
    assert!(done.summary.pending.is_empty());
    assert_eq!(count(&world, "offline_period"), 1);
    assert_eq!(count(&world, "skipped"), 4, "closes at 08:05 to 08:20");
    assert_eq!(count(&world, "summary/2"), 1);
    // The pending attempt is on the trail before the pass that finished it.
    let order: Vec<_> = world.written.iter().map(|(_, w)| w.as_str()).collect();
    let pending_at = order
        .iter()
        .position(|w| w.starts_with("reconciliation/Pending"))
        .unwrap();
    let period_at = order.iter().position(|w| *w == "offline_period").unwrap();
    assert!(pending_at < period_at, "{order:?}");
}
