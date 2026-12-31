//! Liveness log writer, tail reader and gap detector (research R3, R4).
//!
//! One append-only, hash-chained line per 15 s tick and per state change, in daily segments
//! `<YYYY-MM-DD>.jsonl`. The first line of a segment chains to the last hash of the segment
//! before it, so the whole log is one chain; only the tail is read on the hot path.

use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::envelope::GENESIS_PREV;
use crate::clock::{format_rfc3339, parse_rfc3339};
use crate::domain::state::InstanceState;
use crate::paths;

/// The liveness log format written by this version (data-model.md section 2).
pub const LIVENESS_FORMAT: u32 = 1;

/// Domain separator of the chain hash, so a liveness line never hashes like a trail line.
const DOMAIN: &str = "actrader-liveness";

/// How far back the tail reader looks first; one line is about 250 bytes.
const TAIL_CHUNK: u64 = 1024;

/// Why a liveness line was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivenessKind {
    /// The 15 s heartbeat.
    Tick,
    /// The Instance changed state.
    StateChange,
}

impl LivenessKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Tick => "tick",
            Self::StateChange => "state_change",
        }
    }
}

/// One line of the liveness log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub v: u32,
    /// 1 for the first line ever written; continues across segments.
    pub seq: u64,
    /// Wall time, RFC 3339 UTC. Never earlier than the line before it.
    pub at: String,
    /// The monotonic reading, in milliseconds since the process's clock origin.
    pub mono_ms: u64,
    /// Changes at every process start, so a restart can be told from a gap.
    pub run_id: Uuid,
    pub state: InstanceState,
    pub kind: LivenessKind,
    /// The previous line's `hash`, or [`GENESIS_PREV`] for the first line.
    pub prev: String,
    pub hash: String,
}

impl Line {
    /// The hash this line's fields should carry.
    fn recompute_hash(&self) -> String {
        compute_hash(
            self.v,
            self.seq,
            &self.at,
            self.mono_ms,
            self.run_id,
            self.state,
            self.kind,
            &self.prev,
        )
    }

    /// The line's wall time.
    pub fn at_time(&self) -> io::Result<OffsetDateTime> {
        parse_rfc3339(&self.at).map_err(|e| invalid(format!("liveness `at` {:?}: {e}", self.at)))
    }
}

/// `SHA256("actrader-liveness\n" ‖ v ‖ "\n" ‖ seq ‖ "\n" ‖ at ‖ "\n" ‖ mono_ms ‖ "\n" ‖ run_id ‖
/// "\n" ‖ state ‖ "\n" ‖ kind ‖ "\n" ‖ prev)`, lower-case hex.
#[expect(clippy::too_many_arguments, reason = "one argument per hashed field")]
fn compute_hash(
    v: u32,
    seq: u64,
    at: &str,
    mono_ms: u64,
    run_id: Uuid,
    state: InstanceState,
    kind: LivenessKind,
    prev: &str,
) -> String {
    use std::fmt::Write as _;
    let mut digest = Sha256::new();
    for part in [
        DOMAIN,
        &v.to_string(),
        &seq.to_string(),
        at,
        &mono_ms.to_string(),
        &run_id.to_string(),
        state.as_str(),
        kind.as_str(),
    ] {
        digest.update(part.as_bytes());
        digest.update(b"\n");
    }
    digest.update(prev.as_bytes());
    digest
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// The segment files of `dir`, oldest first. An absent directory has none.
fn segments(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let is_segment = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".jsonl"))
            .is_some_and(|stem| {
                time::Date::parse(
                    stem,
                    &time::macros::format_description!("[year]-[month]-[day]"),
                )
                .is_ok()
            });
        if is_segment {
            found.push(path);
        }
    }
    // `YYYY-MM-DD` sorts as the date does.
    found.sort();
    Ok(found)
}

/// What the end of one segment holds.
struct TailRead {
    /// The last newline-terminated line, without its newline.
    line: Option<Vec<u8>>,
    /// Bytes after the last newline: a record that was being written when the process died.
    torn: bool,
}

/// Read the last complete line of `file` from its end, in chunks, never the whole file.
fn read_tail_line(file: &mut File) -> io::Result<TailRead> {
    let len = file.metadata()?.len();
    let mut want = TAIL_CHUNK;
    loop {
        let start = len.saturating_sub(want);
        file.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::with_capacity(usize::try_from(len - start).unwrap_or(0));
        file.take(len - start).read_to_end(&mut buf)?;

        let Some(end) = buf.iter().rposition(|&b| b == b'\n') else {
            if start == 0 {
                return Ok(TailRead {
                    line: None,
                    torn: !buf.is_empty(),
                });
            }
            want *= 2;
            continue;
        };
        let torn = end + 1 < buf.len();
        match buf[..end].iter().rposition(|&b| b == b'\n') {
            Some(before) => {
                return Ok(TailRead {
                    line: Some(buf[before + 1..end].to_vec()),
                    torn,
                });
            }
            None if start == 0 => {
                return Ok(TailRead {
                    line: Some(buf[..end].to_vec()),
                    torn,
                });
            }
            None => want *= 2,
        }
    }
}

/// Decode one stored line and check its own hash.
fn parse_line(bytes: &[u8]) -> io::Result<Line> {
    let line: Line = serde_json::from_slice(bytes)
        .map_err(|e| invalid(format!("liveness line cannot be read: {e}")))?;
    if line.v != LIVENESS_FORMAT {
        return Err(invalid(format!(
            "liveness line format {} is not supported (this version reads {LIVENESS_FORMAT})",
            line.v
        )));
    }
    if line.hash != line.recompute_hash() {
        return Err(invalid(format!(
            "liveness line {} does not match its hash",
            line.seq
        )));
    }
    Ok(line)
}

/// The newest tail of the log in `dir`: the last complete line of the newest segment that has
/// one, and whether that segment ends in a torn fragment. Reads at most a few hundred bytes.
fn newest(dir: &Path) -> io::Result<(Option<Line>, bool)> {
    for path in segments(dir)?.into_iter().rev() {
        let mut file = File::open(&path)?;
        let tail = read_tail_line(&mut file)?;
        if let Some(bytes) = tail.line {
            return Ok((Some(parse_line(&bytes)?), tail.torn));
        }
        if tail.torn {
            return Ok((None, true));
        }
    }
    Ok((None, false))
}

/// The newest liveness line in `dir` (`records/<id>/liveness`), or `None` for an Instance that
/// never wrote one. An unterminated final fragment is ignored here (the writer refuses it); a
/// line that does not match its own hash is an error.
pub fn read_tail(dir: &Path) -> io::Result<Option<Line>> {
    newest(dir).map(|(line, _)| line)
}

/// Where an Instance's last sign of life came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivenessSource {
    /// The liveness log's newest line.
    Log,
    /// `Record.last_liveness_at`, for an Instance whose log is missing.
    RecordMirror,
    /// The time of the trail's last entry, for an Instance from before this feature.
    LastTrailEntry,
}

/// The last time an Instance is known to have been alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastLiveness {
    pub at: OffsetDateTime,
    pub source: LivenessSource,
}

/// The last liveness time: the log's newest line, else `Record.last_liveness_at`, else the
/// trail's last entry time (`trail_last_entry` is only called when the first two are absent).
pub fn last_liveness(
    dir: &Path,
    record_last_liveness_at: Option<&str>,
    trail_last_entry: impl FnOnce() -> Option<OffsetDateTime>,
) -> io::Result<Option<LastLiveness>> {
    if let Some(line) = read_tail(dir)? {
        return Ok(Some(LastLiveness {
            at: line.at_time()?,
            source: LivenessSource::Log,
        }));
    }
    if let Some(text) = record_last_liveness_at {
        let at = parse_rfc3339(text)
            .map_err(|e| invalid(format!("Record.last_liveness_at {text:?}: {e}")))?;
        return Ok(Some(LastLiveness {
            at,
            source: LivenessSource::RecordMirror,
        }));
    }
    Ok(trail_last_entry().map(|at| LastLiveness {
        at,
        source: LivenessSource::LastTrailEntry,
    }))
}

/// The longest wall-clock step between two ticks that is still a running process (research R4):
/// two ticks are 15 s apart, so anything past twice that is a stall of the whole process.
pub const GAP_AFTER: time::Duration = time::Duration::seconds(30);

/// What one tick of the [`LivenessMonitor`] saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// Time passed the way it should have.
    Steady,
    /// The process did not run, or the wall clock jumped ahead of the monotonic one, for longer
    /// than [`GAP_AFTER`]: an offline period from the previous check to now, reason
    /// `asleep_or_suspended` (FR-017).
    Gap {
        since: OffsetDateTime,
        until: OffsetDateTime,
    },
    /// The wall clock is behind the last liveness time: the offline period cannot be measured, so
    /// the state is unsure (`clock_backwards`), not an offline period.
    ClockBackwards {
        last: OffsetDateTime,
        now: OffsetDateTime,
    },
}

/// The pure gap detector the liveness task drives on every tick (research R4): it holds the last
/// wall and monotonic readings and compares them with the new ones.
#[derive(Debug, Clone, Copy)]
pub struct LivenessMonitor {
    wall: OffsetDateTime,
    mono_ms: u64,
}

impl LivenessMonitor {
    /// A monitor whose previous check was at `wall` / `mono_ms`.
    pub fn new(wall: OffsetDateTime, mono_ms: u64) -> Self {
        Self { wall, mono_ms }
    }

    /// Compare the readings now with those at the previous tick, then remember them. A gap is a
    /// wall step past [`GAP_AFTER`], or a wall step that exceeds the monotonic step by more than
    /// that (the machine slept while the monotonic clock stood still).
    pub fn tick(&mut self, now: OffsetDateTime, mono_ms: u64) -> Observation {
        let (last, last_mono) = (self.wall, self.mono_ms);
        self.wall = now;
        self.mono_ms = mono_ms;
        if now < last {
            return Observation::ClockBackwards { last, now };
        }
        let dw = now - last;
        let dm = time::Duration::milliseconds(
            i64::try_from(mono_ms.saturating_sub(last_mono)).unwrap_or(i64::MAX),
        );
        if dw > GAP_AFTER || dw - dm > GAP_AFTER {
            Observation::Gap {
                since: last,
                until: now,
            }
        } else {
            Observation::Steady
        }
    }
}

/// Appends liveness lines to the log in one directory.
#[derive(Debug)]
pub struct LivenessLog {
    dir: PathBuf,
    run_id: Uuid,
    /// `(seq, hash, at)` of the last line written or found.
    last: Option<(u64, String, OffsetDateTime)>,
}

impl LivenessLog {
    /// Open the log in `dir` for a process run, resuming the chain from the newest line. An
    /// unterminated final fragment is refused: it must be quarantined before anything is
    /// appended after it.
    pub fn open(dir: &Path, run_id: Uuid) -> io::Result<Self> {
        let (tail, torn) = newest(dir)?;
        if torn {
            return Err(invalid(format!(
                "{} ends in a partial record; quarantine it before appending",
                dir.display()
            )));
        }
        let last = match tail {
            Some(line) => {
                let at = line.at_time()?;
                Some((line.seq, line.hash, at))
            }
            None => None,
        };
        Ok(Self {
            dir: dir.to_owned(),
            run_id,
            last,
        })
    }

    /// The time of the newest line, if any.
    pub fn last_at(&self) -> Option<OffsetDateTime> {
        self.last.as_ref().map(|(_, _, at)| *at)
    }

    /// Append one line and `sync_data` it. `at` is raised to the previous line's time if it is
    /// earlier (a wall clock that went backwards never makes the log go backwards); the line
    /// lands in the segment of its UTC day.
    pub fn append(
        &mut self,
        kind: LivenessKind,
        state: InstanceState,
        at: OffsetDateTime,
        mono_ms: u64,
    ) -> io::Result<Line> {
        let at = at.to_offset(time::UtcOffset::UTC);
        let at = self.last_at().map_or(at, |last| at.max(last));
        let (seq, prev) = match &self.last {
            Some((seq, hash, _)) => (seq + 1, hash.clone()),
            None => (1, GENESIS_PREV.to_owned()),
        };
        let text = format_rfc3339(at);
        let mut line = Line {
            v: LIVENESS_FORMAT,
            seq,
            at: text,
            mono_ms,
            run_id: self.run_id,
            state,
            kind,
            prev,
            hash: String::new(),
        };
        line.hash = line.recompute_hash();

        paths::create_private_dir_all(&self.dir)?;
        let mut bytes = serde_json::to_vec(&line).map_err(io::Error::other)?;
        bytes.push(b'\n');
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.dir.join(format!("{}.jsonl", at.date())))?;
        file.write_all(&bytes)?;
        file.sync_data()?;

        // The stored text is what was hashed; compare times on what a reader will parse back.
        self.last = Some((seq, line.hash.clone(), line.at_time()?));
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

    fn run() -> Uuid {
        Uuid::from_u128(1)
    }

    fn log_in(dir: &Path) -> LivenessLog {
        LivenessLog::open(dir, run()).unwrap()
    }

    fn tick(log: &mut LivenessLog, at: OffsetDateTime) -> Line {
        log.append(LivenessKind::Tick, InstanceState::Running, at, 0)
            .unwrap()
    }

    #[test]
    fn the_first_line_chains_to_genesis_and_each_line_to_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = log_in(dir.path());
        let a = tick(&mut log, T0);
        let b = log
            .append(
                LivenessKind::StateChange,
                InstanceState::Halted,
                T0 + time::Duration::seconds(15),
                15_000,
            )
            .unwrap();
        assert_eq!((a.seq, a.prev.as_str()), (1, GENESIS_PREV));
        assert_eq!((b.seq, b.prev.as_str()), (2, a.hash.as_str()));
        assert_eq!(
            (b.kind, b.state, b.mono_ms),
            (LivenessKind::StateChange, InstanceState::Halted, 15_000)
        );
        assert_eq!(a.hash, a.recompute_hash());
        assert_ne!(a.hash, b.hash);
        assert_eq!(a.v, LIVENESS_FORMAT);
    }

    #[test]
    fn a_new_day_starts_a_segment_chained_to_the_last_hash_of_the_previous_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = log_in(dir.path());
        let last_of_day = tick(&mut log, datetime!(2026-12-20 23:59:50 UTC));
        let first_of_next = tick(&mut log, datetime!(2026-12-21 00:00:05 UTC));
        let names: Vec<_> = segments(dir.path())
            .unwrap()
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["2026-12-20.jsonl", "2026-12-21.jsonl"]);
        assert_eq!(first_of_next.prev, last_of_day.hash);
        assert_eq!(
            first_of_next.seq, 2,
            "the sequence continues across segments"
        );
        let next = std::fs::read_to_string(dir.path().join("2026-12-21.jsonl")).unwrap();
        assert_eq!(next.lines().count(), 1);
    }

    #[test]
    fn at_never_goes_backwards_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = log_in(dir.path());
        let first = tick(&mut log, T0);
        let behind = tick(&mut log, T0 - time::Duration::hours(2));
        assert_eq!(behind.at, first.at);
        let later = tick(&mut log, T0 + time::Duration::seconds(30));
        assert_eq!(later.at_time().unwrap(), T0 + time::Duration::seconds(30));
        // A clock set back across midnight still lands in the newest segment.
        let _ = tick(&mut log, T0 - time::Duration::days(3));
        assert_eq!(segments(dir.path()).unwrap().len(), 1);
    }

    #[test]
    fn the_tail_is_the_newest_line_and_an_absent_log_has_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_tail(&dir.path().join("missing")).unwrap(), None);
        assert_eq!(read_tail(dir.path()).unwrap(), None);
        let mut log = log_in(dir.path());
        for i in 0..400 {
            tick(&mut log, T0 + time::Duration::seconds(15 * i));
        }
        let newest = tick(&mut log, T0 + time::Duration::hours(2));
        assert_eq!(read_tail(dir.path()).unwrap(), Some(newest));
    }

    #[test]
    fn the_tail_of_a_one_line_segment_and_of_an_empty_newest_segment_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = log_in(dir.path());
        let only = tick(&mut log, T0);
        assert_eq!(read_tail(dir.path()).unwrap(), Some(only.clone()));
        // A newer segment that was created and never written to falls back to the one before.
        std::fs::write(dir.path().join("2026-12-21.jsonl"), b"").unwrap();
        assert_eq!(read_tail(dir.path()).unwrap(), Some(only));
    }

    #[test]
    fn reopening_resumes_the_chain_with_a_new_run_id() {
        let dir = tempfile::tempdir().unwrap();
        let first = tick(&mut log_in(dir.path()), T0);
        let mut again = LivenessLog::open(dir.path(), Uuid::from_u128(2)).unwrap();
        assert_eq!(again.last_at(), Some(T0));
        let next = tick(&mut again, T0 + time::Duration::seconds(15));
        assert_eq!((next.seq, next.prev), (2, first.hash));
        assert_eq!(next.run_id, Uuid::from_u128(2));
        assert_ne!(next.run_id, first.run_id);
    }

    #[test]
    fn a_line_that_does_not_match_its_hash_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = log_in(dir.path());
        tick(&mut log, T0);
        let path = dir.path().join("2026-12-20.jsonl");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("12:00:00", "13:00:00")).unwrap();
        let error = read_tail(dir.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(LivenessLog::open(dir.path(), run()).is_err());
    }

    #[test]
    fn a_torn_final_fragment_is_ignored_by_the_reader_and_refused_by_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = log_in(dir.path());
        let kept = tick(&mut log, T0);
        let path = dir.path().join("2026-12-20.jsonl");
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{\"v\":1,\"seq\":2,\"at\":\"2026-1")
            .unwrap();
        assert_eq!(read_tail(dir.path()).unwrap(), Some(kept));
        let error = LivenessLog::open(dir.path(), run()).unwrap_err();
        assert!(error.to_string().contains("partial record"), "{error}");
    }

    #[test]
    fn files_are_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let log_dir = dir.path().join("liveness");
        let mut log = log_in(&log_dir);
        tick(&mut log, T0);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&log_dir), 0o700);
        assert_eq!(mode(&log_dir.join("2026-12-20.jsonl")), 0o600);
    }

    #[test]
    fn the_last_liveness_falls_back_from_the_log_to_the_record_to_the_trail() {
        let dir = tempfile::tempdir().unwrap();
        let trail = || Some(datetime!(2026-12-19 08:00:00 UTC));

        let from_trail = last_liveness(dir.path(), None, trail).unwrap().unwrap();
        assert_eq!(from_trail.source, LivenessSource::LastTrailEntry);
        assert_eq!(from_trail.at, datetime!(2026-12-19 08:00:00 UTC));

        let from_record = last_liveness(dir.path(), Some("2026-12-20T11:00:00Z"), || {
            panic!("the trail is not read when the record has the time")
        })
        .unwrap()
        .unwrap();
        assert_eq!(from_record.source, LivenessSource::RecordMirror);
        assert_eq!(from_record.at, datetime!(2026-12-20 11:00:00 UTC));

        let mut log = log_in(dir.path());
        tick(&mut log, T0);
        let from_log = last_liveness(dir.path(), Some("2026-12-20T11:00:00Z"), || {
            panic!("the trail is not read when the log has the time")
        })
        .unwrap()
        .unwrap();
        assert_eq!((from_log.source, from_log.at), (LivenessSource::Log, T0));

        let empty = tempfile::tempdir().unwrap();
        assert_eq!(last_liveness(empty.path(), None, || None).unwrap(), None);
    }

    #[test]
    fn the_monitor_is_steady_at_the_tick_period_and_sees_a_gap_past_thirty_seconds() {
        let mut monitor = LivenessMonitor::new(T0, 0);
        let s = time::Duration::seconds;
        assert_eq!(monitor.tick(T0 + s(15), 15_000), Observation::Steady);
        assert_eq!(monitor.tick(T0 + s(45), 45_000), Observation::Steady);
        assert_eq!(
            monitor.tick(T0 + s(76), 76_000),
            Observation::Gap {
                since: T0 + s(45),
                until: T0 + s(76)
            }
        );
        // The check after the gap measures from the gap's end.
        assert_eq!(monitor.tick(T0 + s(91), 91_000), Observation::Steady);
    }

    #[test]
    fn a_wall_step_the_monotonic_clock_did_not_take_is_a_gap() {
        // Slept for ten minutes: the wall clock moved 615 s, the monotonic one 15 s.
        let mut monitor = LivenessMonitor::new(T0, 0);
        let s = time::Duration::seconds;
        assert_eq!(
            monitor.tick(T0 + s(600), 15_000),
            Observation::Gap {
                since: T0,
                until: T0 + s(600)
            }
        );
        // A small disagreement between the clocks is not.
        let mut monitor = LivenessMonitor::new(T0, 0);
        assert_eq!(monitor.tick(T0 + s(20), 15_000), Observation::Steady);
    }

    #[test]
    fn a_wall_clock_behind_the_last_check_is_unsure_not_an_offline_period() {
        let mut monitor = LivenessMonitor::new(T0, 0);
        let behind = T0 - time::Duration::hours(1);
        assert_eq!(
            monitor.tick(behind, 15_000),
            Observation::ClockBackwards {
                last: T0,
                now: behind
            }
        );
        // Reported once: the next tick measures from the new reading.
        assert_eq!(
            monitor.tick(behind + time::Duration::seconds(15), 30_000),
            Observation::Steady
        );
    }
}
