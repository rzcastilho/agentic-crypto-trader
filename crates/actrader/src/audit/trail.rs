//! `TrailWriter`: exclusive-lock, append-only, fsynced writer of the audit trail (research A4).
//!
//! One writer per trail (FR-009). An append is one `write_all` of a whole line followed by
//! `sync_data`; only then is the entry durable and the checkpoint replaced - trail first,
//! checkpoint second. Nothing here edits or deletes an entry (FR-006). After any failure the
//! writer refuses further appends: an append-only file cannot repair a partial line in place.
//! Opening a trail whose last line is torn (a crash in the middle of an append) is the one
//! exception: the fragment is set aside in a quarantine file, the trail is cut back to its last
//! complete line, and a `recovery/partial_record_discarded` entry says so (feature 014, research
//! R7). A complete line that does not chain is never treated that way.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value};
use time::OffsetDateTime;

use super::RECORD_FORMAT_V1;
use super::checkpoint::Checkpoint;
use super::envelope::{EntryKind, Envelope, GENESIS_PREV};
use super::quarantine::{self, QuarantineError, Quarantined};
use super::record::{
    APPROVAL_ENVELOPE_VERSION, AiSpendEventEntry, AiSpendSkipEntry, ApprovalEntry, Correction,
    DecisionRecord, DecisionRecordV2, DecisionRecordV3, DecisionRecordV4,
    EXECUTION_ENVELOPE_VERSION, ExecutionEntry, OPERATOR_ACTION_ENVELOPE_VERSION_V4,
    OperatorActionEntry, PartialRecordDiscarded, RECORD_FORMAT_V2, RECORD_FORMAT_V3,
    RECORD_FORMAT_V6, RECORD_FORMAT_V7, RECORD_FORMAT_V8, RECORD_FORMAT_V9, RECORD_FORMAT_V10,
    RECOVERY_ENVELOPE_VERSION, RecordError, RecoveryActionEntry, RecoveryEntry, RecoveryEvent,
    RiskEventEntry, SPEND_ENTRY_VERSION, envelope_version_for,
};
use super::verify::record_id_at;
use crate::clock::Clock;
use crate::error::AppError;
use crate::ids::{IdGenerator, InstanceId, UuidV7Generator};
use crate::policy::approval::AppendReceipt;

/// Chunk size when reading the tail of an existing trail.
const TAIL_CHUNK: u64 = 64 * 1024;

/// Where the writer's bytes go: a file in production, a switchable failure in tests (research A10).
pub trait TrailSink: Send {
    /// Write all of `bytes` at the end of the trail.
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Make everything appended so far durable.
    fn sync(&mut self) -> io::Result<()>;
}

/// The trail file, opened append-only with an exclusive advisory lock held for its lifetime.
#[derive(Debug)]
pub struct FileSink {
    file: File,
}

impl FileSink {
    /// Open (creating it 0600 when missing) and lock `path`. Returns [`TrailError::Locked`] when
    /// another writer holds the lock.
    pub fn open(path: &Path) -> Result<Self, TrailError> {
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| TrailError::io(path, e))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(TrailError::Locked {
                path: path.to_owned(),
            }),
            Err(TryLockError::Error(e)) => Err(TrailError::io(path, e)),
        }
    }
}

impl TrailSink for FileSink {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
}

/// A sink that behaves like `inner` until its switch is turned on, then fails every write with
/// the chosen error kind (research A10). Tests only: nothing in the CLI can reach it.
pub struct FailingSink {
    inner: Box<dyn TrailSink>,
    failing: Arc<AtomicBool>,
    kind: io::ErrorKind,
}

impl FailingSink {
    /// Wrap `inner`; `failing` starts off or on as the caller left it. `kind` is the error every
    /// failed write reports (`StorageFull` and `PermissionDenied` are the interesting ones).
    pub fn new(inner: Box<dyn TrailSink>, failing: Arc<AtomicBool>, kind: io::ErrorKind) -> Self {
        Self {
            inner,
            failing,
            kind,
        }
    }

    fn fault(&self) -> io::Error {
        let message = match self.kind {
            io::ErrorKind::StorageFull => "No space left on device (os error 28)",
            io::ErrorKind::PermissionDenied => "Permission denied (os error 13)",
            _ => "injected write failure",
        };
        io::Error::new(self.kind, message)
    }
}

impl TrailSink for FailingSink {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(self.fault());
        }
        self.inner.append(bytes)
    }

    fn sync(&mut self) -> io::Result<()> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(self.fault());
        }
        self.inner.sync()
    }
}

#[derive(Debug)]
pub enum TrailError {
    /// Another process holds the trail's writer lock (FR-009).
    Locked { path: PathBuf },
    /// The trail or checkpoint could not be read or written.
    Io { path: PathBuf, source: io::Error },
    /// The existing trail cannot be continued: a complete entry does not chain or does not
    /// verify. This is the `integrity_failed` cause of an unsure halt (feature 014, FR-021); a
    /// torn final line is not this, it is quarantined on open.
    Unreadable { path: PathBuf, reason: String },
    /// The entry itself is not acceptable (a rule of data-model.md §3).
    Rejected(RecordError),
    /// An earlier write failed; this writer accepts nothing more.
    Poisoned { path: PathBuf },
}

impl TrailError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }

    /// Why a halted Instance is halted, in the words recorded as the `Halted` reason
    /// (data-model.md §9): what happened and the cause, what did not happen, and that there is no
    /// automatic resume.
    pub fn halt_reason(&self) -> String {
        let what = match self {
            Self::Io { .. } => self.to_string(),
            other => format!("the audit trail could not be written: {other}"),
        };
        format!(
            "{what}. No further cycles ran and nothing was changed. No automatic resume in this \
             version: stop this Instance, fix the cause, and start a new Instance."
        )
    }

    /// The underlying cause and the file concerned, for the operational log's halt entry.
    pub fn cause_and_path(&self) -> (String, String) {
        match self {
            Self::Io { path, source } => (source.to_string(), path.display().to_string()),
            Self::Locked { path } | Self::Poisoned { path } | Self::Unreadable { path, .. } => {
                (self.to_string(), path.display().to_string())
            }
            Self::Rejected(e) => (e.to_string(), String::new()),
        }
    }

    /// Operator-facing error for a failure while opening the trail.
    pub fn into_app_error(self) -> AppError {
        match self {
            Self::Locked { path } => AppError::trail_already_locked(&path),
            Self::Unreadable { path, reason } => AppError::runtime(
                format!(
                    "the audit trail {} cannot be continued: {reason}",
                    path.display()
                ),
                "no Instance was started and the trail was not changed",
                "keep the files as they are and run `actrader verify` on the Instance that owns this trail",
            ),
            other => AppError::runtime(
                other.to_string(),
                "no Instance was started",
                "check the record store is intact and writable by your user, then start again",
            ),
        }
    }
}

impl std::fmt::Display for TrailError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Locked { path } => write!(
                f,
                "the audit trail {} is already being written by another process",
                path.display()
            ),
            Self::Io { path, source } => write!(
                f,
                "the audit trail could not be written: {source} ({})",
                path.display()
            ),
            Self::Unreadable { path, reason } => write!(
                f,
                "the audit trail {} cannot be continued: {reason}",
                path.display()
            ),
            Self::Rejected(e) => write!(f, "the record was not accepted: {e}"),
            Self::Poisoned { path } => write!(
                f,
                "the audit trail {} accepts no more entries after an earlier write failed",
                path.display()
            ),
        }
    }
}

impl std::error::Error for TrailError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Rejected(e) => Some(e),
            _ => None,
        }
    }
}

/// The last durable entry of the chain (data-model.md §10 `next_seq`, `last_hash`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainHead {
    /// Entries in the trail.
    pub count: u64,
    /// `hash` of the last entry; the genesis `prev` for an empty trail.
    pub last_hash: String,
    /// `candle_close_time` of the newest decision entry, when known.
    pub last_close: Option<OffsetDateTime>,
    /// Envelope version of the last entry; `0` for an empty trail. A trail never goes back to an
    /// older version (contracts/trail-entry-v2.md).
    pub last_version: u32,
}

impl ChainHead {
    pub fn empty() -> Self {
        Self {
            count: 0,
            last_hash: GENESIS_PREV.to_owned(),
            last_close: None,
            last_version: 0,
        }
    }

    pub fn next_seq(&self) -> u64 {
        self.count + 1
    }
}

/// Stands in for the real sink for the instant [`TrailWriter::with_failing_sink`] swaps it out.
struct Detached;

impl TrailSink for Detached {
    fn append(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::Error::other("detached sink"))
    }

    fn sync(&mut self) -> io::Result<()> {
        Err(io::Error::other("detached sink"))
    }
}

/// What one append produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appended {
    pub seq: u64,
    pub hash: String,
}

pub struct TrailWriter {
    sink: Box<dyn TrailSink>,
    path: PathBuf,
    checkpoint_path: PathBuf,
    clock: Arc<dyn Clock>,
    head: ChainHead,
    failed: bool,
    /// While set, replacing the checkpoint fails as if its directory were unwritable (tests only).
    checkpoint_fault: Option<Arc<AtomicBool>>,
    /// The torn final record set aside when this writer opened the trail, if there was one.
    quarantined: Option<Quarantined>,
}

impl TrailWriter {
    /// Open the trail at `path` for appending: create it if missing (0600), take the exclusive
    /// lock, and load the chain head from the last entry so the chain continues across restarts.
    ///
    /// Every complete line is chain-verified first; one that does not chain refuses the open
    /// ([`TrailError::Unreadable`]) and leaves the file untouched. A torn final line is set aside
    /// (see [`quarantine`]) and a `recovery/partial_record_discarded` entry records it. The
    /// entry's ids come from the trail's place in the store (`records/<instance id>/`) and a
    /// fresh UUID v7; use [`Self::open_with_ids`] when the caller has its own.
    pub fn open(
        path: &Path,
        checkpoint_path: &Path,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, TrailError> {
        Self::open_with_ids(path, checkpoint_path, clock, &UuidV7Generator, None)
    }

    /// [`Self::open`] with the generator and the Instance the `partial_record_discarded` entry is
    /// written under. `instance_id` defaults to the name of the trail's directory.
    pub fn open_with_ids(
        path: &Path,
        checkpoint_path: &Path,
        clock: Arc<dyn Clock>,
        ids: &dyn IdGenerator,
        instance_id: Option<InstanceId>,
    ) -> Result<Self, TrailError> {
        let sink = FileSink::open(path)?;
        let quarantined = quarantine::quarantine_torn_tail(
            path,
            quarantine::Store::Trail,
            clock.now(),
            &mut quarantine::trail_line_check(),
        )
        .map_err(|e| match e {
            QuarantineError::IntegrityFailed { path, line, reason } => TrailError::Unreadable {
                path,
                reason: format!(
                    "entry {line} does not chain ({reason}); keep the files and run `actrader verify`"
                ),
            },
            QuarantineError::Io { path, source } => TrailError::io(&path, source),
        })?;
        let head = read_head(&sink.file, path)?;
        let mut writer = Self::with_sink(Box::new(sink), path, checkpoint_path, clock, head);
        if let Some(discarded) = quarantined {
            let instance_id = instance_id
                .or_else(|| {
                    path.parent()
                        .and_then(Path::file_name)
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.parse().ok())
                })
                .unwrap_or_else(|| ids.next_id());
            let entry = RecoveryEntry::new(
                ids.next_id(),
                instance_id,
                writer.clock.now(),
                RecoveryEvent::PartialRecordDiscarded(PartialRecordDiscarded::from_quarantined(
                    &discarded,
                )),
            );
            writer.append_recovery(&entry)?;
            writer.quarantined = Some(discarded);
        }
        Ok(writer)
    }

    /// The torn final record this writer set aside when it opened the trail, if there was one.
    pub fn quarantined(&self) -> Option<&Quarantined> {
        self.quarantined.as_ref()
    }

    /// A writer over any sink, starting from `head`. Tests use this with a failing sink.
    pub fn with_sink(
        sink: Box<dyn TrailSink>,
        path: &Path,
        checkpoint_path: &Path,
        clock: Arc<dyn Clock>,
        head: ChainHead,
    ) -> Self {
        Self {
            sink,
            path: path.to_owned(),
            checkpoint_path: checkpoint_path.to_owned(),
            clock,
            head,
            failed: false,
            checkpoint_fault: None,
            quarantined: None,
        }
    }

    /// Make the checkpoint step fail while `switch` is on (research A10). Tests only.
    #[must_use]
    pub fn with_checkpoint_fault(mut self, switch: Arc<AtomicBool>) -> Self {
        self.checkpoint_fault = Some(switch);
        self
    }

    /// Route every write through a [`FailingSink`] controlled by `switch`. Tests only.
    #[must_use]
    pub fn with_failing_sink(mut self, switch: Arc<AtomicBool>, kind: io::ErrorKind) -> Self {
        let inner = std::mem::replace(&mut self.sink, Box::new(Detached));
        self.sink = Box::new(FailingSink::new(inner, switch, kind));
        self
    }

    /// Route every write through whatever `wrap` builds around the real sink. Tests only: it
    /// lets a test fail one chosen write.
    #[must_use]
    pub fn with_sink_wrapper(
        mut self,
        wrap: impl FnOnce(Box<dyn TrailSink>) -> Box<dyn TrailSink>,
    ) -> Self {
        let inner = std::mem::replace(&mut self.sink, Box::new(Detached));
        self.sink = wrap(inner);
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn head(&self) -> &ChainHead {
        &self.head
    }

    /// Whether an earlier failure stopped this writer.
    pub fn is_failed(&self) -> bool {
        self.failed
    }

    /// Append one Decision Record of the first format (`v = 1`): a cycle that ran no agents,
    /// as feature 003 wrote them. Kept for the 003 cycle runner until it writes
    /// [`DecisionRecordV2`]; refused once the trail holds a `v = 2` entry.
    pub fn append_decision(&mut self, record: &DecisionRecord) -> Result<Appended, TrailError> {
        let json = record.to_json().map_err(TrailError::Rejected)?;
        self.check_decision_order(record.candle_close_time, RECORD_FORMAT_V1)?;
        let appended = self.append_entry(RECORD_FORMAT_V1, EntryKind::Decision, json)?;
        self.head.last_close = Some(record.candle_close_time);
        Ok(appended)
    }

    /// Append one Decision Record of the current format (`v = 2`). Returns after the entry is
    /// durable and the checkpoint is replaced; on any error nothing more is accepted.
    pub fn append_decision_v2(
        &mut self,
        record: &DecisionRecordV2,
    ) -> Result<Appended, TrailError> {
        let json = record.to_json().map_err(TrailError::Rejected)?;
        self.check_decision_order(record.candle_close_time, RECORD_FORMAT_V2)?;
        let appended = self.append_entry(RECORD_FORMAT_V2, EntryKind::Decision, json)?;
        self.head.last_close = Some(record.candle_close_time);
        Ok(appended)
    }

    /// Append one Decision Record of the current format (`v = 3`): the cycle's decision with its
    /// policy evaluations. The receipt comes back only once the entry is durable and the
    /// checkpoint is replaced, and is what an approval is issued against (FR-009).
    pub fn append_decision_v3(
        &mut self,
        record: &DecisionRecordV3,
    ) -> Result<(Appended, AppendReceipt), TrailError> {
        let json = record.to_json().map_err(TrailError::Rejected)?;
        let close = record.base.candle_close_time;
        self.check_decision_order(close, RECORD_FORMAT_V3)?;
        let appended = self.append_entry(RECORD_FORMAT_V3, EntryKind::Decision, json)?;
        self.head.last_close = Some(close);
        let receipt = AppendReceipt::from_append(appended.seq);
        Ok((appended, receipt))
    }

    /// Append one Decision Record of the current format (`v = 5`, or `4` for a record built as
    /// that format): the cycle's decision with its
    /// policy evaluations and the event-cycle fields. The receipt comes back only once the entry
    /// is durable and the checkpoint is replaced (FR-009).
    pub fn append_decision_v4(
        &mut self,
        record: &DecisionRecordV4,
    ) -> Result<(Appended, AppendReceipt), TrailError> {
        let json = record.to_json().map_err(TrailError::Rejected)?;
        let close = record.base.base.candle_close_time;
        // `to_json` validated the format as 4 or 5; the envelope carries the same number.
        let version = record.base.base.versions.record_format;
        self.check_decision_order(close, version)?;
        let appended = self.append_entry(version, EntryKind::Decision, json)?;
        self.head.last_close = Some(close);
        let receipt = AppendReceipt::from_append(appended.seq);
        Ok((appended, receipt))
    }

    /// Append one Decision Record of format 6 to 10 (feature 009 onward): format 5 plus the approval fields.
    /// A record built as an older format is refused. The receipt comes back only once the entry is
    /// durable and the checkpoint is replaced; a parked entry exists only with it (FR-024).
    pub fn append_decision_v6(
        &mut self,
        record: &DecisionRecordV4,
    ) -> Result<(Appended, AppendReceipt), TrailError> {
        if !matches!(
            record.base.base.versions.record_format,
            RECORD_FORMAT_V6
                | RECORD_FORMAT_V7
                | RECORD_FORMAT_V8
                | RECORD_FORMAT_V9
                | RECORD_FORMAT_V10
        ) {
            return Err(TrailError::Rejected(RecordError {
                field: "versions.record_format",
                message: "must be 6, 7, 8, 9 or 10".into(),
            }));
        }
        self.append_decision_v4(record)
    }

    /// Append one `approval` entry (`v = 1`). Durable (and checkpointed) on return; the receipt is
    /// the proof that the event is recorded, and nothing it describes happens without it
    /// (FR-018, FR-024). On error nothing more is accepted.
    pub fn append_approval(
        &mut self,
        entry: &ApprovalEntry,
    ) -> Result<(Appended, AppendReceipt), TrailError> {
        let json = entry.to_json().map_err(TrailError::Rejected)?;
        let appended = self.append_entry(APPROVAL_ENVELOPE_VERSION, EntryKind::Approval, json)?;
        let receipt = AppendReceipt::from_append(appended.seq);
        Ok((appended, receipt))
    }

    /// Append one `operator_action` entry (`v = 1`). Durable (and checkpointed) on return; the
    /// Operator's control acts only after this succeeds (record-before-act, FR-010). On error
    /// nothing more is accepted.
    pub fn append_operator_action(
        &mut self,
        entry: &OperatorActionEntry,
    ) -> Result<(Appended, AppendReceipt), TrailError> {
        let json = entry.to_json().map_err(TrailError::Rejected)?;
        let appended = self.append_entry(
            envelope_version_for(entry.v),
            EntryKind::OperatorAction,
            json,
        )?;
        let receipt = AppendReceipt::from_append(appended.seq);
        Ok((appended, receipt))
    }

    /// Append one `operator_action` entry of body version 4 (envelope `v = 10`, feature 014): a
    /// recovery action. Durable (and checkpointed) on return, before the Operator's choice acts.
    pub fn append_recovery_action(
        &mut self,
        entry: &RecoveryActionEntry,
    ) -> Result<(Appended, AppendReceipt), TrailError> {
        let json = entry.to_json().map_err(TrailError::Rejected)?;
        let appended = self.append_entry(
            OPERATOR_ACTION_ENVELOPE_VERSION_V4,
            EntryKind::OperatorAction,
            json,
        )?;
        let receipt = AppendReceipt::from_append(appended.seq);
        Ok((appended, receipt))
    }

    /// Append one `recovery` entry (envelope `v = 10`, feature 014). Durable (and checkpointed)
    /// on return; on error nothing more is accepted.
    pub fn append_recovery(&mut self, entry: &RecoveryEntry) -> Result<Appended, TrailError> {
        let json = entry.to_json().map_err(TrailError::Rejected)?;
        self.append_entry(RECOVERY_ENVELOPE_VERSION, EntryKind::Recovery, json)
    }

    /// Append one `ai_spend_event` entry (envelope `v = 9`, feature 012). Durable (and
    /// checkpointed) on return; on error nothing more is accepted.
    pub fn append_ai_spend_event(
        &mut self,
        entry: &AiSpendEventEntry,
    ) -> Result<Appended, TrailError> {
        let json = entry.to_json().map_err(TrailError::Rejected)?;
        self.append_entry(SPEND_ENTRY_VERSION, EntryKind::AiSpendEvent, json)
    }

    /// Append one `ai_spend_skip` entry (envelope `v = 9`, feature 012): a cycle the daily cap
    /// skipped. Durable (and checkpointed) on return.
    pub fn append_ai_spend_skip(
        &mut self,
        entry: &AiSpendSkipEntry,
    ) -> Result<Appended, TrailError> {
        let json = entry.to_json().map_err(TrailError::Rejected)?;
        self.append_entry(SPEND_ENTRY_VERSION, EntryKind::AiSpendSkip, json)
    }

    /// Append one `execution` entry (`v = 1`). Durable (and checkpointed) on return; on error
    /// nothing more is accepted, so the caller does not act on what it failed to record.
    pub fn append_execution(&mut self, entry: &ExecutionEntry) -> Result<Appended, TrailError> {
        let json = entry.to_json().map_err(TrailError::Rejected)?;
        self.append_entry(EXECUTION_ENVELOPE_VERSION, EntryKind::Execution, json)
    }

    /// Append one `risk_event` entry (`v = 1`).
    pub fn append_risk_event(&mut self, event: &RiskEventEntry) -> Result<Appended, TrailError> {
        let json = event.to_json().map_err(TrailError::Rejected)?;
        self.append_entry(1, EntryKind::RiskEvent, json)
    }

    fn check_decision_order(&self, close: OffsetDateTime, version: u32) -> Result<(), TrailError> {
        if version < self.head.last_version {
            return Err(TrailError::Rejected(RecordError {
                field: "v",
                message: "an entry cannot use an older record format than the one before it".into(),
            }));
        }
        if let Some(last) = self.head.last_close
            && close <= last
        {
            return Err(TrailError::Rejected(RecordError {
                field: "candle_close_time",
                message: "must be later than the previous decision entry's".into(),
            }));
        }
        Ok(())
    }

    /// Append one Correction: a new entry that points back at the earlier entry `corrects_seq`
    /// (FR-006); the earlier entry is never changed. The pointer must name an existing earlier
    /// entry whose `record_id` is `corrects_record_id`. The correction gets its own id from
    /// `ids` (FR-020). Library API only: no command creates corrections in this feature.
    pub fn append_correction(
        &mut self,
        ids: &dyn IdGenerator,
        instance_id: InstanceId,
        corrects_seq: u64,
        corrects_record_id: InstanceId,
        corrected: Map<String, Value>,
        reason: &str,
    ) -> Result<Appended, TrailError> {
        let rejected = |field: &'static str, message: &str| {
            TrailError::Rejected(RecordError {
                field,
                message: message.to_owned(),
            })
        };
        if corrects_seq < 1 || corrects_seq >= self.head.next_seq() {
            return Err(rejected(
                "corrects_seq",
                "must name an existing earlier entry",
            ));
        }
        let stored =
            record_id_at(&self.path, corrects_seq).map_err(|e| TrailError::io(&self.path, e))?;
        if stored.as_deref() != Some(corrects_record_id.to_string().as_str()) {
            return Err(rejected(
                "corrects_record_id",
                "must equal the record_id of the entry at corrects_seq",
            ));
        }
        let correction = Correction {
            record_id: ids.next_id(),
            instance_id,
            written_at: self.clock.now(),
            corrects_seq,
            corrects_record_id,
            corrected,
            reason: reason.to_owned(),
        };
        let json = correction.to_json().map_err(TrailError::Rejected)?;
        self.append_entry(
            self.head.last_version.max(RECORD_FORMAT_V1),
            EntryKind::Correction,
            json,
        )
    }

    /// Chain, write, sync, then checkpoint. Trail first, checkpoint second (data-model.md §5).
    fn append_entry(
        &mut self,
        version: u32,
        kind: EntryKind,
        json: String,
    ) -> Result<Appended, TrailError> {
        if self.failed {
            return Err(TrailError::Poisoned {
                path: self.path.clone(),
            });
        }
        let seq = self.head.next_seq();
        let envelope =
            Envelope::seal(version, seq, kind, &self.head.last_hash, json).map_err(|e| {
                TrailError::Rejected(RecordError {
                    field: "entry",
                    message: e.to_string(),
                })
            })?;
        let line = envelope.to_line();
        if let Err(e) = self
            .sink
            .append(line.as_bytes())
            .and_then(|()| self.sink.sync())
        {
            self.failed = true;
            return Err(TrailError::io(&self.path, e));
        }
        self.head.count = seq;
        self.head.last_version = self.head.last_version.max(version);
        self.head.last_hash = envelope.hash.clone();
        let checkpointed = if self
            .checkpoint_fault
            .as_ref()
            .is_some_and(|switch| switch.load(Ordering::SeqCst))
        {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Permission denied (os error 13)",
            ))
        } else {
            Checkpoint::replace(
                &self.checkpoint_path,
                seq,
                &envelope.hash,
                self.clock.as_ref(),
            )
            .map(|_| ())
        };
        if let Err(e) = checkpointed {
            self.failed = true;
            return Err(TrailError::io(&self.checkpoint_path, e));
        }
        Ok(Appended {
            seq,
            hash: envelope.hash,
        })
    }
}

/// Find the last complete line of `file` and turn it into the chain head. An empty file is an
/// empty chain. A final line that is not newline-terminated, does not parse, or does not hash to
/// its stored hash cannot be built on.
fn read_head(file: &File, path: &Path) -> Result<ChainHead, TrailError> {
    let mut file = file;
    let len = file.metadata().map_err(|e| TrailError::io(path, e))?.len();
    if len == 0 {
        return Ok(ChainHead::empty());
    }
    let unreadable = |reason: &str| TrailError::Unreadable {
        path: path.to_owned(),
        reason: reason.to_owned(),
    };

    // Read backwards until the line before the last one ends (or the file starts).
    let mut tail: Vec<u8> = Vec::new();
    let mut start = len;
    while start > 0 {
        let chunk = TAIL_CHUNK.min(start);
        start -= chunk;
        file.seek(SeekFrom::Start(start))
            .map_err(|e| TrailError::io(path, e))?;
        let mut buf = vec![0u8; usize::try_from(chunk).expect("chunk fits in memory")];
        file.read_exact(&mut buf)
            .map_err(|e| TrailError::io(path, e))?;
        buf.extend_from_slice(&tail);
        tail = buf;
        // A newline before the final byte means the last line is fully in `tail`.
        if tail[..tail.len() - 1].contains(&b'\n') {
            break;
        }
    }
    if tail.last() != Some(&b'\n') {
        return Err(unreadable(
            "its last entry was only partly written; keep the files and run `actrader verify`",
        ));
    }
    let body = &tail[..tail.len() - 1];
    let line_start = body.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let line = std::str::from_utf8(&body[line_start..])
        .map_err(|_| unreadable("its last entry is not valid text"))?;
    let envelope =
        Envelope::parse(line).map_err(|_| unreadable("its last entry cannot be parsed"))?;
    if envelope.validate_shape().is_err() || !envelope.hash_matches() {
        return Err(unreadable("its last entry does not match its hash"));
    }
    let last_close = match envelope.kind {
        EntryKind::Decision if envelope.v >= 4 => {
            DecisionRecordV4::from_json(envelope.entry_bytes())
                .ok()
                .map(|r| r.base.base.candle_close_time)
        }
        EntryKind::Decision if envelope.v == 3 => {
            DecisionRecordV3::from_json(envelope.entry_bytes())
                .ok()
                .map(|r| r.base.candle_close_time)
        }
        EntryKind::Decision if envelope.v == 2 => {
            serde_json::from_str::<DecisionRecordV2>(envelope.entry_bytes())
                .ok()
                .map(|r| r.candle_close_time)
        }
        EntryKind::Decision => serde_json::from_str::<DecisionRecord>(envelope.entry_bytes())
            .ok()
            .map(|r| r.candle_close_time),
        EntryKind::Correction
        | EntryKind::RiskEvent
        | EntryKind::Execution
        | EntryKind::Approval
        | EntryKind::OperatorAction
        | EntryKind::AiSpendEvent
        | EntryKind::AiSpendSkip
        | EntryKind::Recovery => None,
    };
    Ok(ChainHead {
        count: envelope.seq,
        last_hash: envelope.hash,
        last_close,
        last_version: envelope.v,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::record::{
        Feed, Freshness, MarketSnapshot, Outcome, Superseded, Trigger, Versions, WarmUp,
    };
    use crate::clock::ManualClock;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use serde_json::Map;
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use time::Duration;
    use time::macros::datetime;

    fn record(ids: &SequenceIdGenerator, minutes: i64) -> DecisionRecord {
        let close = datetime!(2026-12-20 16:00:00 UTC) + Duration::minutes(minutes);
        DecisionRecord {
            record_id: ids.next_id(),
            instance_id: ids.next_id(),
            cycle_time: close + Duration::milliseconds(200),
            trigger: Trigger::Scheduled,
            candle_close_time: close,
            written_at: close + Duration::milliseconds(300),
            written_late: false,
            outcome: Outcome::NoAction,
            skip_reason: None,
            cycle_duration_ms: 100,
            snapshot: MarketSnapshot {
                pair: "BTC/USDT".into(),
                series: vec![],
                indicators: BTreeMap::new(),
                best_bid: None,
                best_ask: None,
                spread: None,
                recent_volume: None,
                freshness: Freshness {
                    stale: false,
                    reasons: vec![],
                    bid_ask_age_ms: None,
                },
                warm_up: WarmUp {
                    complete: true,
                    remaining: BTreeMap::new(),
                },
                trading_rules: BTreeMap::new(),
                clock_offset_ms: None,
                clock_flagged: false,
                feed: Feed::Live,
            },
            config: Map::new(),
            limits: Map::new(),
            versions: Versions::current("0.1.0"),
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        trail: PathBuf,
        checkpoint: PathBuf,
        clock: Arc<ManualClock>,
        ids: SequenceIdGenerator,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            Self {
                trail: dir.path().join("trail.jsonl"),
                checkpoint: dir.path().join("c.checkpoint.json"),
                dir,
                clock: Arc::new(ManualClock::new(datetime!(2026-12-20 16:00:00 UTC))),
                ids: SequenceIdGenerator::new(),
            }
        }

        fn open(&self) -> Result<TrailWriter, TrailError> {
            TrailWriter::open(&self.trail, &self.checkpoint, self.clock.clone())
        }

        fn lines(&self) -> Vec<String> {
            std::fs::read_to_string(&self.trail)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    #[test]
    fn creates_the_trail_owner_only_and_empty() {
        let f = Fixture::new();
        let w = f.open().unwrap();
        assert_eq!(
            std::fs::metadata(&f.trail).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::metadata(&f.trail).unwrap().len(), 0);
        assert_eq!(w.head(), &ChainHead::empty());
        assert_eq!(w.path(), f.trail);
    }

    #[test]
    fn a_second_writer_is_refused_naming_the_trail() {
        let f = Fixture::new();
        let _first = f.open().unwrap();
        let err = f.open().err().expect("second open must fail");
        assert!(matches!(err, TrailError::Locked { .. }));
        assert!(err.to_string().contains(&f.trail.display().to_string()));
        let app = err.into_app_error();
        assert_eq!(app.exit_code(), 1);
        assert!(app.render().contains(&f.trail.display().to_string()));
        assert!(app.render().contains("already being written"));
    }

    #[test]
    fn the_lock_is_released_when_the_writer_is_dropped() {
        let f = Fixture::new();
        drop(f.open().unwrap());
        assert!(f.open().is_ok());
    }

    #[test]
    fn appends_chain_entries_and_survive_a_drop() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        let a = w.append_decision(&record(&f.ids, 5)).unwrap();
        let b = w.append_decision(&record(&f.ids, 10)).unwrap();
        assert_eq!((a.seq, b.seq), (1, 2));
        drop(w);

        let lines = f.lines();
        assert_eq!(lines.len(), 2);
        let first = Envelope::parse(&lines[0]).unwrap();
        let second = Envelope::parse(&lines[1]).unwrap();
        assert_eq!(first.prev, GENESIS_PREV);
        assert_eq!(second.prev, first.hash);
        assert_eq!((first.seq, second.seq), (1, 2));
        assert!(first.hash_matches() && second.hash_matches());
        assert_eq!(second.hash, b.hash);
        assert!(std::fs::read(&f.trail).unwrap().ends_with(b"\n"));
    }

    #[test]
    fn each_append_replaces_the_checkpoint_after_the_trail() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        let a = w.append_decision(&record(&f.ids, 5)).unwrap();
        let cp = Checkpoint::read(&f.checkpoint).unwrap();
        assert_eq!(
            (cp.count, cp.last_hash.as_deref()),
            (1, Some(a.hash.as_str()))
        );
        let b = w.append_decision(&record(&f.ids, 10)).unwrap();
        let cp = Checkpoint::read(&f.checkpoint).unwrap();
        assert_eq!(
            (cp.count, cp.last_hash.as_deref()),
            (2, Some(b.hash.as_str()))
        );
    }

    #[test]
    fn reopening_continues_the_chain_from_the_tail() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        w.append_decision(&record(&f.ids, 5)).unwrap();
        let second = w.append_decision(&record(&f.ids, 10)).unwrap();
        drop(w);

        let mut w = f.open().unwrap();
        assert_eq!(w.head().count, 2);
        assert_eq!(w.head().last_hash, second.hash);
        assert_eq!(w.head().next_seq(), 3);
        let third = w.append_decision(&record(&f.ids, 15)).unwrap();
        assert_eq!(third.seq, 3);
        let lines = f.lines();
        assert_eq!(lines.len(), 3);
        assert_eq!(Envelope::parse(&lines[2]).unwrap().prev, second.hash);
    }

    #[test]
    fn reopening_remembers_the_newest_close_time() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        w.append_decision(&record(&f.ids, 10)).unwrap();
        drop(w);
        let mut w = f.open().unwrap();
        let err = w.append_decision(&record(&f.ids, 10)).unwrap_err();
        assert!(matches!(err, TrailError::Rejected(_)));
        assert!(!w.is_failed(), "a rejected record does not stop the writer");
        w.append_decision(&record(&f.ids, 15)).unwrap();
    }

    #[test]
    fn a_long_last_line_is_found_across_read_chunks() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        w.append_decision(&record(&f.ids, 5)).unwrap();
        let mut big = record(&f.ids, 10);
        big.snapshot.freshness.reasons = vec!["x".repeat(3 * TAIL_CHUNK as usize / 2)];
        let last = w.append_decision(&big).unwrap();
        drop(w);
        let w = f.open().unwrap();
        assert_eq!(w.head().count, 2);
        assert_eq!(w.head().last_hash, last.hash);
    }

    #[test]
    fn earlier_bytes_are_never_rewritten() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        w.append_decision(&record(&f.ids, 5)).unwrap();
        let before = std::fs::read(&f.trail).unwrap();
        w.append_decision(&record(&f.ids, 10)).unwrap();
        let after = std::fs::read(&f.trail).unwrap();
        assert_eq!(&after[..before.len()], &before[..]);
        assert!(after.len() > before.len());
    }

    #[test]
    fn reopening_a_trail_with_a_partial_last_line_quarantines_it_and_continues() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        let first = w.append_decision(&record(&f.ids, 5)).unwrap();
        drop(w);
        let torn = b"{\"v\":1,\"seq\":2";
        let mut file = OpenOptions::new().append(true).open(&f.trail).unwrap();
        file.write_all(torn).unwrap();
        drop(file);

        let mut w = f.open().unwrap();
        let q = w
            .quarantined()
            .expect("the torn tail was set aside")
            .clone();
        assert_eq!(std::fs::read(&q.quarantine_file).unwrap(), torn);
        assert_eq!(q.byte_len, torn.len() as u64);
        assert_eq!(
            std::fs::metadata(&q.quarantine_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        // The discard is recorded, chained to the last complete entry.
        assert_eq!(w.head().count, 2);
        let text = std::fs::read_to_string(&f.trail).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let recovery = Envelope::parse(lines[1]).unwrap();
        assert_eq!(recovery.kind, EntryKind::Recovery);
        assert_eq!(recovery.v, 10);
        assert_eq!(recovery.prev, first.hash);
        assert!(recovery.entry_bytes().contains("partial_record_discarded"));
        // And the next append chains to it.
        let entry = RecoveryEntry::new(
            f.ids.next_id(),
            f.ids.next_id(),
            f.clock.now(),
            RecoveryEvent::Superseded(Superseded {
                by: f.ids.next_id(),
            }),
        );
        let next = w.append_recovery(&entry).unwrap();
        assert_eq!(next.seq, 3);
        assert_eq!(w.head().last_hash, next.hash);
    }

    #[test]
    fn reopening_never_quarantines_a_complete_line_that_does_not_chain() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        w.append_decision(&record(&f.ids, 5)).unwrap();
        w.append_decision(&record(&f.ids, 10)).unwrap();
        drop(w);
        let text = std::fs::read_to_string(&f.trail).unwrap();
        let mut bytes = text.replacen("no_action", "skipped_", 1).into_bytes();
        bytes.extend_from_slice(b"{\"v\":1,\"seq\":3");
        std::fs::write(&f.trail, &bytes).unwrap();
        let err = f.open().err().expect("must refuse");
        assert!(matches!(err, TrailError::Unreadable { .. }), "{err}");
        assert_eq!(std::fs::read(&f.trail).unwrap(), bytes, "not truncated");
        let siblings = std::fs::read_dir(f.trail.parent().unwrap())
            .unwrap()
            .count();
        assert!(siblings <= 2, "no quarantine file was created");
    }

    #[test]
    fn reopening_refuses_an_altered_last_entry() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        w.append_decision(&record(&f.ids, 5)).unwrap();
        drop(w);
        let text = std::fs::read_to_string(&f.trail).unwrap();
        std::fs::write(&f.trail, text.replace("no_action", "skipped_")).unwrap();
        assert!(matches!(
            f.open().err().expect("must refuse"),
            TrailError::Unreadable { .. }
        ));
    }

    #[test]
    fn invalid_records_are_rejected_before_anything_is_written() {
        let f = Fixture::new();
        let mut w = f.open().unwrap();
        let mut bad = record(&f.ids, 5);
        bad.written_late = true;
        assert!(matches!(
            w.append_decision(&bad),
            Err(TrailError::Rejected(_))
        ));
        assert_eq!(std::fs::metadata(&f.trail).unwrap().len(), 0);
        assert!(!f.checkpoint.exists());
        assert!(!w.is_failed());
    }

    /// Fails on demand, recording what reached it.
    struct Probe {
        written: Arc<Mutex<Vec<u8>>>,
        fail_append: bool,
        fail_sync: bool,
    }

    impl TrailSink for Probe {
        fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
            if self.fail_append {
                return Err(io::Error::from(io::ErrorKind::StorageFull));
            }
            self.written.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }

        fn sync(&mut self) -> io::Result<()> {
            if self.fail_sync {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Ok(())
            }
        }
    }

    fn probe_writer(f: &Fixture, fail_append: bool, fail_sync: bool) -> TrailWriter {
        TrailWriter::with_sink(
            Box::new(Probe {
                written: Arc::default(),
                fail_append,
                fail_sync,
            }),
            &f.trail,
            &f.checkpoint,
            f.clock.clone(),
            ChainHead::empty(),
        )
    }

    #[test]
    fn a_sink_failure_stops_the_writer_and_leaves_the_checkpoint_alone() {
        for (fail_append, fail_sync) in [(true, false), (false, true)] {
            let f = Fixture::new();
            let mut w = probe_writer(&f, fail_append, fail_sync);
            let err = w.append_decision(&record(&f.ids, 5)).unwrap_err();
            assert!(matches!(err, TrailError::Io { .. }), "{err}");
            assert!(err.to_string().contains("could not be written"));
            assert!(err.to_string().contains(&f.trail.display().to_string()));
            assert!(w.is_failed());
            assert_eq!(w.head(), &ChainHead::empty(), "head must not advance");
            assert!(
                !f.checkpoint.exists(),
                "checkpoint only after a durable append"
            );
            let again = w.append_decision(&record(&f.ids, 10)).unwrap_err();
            assert!(matches!(again, TrailError::Poisoned { .. }));
        }
    }

    #[test]
    fn a_checkpoint_failure_stops_the_writer_after_the_trail_is_durable() {
        let f = Fixture::new();
        let written = Arc::new(Mutex::new(Vec::new()));
        let missing_dir = f.dir.path().join("no/such/dir/c.json");
        let mut w = TrailWriter::with_sink(
            Box::new(Probe {
                written: written.clone(),
                fail_append: false,
                fail_sync: false,
            }),
            &f.trail,
            &missing_dir,
            f.clock.clone(),
            ChainHead::empty(),
        );
        let err = w.append_decision(&record(&f.ids, 5)).unwrap_err();
        assert!(matches!(err, TrailError::Io { .. }));
        assert!(err.to_string().contains("c.json"));
        assert!(!written.lock().unwrap().is_empty(), "trail first");
        assert!(w.is_failed());
        assert!(matches!(
            w.append_decision(&record(&f.ids, 10)),
            Err(TrailError::Poisoned { .. })
        ));
    }
}
