//! The account store (contracts/account-store.md): one append-only, hash-chained log shared by
//! every Instance of the account, `<state_dir>/account/alerts.jsonl`.
//!
//! Every write is one critical section under the exclusive `alerts.lock`: read the entries other
//! processes appended since this process last looked, let the caller decide against the fold of
//! the whole log, append, fsync. The log is the record; current state is always a fold of it.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use time::OffsetDateTime;

use super::fold::{AccountState, AlertState};
use super::{AlertId, Severity};
use crate::audit::envelope::GENESIS_PREV;
use crate::audit::perms;
use crate::audit::verify::line_hash;
use crate::clock::Clock;
use crate::error::AppError;
use crate::ids::IdGenerator;
use crate::paths::{Paths, tighten_permissions};

/// The format this program writes and reads (`v` of every line).
pub const ACCOUNT_STORE_FORMAT: u32 = 1;

/// What one line records (contracts/account-store.md "Entry kinds").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    AlertRaised,
    AlertSeen,
    AlertCleared,
    OperatorAction,
    LastVisit,
    NotificationQueued,
    NotificationAttemptStarted,
    NotificationAttemptOutcome,
    NotificationFinal,
    SenderChanged,
    SenderReleased,
    ChannelChanged,
    HealthMeasured,
    SummaryProduced,
    SourceCursor,
}

/// One line of the account log.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountEntry {
    pub v: u32,
    pub seq: u64,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// SHA-256 (lower-case hex) of the previous line without its newline.
    pub prev: String,
    /// The Instance that wrote the entry.
    pub writer: String,
    pub kind: EntryKind,
    pub body: Box<RawValue>,
}

impl AccountEntry {
    fn to_line(&self) -> String {
        let mut line = serde_json::to_string(self).expect("an account entry always serialises");
        line.push('\n');
        line
    }
}

/// An entry a caller asks the store to append; the store assigns `v`, `seq`, `at`, `prev`.
#[derive(Debug, Clone)]
pub struct NewEntry {
    pub kind: EntryKind,
    pub body: serde_json::Value,
}

/// An entry that could not be written yet (FR-034): kept in memory with the time it happened and
/// the Instance that made it, and appended with the next successful write.
#[derive(Debug, Clone)]
struct Held {
    at: OffsetDateTime,
    writer: String,
    entry: NewEntry,
}

impl NewEntry {
    pub fn new(kind: EntryKind, body: impl Serialize) -> Self {
        Self {
            kind,
            body: serde_json::to_value(body).expect("an entry body always serialises"),
        }
    }
}

/// Why the account log could not be read or written.
#[derive(Debug)]
pub enum StoreError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// A line was written by a newer version of the program.
    NewerVersion {
        version: u32,
    },
    /// A line cannot be read, or the chain is broken at `seq`.
    Corrupt {
        line: u64,
        reason: &'static str,
    },
}

impl StoreError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }

    /// The three-part error for the Operator.
    pub fn to_app_error(&self) -> AppError {
        match self {
            Self::Io { path, source } => AppError::runtime(
                format!(
                    "cannot use the account alert log {}: {source}",
                    path.display()
                ),
                "nothing was changed in the log",
                "check that the file exists, that you own it and that the disk is not full",
            ),
            Self::NewerVersion { version } => AppError::runtime(
                format!(
                    "the account alert log was written by a newer version of actrader (format v{version}; this version reads up to v{ACCOUNT_STORE_FORMAT})"
                ),
                "nothing was changed",
                "upgrade actrader and try again",
            ),
            Self::Corrupt { line, reason } => AppError::runtime(
                format!("the account alert log is not intact at line {line}: {reason}"),
                "nothing was changed; run `actrader verify` for the full finding",
                "keep the file as it is and restore it from a backup if you have one",
            ),
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::NewerVersion { version } => {
                write!(f, "account log written by a newer version (v{version})")
            }
            Self::Corrupt { line, reason } => write!(f, "line {line}: {reason}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// What an Operator's acknowledgement or dismissal came to (data-model.md §4 "Validation").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionOutcome {
    /// Recorded now.
    Done { at: OffsetDateTime },
    /// Already acknowledged (or dismissed); nothing new is recorded.
    AlreadyDone,
    /// The alert was resolved before the Operator acted: recorded, and reported as such.
    AlreadyResolved { at: OffsetDateTime },
    /// Acknowledge of a non-Action-required alert, or dismiss of an Action-required one.
    NotApplicable { severity: Severity },
    /// No alert has this id.
    NotFound,
}

/// A repeat `last_visit` inside this window is not recorded.
const LAST_VISIT_EVERY: time::Duration = time::Duration::minutes(1);

/// Where the process has read the log up to, plus the fold of everything before that point.
struct Cache {
    state: Arc<AccountState>,
    offset: u64,
    last_hash: String,
    last_seq: u64,
}

impl Cache {
    fn new() -> Self {
        Self {
            state: Arc::new(AccountState::default()),
            offset: 0,
            last_hash: GENESIS_PREV.to_owned(),
            last_seq: 0,
        }
    }

    /// Check one line (whose hash is `hash`) against the chain and fold it in.
    fn accept(
        &mut self,
        parsed: Option<AccountEntry>,
        hash: String,
        number: u64,
    ) -> Result<AccountEntry, StoreError> {
        let entry = parsed.ok_or(StoreError::Corrupt {
            line: number,
            reason: "the line is not a valid entry",
        })?;
        if entry.v > ACCOUNT_STORE_FORMAT {
            return Err(StoreError::NewerVersion { version: entry.v });
        }
        if entry.v < 1 {
            return Err(StoreError::Corrupt {
                line: number,
                reason: "`v` must be at least 1",
            });
        }
        if entry.seq != self.last_seq + 1 {
            return Err(StoreError::Corrupt {
                line: number,
                reason: "the sequence number does not follow the previous entry (an entry is missing or out of order)",
            });
        }
        if entry.prev != self.last_hash {
            return Err(StoreError::Corrupt {
                line: number,
                reason: "the previous-entry hash does not match (content altered)",
            });
        }
        Arc::make_mut(&mut self.state).apply(&entry);
        self.last_seq = entry.seq;
        self.last_hash = hash;
        Ok(entry)
    }

    /// Fold every complete line of `bytes` (the log from `self.offset`).
    fn advance(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
        let mut lines: Vec<&str> = Vec::new();
        let mut consumed = 0usize;
        while let Some(end) = bytes[consumed..].iter().position(|b| *b == b'\n') {
            let line = std::str::from_utf8(&bytes[consumed..consumed + end]).map_err(|_| {
                StoreError::Corrupt {
                    line: self.last_seq + lines.len() as u64 + 1,
                    reason: "the line is not valid text",
                }
            })?;
            lines.push(line);
            consumed += end + 1;
        }
        // Hashing and parsing a line depend on that line alone, so a long backlog (a restart over
        // weeks of log) is prepared on every core; the chain itself is then checked in order.
        for (hash, parsed) in prepare(&lines) {
            self.accept(parsed, hash, self.last_seq + 1)?;
        }
        if consumed < bytes.len() {
            return Err(StoreError::Corrupt {
                line: self.last_seq + 1,
                reason: "the last entry was only partly written",
            });
        }
        self.offset += consumed as u64;
        Ok(())
    }
}

/// Backlogs shorter than this are prepared on the calling thread.
const PARALLEL_FROM: usize = 2_048;

/// The hash and the parsed form of every line, in order.
fn prepare(lines: &[&str]) -> Vec<(String, Option<AccountEntry>)> {
    fn one(line: &&str) -> (String, Option<AccountEntry>) {
        (line_hash(line), serde_json::from_str(line).ok())
    }
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    if lines.len() < PARALLEL_FROM || threads < 2 {
        return lines.iter().map(one).collect();
    }
    let chunk = lines.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let handles: Vec<_> = lines
            .chunks(chunk)
            .map(|part| scope.spawn(|| part.iter().map(one).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a reading thread does not panic"))
            .collect()
    })
}

/// The account log of one data directory, opened by one process.
pub struct AccountStore {
    log: PathBuf,
    lock: PathBuf,
    clock: Arc<dyn Clock>,
    cache: Mutex<Cache>,
    /// Entries the log could not take, oldest first (FR-034).
    held: Mutex<Vec<Held>>,
    /// The fold at the last successful transaction, and the `seq` it ends at; what the dashboard
    /// shows (with `held` on top) while the log cannot be used.
    last_good: Mutex<(Arc<AccountState>, u64)>,
}

impl AccountStore {
    /// Open the store, creating `<state_dir>/account/` (0700) and its files (0600) when missing.
    pub fn open(paths: &Paths, clock: Arc<dyn Clock>) -> Result<Self, StoreError> {
        let dir = paths.account_dir();
        perms::create_dir_owner_only(&dir).map_err(|e| StoreError::io(&dir, e))?;
        let log = paths.account_store_file();
        let lock = paths.account_lock_file();
        for file in [&log, &lock] {
            OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(file)
                .and_then(|_| tighten_permissions(file))
                .map_err(|e| StoreError::io(file, e))?;
        }
        Ok(Self {
            log,
            lock,
            clock,
            cache: Mutex::new(Cache::new()),
            held: Mutex::new(Vec::new()),
            last_good: Mutex::new((Arc::new(AccountState::default()), 0)),
        })
    }

    /// The fold of the log as it stands now (reads the unseen tail under the lock; appends
    /// nothing, apart from entries held since an earlier failed write). While the log cannot be
    /// used but entries are held, the last good fold with those entries on top (FR-034).
    pub fn snapshot(&self) -> Result<Arc<AccountState>, StoreError> {
        match self.transact(&"", |_| Vec::new()) {
            Ok((state, _)) => Ok(state),
            Err(StoreError::Io { .. }) if self.is_unwritable() => Ok(self.fallback_state()),
            Err(error) => Err(error),
        }
    }

    /// Keep `entries` in memory until the log can be written (FR-034). They are appended, in this
    /// order and with the time they were held, by the next successful transaction.
    pub fn hold(&self, writer: &dyn std::fmt::Display, entries: Vec<NewEntry>) {
        let at = self.clock.now();
        let writer = writer.to_string();
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        held.extend(entries.into_iter().map(|entry| Held {
            at,
            writer: writer.clone(),
            entry,
        }));
    }

    /// Whether entries are waiting for the log to be writable again.
    pub fn is_unwritable(&self) -> bool {
        !self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// The last good fold with the held entries applied. The alerts they raise carry
    /// `stored == false`.
    pub fn fallback_state(&self) -> Arc<AccountState> {
        let (good, last_seq) = self
            .last_good
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_empty() {
            return good;
        }
        let mut state = (*good).clone();
        for (n, item) in held.iter().enumerate() {
            let Ok(body) = RawValue::from_string(item.entry.body.to_string()) else {
                continue;
            };
            let entry = AccountEntry {
                v: ACCOUNT_STORE_FORMAT,
                seq: last_seq + 1 + n as u64,
                at: item.at,
                prev: String::new(),
                writer: item.writer.clone(),
                kind: item.entry.kind,
                body,
            };
            state.apply(&entry);
            if item.entry.kind == EntryKind::AlertRaised
                && let Some(id) = item
                    .entry
                    .body
                    .get("alert_id")
                    .and_then(|v| v.as_str())
                    .and_then(|v| v.parse::<AlertId>().ok())
                && let Some(alert) = state.alerts.get_mut(&id)
            {
                alert.stored = false;
            }
        }
        Arc::new(state)
    }

    /// One critical section: fold the unseen tail, let `decide` look at the whole fold and return
    /// the entries to append, append them and fsync. Returns the fold after the append and the
    /// entries written.
    pub fn transact(
        &self,
        writer: &dyn std::fmt::Display,
        decide: impl FnOnce(&AccountState) -> Vec<NewEntry>,
    ) -> Result<(Arc<AccountState>, Vec<AccountEntry>), StoreError> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let lock = File::options()
            .read(true)
            .open(&self.lock)
            .map_err(|e| StoreError::io(&self.lock, e))?;
        lock.lock().map_err(|e| StoreError::io(&self.lock, e))?;

        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .open(&self.log)
            .map_err(|e| StoreError::io(&self.log, e))?;
        let io = |e| StoreError::io(&self.log, e);
        file.seek(SeekFrom::Start(cache.offset)).map_err(io)?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail).map_err(io)?;
        cache.advance(&tail)?;

        // Entries an earlier write could not take go first, with the time they happened.
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let waiting: Vec<Held> = std::mem::take(&mut *held);
        let now = self.clock.now();
        let mut written = Vec::with_capacity(waiting.len());
        let mut out = String::new();
        let mut append = |cache: &mut Cache, at, writer: String, item: NewEntry| {
            let body = RawValue::from_string(item.body.to_string())
                .expect("a serde_json value is valid JSON");
            let entry = AccountEntry {
                v: ACCOUNT_STORE_FORMAT,
                seq: cache.last_seq + 1,
                at,
                prev: cache.last_hash.clone(),
                writer,
                kind: item.kind,
                body,
            };
            let line = entry.to_line();
            Arc::make_mut(&mut cache.state).apply(&entry);
            cache.last_seq = entry.seq;
            cache.last_hash = line_hash(line.trim_end_matches('\n'));
            out.push_str(&line);
            written.push(entry);
        };
        for item in &waiting {
            append(&mut cache, item.at, item.writer.clone(), item.entry.clone());
        }
        let new = decide(&cache.state);
        for item in new {
            append(&mut cache, now, writer.to_string(), item);
        }
        if !out.is_empty() {
            let result = file
                .write_all(out.as_bytes())
                .and_then(|()| file.sync_all());
            if let Err(e) = result {
                // The cache is now ahead of the file; read everything again next time.
                *cache = Cache::new();
                *held = waiting;
                return Err(io(e));
            }
            cache.offset += out.len() as u64;
        }
        *self.last_good.lock().unwrap_or_else(|e| e.into_inner()) =
            (Arc::clone(&cache.state), cache.last_seq);
        Ok((Arc::clone(&cache.state), written))
    }

    /// Record an acknowledgement of `alert_id` as an account Operator Action (FR-012).
    pub fn acknowledge(
        &self,
        writer: &dyn std::fmt::Display,
        ids: &dyn IdGenerator,
        alert_id: AlertId,
    ) -> Result<ActionOutcome, StoreError> {
        self.operator_alert_action(writer, ids, alert_id, "alert_acknowledged")
    }

    /// Record a dismissal of `alert_id` as an account Operator Action.
    pub fn dismiss(
        &self,
        writer: &dyn std::fmt::Display,
        ids: &dyn IdGenerator,
        alert_id: AlertId,
    ) -> Result<ActionOutcome, StoreError> {
        self.operator_alert_action(writer, ids, alert_id, "alert_dismissed")
    }

    fn operator_alert_action(
        &self,
        writer: &dyn std::fmt::Display,
        ids: &dyn IdGenerator,
        alert_id: AlertId,
        action: &'static str,
    ) -> Result<ActionOutcome, StoreError> {
        let ack = action == "alert_acknowledged";
        let at = self.clock.now();
        let mut outcome = ActionOutcome::NotFound;
        self.transact(writer, |state| {
            let Some(alert) = state.alerts.get(&alert_id) else {
                return Vec::new();
            };
            let allowed = (alert.severity == Severity::ActionRequired) == ack;
            let already = if ack {
                alert.acknowledged_at.is_some()
            } else {
                alert.dismissed_at.is_some()
            };
            outcome = if !allowed {
                ActionOutcome::NotApplicable {
                    severity: alert.severity,
                }
            } else if already {
                ActionOutcome::AlreadyDone
            } else if alert.state() == AlertState::Resolved {
                ActionOutcome::AlreadyResolved { at }
            } else {
                ActionOutcome::Done { at }
            };
            if matches!(
                outcome,
                ActionOutcome::Done { .. } | ActionOutcome::AlreadyResolved { .. }
            ) {
                vec![NewEntry::new(
                    EntryKind::OperatorAction,
                    serde_json::json!({
                        "action_id": ids.next_id().to_string(),
                        "action": action,
                        "alert_id": alert_id,
                        "dashboard_instance_id": writer.to_string(),
                        "outcome": match outcome {
                            ActionOutcome::AlreadyResolved { .. } => "already_resolved",
                            _ => "recorded",
                        },
                    }),
                )]
            } else {
                Vec::new()
            }
        })?;
        Ok(outcome)
    }

    /// Record that the Operator opened the alert centre, at most once a minute. Returns the
    /// previous visit time (what "since last visit" counts from).
    pub fn record_last_visit(
        &self,
        writer: &dyn std::fmt::Display,
    ) -> Result<Option<OffsetDateTime>, StoreError> {
        let at = self.clock.now();
        let mut previous = None;
        self.transact(writer, |state| {
            previous = state.settings.last_visit_at;
            match previous {
                Some(last) if at - last < LAST_VISIT_EVERY => Vec::new(),
                _ => vec![NewEntry::new(
                    EntryKind::LastVisit,
                    serde_json::json!({ "at": at.format(&time::format_description::well_known::Rfc3339).expect("a timestamp formats") }),
                )],
            }
        })?;
        Ok(previous)
    }

    /// Record the Operator's choice of minimum notification severity as an account Operator
    /// Action (`notification_setting_changed`, FR-016). Returns the severity in force before and
    /// the new one. The change is recorded even when the value is the same, as every Operator
    /// request is.
    pub fn set_min_severity(
        &self,
        writer: &dyn std::fmt::Display,
        ids: &dyn IdGenerator,
        new: Severity,
    ) -> Result<(Severity, Severity), StoreError> {
        self.set_min_severity_at(writer, ids, new)
            .map(|(previous, new, _)| (previous, new))
    }

    /// [`Self::set_min_severity`], also returning the time the action was recorded.
    pub fn set_min_severity_at(
        &self,
        writer: &dyn std::fmt::Display,
        ids: &dyn IdGenerator,
        new: Severity,
    ) -> Result<(Severity, Severity, OffsetDateTime), StoreError> {
        let at = self.clock.now();
        let mut previous = new;
        self.transact(writer, |state| {
            previous = state.settings.min_severity;
            vec![NewEntry::new(
                EntryKind::OperatorAction,
                serde_json::json!({
                    "action": "notification_setting_changed",
                    "key": "notify.min_severity",
                    "previous": previous,
                    "new": new,
                    "action_id": ids.next_id().to_string(),
                    "dashboard_instance_id": writer.to_string(),
                    "outcome": "recorded",
                }),
            )]
        })?;
        Ok((previous, new, at))
    }

    /// Record the Operator's new daily-summary hour (UTC, 0..=23) as an account Operator Action
    /// and return the previous and new hour with the time it was recorded (FR-021).
    pub fn set_summary_hour_at(
        &self,
        writer: &dyn std::fmt::Display,
        ids: &dyn IdGenerator,
        new: u8,
    ) -> Result<(u8, u8, OffsetDateTime), StoreError> {
        let at = self.clock.now();
        let mut previous = new;
        self.transact(writer, |state| {
            previous = state.settings.summary_hour;
            vec![NewEntry::new(
                EntryKind::OperatorAction,
                serde_json::json!({
                    "action": "notification_setting_changed",
                    "key": "notify.summary_hour",
                    "previous": previous,
                    "new": new,
                    "action_id": ids.next_id().to_string(),
                    "dashboard_instance_id": writer.to_string(),
                    "outcome": "recorded",
                }),
            )]
        })?;
        Ok((previous, new, at))
    }

    /// The time on this store's clock (what a recorded action is stamped with).
    pub fn now(&self) -> OffsetDateTime {
        self.clock.now()
    }

    /// Record the result of the Operator's "Send test notification" as an account Operator
    /// Action `test_notification` (FR-022). It is not an alert and not a notification.
    pub fn record_test_notification(
        &self,
        writer: &dyn std::fmt::Display,
        ids: &dyn IdGenerator,
        result: &str,
        attempts: u32,
        reasons: &[String],
    ) -> Result<OffsetDateTime, StoreError> {
        let at = self.clock.now();
        self.transact(writer, |_| {
            vec![NewEntry::new(
                EntryKind::OperatorAction,
                serde_json::json!({
                    "action": "test_notification",
                    "result": result,
                    "attempts": attempts,
                    "reasons": reasons,
                    "action_id": ids.next_id().to_string(),
                    "dashboard_instance_id": writer.to_string(),
                    "outcome": "recorded",
                }),
            )]
        })?;
        Ok(at)
    }

    /// Read-only fold of the log at `path` (no lock, no creation, no append). A missing file is an
    /// empty account.
    pub fn read_state(path: &Path) -> Result<AccountState, StoreError> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(AccountState::default()),
            Err(e) => return Err(StoreError::io(path, e)),
        };
        let mut cache = Cache::new();
        cache.advance(&bytes)?;
        Ok(Arc::unwrap_or_clone(cache.state))
    }
}
