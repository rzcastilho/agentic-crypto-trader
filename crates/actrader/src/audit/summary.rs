//! The cheap audit summary `status` shows: entry count and last entry from the trail's tail plus
//! the checkpoint, never a full verification (research A18).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::Serialize;

use super::checkpoint::Checkpoint;
use super::envelope::Envelope;
use super::formats;
use super::oplog;
use super::perms;
use super::warnings::{self, AgentWarnings};
use crate::ids::InstanceId;
use crate::paths::Paths;

/// How far back from the end of the trail the last complete line is searched.
const TAIL_WINDOW: u64 = 64 * 1024;

/// Where the checkpoint stands against the trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointState {
    Ok,
    /// The trail holds more entries than the checkpoint counts (an append in progress).
    Behind,
    /// The checkpoint counts more entries than the trail holds: run `actrader verify`.
    Ahead,
    /// The checkpoint is absent or unreadable.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckpointView {
    pub state: CheckpointState,
    /// Entries the two disagree by; `0` unless behind or ahead.
    pub behind_by: u64,
}

/// The `audit` object of `status --json` (contracts/cli.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditSummary {
    pub entries: u64,
    /// `written_at` of the last complete entry, UTC RFC 3339 with `Z`.
    pub last_entry_at: Option<String>,
    pub checkpoint: CheckpointView,
    pub location: String,
    /// Operational-log write failures, as the running Instance published them beside the log.
    pub oplog_write_failures: u64,
    #[serde(serialize_with = "paths_only")]
    pub permission_warnings: Vec<perms::PermissionWarning>,
    /// Shown as the top-level `agent_warnings` of `status --json`, not inside `audit`.
    #[serde(skip)]
    pub agent_warnings: AgentWarnings,
}

fn paths_only<S: serde::Serializer>(
    warnings: &[perms::PermissionWarning],
    s: S,
) -> Result<S::Ok, S::Error> {
    s.collect_seq(warnings.iter().map(|w| w.path.display().to_string()))
}

/// The last complete line of the trail, read backwards at most [`TAIL_WINDOW`] bytes: its `seq`
/// and `written_at`. `None` for an empty trail or one whose last line cannot be read.
fn tail(trail: &Path) -> std::io::Result<Option<(u64, Option<String>)>> {
    let mut file = File::open(trail)?;
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(Some((0, None)));
    }
    let start = len.saturating_sub(TAIL_WINDOW);
    file.seek(SeekFrom::Start(start))?;
    let mut window = Vec::new();
    file.take(TAIL_WINDOW).read_to_end(&mut window)?;
    let Some(end) = window.iter().rposition(|b| *b == b'\n') else {
        return Ok(None);
    };
    let body = &window[..end];
    let line_start = match body.iter().rposition(|b| *b == b'\n') {
        Some(i) => i + 1,
        None if start == 0 => 0,
        None => return Ok(None),
    };
    let Ok(text) = std::str::from_utf8(&body[line_start..]) else {
        return Ok(None);
    };
    Ok(Envelope::parse(text).ok().map(|e| {
        let at = formats::peek_identity(e.entry_bytes()).1;
        (e.seq, at)
    }))
}

/// The audit summary of Instance `id`, or `None` when it has no record store. Warns about, and
/// tightens, store paths other users could reach (FR-036).
pub fn summarise(paths: &Paths, id: &InstanceId) -> Option<AuditSummary> {
    let records = paths.records_dir(id);
    if !records.is_dir() {
        return None;
    }
    let mut permission_warnings = perms::inspect(&records);
    permission_warnings.extend(perms::inspect_path(&paths.checkpoint_file(id)));

    let checkpoint = Checkpoint::read(&paths.checkpoint_file(id));
    let (entries, last_entry_at) = match tail(&paths.trail_file(id)) {
        Ok(Some((seq, at))) => (seq, at),
        Ok(None) => (checkpoint.as_ref().map_or(0, |c| c.count), None),
        Err(_) => (0, None),
    };
    let checkpoint = match checkpoint {
        Err(_) => CheckpointView {
            state: CheckpointState::Missing,
            behind_by: 0,
        },
        Ok(cp) if cp.count == entries => CheckpointView {
            state: CheckpointState::Ok,
            behind_by: 0,
        },
        Ok(cp) if cp.count < entries => CheckpointView {
            state: CheckpointState::Behind,
            behind_by: entries - cp.count,
        },
        Ok(cp) => CheckpointView {
            state: CheckpointState::Ahead,
            behind_by: cp.count - entries,
        },
    };
    Some(AuditSummary {
        entries,
        last_entry_at,
        checkpoint,
        location: records.display().to_string(),
        oplog_write_failures: oplog::published_failures(&paths.oplog_file(id)),
        permission_warnings,
        agent_warnings: warnings::read(&records),
    })
}
