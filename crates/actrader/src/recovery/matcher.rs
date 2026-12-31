//! Resume-key match, key lock and running check (research R1).
//!
//! A start resumes the most recent not-superseded Instance with the same `(exchange, pair,
//! interval, mode)`. The scan and the claim run under a short-lived key lock, so two starts at
//! once cannot both find "not running" and both create; inside it the matched Instance's own
//! lifecycle lock tells "running" (held: exit 1 with its address) from "dead or stopped" (free:
//! resume it). The key lock is dropped once the Instance lock is held, or once the caller has
//! reserved a new Instance, so `--fresh` can still start a second Instance on the same key.

use std::fs::File;
use std::io;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::clock::Clock;
use crate::config::ResolvedConfig;
use crate::domain::interval::Interval;
use crate::domain::mode::{Exchange, Mode};
use crate::domain::pair::Pair;
use crate::error::AppError;
use crate::ids::InstanceId;
use crate::paths::{self, Paths};
use crate::store::{OwnedInstance, Record, Store};

/// The reason recorded on the `Failed | Stopped -> Starting` transition of a resumed Instance.
pub const RESUMING_REASON: &str = "resuming after restart";

/// How long a start waits for another start's key lock; holders keep it for one scan.
const KEY_LOCK_WAIT: Duration = Duration::from_secs(10);
const KEY_LOCK_POLL: Duration = Duration::from_millis(10);

/// What identifies "the same Instance" across restarts (spec FR-001).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeKey {
    pub exchange: Exchange,
    pub pair: Pair,
    pub interval: Interval,
    pub mode: Mode,
}

/// The resume key of a start's resolved configuration.
pub fn resume_key(config: &ResolvedConfig) -> ResumeKey {
    ResumeKey {
        exchange: config.exchange.value,
        pair: config.pair.value.clone(),
        interval: config.interval.value,
        mode: config.mode.value,
    }
}

impl ResumeKey {
    /// The key of a stored record.
    pub fn of(record: &Record) -> Self {
        Self {
            exchange: record.exchange,
            pair: record.pair.clone(),
            interval: record.interval,
            mode: record.mode,
        }
    }

    /// The first 16 hex digits of the key's SHA-256: the name of its lock file.
    pub fn hash(&self) -> String {
        let text = format!(
            "{}\n{}\n{}\n{}",
            self.exchange, self.pair, self.interval, self.mode
        );
        Sha256::digest(text.as_bytes())[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// The exclusive lock of one resume key, released when dropped (or when the process dies).
#[derive(Debug)]
pub struct KeyLock {
    _file: File,
}

impl KeyLock {
    /// Take the lock of `key`, waiting up to [`KEY_LOCK_WAIT`] for another start that holds it.
    pub fn acquire(paths: &Paths, key: &ResumeKey) -> Result<Self, AppError> {
        let fail = |action: &str, path: &std::path::Path, cause: &dyn std::fmt::Display| {
            AppError::runtime(
                format!("cannot {action} {}: {cause}", path.display()),
                "no Instance was started",
                "make sure the state directory is writable by you, or set ACTRADER_HOME to a directory you own",
            )
        };
        let dir = paths
            .ensure_keys_dir()
            .map_err(|e| fail("create", &paths.keys_dir(), &e))?;
        let path = paths.key_lock_file(&key.hash());
        let file = match paths::create_new_private_file(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => File::open(&path),
            other => other,
        }
        .map_err(|e| fail("open", &path, &e))?;
        let deadline = Instant::now() + KEY_LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    sleep(KEY_LOCK_POLL);
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(AppError::runtime(
                        format!("another start holds {} ({})", path.display(), dir.display()),
                        "no Instance was started",
                        "retry in a moment",
                    ));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(fail("lock", &path, &e)),
            }
        }
    }
}

/// What a start found for its resume key.
#[derive(Debug)]
pub enum Match {
    /// An Instance of the key is not running: this process now owns it, back in `Starting`.
    Resume(OwnedInstance),
    /// An Instance of the key is running in another process (exit 1; `--fresh` starts another).
    Running {
        id: InstanceId,
        /// Its dashboard address, when it has published one.
        address: Option<String>,
    },
    /// Nothing to resume. The key lock is handed over: hold it until the new Instance is
    /// reserved (`OwnedInstance::create`), then drop it.
    None(KeyLock),
    /// A fresh start over an Instance of the key that is not running: reserve the new Instance
    /// under the key lock, then mark `prior` superseded while its lifecycle lock is held.
    Fresh(KeyLock, Box<Prior>),
}

/// The earlier Instance a fresh start replaces, with its lifecycle lock.
#[derive(Debug)]
pub struct Prior {
    pub record: Record,
    pub lock: File,
}

/// What a start does with the Instance it matched (the key's most recent, not running).
#[derive(Debug)]
pub enum Verdict {
    /// Resume it.
    Resume,
    /// Start a new Instance and supersede it.
    Fresh,
}

/// How a start treats a match.
pub enum StartMode<'a> {
    /// Resume the match (the default).
    Resume,
    /// `--fresh`: a new Instance whether or not one matches; a match that is not running is
    /// superseded, one that is running is left alone.
    Fresh,
    /// Ask `decide` about the match before it is claimed.
    Decide(&'a mut (dyn FnMut(&Record) -> Result<Verdict, AppError> + Send)),
}

/// The most recent Instance of `key` that has not been superseded (record list is newest first).
fn most_recent<'a>(records: &'a [Record], key: &ResumeKey) -> Option<&'a Record> {
    records
        .iter()
        .find(|record| record.superseded_by.is_none() && ResumeKey::of(record) == *key)
}

/// Match `config`'s resume key against the stored Instances and claim the match (research R1).
pub fn find(
    paths: &Paths,
    clock: &Arc<dyn Clock>,
    config: &ResolvedConfig,
) -> Result<Match, AppError> {
    find_with(paths, clock, config, StartMode::Resume)
}

/// [`find`] with the start's treatment of the match: resume it, replace it, or ask first.
pub fn find_with(
    paths: &Paths,
    clock: &Arc<dyn Clock>,
    config: &ResolvedConfig,
    mut mode: StartMode<'_>,
) -> Result<Match, AppError> {
    let key = resume_key(config);
    let key_lock = KeyLock::acquire(paths, &key)?;
    // `list` records an Instance whose owner died as Failed before it is looked at.
    let listing = Store::new(paths.clone(), Arc::clone(clock)).list()?;
    let Some(matched) = most_recent(&listing.records, &key) else {
        return Ok(Match::None(key_lock));
    };
    match OwnedInstance::try_lock_lifecycle(paths, &matched.id)? {
        None if matches!(mode, StartMode::Fresh) => Ok(Match::None(key_lock)),
        None => Ok(Match::Running {
            id: matched.id,
            address: matched.dashboard_address.clone(),
        }),
        Some(lock) => {
            let verdict = match &mut mode {
                StartMode::Resume => Verdict::Resume,
                StartMode::Fresh => Verdict::Fresh,
                StartMode::Decide(decide) => decide(matched)?,
            };
            if matches!(verdict, Verdict::Fresh) {
                return Ok(Match::Fresh(
                    key_lock,
                    Box::new(Prior {
                        record: matched.clone(),
                        lock,
                    }),
                ));
            }
            let owned = OwnedInstance::resume(
                paths,
                Arc::clone(clock),
                &matched.id,
                lock,
                RESUMING_REASON,
            )?;
            drop(key_lock);
            Ok(Match::Resume(owned))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;
    use crate::clock::SteppingClock;
    use crate::domain::state::InstanceState;
    use crate::ids::SequenceIdGenerator;
    use crate::store::{ORDERLY_STOP_REASON, read_record};
    use time::macros::datetime;

    fn clock() -> Arc<dyn Clock> {
        Arc::new(SteppingClock::new(
            datetime!(2026-12-20 12:00:00 UTC),
            time::Duration::seconds(1),
        ))
    }

    fn config(interval: Interval) -> ResolvedConfig {
        ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), interval)
    }

    fn create(paths: &Paths, ids: &SequenceIdGenerator, interval: Interval) -> OwnedInstance {
        OwnedInstance::create(
            paths,
            clock(),
            ids,
            &config(interval),
            Some("http://127.0.0.1:4000/".to_owned()),
        )
        .unwrap()
    }

    /// A normally stopped Instance: its owner is gone, the record says `Stopped`.
    fn stopped(paths: &Paths, ids: &SequenceIdGenerator, interval: Interval) -> InstanceId {
        let inst = create(paths, ids, interval);
        for (to, why) in [
            (InstanceState::Running, "startup complete"),
            (InstanceState::Stopping, "stop requested"),
            (InstanceState::Stopped, ORDERLY_STOP_REASON),
        ] {
            inst.persist_transition(to, why).unwrap();
        }
        inst.snapshot().id
    }

    /// A Running Instance whose process died.
    fn crashed(paths: &Paths, ids: &SequenceIdGenerator, interval: Interval) -> InstanceId {
        let inst = create(paths, ids, interval);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        inst.snapshot().id
    }

    fn found(paths: &Paths, interval: Interval) -> Match {
        find(paths, &clock(), &config(interval)).unwrap()
    }

    #[test]
    fn the_key_is_exchange_pair_interval_and_mode() {
        let a = resume_key(&config(Interval::H1));
        assert_eq!(a, resume_key(&config(Interval::H1)));
        assert_ne!(a, resume_key(&config(Interval::M5)));
        let hash = a.hash();
        assert_eq!(hash.len(), 16);
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(hash, resume_key(&config(Interval::H1)).hash());
        assert_ne!(hash, resume_key(&config(Interval::M5)).hash());
    }

    #[test]
    fn nothing_stored_is_none_and_holds_the_key_lock() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let Match::None(lock) = found(&paths, Interval::H1) else {
            panic!("expected None");
        };
        let file =
            File::open(paths.key_lock_file(&resume_key(&config(Interval::H1)).hash())).unwrap();
        assert!(matches!(
            file.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(lock);
        file.try_lock().unwrap();
    }

    #[test]
    fn another_key_does_not_match() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        stopped(&paths, &SequenceIdGenerator::new(), Interval::M5);
        assert!(matches!(found(&paths, Interval::H1), Match::None(_)));
    }

    #[test]
    fn a_stopped_instance_is_resumed_into_starting() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = stopped(&paths, &SequenceIdGenerator::new(), Interval::H1);
        assert!(
            read_record(&paths.record_file(&id))
                .unwrap()
                .orderly_stop
                .is_some()
        );
        let Match::Resume(owned) = found(&paths, Interval::H1) else {
            panic!("expected Resume");
        };
        let record = read_record(&paths.record_file(&id)).unwrap();
        assert_eq!(owned.snapshot(), record);
        assert_eq!(record.id, id);
        assert_eq!(record.state, InstanceState::Starting);
        assert_eq!(record.state_reason, RESUMING_REASON);
        assert!(record.orderly_stop.is_none() && record.stopped_at.is_none());
        assert_eq!(record.pid, std::process::id());
        let last = record.transitions.last().unwrap();
        assert_eq!(
            (last.from, last.to),
            (Some(InstanceState::Stopped), InstanceState::Starting)
        );
        // The key lock was released once the Instance lock was held.
        let key = paths.key_lock_file(&resume_key(&config(Interval::H1)).hash());
        File::open(key).unwrap().try_lock().unwrap();
    }

    #[test]
    fn a_crashed_instance_is_resumed_through_a_derived_failed() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = crashed(&paths, &SequenceIdGenerator::new(), Interval::H1);
        let Match::Resume(owned) = found(&paths, Interval::H1) else {
            panic!("expected Resume");
        };
        let record = owned.snapshot();
        assert_eq!(record.id, id);
        assert_eq!(record.state, InstanceState::Starting);
        let states: Vec<_> = record.transitions.iter().map(|t| t.to).collect();
        assert_eq!(
            states[states.len() - 3..],
            [
                InstanceState::Running,
                InstanceState::Failed,
                InstanceState::Starting
            ]
        );
        assert!(record.orderly_stop.is_none());
    }

    #[test]
    fn a_crashed_record_the_listing_missed_is_still_derived_failed_by_resume() {
        // Resume itself must cope with a non-terminal record: the owner may die between the
        // listing and the claim.
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = crashed(&paths, &SequenceIdGenerator::new(), Interval::H1);
        let lock = OwnedInstance::try_lock_lifecycle(&paths, &id)
            .unwrap()
            .unwrap();
        let owned = OwnedInstance::resume(&paths, clock(), &id, lock, "again").unwrap();
        let record = read_record(&paths.record_file(&id)).unwrap();
        assert_eq!(owned.snapshot(), record);
        assert_eq!(record.state_reason, "again");
        assert!(
            record
                .transitions
                .iter()
                .any(|t| t.to == InstanceState::Failed && t.reason == crate::store::CRASH_REASON)
        );
    }

    #[test]
    fn an_instance_held_by_another_process_is_running_with_its_address() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let live = create(&paths, &SequenceIdGenerator::new(), Interval::H1);
        live.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let Match::Running { id, address } = found(&paths, Interval::H1) else {
            panic!("expected Running");
        };
        assert_eq!(id, live.snapshot().id);
        assert_eq!(address.as_deref(), Some("http://127.0.0.1:4000/"));
        // Nothing was written to the running Instance.
        assert_eq!(live.snapshot().state, InstanceState::Running);
        assert_eq!(
            read_record(&paths.record_file(&id)).unwrap().state,
            InstanceState::Running
        );
    }

    #[test]
    fn a_superseded_instance_is_skipped() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let ids = SequenceIdGenerator::new();
        let old = stopped(&paths, &ids, Interval::H1);
        let newer = stopped(&paths, &ids, Interval::H1);
        // The newer one was superseded by a fresh start: the older one is the match.
        let path = paths.record_file(&newer);
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json["superseded_by"] = serde_json::json!(old.to_string());
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let Match::Resume(owned) = found(&paths, Interval::H1) else {
            panic!("expected Resume");
        };
        assert_eq!(owned.snapshot().id, old);
    }

    #[test]
    fn only_superseded_instances_means_none() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = stopped(&paths, &SequenceIdGenerator::new(), Interval::H1);
        let path = paths.record_file(&id);
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json["superseded_by"] = serde_json::json!(id.to_string());
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(matches!(found(&paths, Interval::H1), Match::None(_)));
    }

    #[test]
    fn the_most_recent_instance_wins() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let ids = SequenceIdGenerator::new();
        stopped(&paths, &ids, Interval::H1);
        let newest = stopped(&paths, &ids, Interval::H1);
        let Match::Resume(owned) = found(&paths, Interval::H1) else {
            panic!("expected Resume");
        };
        assert_eq!(owned.snapshot().id, newest);
    }

    #[test]
    fn two_simultaneous_starts_have_exactly_one_owner() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = stopped(&paths, &SequenceIdGenerator::new(), Interval::H1);
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let (paths, barrier) = (paths.clone(), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    barrier.wait();
                    find(&paths, &clock(), &config(Interval::H1)).unwrap()
                })
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let owners = results
            .iter()
            .filter(|m| matches!(m, Match::Resume(_)))
            .count();
        let running: Vec<_> = results
            .iter()
            .filter_map(|m| match m {
                Match::Running { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!((owners, running), (1, vec![id]));
    }

    #[test]
    fn two_simultaneous_starts_with_nothing_stored_create_only_one_instance() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let barrier = Arc::new(Barrier::new(2));
        let ids = Arc::new(SequenceIdGenerator::new());
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let (paths, barrier, ids) = (paths.clone(), Arc::clone(&barrier), Arc::clone(&ids));
                std::thread::spawn(move || {
                    barrier.wait();
                    match find(&paths, &clock(), &config(Interval::H1)).unwrap() {
                        Match::None(lock) => {
                            let created = OwnedInstance::create(
                                &paths,
                                clock(),
                                &*ids,
                                &config(Interval::H1),
                                None,
                            )
                            .unwrap();
                            drop(lock);
                            Some(created)
                        }
                        Match::Running { .. } => None,
                        Match::Resume(_) | Match::Fresh(..) => panic!("nothing to resume"),
                    }
                })
            })
            .collect();
        let created: Vec<_> = handles
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect();
        assert_eq!(created.len(), 1);
    }

    #[test]
    fn a_fresh_start_over_a_stopped_instance_claims_it_for_superseding() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = stopped(&paths, &SequenceIdGenerator::new(), Interval::H1);
        let found = find_with(&paths, &clock(), &config(Interval::H1), StartMode::Fresh).unwrap();
        let Match::Fresh(_lock, prior) = found else {
            panic!("expected Fresh");
        };
        assert_eq!(prior.record.id, id);
        // Nothing was changed: the record still says Stopped.
        assert_eq!(
            read_record(&paths.record_file(&id)).unwrap().state,
            InstanceState::Stopped
        );
    }

    #[test]
    fn a_fresh_start_beside_a_running_instance_just_creates() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let running = create(&paths, &SequenceIdGenerator::new(), Interval::H1);
        let found = find_with(&paths, &clock(), &config(Interval::H1), StartMode::Fresh).unwrap();
        assert!(matches!(found, Match::None(_)));
        drop(running);
    }

    #[test]
    fn the_decision_is_asked_only_of_an_instance_that_is_not_running() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let running = create(&paths, &SequenceIdGenerator::new(), Interval::H1);
        let mut asked = 0;
        let mut decide = |_: &Record| {
            asked += 1;
            Ok(Verdict::Resume)
        };
        let found = find_with(
            &paths,
            &clock(),
            &config(Interval::H1),
            StartMode::Decide(&mut decide),
        )
        .unwrap();
        assert!(matches!(found, Match::Running { .. }));
        drop(running);
        assert_eq!(
            asked, 0,
            "a running Instance is refused before any question"
        );
    }
}
