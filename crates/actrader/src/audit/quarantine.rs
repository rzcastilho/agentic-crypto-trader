//! Quarantine of a torn final record (feature 014, research R7, FR-009): one helper shared by the
//! trail, the venue log and the liveness log.
//!
//! A crash in the middle of an append leaves an unterminated fragment after the last complete
//! line. That fragment was never a record, so it is set aside rather than edited: its exact bytes
//! are copied to `<file>.quarantine-<UTC compact ts>` (owner-only, fsynced) and only then is the
//! store cut back to the last complete line. Every complete line is chain-verified first; a
//! complete line that does not chain, wherever it sits, is damage, never a torn write, and
//! nothing is quarantined or truncated (FR-021: the caller halts as
//! `Unreconciled{integrity_failed}`).

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::envelope::GENESIS_PREV;
use super::formats;
use crate::paths::create_new_private_file;

/// Chain-verification buffer, as the verifier's (research A19).
const READ_BUFFER: usize = 256 * 1024;

/// Which store held the torn record (data-model.md §10 `Quarantined Partial Record.store`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Store {
    Trail,
    Venue,
    Liveness,
}

impl Store {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trail => "trail",
            Self::Venue => "venue",
            Self::Liveness => "liveness",
        }
    }
}

/// The last complete, chain-verified record (data-model.md §10
/// `Quarantined Partial Record.last_valid_record_id|seq`): a record id where the store's lines
/// carry one, otherwise the sequence number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastValid {
    RecordId(String),
    Seq(u64),
}

/// What was set aside, as `recovery/partial_record_discarded` reports it (data-model.md §10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quarantined {
    /// `Quarantined Partial Record.store`.
    pub store: Store,
    /// `Quarantined Partial Record.quarantine_file`: where the exact torn bytes now are.
    pub quarantine_file: PathBuf,
    /// `Quarantined Partial Record.byte_len`: how many bytes were set aside.
    pub byte_len: u64,
    /// `Quarantined Partial Record.last_valid_record_id|seq`; `None` when the store holds no
    /// complete record.
    pub last_valid: Option<LastValid>,
}

#[derive(Debug)]
pub enum QuarantineError {
    /// A complete line does not chain (FR-021). The store was left untouched.
    IntegrityFailed {
        path: PathBuf,
        /// 1-based line position.
        line: u64,
        reason: String,
    },
    /// The store or the quarantine file could not be read or written.
    Io { path: PathBuf, source: io::Error },
}

impl QuarantineError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }
}

impl std::fmt::Display for QuarantineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IntegrityFailed { path, line, reason } => write!(
                f,
                "line {line} of {} does not chain: {reason}",
                path.display()
            ),
            Self::Io { path, source } => {
                write!(f, "{} could not be quarantined: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for QuarantineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::IntegrityFailed { .. } => None,
        }
    }
}

/// Check one complete line (without its newline) against the chain so far. `position` is the
/// 1-based line number; the closure keeps whatever chain state it needs. `Err` carries the
/// reason the line does not chain.
pub type LineCheck<'a> = dyn FnMut(u64, &[u8]) -> Result<LastValid, String> + 'a;

/// The chain rule of the trail (`record-formats.md` "Trail"): the line decodes, its hash matches,
/// its `seq` is its position and its `prev` is the hash before it.
pub fn trail_line_check() -> impl FnMut(u64, &[u8]) -> Result<LastValid, String> {
    let mut prev = GENESIS_PREV.to_owned();
    move |position, line| {
        let envelope = formats::decode_envelope(line).map_err(|e| e.to_string())?;
        if !envelope.hash_matches() {
            return Err("its content does not match its hash".to_owned());
        }
        if envelope.seq != position {
            return Err(format!(
                "its seq is {} but it is entry {position}",
                envelope.seq
            ));
        }
        if envelope.prev != prev {
            return Err("its prev is not the hash of the entry before it".to_owned());
        }
        prev = envelope.hash.clone();
        Ok(formats::peek_record_id(line).map_or(LastValid::Seq(envelope.seq), LastValid::RecordId))
    }
}

/// Set aside the torn tail of the store at `path`, if it has one.
///
/// Every newline-terminated line is first passed to `check`; the first one it rejects ends the
/// call with [`QuarantineError::IntegrityFailed`] and nothing is written or truncated. When the
/// file ends in an unterminated fragment after the last verified line, the fragment's bytes are
/// copied unchanged to `<path>.quarantine-<ts>` (mode 0600, fsynced) and the store is then cut
/// back to the last complete line. `Ok(None)` means there was no torn tail and nothing changed.
///
/// The caller holds the store's writer lock: this reads and truncates through its own handle.
pub fn quarantine_torn_tail(
    path: &Path,
    store: Store,
    now: OffsetDateTime,
    check: &mut LineCheck<'_>,
) -> Result<Option<Quarantined>, QuarantineError> {
    let file = File::open(path).map_err(|e| QuarantineError::io(path, e))?;
    let mut reader = BufReader::with_capacity(READ_BUFFER, file);
    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);
    let mut consumed: u64 = 0;
    let mut lines: u64 = 0;
    let mut last_valid = None;
    let torn = loop {
        buf.clear();
        let read = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| QuarantineError::io(path, e))?;
        if read == 0 {
            break None;
        }
        if buf.last() != Some(&b'\n') {
            break Some(std::mem::take(&mut buf));
        }
        lines += 1;
        buf.pop();
        match check(lines, &buf) {
            Ok(valid) => last_valid = Some(valid),
            Err(reason) => {
                return Err(QuarantineError::IntegrityFailed {
                    path: path.to_owned(),
                    line: lines,
                    reason,
                });
            }
        }
        consumed += read as u64;
    };
    let Some(fragment) = torn else {
        return Ok(None);
    };

    let quarantine_file = write_quarantine_file(path, now, &fragment)?;
    let store_file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| QuarantineError::io(path, e))?;
    store_file
        .set_len(consumed)
        .and_then(|()| store_file.sync_all())
        .map_err(|e| QuarantineError::io(path, e))?;
    Ok(Some(Quarantined {
        store,
        quarantine_file,
        byte_len: fragment.len() as u64,
        last_valid,
    }))
}

/// `<path>.quarantine-<YYYYMMDDTHHMMSSZ>`, with `-2`, `-3`... when that name is taken; the file
/// is created owner-only, holds exactly `bytes` and is fsynced (with its directory) before return.
fn write_quarantine_file(
    path: &Path,
    now: OffsetDateTime,
    bytes: &[u8],
) -> Result<PathBuf, QuarantineError> {
    let utc = now.to_offset(time::UtcOffset::UTC);
    let stamp = format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        utc.year(),
        u8::from(utc.month()),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    );
    let mut base = path.as_os_str().to_owned();
    base.push(format!(".quarantine-{stamp}"));
    let mut attempt = 1u32;
    let (target, mut file) = loop {
        let mut name = base.clone();
        if attempt > 1 {
            name.push(format!("-{attempt}"));
        }
        let target = PathBuf::from(name);
        match create_new_private_file(&target) {
            Ok(file) => break (target, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
            Err(e) => return Err(QuarantineError::io(&target, e)),
        }
    };
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| QuarantineError::io(&target, e))?;
    if let Some(dir) = target.parent()
        && let Ok(dir) = File::open(dir)
    {
        // Best effort: the file's own bytes are already durable.
        let _ = dir.sync_all();
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::envelope::{EntryKind, Envelope};
    use std::os::unix::fs::PermissionsExt;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-12-30 18:05:09 UTC);

    /// `n` chained trail lines of an opaque `risk_event`-kind body (the chain is all that is read).
    fn chain(n: u64) -> String {
        let mut prev = GENESIS_PREV.to_owned();
        let mut out = String::new();
        for seq in 1..=n {
            let body = format!(r#"{{"record_id":"r{seq}"}}"#);
            let e = Envelope::seal(1, seq, EntryKind::RiskEvent, &prev, body).unwrap();
            prev = e.hash.clone();
            out.push_str(&e.to_line());
        }
        out
    }

    fn write(dir: &Path, text: &[u8]) -> PathBuf {
        let path = dir.join("trail.jsonl");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn run(path: &Path) -> Result<Option<Quarantined>, QuarantineError> {
        quarantine_torn_tail(path, Store::Trail, NOW, &mut trail_line_check())
    }

    #[test]
    fn a_clean_store_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let text = chain(3);
        let path = write(dir.path(), text.as_bytes());
        assert!(run(&path).unwrap().is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_torn_tail_is_copied_unchanged_then_cut_off() {
        let dir = tempfile::tempdir().unwrap();
        let good = chain(2);
        let torn = b"{\"v\":1,\"seq\":3,\"ki\xff";
        let mut bytes = good.clone().into_bytes();
        bytes.extend_from_slice(torn);
        let path = write(dir.path(), &bytes);

        let q = run(&path).unwrap().expect("a torn tail");
        assert_eq!(q.store, Store::Trail);
        assert_eq!(q.byte_len, torn.len() as u64);
        assert_eq!(q.last_valid, Some(LastValid::RecordId("r2".into())));
        assert_eq!(
            q.quarantine_file.file_name().unwrap(),
            "trail.jsonl.quarantine-20261230T180509Z"
        );
        assert_eq!(std::fs::read(&q.quarantine_file).unwrap(), torn);
        let mode = std::fs::metadata(&q.quarantine_file)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), good);
    }

    #[test]
    fn a_store_with_only_a_fragment_has_no_last_valid_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), b"{\"v\":1");
        let q = run(&path).unwrap().unwrap();
        assert_eq!(q.last_valid, None);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    }

    #[test]
    fn a_taken_quarantine_name_gets_a_numeric_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = chain(1).into_bytes();
        bytes.extend_from_slice(b"{\"v\"");
        let path = write(dir.path(), &bytes);
        let first = run(&path).unwrap().unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"seq\"")
            .unwrap();
        let second = run(&path).unwrap().unwrap();
        assert_ne!(first.quarantine_file, second.quarantine_file);
        assert!(second.quarantine_file.to_string_lossy().ends_with("Z-2"));
        assert_eq!(std::fs::read(&first.quarantine_file).unwrap(), b"{\"v\"");
        assert_eq!(std::fs::read(&second.quarantine_file).unwrap(), b"{\"seq\"");
    }

    #[test]
    fn a_complete_line_that_does_not_chain_is_never_quarantined() {
        // Middle of the store, then the final complete line; each with and without a torn tail.
        for damaged_line in [2usize, 3] {
            for tail in [&b""[..], b"{\"v\":1,\"seq\""] {
                let dir = tempfile::tempdir().unwrap();
                let mut lines: Vec<String> = chain(3).lines().map(str::to_owned).collect();
                lines[damaged_line - 1] =
                    lines[damaged_line - 1].replacen(r#""record_id":"r"#, r#""record_id":"x"#, 1);
                let mut bytes = (lines.join("\n") + "\n").into_bytes();
                bytes.extend_from_slice(tail);
                let path = write(dir.path(), &bytes);

                let err = run(&path).unwrap_err();
                match err {
                    QuarantineError::IntegrityFailed { line, .. } => {
                        assert_eq!(line, damaged_line as u64);
                    }
                    other => panic!("{other}"),
                }
                assert_eq!(std::fs::read(&path).unwrap(), bytes, "store untouched");
                assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn a_wrong_prev_or_seq_is_an_integrity_failure() {
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<String> = chain(3).lines().map(str::to_owned).collect();
        // Line 2 removed: line 3 carries seq 3 at position 2.
        let text = format!("{}\n{}\n", lines[0], lines[2]);
        let path = write(dir.path(), text.as_bytes());
        assert!(matches!(
            run(&path),
            Err(QuarantineError::IntegrityFailed { line: 2, .. })
        ));
    }

    #[test]
    fn the_check_is_the_callers_so_other_stores_can_chain_their_own_way() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("venue.jsonl");
        std::fs::write(&path, b"a\nb\nc").unwrap();
        let mut seen = Vec::new();
        let q = quarantine_torn_tail(&path, Store::Venue, NOW, &mut |n, line: &[u8]| {
            seen.push(line.to_vec());
            Ok(LastValid::Seq(n))
        })
        .unwrap()
        .unwrap();
        assert_eq!(seen, [b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(q.store, Store::Venue);
        assert_eq!(q.last_valid, Some(LastValid::Seq(2)));
        assert_eq!(std::fs::read(&path).unwrap(), b"a\nb\n");
        assert_eq!(std::fs::read(&q.quarantine_file).unwrap(), b"c");
    }
}
