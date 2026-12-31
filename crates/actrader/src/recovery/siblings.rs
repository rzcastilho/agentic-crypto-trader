//! Detection of Instances that stopped unexpectedly (research R12).
//!
//! Each running Instance's liveness task looks, every tick, at the other Instances of the data
//! directory without writing to any of them: a record that is not finished, not superseded and
//! has no normal stop, whose lifecycle lock is free and whose last sign of life is older than
//! [`STOPPED_AFTER`], was ended by a crash, a kill or a power cut. The result is handed to the
//! alert evaluator, which raises one Warning for the failed Instance however many siblings notice
//! (013 duplicate suppression in the shared account store).
//!
//! Nothing here takes a lock the sibling needs for its cycles: the probe is a shared try-lock on
//! the lifecycle lock file, released at once, and the reads are of files the sibling only appends
//! to or replaces whole.

use std::sync::{Arc, Mutex};

use time::OffsetDateTime;

use crate::dashboard::source::Liveness;
use crate::domain::state::InstanceState;
use crate::ids::InstanceId;
use crate::paths::Paths;
use crate::recovery::liveness::last_liveness;
use crate::store::{CRASH_REASON, Record, Store};

/// How long an Instance may be silent before a sibling calls it stopped: two liveness ticks.
pub const STOPPED_AFTER: time::Duration = time::Duration::seconds(30);

/// How long after a crash was recorded (by `list`, `status` or any other reader) a Failed
/// Instance still counts as stopped unexpectedly. Past it the Operator has long been told; the
/// record is history, not news.
pub const FAILED_ALERT_WINDOW: time::Duration = time::Duration::hours(24);

/// An Instance found stopped without a normal stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    pub id: InstanceId,
    pub pair: String,
    /// The last time the Instance is known to have been alive.
    pub offline_since: OffsetDateTime,
}

/// What the liveness task found at its last tick, read by the alert evaluator; `None` until the
/// first scan, so an evaluator that has not looked yet never clears what another one raised.
pub type StoppedSiblings = Arc<Mutex<Option<Vec<Stopped>>>>;

/// An empty handle for a new Instance.
pub fn new_handle() -> StoppedSiblings {
    Arc::new(Mutex::new(None))
}

/// The Instances other than `own` that are stopped unexpectedly at `now`, oldest id first.
/// Unreadable records and Instances whose liveness cannot be read are left out: a sibling that
/// cannot be judged is never reported, and never makes this Instance fail.
pub fn scan(paths: &Paths, store: &Store, own: InstanceId, now: OffsetDateTime) -> Vec<Stopped> {
    let Ok(peeked) = store.peek_all() else {
        return Vec::new();
    };
    let mut found: Vec<Stopped> = peeked
        .into_iter()
        .filter(|(record, _)| record.id != own)
        .filter_map(|(record, liveness)| judge(paths, &record, liveness, now))
        .collect();
    found.sort_by_key(|s| s.id);
    found
}

/// Whether one sibling is stopped unexpectedly at `now`.
fn judge(
    paths: &Paths,
    record: &Record,
    liveness: Liveness,
    now: OffsetDateTime,
) -> Option<Stopped> {
    if liveness == Liveness::Alive
        || record.superseded_by.is_some()
        || record.orderly_stop.is_some()
    {
        return None;
    }
    // A crash found by another reader is recorded as Failed; that is still "stopped unexpectedly"
    // for a while. Any other finished record is a normal end or an old one.
    let crashed = record.state == InstanceState::Failed && record.state_reason == CRASH_REASON;
    if record.state.is_terminal() && !crashed {
        return None;
    }
    let at = last_liveness(
        &paths.liveness_dir(&record.id),
        record.last_liveness_at.as_deref(),
        || None,
    )
    .ok()?
    .map(|last| last.at)
    .or_else(|| crate::clock::parse_rfc3339(&record.state_changed_at).ok())?;
    let silent_for = now - at;
    if silent_for <= STOPPED_AFTER {
        return None;
    }
    if crashed && silent_for > FAILED_ALERT_WINDOW {
        return None;
    }
    Some(Stopped {
        id: record.id,
        pair: record.pair.to_string(),
        offline_since: at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{Clock, ManualClock};
    use crate::config::ResolvedConfig;
    use crate::domain::interval::Interval;
    use crate::ids::SequenceIdGenerator;
    use crate::recovery::liveness::{LivenessKind, LivenessLog};
    use crate::store::OwnedInstance;
    use time::macros::datetime;

    const START: OffsetDateTime = datetime!(2026-12-30 08:00:00 UTC);

    struct Rig {
        _dir: tempfile::TempDir,
        paths: Paths,
        clock: Arc<ManualClock>,
        ids: SequenceIdGenerator,
        store: Store,
    }

    impl Rig {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let paths = Paths::from_home(dir.path());
            let clock = Arc::new(ManualClock::new(START));
            let store = Store::new(paths.clone(), Arc::clone(&clock) as Arc<dyn Clock>);
            Self {
                _dir: dir,
                paths,
                clock,
                ids: SequenceIdGenerator::new(),
                store,
            }
        }

        /// A Running Instance of `interval`, owned by the returned handle, with one liveness
        /// line at `START`.
        fn instance(&self, interval: Interval) -> OwnedInstance {
            let config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), interval);
            let owned = OwnedInstance::create(
                &self.paths,
                Arc::clone(&self.clock) as Arc<dyn Clock>,
                &self.ids,
                &config,
                None,
            )
            .unwrap();
            owned
                .persist_transition(InstanceState::Running, "started")
                .unwrap();
            let dir = self
                .paths
                .ensure_liveness_dir(&owned.snapshot().id)
                .unwrap();
            let mut log = LivenessLog::open(&dir, uuid::Uuid::now_v7()).unwrap();
            log.append(LivenessKind::Tick, InstanceState::Running, START, 0)
                .unwrap();
            owned
        }

        fn scan(&self, own: InstanceId) -> Vec<Stopped> {
            scan(&self.paths, &self.store, own, self.clock.now())
        }
    }

    #[test]
    fn a_living_sibling_is_never_reported_however_old_its_last_line() {
        let rig = Rig::new();
        let me = rig.instance(Interval::M5);
        let other = rig.instance(Interval::M15);
        rig.clock.advance(std::time::Duration::from_secs(600));
        assert!(rig.scan(me.snapshot().id).is_empty());
        drop(other);
    }

    #[test]
    fn a_dead_sibling_is_reported_only_once_it_has_been_silent_past_the_threshold() {
        let rig = Rig::new();
        let me = rig.instance(Interval::M5);
        let other_id = {
            let other = rig.instance(Interval::M15);
            other.snapshot().id
        };
        let me_id = me.snapshot().id;

        rig.clock.advance(std::time::Duration::from_secs(30));
        assert!(rig.scan(me_id).is_empty(), "30 s of silence is not past it");

        rig.clock.advance(std::time::Duration::from_secs(1));
        let found = rig.scan(me_id);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, other_id);
        assert_eq!(found[0].pair, "BTC/USDT");
        assert_eq!(found[0].offline_since, START, "since its last sign of life");

        // The probe wrote nothing: the record is still not finished.
        let (record, liveness) = rig.store.peek(&other_id).unwrap();
        assert_eq!(record.state, InstanceState::Running);
        assert_eq!(liveness, Liveness::NotAlive);
    }

    #[test]
    fn a_normal_stop_and_a_superseded_record_are_not_reported() {
        let rig = Rig::new();
        let me = rig.instance(Interval::M5);
        let stopped = rig.instance(Interval::M15);
        stopped
            .persist_transition(InstanceState::Stopping, "stop requested")
            .unwrap();
        stopped
            .persist_transition(InstanceState::Stopped, "stopped")
            .unwrap();
        let replaced = rig.instance(Interval::H1);
        let replaced_id = replaced.snapshot().id;
        drop(replaced);
        crate::store::mark_superseded(&rig.paths, &replaced_id, me.snapshot().id).unwrap();
        rig.clock.advance(std::time::Duration::from_secs(120));
        assert!(rig.scan(me.snapshot().id).is_empty());
    }

    #[test]
    fn a_crash_found_by_a_reader_still_counts_until_it_is_a_day_old() {
        let rig = Rig::new();
        let me = rig.instance(Interval::M5);
        let other_id = rig.instance(Interval::M15).snapshot().id;
        rig.clock.advance(std::time::Duration::from_secs(60));
        // `list` finds the crash and records Failed.
        rig.store.list().unwrap();
        assert_eq!(
            rig.store.peek(&other_id).unwrap().0.state,
            InstanceState::Failed
        );
        assert_eq!(rig.scan(me.snapshot().id).len(), 1);

        rig.clock.advance(std::time::Duration::from_secs(25 * 3600));
        assert!(rig.scan(me.snapshot().id).is_empty());
    }
}
