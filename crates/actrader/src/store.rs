//! Instance record I/O (data-model.md §4, research R12–R14). The write path (`OwnedInstance`)
//! reserves the id, holds the lifecycle lock, writes the record atomically, and persists validated
//! transitions. The read path (`Store`) lists and reads records from any process, detects crashed
//! owners through the lock, and requests and awaits stops.

use std::fs::File;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::clock::{Clock, format_rfc3339};
use crate::config::settings::{SettingsInForce, SettingsSnapshot};
use crate::config::{Allocation, ResolvedConfig, SettingView};
use crate::control::request::{
    CONTROL_REQUEST_FORMAT, ControlAction, ControlRequest, Origin, PeakFlag,
};
use crate::dashboard::source::Liveness;
use crate::domain::interval::Interval;
use crate::domain::mode::{Exchange, Mode};
use crate::domain::pair::Pair;
use crate::domain::state::InstanceState;
use crate::error::AppError;
use crate::ids::{IdGenerator, InstanceId};
use crate::market::snapshot::{self, MarketView};
use crate::paths::{self, Paths};
use crate::policy::risk_state::PeakChoice;

/// The record schema this build writes. Schema 2 (feature 014) added `superseded_by`,
/// `orderly_stop`, `last_liveness_at` and `recovery`; schema 1 files still read, with those
/// fields absent.
pub const SCHEMA_VERSION: u32 = 2;

/// Why an orderly stop was recorded when `Stopping -> Stopped` completes.
pub const ORDERLY_STOP_REASON: &str = "stopped normally";

/// Reason recorded when a dead owner is detected (data-model.md §5).
pub const CRASH_REASON: &str = "process exited without a clean stop";

/// How long `stop` waits for the owner to confirm (research R14).
pub const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a pending stop re-reads the record (research R14).
const STOP_POLL: Duration = Duration::from_millis(100);

/// How many times a colliding id is regenerated before giving up.
const ID_ATTEMPTS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transition {
    pub from: Option<InstanceState>,
    pub to: InstanceState,
    pub reason: String,
    pub at: String,
}

/// The mark of a normal stop: set when `Stopped` is reached through `Stopping`, cleared at the
/// next `Starting` (data-model.md section 1). Its absence on a non-terminal record whose lock is
/// free is what makes an Instance "stopped unexpectedly".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderlyStop {
    pub at: String,
    pub reason: String,
}

/// The latest recovery summary of an Instance, as an index into its trail (feature 014).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryPointer {
    pub summary_record_id: String,
    pub dismissed: bool,
    pub unresolved: bool,
}

/// The persisted Instance record (`<state>/instances/<id>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema_version: u32,
    pub id: InstanceId,
    pub exchange: Exchange,
    pub pair: Pair,
    pub interval: Interval,
    pub mode: Mode,
    pub allocation: Allocation,
    pub settings: Vec<SettingView>,
    pub state: InstanceState,
    pub state_reason: String,
    pub state_changed_at: String,
    pub transitions: Vec<Transition>,
    pub dashboard_address: Option<String>,
    pub pid: u32,
    pub started_at: String,
    pub stopped_at: Option<String>,
    /// The settings in force and pending, kept current by the control desk (feature 011).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_snapshot: Option<SettingsSnapshot>,
    /// The Instance that replaced this one at a fresh start. Set once, never cleared; a
    /// superseded record is left out of resume matching (schema 2).
    #[serde(default)]
    pub superseded_by: Option<InstanceId>,
    /// Set when the Instance reached `Stopped` by a normal stop (schema 2).
    #[serde(default)]
    pub orderly_stop: Option<OrderlyStop>,
    /// The newest liveness time, mirrored here at every state change; ticks live in the
    /// liveness log (schema 2).
    #[serde(default)]
    pub last_liveness_at: Option<String>,
    /// The latest recovery summary (schema 2).
    #[serde(default)]
    pub recovery: Option<RecoveryPointer>,
}

/// The record shared between the lifecycle code (writer) and the dashboard (reader).
pub type SharedRecord = Arc<RwLock<Record>>;

fn storage_error(action: &str, path: &Path, cause: &io::Error) -> AppError {
    let place = path.parent().unwrap_or(path);
    AppError::runtime(
        format!("cannot {action} {}: {cause}", path.display()),
        "no Instance was started",
        format!(
            "make sure {} exists and is writable by you, or set ACTRADER_HOME to a directory you own",
            place.display()
        ),
    )
}

/// An Operator's request to resume a halted Instance (`<id>.resume.json`, contracts/cli.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeRequest {
    pub format: u32,
    pub peak: PeakChoice,
    /// The Operator acknowledged the halt; a request without it is never applied.
    pub acknowledged: bool,
    pub requested_at: String,
}

/// The `confirmation_text` of a request translated from a legacy `<id>.resume.json`.
pub const LEGACY_RESUME_CONFIRMATION: &str = "legacy resume file (<id>.resume.json): the Operator acknowledged the halt from the command line";

/// Translate a legacy resume file into the drawdown resume request the control desk handles
/// (feature 010): origin command line, confirmed, `peak` mapped `Reset` -> `ResetPeak` and
/// `Keep` -> `KeepPeak`, `acknowledged` carried over. `requested_at` is the file's time read as
/// RFC 3339 (informational; the Epoch if it cannot be read). Pure: the id comes from the caller.
pub fn legacy_resume_to_request(legacy: &ResumeRequest, request_id: uuid::Uuid) -> ControlRequest {
    let requested_at = time::OffsetDateTime::parse(
        &legacy.requested_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map(|t| t.to_offset(time::UtcOffset::UTC))
    .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    ControlRequest {
        format: CONTROL_REQUEST_FORMAT,
        request_id,
        origin: Origin::CommandLine,
        requested_at,
        action: ControlAction::ResumeDrawdown {
            peak: match legacy.peak {
                PeakChoice::Reset => PeakFlag::ResetPeak,
                PeakChoice::Keep => PeakFlag::KeepPeak,
            },
            acknowledged: legacy.acknowledged,
        },
        confirmation_text: LEGACY_RESUME_CONFIRMATION.to_owned(),
        confirmed: true,
    }
}

/// Told of every state change an owned Instance makes, so the liveness log (feature 014) has a
/// line for each.
pub trait LivenessSink: Send + Sync {
    /// The Instance has entered `state`: write the `state_change` line and return its time (the
    /// `at` the record mirrors), or `None` when the line could not be written.
    fn state_changed(&self, state: InstanceState) -> Option<String>;
}

/// An Instance record owned by this process: holds the exclusive lifecycle lock until dropped.
pub struct OwnedInstance {
    shared: SharedRecord,
    record_path: PathBuf,
    stop_path: PathBuf,
    resume_path: PathBuf,
    /// The CLI request inbox, `<id>.control/` (0700), created when the Instance is created.
    control_dir: PathBuf,
    clock: Arc<dyn Clock>,
    /// Set once the Instance's liveness log is open; every transition then writes a line.
    liveness: OnceLock<Arc<dyn LivenessSink>>,
    /// Held for the process lifetime; the OS releases it on any exit (research R13).
    _lock: File,
}

impl std::fmt::Debug for OwnedInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedInstance")
            .field("record_path", &self.record_path)
            .finish_non_exhaustive()
    }
}

impl OwnedInstance {
    /// Reserve a fresh id, take its lock, and write the Starting record.
    pub fn create(
        paths: &Paths,
        clock: Arc<dyn Clock>,
        ids: &dyn IdGenerator,
        config: &ResolvedConfig,
        dashboard_address: Option<String>,
    ) -> Result<Self, AppError> {
        Self::create_with(paths, clock, ids, config, dashboard_address, |_| Ok(()))
    }

    /// As [`Self::create`], running `before_record` with the reserved id after the lock is taken
    /// and before the Starting record is written (the record store is created there, 003 US1). If
    /// it fails the lock is released and no record exists.
    pub fn create_with(
        paths: &Paths,
        clock: Arc<dyn Clock>,
        ids: &dyn IdGenerator,
        config: &ResolvedConfig,
        dashboard_address: Option<String>,
        before_record: impl FnOnce(&InstanceId) -> Result<(), AppError>,
    ) -> Result<Self, AppError> {
        let dir = paths.instances_dir();
        paths::create_private_dir_all(&dir).map_err(|e| storage_error("create", &dir, &e))?;

        let (id, lock) = reserve(paths, ids)?;
        if let Err(error) = before_record(&id) {
            drop(lock);
            let _ = std::fs::remove_file(paths.lock_file(&id));
            return Err(error);
        }
        let now = format_rfc3339(clock.now());
        let record = Record {
            schema_version: SCHEMA_VERSION,
            id,
            exchange: config.exchange.value,
            pair: config.pair.value.clone(),
            interval: config.interval.value,
            mode: config.mode.value,
            allocation: config.allocation.value,
            settings: config.settings(),
            state: InstanceState::Starting,
            state_reason: "starting".to_owned(),
            state_changed_at: now.clone(),
            transitions: vec![Transition {
                from: None,
                to: InstanceState::Starting,
                reason: "starting".to_owned(),
                at: now.clone(),
            }],
            dashboard_address,
            pid: std::process::id(),
            started_at: now,
            stopped_at: None,
            settings_snapshot: Some(SettingsSnapshot::of(&SettingsInForce::from_resolved(
                config,
                clock.now(),
            ))),
            superseded_by: None,
            orderly_stop: None,
            last_liveness_at: None,
            recovery: None,
        };
        let control_dir = match paths.ensure_control_dir(&id) {
            Ok(dir) => dir,
            Err(e) => {
                let _ = std::fs::remove_file(paths.lock_file(&id));
                return Err(storage_error("create", &paths.control_dir(&id), &e));
            }
        };
        let record_path = paths.record_file(&id);
        if let Err(e) = write_record(&record_path, &record) {
            let _ = std::fs::remove_file(paths.lock_file(&id));
            return Err(storage_error("write", &record_path, &e));
        }
        Ok(Self {
            shared: Arc::new(RwLock::new(record)),
            record_path,
            stop_path: paths.stop_file(&id),
            resume_path: paths.resume_file(&id),
            control_dir,
            clock,
            liveness: OnceLock::new(),
            _lock: lock,
        })
    }

    /// Take an existing Instance's lifecycle lock without waiting (feature 014, research R1):
    /// `Some(lock)` when no process owns it, `None` when another does (it is running). The lock
    /// file is created when absent, as an absent lock means a dead owner.
    pub fn try_lock_lifecycle(paths: &Paths, id: &InstanceId) -> Result<Option<File>, AppError> {
        let path = paths.lock_file(id);
        let lock = open_lock(&path).map_err(|e| read_error("open", &path, &e))?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(lock)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(read_error("lock", &path, &e)),
        }
    }

    /// Take over the Instance `id` that this process holds the lifecycle `lock` of (from
    /// [`Self::try_lock_lifecycle`]) and move it to `Starting` (feature 014, research R1, R2). The
    /// record is read under the lock. One whose owner died without a clean stop (not `Stopped` or
    /// `Failed`) is first recorded as `Failed` with [`CRASH_REASON`], as crash detection does.
    /// Then `Failed | Stopped -> Starting` with `starting_reason`; that clears `orderly_stop` and
    /// `stopped_at`, and the record names this process as its owner. Stale stop and resume
    /// requests of the previous run are removed. Unknown id → exit 3.
    pub fn resume(
        paths: &Paths,
        clock: Arc<dyn Clock>,
        id: &InstanceId,
        lock: File,
        starting_reason: &str,
    ) -> Result<Self, AppError> {
        let record_path = paths.record_file(id);
        let mut record = match read_record(&record_path) {
            Ok(record) => record,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(unknown_instance(id)),
            Err(e) => return Err(read_error("read", &record_path, &e)),
        };
        let control_dir = paths
            .ensure_control_dir(id)
            .map_err(|e| storage_error("create", &paths.control_dir(id), &e))?;
        if !record.state.is_terminal() {
            let now = format_rfc3339(clock.now());
            apply_transition(&mut record, InstanceState::Failed, CRASH_REASON, now);
        }
        record.pid = std::process::id();
        let owned = Self {
            shared: Arc::new(RwLock::new(record)),
            record_path,
            stop_path: paths.stop_file(id),
            resume_path: paths.resume_file(id),
            control_dir,
            clock,
            liveness: OnceLock::new(),
            _lock: lock,
        };
        owned.clear_stop_request();
        owned.clear_resume_request();
        // One write for `Failed` (when derived) and `Starting`: the record never shows an
        // Instance that is both dead and being resumed.
        owned.persist_transition(InstanceState::Starting, starting_reason)?;
        Ok(owned)
    }

    pub fn shared(&self) -> SharedRecord {
        Arc::clone(&self.shared)
    }

    pub fn snapshot(&self) -> Record {
        self.shared.read().expect("record lock poisoned").clone()
    }

    /// Validate, append, and atomically persist a transition; only then publish it to readers.
    pub fn persist_transition(&self, to: InstanceState, reason: &str) -> Result<(), AppError> {
        let mut next = self.snapshot();
        if !next.state.can_transition_to(to) {
            return Err(AppError::runtime(
                format!("illegal state transition {} -> {to}", next.state),
                "the record was not changed",
                "this is a bug; please report it",
            ));
        }
        apply_transition(&mut next, to, reason, format_rfc3339(self.clock.now()));
        self.stamp_liveness(&mut next);
        write_record(&self.record_path, &next)
            .map_err(|e| storage_error("write", &self.record_path, &e))?;
        *self.shared.write().expect("record lock poisoned") = next;
        Ok(())
    }

    /// Persist the settings snapshot in the lifecycle record: on start, on every promotion and on
    /// every change of the pending set (feature 011). The record is written first and published
    /// to readers after, like a transition; on a write failure the in-memory record still shows
    /// the snapshot.
    pub fn persist_settings(&self, snapshot: SettingsSnapshot) -> Result<(), AppError> {
        let mut next = self.snapshot();
        next.settings_snapshot = Some(snapshot);
        let written = write_record(&self.record_path, &next)
            .map_err(|e| storage_error("write", &self.record_path, &e));
        *self.shared.write().expect("record lock poisoned") = next;
        written
    }

    /// Start writing a liveness line at every state change from now on, beginning with one for
    /// the current state, mirrored into the record. Only the first sink is kept.
    pub fn attach_liveness(&self, sink: Arc<dyn LivenessSink>) -> Result<(), AppError> {
        if self.liveness.set(Arc::clone(&sink)).is_err() {
            return Ok(());
        }
        match sink.state_changed(self.snapshot().state) {
            Some(at) => self.persist_last_liveness(&at),
            None => Ok(()),
        }
    }

    /// Write the state-change liveness line for `next` and carry its time into the record, so
    /// the transition and the mirror reach the file in one write.
    fn stamp_liveness(&self, next: &mut Record) {
        if let Some(at) = self
            .liveness
            .get()
            .and_then(|sink| sink.state_changed(next.state))
        {
            next.last_liveness_at = Some(at);
        }
    }

    /// Mirror the newest liveness line's time into the record (`Record.last_liveness_at`), written
    /// atomically like a transition. Called at every state change, after the liveness line; the
    /// ticks between state changes live only in the liveness log. On a write failure the
    /// in-memory record still carries the time.
    pub fn persist_last_liveness(&self, at: &str) -> Result<(), AppError> {
        let mut next = self.snapshot();
        next.last_liveness_at = Some(at.to_owned());
        let written = write_record(&self.record_path, &next)
            .map_err(|e| storage_error("write", &self.record_path, &e));
        *self.shared.write().expect("record lock poisoned") = next;
        written
    }

    /// Record the address of the dashboard this run serves (a resumed Instance has a new one).
    pub fn persist_dashboard_address(&self, address: Option<String>) -> Result<(), AppError> {
        let mut next = self.snapshot();
        next.dashboard_address = address;
        let written = write_record(&self.record_path, &next)
            .map_err(|e| storage_error("write", &self.record_path, &e));
        *self.shared.write().expect("record lock poisoned") = next;
        written
    }

    /// Point the record at the latest recovery summary (`Record.recovery`, schema 2).
    pub fn persist_recovery(&self, pointer: RecoveryPointer) -> Result<(), AppError> {
        let mut next = self.snapshot();
        next.recovery = Some(pointer);
        let written = write_record(&self.record_path, &next)
            .map_err(|e| storage_error("write", &self.record_path, &e));
        *self.shared.write().expect("record lock poisoned") = next;
        written
    }

    /// Move to `to` in memory only, for when the record file cannot be written: the dashboard
    /// still shows the new state and its reason (FR-024). The file keeps its last good content.
    pub fn publish_transition(&self, to: InstanceState, reason: &str) -> Result<(), AppError> {
        let mut next = self.snapshot();
        if !next.state.can_transition_to(to) {
            return Err(AppError::runtime(
                format!("illegal state transition {} -> {to}", next.state),
                "the record was not changed",
                "this is a bug; please report it",
            ));
        }
        apply_transition(&mut next, to, reason, format_rfc3339(self.clock.now()));
        self.stamp_liveness(&mut next);
        *self.shared.write().expect("record lock poisoned") = next;
        Ok(())
    }

    /// Whether an Operator has asked this Instance to stop (`<id>.stop` exists).
    pub fn stop_requested(&self) -> bool {
        self.stop_path.exists()
    }

    /// Remove the stop marker once the request has been honoured.
    pub fn clear_stop_request(&self) {
        let _ = std::fs::remove_file(&self.stop_path);
    }

    /// The Operator's pending resume request, if one is on file. A file that cannot be read as a
    /// resume request is removed and ignored: the Operator asks again.
    pub fn resume_request(&self) -> Option<ResumeRequest> {
        let bytes = std::fs::read(&self.resume_path).ok()?;
        match serde_json::from_slice::<ResumeRequest>(&bytes) {
            Ok(request) if request.acknowledged => Some(request),
            _ => {
                self.clear_resume_request();
                None
            }
        }
    }

    /// Remove the resume request once it has been applied or refused.
    pub fn clear_resume_request(&self) {
        let _ = std::fs::remove_file(&self.resume_path);
    }

    /// The CLI request inbox of this Instance (`<id>.control/`, mode 0700).
    pub fn control_dir(&self) -> &Path {
        &self.control_dir
    }

    /// Take the legacy `<id>.resume.json`, if one is on file, as a drawdown resume
    /// [`ControlRequest`] with an id from `ids` (a UUID v7), and remove the file. Like
    /// [`Self::resume_request`], an unreadable or unacknowledged file is removed and ignored.
    pub fn take_legacy_resume_request(&self, ids: &dyn IdGenerator) -> Option<ControlRequest> {
        let legacy = self.resume_request()?;
        self.clear_resume_request();
        Some(legacy_resume_to_request(&legacy, *ids.next_id().as_uuid()))
    }

    /// The requests waiting in the CLI inbox, in name (UUID v7, so time) order.
    pub fn pending_control_requests(&self) -> Vec<crate::control::inbox::Pending> {
        crate::control::inbox::read_pending(&self.control_dir)
    }
}

/// Append a transition to `record` and update every field it drives.
fn apply_transition(record: &mut Record, to: InstanceState, reason: &str, now: String) {
    record.transitions.push(Transition {
        from: Some(record.state),
        to,
        reason: reason.to_owned(),
        at: now.clone(),
    });
    set_orderly_stop(record, to, reason, &now);
    record.state = to;
    record.state_reason = reason.to_owned();
    record.state_changed_at = now.clone();
    if to.is_terminal() {
        record.stopped_at = Some(now);
    } else if to == InstanceState::Starting {
        // A resumed Instance (`Failed | Stopped -> Starting`) is no longer stopped.
        record.stopped_at = None;
    }
    if !matches!(
        to,
        InstanceState::Starting
            | InstanceState::Running
            | InstanceState::Halted
            | InstanceState::Stopping
    ) {
        record.dashboard_address = None;
    }
}

/// Keep `Record.orderly_stop` in step with a transition: a normal stop (`Stopping -> Stopped`)
/// sets it, the next `Starting` clears it, and every other transition leaves it alone. A
/// `Stopping -> Failed` is not a normal stop.
fn set_orderly_stop(record: &mut Record, to: InstanceState, reason: &str, now: &str) {
    match to {
        InstanceState::Stopped if record.state == InstanceState::Stopping => {
            record.orderly_stop = Some(OrderlyStop {
                at: now.to_owned(),
                reason: reason.to_owned(),
            });
        }
        InstanceState::Starting => record.orderly_stop = None,
        _ => {}
    }
}

/// Reserve an unused id by creating its lock file exclusively, then lock it.
fn reserve(paths: &Paths, ids: &dyn IdGenerator) -> Result<(InstanceId, File), AppError> {
    for _ in 0..ID_ATTEMPTS {
        let id = ids.next_id();
        let path = paths.lock_file(&id);
        match paths::create_new_private_file(&path) {
            Ok(file) => {
                file.try_lock()
                    .map_err(|e| storage_error("lock", &path, &io::Error::other(e.to_string())))?;
                return Ok((id, file));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(storage_error("create", &path, &e)),
        }
    }
    Err(AppError::runtime(
        "could not reserve a unique Instance id",
        "no Instance was started",
        "retry; if it persists, remove stale files from the instances directory",
    ))
}

/// Record that `by` replaced the Instance `id` at a fresh start (`Record.superseded_by`), written
/// atomically. The caller holds the lifecycle lock of `id` (feature 014, research R14). Set once:
/// an Instance already superseded keeps its first successor.
pub fn mark_superseded(paths: &Paths, id: &InstanceId, by: InstanceId) -> Result<(), AppError> {
    let path = paths.record_file(id);
    let mut record = match read_record(&path) {
        Ok(record) => record,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(unknown_instance(id)),
        Err(e) => return Err(read_error("read", &path, &e)),
    };
    if record.superseded_by.is_some() {
        return Ok(());
    }
    record.superseded_by = Some(by);
    write_record(&path, &record).map_err(|e| storage_error("write", &path, &e))
}

fn write_record(path: &Path, record: &Record) -> io::Result<()> {
    // Whatever schema the file was read at, it is written at the current one.
    let mut current = record.clone();
    current.schema_version = SCHEMA_VERSION;
    let mut json = serde_json::to_vec_pretty(&current).map_err(io::Error::other)?;
    json.push(b'\n');
    paths::write_private_file_atomic(path, &json)
}

/// Read one record file, refusing a `schema_version` newer than this build understands.
pub fn read_record(path: &Path) -> io::Result<Record> {
    let bytes = std::fs::read(path)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if let Some(version) = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        && version > u64::from(SCHEMA_VERSION)
    {
        return Err(io::Error::other(format!(
            "schema_version {version} is newer than this actrader supports ({SCHEMA_VERSION}); \
             upgrade actrader to read it"
        )));
    }
    serde_json::from_value(value).map_err(io::Error::other)
}

/// A record file that could not be read, reported without failing the whole listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordError {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Listing {
    /// Newest `started_at` first.
    pub records: Vec<Record>,
    pub errors: Vec<RecordError>,
}

/// What `stop` found and did (contracts/cli.md "stop" table).
#[derive(Debug)]
pub enum StopOutcome {
    /// The owner confirmed the stop.
    Stopped(Record),
    /// The record was already Stopped.
    AlreadyStopped(Record),
    /// The Instance is Failed (or just found dead); nothing was running.
    NotRunning(Record),
}

fn unknown_instance(id: &InstanceId) -> AppError {
    AppError::not_found(
        format!("no Instance with id {id}"),
        "nothing was changed",
        "run `actrader list` to see the Instances and their ids",
    )
}

fn read_error(action: &str, path: &Path, cause: &dyn std::fmt::Display) -> AppError {
    AppError::runtime(
        format!("cannot {action} {}: {cause}", path.display()),
        "nothing was changed",
        "check the file and that you own the state directory, or set ACTRADER_HOME",
    )
}

/// Open the lifecycle lock file, creating it when absent (an absent lock means a dead owner).
fn open_lock(path: &Path) -> io::Result<File> {
    match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match paths::create_new_private_file(path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => File::open(path),
                other => other,
            }
        }
        other => other,
    }
}

/// A market snapshot older than this no longer describes the live market (contracts/cli.md).
pub const MARKET_CURRENT_WITHIN: time::Duration = time::Duration::seconds(5);

/// Whether `path` in the instances directory is an Instance record. `<id>.market.json` is the
/// runtime market snapshot and `<id>.checkpoint.json` the audit trail's checkpoint; neither is a
/// record (research M19, 003 A13).
fn is_record_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "json")
        && !path.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with('.') || n.ends_with(".market.json") || n.ends_with(".checkpoint.json")
        })
}

/// Reads every Instance record on disk; works from any process (research R12–R14).
pub struct Store {
    paths: Paths,
    clock: Arc<dyn Clock>,
}

impl Store {
    pub fn new(paths: Paths, clock: Arc<dyn Clock>) -> Self {
        Self { paths, clock }
    }

    /// Every readable record, newest first, after crash detection; unreadable ones are collected.
    pub fn list(&self) -> Result<Listing, AppError> {
        let dir = self.paths.instances_dir();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Listing::default()),
            Err(e) => return Err(read_error("read", &dir, &e)),
        };
        let mut listing = Listing::default();
        for entry in entries {
            let path = entry.map_err(|e| read_error("read", &dir, &e))?.path();
            if !is_record_file(&path) {
                continue;
            }
            match read_record(&path).and_then(|r| self.refresh(r)) {
                Ok(record) => listing.records.push(record),
                Err(e) => listing.errors.push(RecordError {
                    path,
                    message: e.to_string(),
                }),
            }
        }
        listing
            .records
            .sort_by(|a, b| (&b.started_at, b.id).cmp(&(&a.started_at, a.id)));
        listing.errors.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(listing)
    }

    /// The Instance's market snapshot, if its owner ever wrote one. `current` is true only while
    /// the record is live and the snapshot is at most [`MARKET_CURRENT_WITHIN`] old. An unreadable
    /// snapshot is logged and treated as absent: it must never make `status` fail.
    pub fn market(&self, record: &Record) -> Option<MarketView> {
        let path = self.paths.market_file(&record.id);
        let mut view = match snapshot::read(&path) {
            Ok(view) => view?,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "ignoring the market snapshot");
                return None;
            }
        };
        let live = matches!(
            record.state,
            InstanceState::Starting | InstanceState::Running | InstanceState::Halted
        );
        view.current = live && self.clock.now() - view.written_at <= MARKET_CURRENT_WITHIN;
        Some(view)
    }

    /// Exit 3 unless an Instance with exactly this id has a record. Reads nothing else and, unlike
    /// [`Store::get`], runs no crash detection, so it never writes.
    pub fn require_known(&self, id: &InstanceId) -> Result<(), AppError> {
        if self.paths.record_file(id).is_file() {
            Ok(())
        } else {
            Err(unknown_instance(id))
        }
    }

    /// Every readable record with whether its owner is alive, by [`Store::peek`]'s test: no crash
    /// is recorded and nothing is written, so it is safe beside running Instances. Unreadable
    /// records are left out. Order is unspecified.
    pub fn peek_all(&self) -> Result<Vec<(Record, Liveness)>, AppError> {
        let dir = self.paths.instances_dir();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(read_error("read", &dir, &e)),
        };
        let mut found = Vec::new();
        for entry in entries {
            let path = entry.map_err(|e| read_error("read", &dir, &e))?.path();
            if !is_record_file(&path) {
                continue;
            }
            let Ok(record) = read_record(&path) else {
                continue;
            };
            if let Ok(peeked) = self.peek(&record.id) {
                found.push(peeked);
            }
        }
        Ok(found)
    }

    /// One record and whether its owner is alive, by the liveness test of [`Store::get`] but
    /// without any write: no crash is recorded and no lock file is created (research D12).
    /// Unknown id → exit 3.
    pub fn peek(&self, id: &InstanceId) -> Result<(Record, Liveness), AppError> {
        let path = self.paths.record_file(id);
        let record = match read_record(&path) {
            Ok(record) => record,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(unknown_instance(id)),
            Err(e) => return Err(read_error("read", &path, &e)),
        };
        if record.state.is_terminal() {
            return Ok((record, Liveness::NotAlive));
        }
        let lock_path = self.paths.lock_file(id);
        let liveness = match File::open(&lock_path) {
            Ok(lock) => match lock.try_lock_shared() {
                Ok(()) => Liveness::NotAlive,
                Err(std::fs::TryLockError::WouldBlock) => Liveness::Alive,
                Err(std::fs::TryLockError::Error(e)) => {
                    return Err(read_error("check", &lock_path, &e));
                }
            },
            // An owner takes the lock before it writes the record; no lock file, no owner.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Liveness::NotAlive,
            Err(e) => return Err(read_error("check", &lock_path, &e)),
        };
        Ok((record, liveness))
    }

    /// One record after crash detection. Unknown id → exit 3.
    pub fn get(&self, id: &InstanceId) -> Result<Record, AppError> {
        let path = self.paths.record_file(id);
        let record = match read_record(&path) {
            Ok(record) => record,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(unknown_instance(id)),
            Err(e) => return Err(read_error("read", &path, &e)),
        };
        self.refresh(record)
            .map_err(|e| read_error("update", &path, &e))
    }

    /// Crash detection (research R13): a non-terminal record whose lock can be taken has no
    /// owner. Re-read under the lock so two detectors append Failed only once.
    fn refresh(&self, record: Record) -> io::Result<Record> {
        if record.state.is_terminal() {
            return Ok(record);
        }
        let lock = open_lock(&self.paths.lock_file(&record.id))?;
        match lock.try_lock() {
            Ok(()) => {
                let path = self.paths.record_file(&record.id);
                let mut current = read_record(&path)?;
                if !current.state.is_terminal() {
                    let now = format_rfc3339(self.clock.now());
                    apply_transition(&mut current, InstanceState::Failed, CRASH_REASON, now);
                    write_record(&path, &current)?;
                    let _ = std::fs::remove_file(self.paths.stop_file(&record.id));
                    let _ = std::fs::remove_file(self.paths.resume_file(&record.id));
                }
                Ok(current)
            }
            Err(std::fs::TryLockError::WouldBlock) => Ok(record),
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }

    /// Ask a live owner to stop by creating `<id>.stop`. Returns `false` (and writes nothing)
    /// when the owner is already gone or the Instance already ended.
    pub fn request_stop(&self, record: &Record) -> Result<bool, AppError> {
        let path = self.paths.stop_file(&record.id);
        let live = self
            .refresh(record.clone())
            .map_err(|e| read_error("check", &path, &e))?;
        if live.state.is_terminal() {
            return Ok(false);
        }
        match paths::create_new_private_file(&path) {
            Ok(mut file) => {
                let note = format!(
                    "stop requested by operator at {}\n",
                    format_rfc3339(self.clock.now())
                );
                file.write_all(note.as_bytes())
                    .map_err(|e| read_error("write", &path, &e))?;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(read_error("write", &path, &e)),
        }
        Ok(true)
    }

    /// Ask a live owner to resume from a drawdown halt by writing `<id>.resume.json`. Returns
    /// `false` (and writes nothing) when the owner is already gone or the Instance already ended.
    pub fn request_resume(&self, record: &Record, peak: PeakChoice) -> Result<bool, AppError> {
        let path = self.paths.resume_file(&record.id);
        let live = self
            .refresh(record.clone())
            .map_err(|e| read_error("check", &path, &e))?;
        if live.state.is_terminal() {
            return Ok(false);
        }
        let request = ResumeRequest {
            format: 1,
            peak,
            acknowledged: true,
            requested_at: format_rfc3339(self.clock.now()),
        };
        let mut bytes = serde_json::to_vec(&request).map_err(|e| read_error("write", &path, &e))?;
        bytes.push(b'\n');
        paths::write_private_file_atomic(&path, &bytes)
            .map_err(|e| read_error("write", &path, &e))?;
        Ok(true)
    }

    /// Poll every 100 ms until the Instance is terminal; exit 1 when `timeout` passes first.
    pub fn await_stopped(&self, id: &InstanceId, timeout: Duration) -> Result<Record, AppError> {
        let began = Instant::now();
        loop {
            let record = self.get(id)?;
            if record.state.is_terminal() {
                return Ok(record);
            }
            if began.elapsed() >= timeout {
                return Err(AppError::runtime(
                    format!(
                        "Instance {id} did not confirm that it stopped within {} s",
                        timeout.as_secs_f64().round()
                    ),
                    "the stop request is still in place; the Instance may yet stop",
                    format!("run `actrader status {id}` to see its current state"),
                ));
            }
            std::thread::sleep(STOP_POLL);
        }
    }

    /// The whole `stop` command: request, wait, and say what happened.
    pub fn stop(&self, id: &InstanceId, timeout: Duration) -> Result<StopOutcome, AppError> {
        let record = self.get(id)?;
        match record.state {
            InstanceState::Stopped => return Ok(StopOutcome::AlreadyStopped(record)),
            InstanceState::Failed => return Ok(StopOutcome::NotRunning(record)),
            _ => {}
        }
        if !self.request_stop(&record)? {
            return Ok(StopOutcome::NotRunning(self.get(id)?));
        }
        let record = self.await_stopped(id, timeout)?;
        Ok(match record.state {
            InstanceState::Stopped => StopOutcome::Stopped(record),
            _ => StopOutcome::NotRunning(record),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::clock::SteppingClock;
    use crate::ids::SequenceIdGenerator;
    use time::macros::datetime;

    struct FixedId(InstanceId);

    impl IdGenerator for FixedId {
        fn next_id(&self) -> InstanceId {
            self.0
        }
    }

    fn clock() -> Arc<dyn Clock> {
        Arc::new(SteppingClock::new(
            datetime!(2026-12-20 12:00:00 UTC),
            time::Duration::seconds(1),
        ))
    }

    fn config() -> ResolvedConfig {
        ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1)
    }

    fn create(paths: &Paths) -> OwnedInstance {
        OwnedInstance::create(
            paths,
            clock(),
            &SequenceIdGenerator::new(),
            &config(),
            Some("http://127.0.0.1:4000/".to_owned()),
        )
        .unwrap()
    }

    fn on_disk(paths: &Paths, inst: &OwnedInstance) -> Record {
        read_record(&paths.record_file(&inst.snapshot().id)).unwrap()
    }

    #[test]
    fn create_writes_starting_record_with_every_field() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(paths.record_file(&inst.snapshot().id)).unwrap())
                .unwrap();
        let obj = json.as_object().unwrap();
        for key in [
            "schema_version",
            "id",
            "exchange",
            "pair",
            "interval",
            "mode",
            "allocation",
            "settings",
            "state",
            "state_reason",
            "state_changed_at",
            "transitions",
            "dashboard_address",
            "pid",
            "started_at",
            "stopped_at",
            "settings_snapshot",
            "superseded_by",
            "orderly_stop",
            "last_liveness_at",
            "recovery",
        ] {
            assert!(obj.contains_key(key), "missing {key}");
        }
        assert_eq!(obj.len(), 21, "no extra fields");
        assert_eq!(json["schema_version"], 2);
        assert_eq!(json["state"], "Starting");
        assert_eq!(json["state_reason"], "starting");
        assert_eq!(json["pair"], "BTC/USDT");
        assert_eq!(json["interval"], "1h");
        assert_eq!(json["mode"], "paper");
        assert_eq!(json["allocation"], "1000");
        assert_eq!(json["dashboard_address"], "http://127.0.0.1:4000/");
        assert_eq!(json["stopped_at"], serde_json::Value::Null);
        assert_eq!(json["pid"], std::process::id());
        assert_eq!(json["transitions"][0]["from"], serde_json::Value::Null);
        assert_eq!(json["transitions"][0]["to"], "Starting");
        let settings = json["settings"].as_array().unwrap();
        assert_eq!(
            settings.len(),
            33,
            "six settings, thirteen limits, the strategy profile, eleven ai keys, slippage and event_move"
        );
        for s in settings {
            for k in ["key", "label", "value", "source"] {
                assert!(s.get(k).is_some(), "setting without {k}");
            }
        }
    }

    #[test]
    fn second_reservation_of_the_same_id_fails() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let first = create(&paths);
        let id = first.snapshot().id;
        let err =
            OwnedInstance::create(&paths, clock(), &FixedId(id), &config(), None).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert_eq!(on_disk(&paths, &first).id, id, "first record untouched");
    }

    #[test]
    fn lock_is_held_while_owned_and_free_after_drop() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        let lock_path = paths.lock_file(&inst.snapshot().id);
        let probe = File::open(&lock_path).unwrap();
        assert!(probe.try_lock().is_err(), "lock must be held");
        drop(inst);
        assert!(probe.try_lock().is_ok(), "lock must be released on drop");
    }

    #[test]
    fn transitions_update_every_field_and_leave_no_tmp_file() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let r = on_disk(&paths, &inst);
        assert_eq!(r.state, InstanceState::Running);
        assert_eq!(r.state_reason, "startup complete");
        assert_ne!(r.state_changed_at, r.started_at);
        assert_eq!(r.transitions.len(), 2);
        assert_eq!(r.transitions[1].from, Some(InstanceState::Starting));
        assert!(r.dashboard_address.is_some());
        assert!(r.stopped_at.is_none());

        inst.persist_transition(InstanceState::Stopping, "stop requested by operator")
            .unwrap();
        inst.persist_transition(InstanceState::Stopped, "stopped by operator")
            .unwrap();
        let r = on_disk(&paths, &inst);
        assert_eq!(r.state, InstanceState::Stopped);
        assert_eq!(r.stopped_at.as_deref(), Some(r.state_changed_at.as_str()));
        assert!(
            r.dashboard_address.is_none(),
            "address cleared when terminal"
        );
        assert_eq!(r.transitions.len(), 4);

        let leftovers: Vec<_> = std::fs::read_dir(paths.instances_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn illegal_transition_is_refused_and_record_unchanged() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        let err = inst
            .persist_transition(InstanceState::Stopped, "nope")
            .unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert_eq!(on_disk(&paths, &inst).state, InstanceState::Starting);
        assert_eq!(inst.snapshot().state, InstanceState::Starting);
    }

    #[test]
    fn files_are_owner_only() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        let id = inst.snapshot().id;
        let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(paths.instances_dir()), 0o700);
        assert_eq!(mode(paths.record_file(&id)), 0o600);
        assert_eq!(mode(paths.lock_file(&id)), 0o600);
    }

    #[test]
    fn unwritable_state_location_is_a_runtime_error_naming_the_path() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("state"), b"in the way").unwrap();
        let paths = Paths::from_home(home.path());
        let err = OwnedInstance::create(
            &paths,
            clock(),
            &SequenceIdGenerator::new(),
            &config(),
            None,
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 1);
        let text = err.render();
        assert!(text.contains(&paths.instances_dir().display().to_string()));
        assert!(text.contains("fix:"));
    }

    // ---- read path (US3) ----

    fn store(paths: &Paths) -> Store {
        Store::new(paths.clone(), clock())
    }

    fn create_shared(
        paths: &Paths,
        clock: &Arc<dyn Clock>,
        ids: &SequenceIdGenerator,
    ) -> OwnedInstance {
        OwnedInstance::create(paths, Arc::clone(clock), ids, &config(), None).unwrap()
    }

    /// A Running Instance whose process has died: the lock is released, the record is not terminal.
    fn crashed(paths: &Paths) -> InstanceId {
        let inst = create(paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let id = inst.snapshot().id;
        drop(inst);
        id
    }

    #[test]
    fn list_is_sorted_newest_started_first() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let clk = clock();
        let ids = SequenceIdGenerator::new();
        let a = create_shared(&paths, &clk, &ids);
        let b = create_shared(&paths, &clk, &ids);
        let c = create_shared(&paths, &clk, &ids);
        let listing = store(&paths).list().unwrap();
        assert!(listing.errors.is_empty());
        let got: Vec<_> = listing.records.iter().map(|r| r.id).collect();
        let want = [c.snapshot().id, b.snapshot().id, a.snapshot().id];
        assert_eq!(got, want);
    }

    #[test]
    fn list_of_a_missing_state_directory_is_empty() {
        let home = tempfile::tempdir().unwrap();
        let listing = store(&Paths::from_home(home.path())).list().unwrap();
        assert!(listing.records.is_empty() && listing.errors.is_empty());
    }

    #[test]
    fn dead_owner_is_recorded_as_failed_once_and_stays_that_way() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = crashed(&paths);
        let store = store(&paths);
        let listing = store.list().unwrap();
        let r = &listing.records[0];
        assert_eq!(r.state, InstanceState::Failed);
        assert_eq!(r.state_reason, CRASH_REASON);
        assert!(r.stopped_at.is_some());
        assert!(r.dashboard_address.is_none());
        assert_eq!(
            r.transitions.last().unwrap().from,
            Some(InstanceState::Running)
        );
        let bytes = std::fs::read(paths.record_file(&id)).unwrap();
        let again = store.get(&id).unwrap();
        assert_eq!(again.state, InstanceState::Failed);
        assert_eq!(std::fs::read(paths.record_file(&id)).unwrap(), bytes);
    }

    #[test]
    fn live_owner_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let id = inst.snapshot().id;
        let bytes = std::fs::read(paths.record_file(&id)).unwrap();
        let r = store(&paths).get(&id).unwrap();
        assert_eq!(r.state, InstanceState::Running);
        assert_eq!(std::fs::read(paths.record_file(&id)).unwrap(), bytes);
    }

    /// Every file under `dir` with its bytes, to compare before and after a read.
    fn snapshot_of(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files = Vec::new();
        let mut pending = vec![dir.to_owned()];
        while let Some(next) = pending.pop() {
            for entry in std::fs::read_dir(next).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    let bytes = std::fs::read(&path).unwrap();
                    files.push((path, bytes));
                }
            }
        }
        files.sort();
        files
    }

    #[test]
    fn peek_sees_a_live_owner_as_alive_and_writes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let id = inst.snapshot().id;
        let before = snapshot_of(home.path());
        let (record, liveness) = store(&paths).peek(&id).unwrap();
        assert_eq!(record.state, InstanceState::Running);
        assert_eq!(liveness, Liveness::Alive);
        assert_eq!(snapshot_of(home.path()), before);
        // `get` reaches the same verdict: the record is left as it is.
        assert_eq!(
            store(&paths).get(&id).unwrap().state,
            InstanceState::Running
        );
    }

    #[test]
    fn peek_sees_a_dead_owner_as_not_alive_without_recording_the_crash() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = crashed(&paths);
        let before = snapshot_of(home.path());
        let (record, liveness) = store(&paths).peek(&id).unwrap();
        assert_eq!(record.state, InstanceState::Running);
        assert_eq!(liveness, Liveness::NotAlive);
        assert_eq!(snapshot_of(home.path()), before, "peek must not write");
        // `get` reaches the same verdict, and is the one that records the crash.
        assert_eq!(store(&paths).get(&id).unwrap().state, InstanceState::Failed);
    }

    #[test]
    fn peek_without_a_lock_file_is_not_alive_and_creates_none() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = crashed(&paths);
        std::fs::remove_file(paths.lock_file(&id)).unwrap();
        let (_, liveness) = store(&paths).peek(&id).unwrap();
        assert_eq!(liveness, Liveness::NotAlive);
        assert!(!paths.lock_file(&id).exists());
    }

    #[test]
    fn peek_of_a_stopped_instance_is_not_alive() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        for (to, why) in [
            (InstanceState::Stopping, "stop requested by operator"),
            (InstanceState::Stopped, "stopped by operator"),
        ] {
            inst.persist_transition(to, why).unwrap();
        }
        let id = inst.snapshot().id;
        let before = snapshot_of(home.path());
        let (record, liveness) = store(&paths).peek(&id).unwrap();
        assert_eq!(record.state, InstanceState::Stopped);
        assert_eq!(liveness, Liveness::NotAlive);
        assert_eq!(snapshot_of(home.path()), before);
    }

    #[test]
    fn peek_of_an_unknown_instance_is_exit_3() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let elsewhere = tempfile::tempdir().unwrap();
        let id = crashed(&Paths::from_home(elsewhere.path()));
        assert_eq!(store(&paths).peek(&id).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn two_concurrent_detectors_append_failed_exactly_once() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = crashed(&paths);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let (paths, barrier) = (paths.clone(), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    let store = Store::new(paths, clock());
                    barrier.wait();
                    store.get(&id).unwrap()
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let r = read_record(&paths.record_file(&id)).unwrap();
        let failed = r
            .transitions
            .iter()
            .filter(|t| t.to == InstanceState::Failed)
            .count();
        assert_eq!(failed, 1);
        assert_eq!(r.transitions.len(), 3);
    }

    #[test]
    fn missing_lock_file_for_a_live_looking_record_means_dead() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = crashed(&paths);
        std::fs::remove_file(paths.lock_file(&id)).unwrap();
        let r = store(&paths).get(&id).unwrap();
        assert_eq!(r.state, InstanceState::Failed);
        assert_eq!(r.state_reason, CRASH_REASON);
    }

    #[test]
    fn terminal_records_are_never_touched() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        for (to, why) in [
            (InstanceState::Stopping, "stop requested by operator"),
            (InstanceState::Stopped, "stopped by operator"),
        ] {
            inst.persist_transition(to, why).unwrap();
        }
        let id = inst.snapshot().id;
        drop(inst);
        std::fs::remove_file(paths.lock_file(&id)).unwrap();
        let bytes = std::fs::read(paths.record_file(&id)).unwrap();
        let r = store(&paths).get(&id).unwrap();
        assert_eq!(r.state, InstanceState::Stopped);
        assert_eq!(std::fs::read(paths.record_file(&id)).unwrap(), bytes);
        assert!(!paths.lock_file(&id).exists(), "no lock file re-created");
    }

    #[test]
    fn newer_schema_version_is_rejected_with_a_clear_message() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        let id = inst.snapshot().id;
        let path = paths.record_file(&id);
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        json["schema_version"] = 3.into();
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();

        let err = read_record(&path).unwrap_err().to_string();
        assert!(err.contains("schema_version 3"), "{err}");
        assert!(err.contains("upgrade"), "{err}");
        let store = store(&paths);
        let listing = store.list().unwrap();
        assert!(listing.records.is_empty());
        assert_eq!(listing.errors.len(), 1);
        assert_eq!(listing.errors[0].path, path);
        assert!(listing.errors[0].message.contains("schema_version 3"));
        assert_eq!(store.get(&id).unwrap_err().exit_code(), 1);
    }

    /// The record at `path` rewritten as a schema 1 file: version 1 and none of the schema 2 keys.
    fn downgrade_to_schema_1(path: &Path) {
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let object = json.as_object_mut().unwrap();
        object.insert("schema_version".to_owned(), 1.into());
        for key in [
            "superseded_by",
            "orderly_stop",
            "last_liveness_at",
            "recovery",
        ] {
            assert!(object.remove(key).is_some(), "{key}");
        }
        std::fs::write(path, serde_json::to_vec(&json).unwrap()).unwrap();
    }

    #[test]
    fn a_schema_1_record_reads_with_the_new_fields_absent_and_is_rewritten_as_schema_2() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        let path = paths.record_file(&inst.snapshot().id);
        downgrade_to_schema_1(&path);

        let read = read_record(&path).unwrap();
        assert_eq!(read.schema_version, 1);
        assert!(read.superseded_by.is_none() && read.orderly_stop.is_none());
        assert!(read.last_liveness_at.is_none() && read.recovery.is_none());
        assert_eq!(read.state, InstanceState::Starting);

        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        assert_eq!(on_disk(&paths, &inst).schema_version, 2);
    }

    #[test]
    fn schema_2_fields_round_trip() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        let mut record = inst.snapshot();
        record.superseded_by = Some(SequenceIdGenerator::new().next_id());
        record.last_liveness_at = Some("2026-12-20T12:00:15Z".to_owned());
        record.recovery = Some(RecoveryPointer {
            summary_record_id: "r-1".to_owned(),
            dismissed: false,
            unresolved: true,
        });
        let path = paths.record_file(&record.id);
        write_record(&path, &record).unwrap();
        assert_eq!(read_record(&path).unwrap(), record);
    }

    #[test]
    fn a_normal_stop_sets_orderly_stop_and_the_next_start_clears_it() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        assert!(on_disk(&paths, &inst).orderly_stop.is_none());
        inst.persist_transition(InstanceState::Stopping, "stop requested by operator")
            .unwrap();
        assert!(
            on_disk(&paths, &inst).orderly_stop.is_none(),
            "not until Stopped"
        );
        inst.persist_transition(InstanceState::Stopped, "stopped by operator")
            .unwrap();
        let stopped = on_disk(&paths, &inst);
        let mark = stopped.orderly_stop.expect("a normal stop is marked");
        assert_eq!(mark.at, stopped.state_changed_at);
        assert_eq!(mark.reason, "stopped by operator");

        inst.persist_transition(InstanceState::Starting, "stopped normally")
            .unwrap();
        assert!(on_disk(&paths, &inst).orderly_stop.is_none());
    }

    #[test]
    fn a_failed_stop_is_not_an_orderly_stop_and_failed_can_start_again() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_transition(InstanceState::Failed, "start failed")
            .unwrap();
        assert!(on_disk(&paths, &inst).orderly_stop.is_none());
        inst.persist_transition(InstanceState::Starting, "stopped unexpectedly")
            .unwrap();
        let record = on_disk(&paths, &inst);
        assert_eq!(record.state, InstanceState::Starting);
        assert_eq!(
            record.transitions.last().unwrap().from,
            Some(InstanceState::Failed)
        );
    }

    #[test]
    fn the_liveness_time_is_mirrored_into_the_record() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_last_liveness("2026-12-20T12:00:15Z").unwrap();
        assert_eq!(
            on_disk(&paths, &inst).last_liveness_at.as_deref(),
            Some("2026-12-20T12:00:15Z")
        );
        assert_eq!(
            inst.snapshot().last_liveness_at.as_deref(),
            Some("2026-12-20T12:00:15Z")
        );
    }

    #[test]
    fn corrupt_record_is_collected_and_does_not_hide_the_others() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        std::fs::write(paths.instances_dir().join("junk.json"), b"{").unwrap();
        let listing = store(&paths).list().unwrap();
        assert_eq!(listing.records.len(), 1);
        assert_eq!(listing.records[0].id, inst.snapshot().id);
        assert_eq!(listing.errors.len(), 1);
    }

    #[test]
    fn unknown_id_is_not_found() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = SequenceIdGenerator::new().next_id();
        let err = store(&paths).get(&id).unwrap_err();
        assert_eq!(err.exit_code(), 3);
        assert!(err.render().contains(&id.to_string()));
    }

    #[test]
    fn stop_marker_is_created_for_a_live_owner_polled_and_removed() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let id = inst.snapshot().id;
        assert!(!inst.stop_requested());
        let store = store(&paths);
        assert!(store.request_stop(&inst.snapshot()).unwrap());
        assert!(inst.stop_requested());
        let mode = std::fs::metadata(paths.stop_file(&id))
            .unwrap()
            .permissions();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
            0o600
        );
        assert!(
            store.request_stop(&inst.snapshot()).unwrap(),
            "a second request is not an error"
        );
        inst.clear_stop_request();
        assert!(!inst.stop_requested());
        assert!(!paths.stop_file(&id).exists());
    }

    #[test]
    fn no_stop_marker_is_written_when_the_owner_is_gone() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let id = crashed(&paths);
        let store = store(&paths);
        let record = read_record(&paths.record_file(&id)).unwrap();
        assert!(!store.request_stop(&record).unwrap());
        assert!(!paths.stop_file(&id).exists());
        assert_eq!(store.get(&id).unwrap().state, InstanceState::Failed);
    }

    #[test]
    fn await_stopped_times_out_when_the_owner_never_confirms() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let id = inst.snapshot().id;
        let err = store(&paths)
            .await_stopped(&id, std::time::Duration::from_millis(250))
            .unwrap_err();
        assert_eq!(err.exit_code(), 1);
        let text = err.render();
        assert!(text.contains(&format!("actrader status {id}")), "{text}");
    }

    #[test]
    fn stop_outcomes_follow_the_contract_table() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let store = store(&paths);
        let timeout = std::time::Duration::from_millis(250);

        let dead = crashed(&paths);
        assert!(matches!(
            store.stop(&dead, timeout).unwrap(),
            StopOutcome::NotRunning(r) if r.state == InstanceState::Failed
        ));
        assert!(matches!(
            store.stop(&dead, timeout).unwrap(),
            StopOutcome::NotRunning(_)
        ));

        let inst = create(&paths);
        for (to, why) in [
            (InstanceState::Stopping, "stop requested by operator"),
            (InstanceState::Stopped, "stopped by operator"),
        ] {
            inst.persist_transition(to, why).unwrap();
        }
        assert!(matches!(
            store.stop(&inst.snapshot().id, timeout).unwrap(),
            StopOutcome::AlreadyStopped(_)
        ));
    }
    const HALT: &str = "the audit trail could not be written: boom (/t). No further cycles ran and nothing was changed. No automatic resume in this version: stop this Instance, fix the cause, and start a new Instance.";

    fn halted(paths: &Paths) -> OwnedInstance {
        let inst = create(paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        inst.persist_transition(InstanceState::Halted, HALT)
            .unwrap();
        inst
    }

    #[test]
    fn a_halted_owner_keeps_its_address_and_is_stopped_like_a_running_one() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = halted(&paths);
        let id = inst.snapshot().id;
        let store = store(&paths);
        let record = store.get(&id).unwrap();
        assert_eq!(record.state, InstanceState::Halted);
        assert_eq!(record.state_reason, HALT);
        assert!(record.dashboard_address.is_some(), "Halted still serves");
        assert!(store.request_stop(&record).unwrap());
        assert!(inst.stop_requested());
        inst.persist_transition(InstanceState::Stopping, "stop requested by operator")
            .unwrap();
        inst.persist_transition(InstanceState::Stopped, "stopped by operator")
            .unwrap();
        assert!(matches!(
            store
                .stop(&id, std::time::Duration::from_millis(250))
                .unwrap(),
            StopOutcome::AlreadyStopped(_)
        ));
    }

    #[test]
    fn a_dead_halted_owner_is_failed_and_the_halt_stays_in_the_history() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = halted(&paths);
        let id = inst.snapshot().id;
        drop(inst);
        let record = store(&paths).get(&id).unwrap();
        assert_eq!(record.state, InstanceState::Failed);
        assert_eq!(record.state_reason, CRASH_REASON);
        assert!(record.dashboard_address.is_none());
        let halt = record
            .transitions
            .iter()
            .find(|t| t.to == InstanceState::Halted)
            .expect("the halt is kept");
        assert_eq!(halt.reason, HALT);
        assert_eq!(
            record.transitions.last().unwrap().from,
            Some(InstanceState::Halted)
        );
    }

    #[test]
    fn publishing_a_transition_changes_memory_and_not_the_file() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let inst = create(&paths);
        inst.persist_transition(InstanceState::Running, "startup complete")
            .unwrap();
        let id = inst.snapshot().id;
        inst.publish_transition(InstanceState::Halted, HALT)
            .unwrap();
        assert_eq!(inst.snapshot().state, InstanceState::Halted);
        assert_eq!(inst.snapshot().state_reason, HALT);
        let on_disk = read_record(&paths.record_file(&id)).unwrap();
        assert_eq!(on_disk.state, InstanceState::Running);
        assert!(
            inst.publish_transition(InstanceState::Starting, "no")
                .is_err(),
            "Halted only returns to Running"
        );
    }
}
