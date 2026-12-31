//! Read-only trail verification: chain, checkpoint and live-writer findings (FR-013..FR-017,
//! research A3, A5, A6).
//!
//! The checkpoint is read first, then the trail is streamed one line at a time in constant
//! memory. The first finding stops the check. Nothing here creates, truncates or write-locks a
//! file (FR-016).

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use serde::Serialize;

use super::checkpoint::{Checkpoint, CheckpointError};
use super::envelope::{EntryKind, GENESIS_PREV};
use super::formats::{self, DecodeError};
use super::record::{
    ExecutionEvent, OrderOperation, OrderStatus, PartialRecordDiscarded, RecoveryEvent,
};
use crate::error::VerifyFailure;
use crate::ids::InstanceId;

/// Buffer for streaming the trail (research A19).
const READ_BUFFER: usize = 256 * 1024;

/// Entries between two progress callbacks.
const PROGRESS_EVERY: u64 = 1_024;

/// `VerificationReport.schema_version`.
pub const REPORT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    ContentAltered,
    EntryMissing,
    OutOfOrderOrInserted,
    TrailTruncated,
    BadCorrectionReference,
    UnreadableEntry,
    UnsupportedFormatVersion,
    InterruptedFinalWrite,
    TrailNotFound,
    CheckpointMissing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyResult {
    Pass,
    Fail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    CheckpointBehind,
    PermissionTightened,
    PermissionWarning,
    /// A torn final record was set aside and the trail continued (feature 014). Information, not
    /// a finding: the chain over what remained is intact.
    PartialRecordDiscarded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub kind: NoteKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub message: String,
}

/// The first thing that is wrong (data-model.md §6 `failure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub kind: FailureKind,
    /// 1-based line position in the trail; `None` when no entry is involved.
    pub position: Option<u64>,
    pub record_id: Option<String>,
    /// `written_at` of the entry, UTC RFC 3339 with `Z`.
    pub entry_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_entries: Option<u64>,
    pub message: String,
    /// The file a not-found or missing finding names; for display only.
    #[serde(skip)]
    pub path: Option<String>,
}

impl Failure {
    fn new(kind: FailureKind) -> Self {
        Self {
            kind,
            position: None,
            record_id: None,
            entry_time: None,
            format_version: None,
            expected_entries: None,
            message: String::new(),
            path: None,
        }
    }

    fn at(kind: FailureKind, position: u64, identity: (Option<String>, Option<String>)) -> Self {
        Self {
            position: Some(position),
            record_id: identity.0,
            entry_time: identity.1,
            ..Self::new(kind)
        }
    }

    /// The finding in the vocabulary of the error renderer, with the message filled in.
    fn finish(mut self) -> Self {
        if self.message.is_empty() {
            self.message = self.to_verify_failure().phrase();
        }
        self
    }

    /// What `error.rs` renders for the Operator.
    pub fn to_verify_failure(&self) -> VerifyFailure {
        let path = self.path.clone().unwrap_or_default();
        match self.kind {
            FailureKind::ContentAltered => VerifyFailure::ContentAltered,
            FailureKind::EntryMissing => VerifyFailure::EntryMissing,
            FailureKind::OutOfOrderOrInserted => VerifyFailure::OutOfOrderOrInserted,
            FailureKind::TrailTruncated => VerifyFailure::TrailTruncated {
                expected: self.expected_entries.unwrap_or(0),
                found: self.position.unwrap_or(1).saturating_sub(1),
            },
            FailureKind::BadCorrectionReference => VerifyFailure::BadCorrectionReference,
            FailureKind::UnreadableEntry => VerifyFailure::UnreadableEntry,
            FailureKind::UnsupportedFormatVersion => VerifyFailure::UnsupportedFormatVersion {
                version: self.format_version.unwrap_or(0),
            },
            FailureKind::InterruptedFinalWrite => VerifyFailure::InterruptedFinalWrite,
            FailureKind::TrailNotFound => VerifyFailure::TrailNotFound { path },
            FailureKind::CheckpointMissing => VerifyFailure::CheckpointMissing { path },
        }
    }
}

/// The result of one verification (data-model.md §6; contracts/verify-report.schema.json).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerificationReport {
    pub schema_version: u32,
    pub instance_id: String,
    pub result: VerifyResult,
    /// Entries that passed every check before the first finding.
    pub entries_checked: u64,
    /// How many of those were `approval` entries (feature 009). Not part of the JSON report: its
    /// schema is unchanged.
    #[serde(skip)]
    pub approval_entries: u64,
    /// How many were `operator_action` entries (feature 010). Not part of the JSON report.
    #[serde(skip)]
    pub operator_action_entries: u64,
    pub first_entry_at: Option<String>,
    pub last_entry_at: Option<String>,
    pub notes: Vec<Note>,
    pub failure: Option<Failure>,
}

impl VerificationReport {
    pub fn passed(&self) -> bool {
        self.result == VerifyResult::Pass
    }
}

/// Where an order stands, as far as the `execution` entries seen so far say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// `order_request(place)` seen.
    Requested,
    /// `order_update(open)` seen.
    Open,
    /// `order_update(unknown)` seen: the outcome could not be recorded.
    Unknown,
    /// `filled`, `cancelled` or `rejected` seen.
    Terminal,
}

/// Per-order ordering rule of contracts/trail-entries-v4.md: `order_request` < `order_update(open)`
/// < `fill`* < `order_update(filled|cancelled)`, a rejected order never opens, and nothing follows
/// a final status. Kept per client id while the trail streams past.
#[derive(Default)]
struct OrderOrdering {
    orders: HashMap<String, (Stage, u32)>,
}

impl OrderOrdering {
    /// `false` when `event` breaks the ordering.
    fn accept(&mut self, event: &ExecutionEvent) -> bool {
        match event {
            ExecutionEvent::OrderRequest(request) => {
                let id = &request.order.client_id;
                match request.operation {
                    OrderOperation::Place => self
                        .orders
                        .insert(id.clone(), (Stage::Requested, 0))
                        .is_none(),
                    OrderOperation::Cancel | OrderOperation::Replace => self
                        .orders
                        .get(id)
                        .is_some_and(|(stage, _)| *stage != Stage::Terminal),
                }
            }
            ExecutionEvent::OrderUpdate(update) => {
                let Some((stage, fills)) = self.orders.get_mut(&update.client_id) else {
                    return false;
                };
                let next = match (update.status, *stage) {
                    (OrderStatus::Open, Stage::Requested | Stage::Unknown) => Stage::Open,
                    (OrderStatus::PartiallyFilled, Stage::Open) if *fills > 0 => Stage::Open,
                    (OrderStatus::Filled, Stage::Open | Stage::Unknown) if *fills > 0 => {
                        Stage::Terminal
                    }
                    (OrderStatus::Cancelled, Stage::Open | Stage::Unknown) => Stage::Terminal,
                    (OrderStatus::Rejected, Stage::Requested | Stage::Unknown) => Stage::Terminal,
                    (OrderStatus::Unknown, Stage::Requested | Stage::Open) => Stage::Unknown,
                    _ => return false,
                };
                *stage = next;
                true
            }
            ExecutionEvent::Fill(fill) => match self.orders.get_mut(&fill.fill.client_id) {
                Some((Stage::Open | Stage::Unknown, fills)) => {
                    *fills += 1;
                    true
                }
                _ => false,
            },
            _ => true,
        }
    }
}

/// Whether another process holds the trail's writer lock: an unterminated last line is then an
/// append in progress, not a crash (research A6). Takes and drops a shared lock at once.
fn writer_is_live(file: &File) -> bool {
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(_)) => false,
    }
}

/// `record_id` of the entry at 1-based line `seq`, found by reading the trail from the start so
/// no per-entry index is kept (FR-017). `None` when the trail is shorter or the line has none.
pub fn record_id_at(trail: &Path, seq: u64) -> io::Result<Option<String>> {
    let mut reader = BufReader::with_capacity(READ_BUFFER, File::open(trail)?);
    let mut line = Vec::new();
    for _ in 0..seq {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    Ok(formats::peek_record_id(&line))
}

/// Verify the trail at `trail` against the checkpoint at `checkpoint`. Never writes. `progress`
/// is called now and then with the number of entries checked so far.
pub fn verify(
    instance_id: &InstanceId,
    trail: &Path,
    checkpoint: &Path,
    progress: Option<&mut dyn FnMut(u64)>,
) -> VerificationReport {
    let mut tally = Tally::default();
    let outcome = run(trail, checkpoint, &mut tally, progress);
    VerificationReport {
        schema_version: REPORT_SCHEMA_VERSION,
        instance_id: instance_id.to_string(),
        result: if outcome.is_ok() {
            VerifyResult::Pass
        } else {
            VerifyResult::Fail
        },
        entries_checked: tally.entries,
        approval_entries: tally.approvals,
        operator_action_entries: tally.operator_actions,
        first_entry_at: tally.first_at,
        last_entry_at: tally.last_at,
        notes: tally.notes,
        failure: outcome.err().map(|f| f.finish()),
    }
}

#[derive(Default)]
struct Tally {
    entries: u64,
    approvals: u64,
    operator_actions: u64,
    first_at: Option<String>,
    last_at: Option<String>,
    notes: Vec<Note>,
    /// The `recovery/partial_record_discarded` entries seen, to check against their files.
    discarded: Vec<PartialRecordDiscarded>,
}

/// The note for one `partial_record_discarded` entry: information when the quarantine file is
/// there with the recorded size, and a note saying so when it is not. Never a failure, because
/// the chain over what remained is intact either way.
fn quarantine_note(discarded: &PartialRecordDiscarded) -> Note {
    let file = Path::new(&discarded.quarantine_file);
    let message = match std::fs::metadata(file) {
        Ok(meta) if meta.len() == discarded.byte_len => format!(
            "a partly written final record of the {} was set aside ({} bytes) in {}; the earlier entries are intact",
            discarded.store.as_str(),
            discarded.byte_len,
            discarded.quarantine_file
        ),
        Ok(meta) => format!(
            "a partly written final record of the {} was set aside in {}, which now holds {} bytes where {} were recorded; the earlier entries are intact",
            discarded.store.as_str(),
            discarded.quarantine_file,
            meta.len(),
            discarded.byte_len
        ),
        Err(_) => format!(
            "a partly written final record of the {} ({} bytes) was set aside in {}, which cannot be found now; the earlier entries are intact",
            discarded.store.as_str(),
            discarded.byte_len,
            discarded.quarantine_file
        ),
    };
    Note {
        kind: NoteKind::PartialRecordDiscarded,
        entries: None,
        path: Some(discarded.quarantine_file.clone()),
        message,
    }
}

fn io_failure(path: &Path, e: &io::Error) -> Failure {
    let mut f = Failure::new(FailureKind::UnreadableEntry);
    f.path = Some(path.display().to_string());
    f.message = format!("the trail {} cannot be read: {e}", path.display());
    f
}

fn run(
    trail: &Path,
    checkpoint_path: &Path,
    tally: &mut Tally,
    mut progress: Option<&mut dyn FnMut(u64)>,
) -> Result<(), Box<Failure>> {
    // The checkpoint first: the writer appends to the trail before it replaces the checkpoint, so
    // a checkpoint read now never counts entries the trail below does not yet hold (A5).
    let checkpoint = Checkpoint::read(checkpoint_path);
    let file = match File::open(trail) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut f = Failure::new(FailureKind::TrailNotFound);
            f.path = Some(trail.display().to_string());
            return Err(Box::new(f));
        }
        Err(e) => return Err(Box::new(io_failure(trail, &e))),
    };
    let fingerprint = checkpoint.as_ref().ok();
    let mut reader = BufReader::with_capacity(READ_BUFFER, &file);
    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);
    let mut prev = GENESIS_PREV.to_owned();
    let mut newest_version = 0;
    let mut ordering = OrderOrdering::default();
    loop {
        buf.clear();
        let read = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| Box::new(io_failure(trail, &e)))?;
        if read == 0 {
            break;
        }
        let position = tally.entries + 1;
        if buf.last() != Some(&b'\n') {
            if writer_is_live(&file) {
                break;
            }
            return Err(Box::new(Failure::at(
                FailureKind::InterruptedFinalWrite,
                position,
                (None, None),
            )));
        }
        buf.pop();

        let envelope = match formats::decode_envelope(&buf) {
            Ok(envelope) => envelope,
            Err(DecodeError::Unsupported { version }) => {
                let mut f = Failure::at(
                    FailureKind::UnsupportedFormatVersion,
                    position,
                    (None, None),
                );
                f.format_version = Some(version);
                return Err(Box::new(f));
            }
            Err(DecodeError::Unreadable(_)) => {
                return Err(Box::new(Failure::at(
                    FailureKind::UnreadableEntry,
                    position,
                    (None, None),
                )));
            }
        };
        let identity = || formats::peek_identity(envelope.entry_bytes());
        if !envelope.hash_matches() {
            return Err(Box::new(Failure::at(
                FailureKind::ContentAltered,
                position,
                identity(),
            )));
        }
        if envelope.seq > position {
            return Err(Box::new(Failure::at(
                FailureKind::EntryMissing,
                position,
                identity(),
            )));
        }
        if envelope.seq < position || envelope.prev != prev {
            return Err(Box::new(Failure::at(
                FailureKind::OutOfOrderOrInserted,
                position,
                identity(),
            )));
        }
        // A trail moves forward through the formats, never back (contracts/trail-entry-v2.md).
        // A `risk_event`, `execution` or `approval` entry is always `v = 1` and may follow a newer decision.
        let versionless = matches!(
            envelope.kind,
            EntryKind::RiskEvent
                | EntryKind::Execution
                | EntryKind::Approval
                | EntryKind::OperatorAction
                | EntryKind::AiSpendEvent
                | EntryKind::AiSpendSkip
                | EntryKind::Recovery
        );
        if !versionless && envelope.v < newest_version {
            return Err(Box::new(Failure::at(
                FailureKind::OutOfOrderOrInserted,
                position,
                identity(),
            )));
        }
        if !versionless {
            newest_version = envelope.v;
        }
        let facts = formats::decode_entry(&envelope).map_err(|e| {
            // A body from a newer version (an `approval` entry) is a version problem, not damage.
            if let DecodeError::Unsupported { version } = e {
                let mut f =
                    Failure::at(FailureKind::UnsupportedFormatVersion, position, identity());
                f.format_version = Some(version);
                return Box::new(f);
            }
            Box::new(Failure::at(
                FailureKind::UnreadableEntry,
                position,
                identity(),
            ))
        })?;
        let known = (
            Some(facts.record_id.clone()),
            Some(facts.written_at.clone()),
        );
        if envelope.kind == EntryKind::Recovery
            && let Ok(entry) = formats::decode_recovery(&envelope)
            && let RecoveryEvent::PartialRecordDiscarded(discarded) = entry.event
        {
            tally.discarded.push(discarded);
        }
        if envelope.kind == EntryKind::Execution {
            let entry = formats::decode_execution(&envelope).map_err(|_| {
                Box::new(Failure::at(
                    FailureKind::UnreadableEntry,
                    position,
                    known.clone(),
                ))
            })?;
            if !ordering.accept(&entry.event) {
                return Err(Box::new(Failure::at(
                    FailureKind::OutOfOrderOrInserted,
                    position,
                    known,
                )));
            }
        }
        if let Some((corrects_seq, corrects_record_id)) = &facts.corrects {
            let target = if *corrects_seq < envelope.seq {
                record_id_at(trail, *corrects_seq).map_err(|e| Box::new(io_failure(trail, &e)))?
            } else {
                None
            };
            if target.as_deref() != Some(corrects_record_id.as_str()) {
                return Err(Box::new(Failure::at(
                    FailureKind::BadCorrectionReference,
                    position,
                    known,
                )));
            }
        }
        if let Some(cp) = fingerprint
            && cp.count == envelope.seq
            && cp.last_hash.as_deref() != Some(envelope.hash.as_str())
        {
            return Err(Box::new(Failure::at(
                FailureKind::ContentAltered,
                position,
                known,
            )));
        }

        tally.entries = position;
        if envelope.kind == EntryKind::Approval {
            tally.approvals += 1;
        }
        if envelope.kind == EntryKind::OperatorAction {
            tally.operator_actions += 1;
        }
        tally
            .first_at
            .get_or_insert_with(|| facts.written_at.clone());
        tally.last_at = Some(facts.written_at);
        prev = envelope.hash;
        if position.is_multiple_of(PROGRESS_EVERY)
            && let Some(report) = progress.as_deref_mut()
        {
            report(position);
        }
    }

    let discarded = std::mem::take(&mut tally.discarded);
    tally.notes.extend(discarded.iter().map(quarantine_note));
    match checkpoint {
        Ok(cp) if cp.count > tally.entries => {
            let mut f = Failure::at(FailureKind::TrailTruncated, tally.entries + 1, (None, None));
            f.expected_entries = Some(cp.count);
            Err(Box::new(f))
        }
        Ok(cp) => {
            if cp.count < tally.entries {
                let behind = tally.entries - cp.count;
                tally.notes.push(Note {
                    kind: NoteKind::CheckpointBehind,
                    entries: Some(behind),
                    path: None,
                    message: format!(
                        "checkpoint behind trail by {behind} {} (an append was in progress)",
                        if behind == 1 { "entry" } else { "entries" }
                    ),
                });
            }
            Ok(())
        }
        Err(CheckpointError::Missing) if tally.entries == 0 => Ok(()),
        Err(error) => {
            let mut f = Failure::new(FailureKind::CheckpointMissing);
            f.path = Some(checkpoint_path.display().to_string());
            f.message = match error {
                CheckpointError::Missing => String::new(),
                other => format!("{other}"),
            };
            Err(Box::new(f))
        }
    }
}

// ---- the account log (feature 013, contracts/account-store.md) ----

/// SHA-256 (lower-case hex) of one account-log line without its newline: the `prev` of the next.
pub fn line_hash(line: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    Sha256::digest(line.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// What is wrong with the account log, first finding only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountLogFailure {
    /// A line is not a valid entry.
    Unreadable,
    /// A line was written by a newer format version.
    NewerFormat { version: u32 },
    /// An entry is missing, inserted or out of order (`seq` is not the previous plus one).
    SequenceGap,
    /// The previous-entry hash does not match: content altered.
    ChainBroken,
    /// The last line was only partly written.
    PartialFinalLine,
}

impl AccountLogFailure {
    pub fn phrase(&self) -> String {
        match self {
            Self::Unreadable => "entry cannot be read".into(),
            Self::NewerFormat { version } => format!(
                "written by a newer account-log format (v{version}) that this version cannot read - this is not tampering"
            ),
            Self::SequenceGap => "an entry is missing or out of order (sequence gap)".into(),
            Self::ChainBroken => "content altered (hash chain broken)".into(),
            Self::PartialFinalLine => "final entry was only partly written (probable crash)".into(),
        }
    }
}

/// The result of checking the account log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountLogReport {
    /// Entries that passed every check before the first finding.
    pub entries_checked: u64,
    /// 1-based line of the first finding.
    pub failure: Option<(u64, AccountLogFailure)>,
}

/// Check the chain and sequence of the account log at `path`, read-only. A missing file is an
/// empty log that passes.
pub fn verify_account_log(path: &Path) -> io::Result<AccountLogReport> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(AccountLogReport {
                entries_checked: 0,
                failure: None,
            });
        }
        Err(e) => return Err(e),
    };
    let mut reader = BufReader::with_capacity(READ_BUFFER, file);
    let mut prev = GENESIS_PREV.to_owned();
    let mut checked = 0u64;
    let mut raw = String::new();
    loop {
        raw.clear();
        if reader.read_line(&mut raw)? == 0 {
            break;
        }
        let number = checked + 1;
        let fail = |f| {
            Ok(AccountLogReport {
                entries_checked: checked,
                failure: Some((number, f)),
            })
        };
        let Some(line) = raw.strip_suffix('\n') else {
            return fail(AccountLogFailure::PartialFinalLine);
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            return fail(AccountLogFailure::Unreadable);
        };
        let version = value["v"].as_u64().unwrap_or(0);
        if version > 1 {
            return fail(AccountLogFailure::NewerFormat {
                version: u32::try_from(version).unwrap_or(u32::MAX),
            });
        }
        if version < 1 || value["prev"].as_str().is_none() || value["kind"].as_str().is_none() {
            return fail(AccountLogFailure::Unreadable);
        }
        if value["seq"].as_u64() != Some(number) {
            return fail(AccountLogFailure::SequenceGap);
        }
        if value["prev"].as_str() != Some(prev.as_str()) {
            return fail(AccountLogFailure::ChainBroken);
        }
        prev = line_hash(line);
        checked += 1;
    }
    Ok(AccountLogReport {
        entries_checked: checked,
        failure: None,
    })
}
