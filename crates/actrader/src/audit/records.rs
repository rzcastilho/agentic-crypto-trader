//! Read-only index over an Instance's trail (feature 007, data-model.md §8), shared by
//! `record show` and the dashboard. One pass records where each Decision Record and each
//! `execution` entry sits; a record is decoded on demand from its byte offset. A running Instance
//! extends the index incrementally from `scanned_to`. The trail is only ever opened for reading.

use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::envelope::EntryKind;
use super::formats::{decode_decision_v4, decode_envelope, decode_execution};
use super::record::{DecisionRecordV4, ExecutionEntry};
use crate::ids::InstanceId;

/// Where one Decision Record sits in the trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordEntry {
    pub seq: u64,
    /// Byte offset of the entry's line.
    pub offset: u64,
    /// The cycle the record belongs to (the record's own id: a Decision Record is its cycle).
    pub cycle_id: Uuid,
    /// The stored format version (`Envelope.v`).
    pub kind_version: u32,
}

/// Why a record cannot be read from the trail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordsError {
    /// The text is not a record identifier.
    InvalidId(String),
    /// The trail holds no Decision Record with this id.
    UnknownRecord(InstanceId),
    /// The Instance has no Decision Record yet.
    NoRecords,
    /// The trail file cannot be read, or the entry at an indexed offset no longer decodes.
    Unreadable { path: PathBuf, cause: String },
}

impl fmt::Display for RecordsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(text) => write!(f, "\"{text}\" is not a record identifier"),
            Self::UnknownRecord(id) => write!(f, "the trail has no decision record {id}"),
            Self::NoRecords => f.write_str("the trail has no decision records yet"),
            Self::Unreadable { path, cause } => {
                write!(f, "cannot read {}: {cause}", path.display())
            }
        }
    }
}

impl std::error::Error for RecordsError {}

/// One Decision Record with the `execution` entries of its cycle.
#[derive(Debug, Clone)]
pub struct LoadedRecord {
    pub seq: u64,
    pub format: u32,
    pub record: DecisionRecordV4,
    pub execution: Vec<ExecutionEntry>,
}

#[derive(Debug, Clone)]
pub struct RecordIndex {
    path: PathBuf,
    by_record: HashMap<InstanceId, RecordEntry>,
    by_cycle: HashMap<Uuid, InstanceId>,
    /// Offsets of the `execution` entries per cycle, in trail order.
    executions: HashMap<Uuid, Vec<u64>>,
    /// The last Decision Record in the trail.
    latest: Option<RecordEntry>,
    scanned_to: u64,
}

impl RecordIndex {
    /// An index over the trail at `path`, scanned to its end. A missing file is an empty index.
    pub fn build(path: &Path) -> Result<Self, RecordsError> {
        let mut index = Self {
            path: path.to_owned(),
            by_record: HashMap::new(),
            by_cycle: HashMap::new(),
            executions: HashMap::new(),
            latest: None,
            scanned_to: 0,
        };
        index.extend()?;
        Ok(index)
    }

    /// Read only the bytes appended since the last scan; returns how many Decision Records were
    /// added. A trailing line that does not decode yet (a write in progress) is left for the next
    /// call.
    pub fn extend(&mut self) -> Result<usize, RecordsError> {
        let unreadable = |cause: &dyn fmt::Display| RecordsError::Unreadable {
            path: self.path.clone(),
            cause: cause.to_string(),
        };
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(unreadable(&e)),
        };
        file.seek(SeekFrom::Start(self.scanned_to))
            .map_err(|e| unreadable(&e))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail).map_err(|e| unreadable(&e))?;
        let mut added = 0;
        let mut at = 0;
        while at < tail.len() {
            let (line, terminated) = match tail[at..].iter().position(|b| *b == b'\n') {
                Some(end) => (&tail[at..at + end], true),
                None => (&tail[at..], false),
            };
            let offset = self.scanned_to + at as u64;
            let envelope = decode_envelope(line);
            if !terminated && envelope.is_err() {
                break;
            }
            at += line.len() + usize::from(terminated);
            let Ok(envelope) = envelope else { continue };
            match envelope.kind {
                EntryKind::Execution => {
                    if let Ok(entry) = decode_execution(&envelope)
                        && let Some(cycle) = entry.cycle_id
                    {
                        self.executions.entry(cycle).or_default().push(offset);
                    }
                }
                EntryKind::Decision => {
                    let Ok(record) = decode_decision_v4(&envelope) else {
                        continue;
                    };
                    let id = record.base.base.record_id;
                    let entry = RecordEntry {
                        seq: envelope.seq,
                        offset,
                        cycle_id: *id.as_uuid(),
                        kind_version: envelope.v,
                    };
                    self.by_record.entry(id).or_insert(entry);
                    self.by_cycle.entry(entry.cycle_id).or_insert(id);
                    self.latest = Some(entry);
                    added += 1;
                }
                _ => {}
            }
        }
        self.scanned_to += at as u64;
        Ok(added)
    }

    /// `text` as a record identifier.
    pub fn parse_id(text: &str) -> Result<InstanceId, RecordsError> {
        text.parse()
            .map_err(|_| RecordsError::InvalidId(text.to_owned()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Byte offset the next [`extend`](Self::extend) starts from.
    pub fn scanned_to(&self) -> u64 {
        self.scanned_to
    }

    pub fn len(&self) -> usize {
        self.by_record.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_record.is_empty()
    }

    /// Id of the last Decision Record, if any.
    pub fn latest(&self) -> Option<InstanceId> {
        self.latest
            .and_then(|e| self.by_cycle.get(&e.cycle_id))
            .copied()
    }

    pub fn get(&self, id: &InstanceId) -> Result<&RecordEntry, RecordsError> {
        self.by_record
            .get(id)
            .ok_or(RecordsError::UnknownRecord(*id))
    }

    /// The record of a cycle, when it has been written.
    pub fn record_of_cycle(&self, cycle_id: &Uuid) -> Option<InstanceId> {
        self.by_cycle.get(cycle_id).copied()
    }

    /// Whether the trail holds an `execution` entry of this cycle: the cycle ran, whether or not
    /// its Decision Record is written yet.
    pub fn knows_cycle(&self, cycle_id: &Uuid) -> bool {
        self.executions.contains_key(cycle_id)
    }

    /// Decode record `wanted` (the first with that id) or, with `None`, the last one in the
    /// trail, with the `execution` entries of its cycle.
    pub fn load(&self, wanted: Option<&InstanceId>) -> Result<LoadedRecord, RecordsError> {
        let entry = match wanted {
            Some(id) => *self.get(id)?,
            None => self.latest.ok_or(RecordsError::NoRecords)?,
        };
        let mut file = self.open()?;
        let (envelope, _) = self.read_at(&mut file, entry.offset)?;
        let record = decode_decision_v4(&envelope).map_err(|e| self.unreadable(&e))?;
        let mut execution = Vec::new();
        for offset in self.executions.get(&entry.cycle_id).into_iter().flatten() {
            let (envelope, _) = self.read_at(&mut file, *offset)?;
            execution.push(decode_execution(&envelope).map_err(|e| self.unreadable(&e))?);
        }
        Ok(LoadedRecord {
            seq: envelope.seq,
            format: envelope.v,
            record,
            execution,
        })
    }

    fn open(&self) -> Result<File, RecordsError> {
        File::open(&self.path).map_err(|e| self.unreadable(&e))
    }

    fn read_at(
        &self,
        file: &mut File,
        offset: u64,
    ) -> Result<(super::envelope::Envelope, usize), RecordsError> {
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| self.unreadable(&e))?;
        let mut line = Vec::new();
        BufReader::new(&*file)
            .read_until(b'\n', &mut line)
            .map_err(|e| self.unreadable(&e))?;
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        let envelope = decode_envelope(&line).map_err(|e| self.unreadable(&e))?;
        Ok((envelope, line.len()))
    }

    fn unreadable(&self, cause: &dyn fmt::Display) -> RecordsError {
        RecordsError::Unreadable {
            path: self.path.clone(),
            cause: cause.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audit/trail-v1-v2-v3-v4/trail.jsonl")
    }

    fn id(text: &str) -> InstanceId {
        text.parse().unwrap()
    }

    fn lines() -> Vec<String> {
        std::fs::read_to_string(fixture())
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn the_index_covers_every_format_and_the_execution_entries() {
        let index = RecordIndex::build(&fixture()).unwrap();
        // 12 decisions (v1 x4, v2 x5, v3, v4, v4); seq 10 and 11 share one record id.
        assert_eq!(index.len(), 11);
        let first = index
            .get(&id("018bcfe5-6801-7000-8000-000000000000"))
            .unwrap();
        assert_eq!((first.seq, first.offset, first.kind_version), (1, 0, 1));
        let shared = id("018bcfe5-6832-7000-8000-000000000000");
        let entry = index.get(&shared).unwrap();
        assert_eq!((entry.seq, entry.kind_version), (10, 3));
        assert_eq!(index.record_of_cycle(&entry.cycle_id), Some(shared));
        let latest = id("018bcfe5-6847-7000-8000-000000000000");
        assert_eq!(index.latest(), Some(latest));
        assert_eq!(index.get(&latest).unwrap().seq, 32);
        assert_eq!(
            index.scanned_to(),
            std::fs::metadata(fixture()).unwrap().len()
        );

        let loaded = index.load(Some(&shared)).unwrap();
        assert_eq!((loaded.seq, loaded.format), (10, 3));
        assert_eq!(loaded.execution.len(), 20);
        assert!(
            loaded
                .execution
                .iter()
                .all(|e| e.cycle_id == Some(entry.cycle_id))
        );
        let last = index.load(None).unwrap();
        assert_eq!((last.seq, last.format), (32, 4));
        assert!(last.execution.is_empty());
    }

    #[test]
    fn extending_reads_only_the_new_bytes_and_waits_for_a_whole_line() {
        let all = lines();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trail.jsonl");
        let write = |range: std::ops::Range<usize>, partial: Option<usize>| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap();
            for line in &all[range] {
                writeln!(file, "{line}").unwrap();
            }
            if let Some(cut) = partial {
                write!(file, "{}", &all[31][..cut]).unwrap();
            }
        };
        write(0..4, None);
        let mut index = RecordIndex::build(&path).unwrap();
        assert_eq!(
            (index.len(), index.scanned_to()),
            (4, std::fs::metadata(&path).unwrap().len())
        );
        let before = index.scanned_to();

        write(4..31, Some(40));
        let added = index.extend().unwrap();
        assert_eq!(added, 7);
        assert_eq!(index.len(), 10, "seq 10 and 11 share one record id");
        assert!(index.scanned_to() > before);
        let after_whole_lines = index.scanned_to();
        assert_eq!(index.extend().unwrap(), 0, "a partial line is not consumed");
        assert_eq!(index.scanned_to(), after_whole_lines);
        assert_eq!(
            index.latest(),
            Some(id("018bcfe5-6832-7000-8000-000000000000"))
        );

        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(file, "{}", &all[31][40..]).unwrap();
        assert_eq!(index.extend().unwrap(), 1);
        assert_eq!(
            index.latest(),
            Some(id("018bcfe5-6847-7000-8000-000000000000"))
        );
        assert_eq!(index.load(None).unwrap().seq, 32);
    }

    #[test]
    fn reading_never_writes_creates_or_changes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trail.jsonl");
        std::fs::copy(fixture(), &path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).unwrap();
        let mut index = RecordIndex::build(&path).unwrap();
        index.load(None).unwrap();
        index.extend().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);

        let missing = dir.path().join("absent.jsonl");
        let empty = RecordIndex::build(&missing).unwrap();
        assert!(empty.is_empty() && empty.latest().is_none());
        assert!(!missing.exists(), "a missing trail is not created");
        assert_eq!(empty.load(None).unwrap_err(), RecordsError::NoRecords);
    }

    #[test]
    fn invalid_and_unknown_ids_are_typed_errors() {
        assert_eq!(
            RecordIndex::parse_id("nope").unwrap_err(),
            RecordsError::InvalidId("nope".to_owned())
        );
        assert!(RecordIndex::parse_id("018bcfe5-6801-7000-8000-000000000000").is_ok());
        let index = RecordIndex::build(&fixture()).unwrap();
        let unknown = id("018bcfe5-ffff-7000-8000-000000000000");
        assert_eq!(
            index.load(Some(&unknown)).unwrap_err(),
            RecordsError::UnknownRecord(unknown)
        );
        assert_eq!(
            index.get(&unknown).unwrap_err(),
            RecordsError::UnknownRecord(unknown)
        );
    }
}
