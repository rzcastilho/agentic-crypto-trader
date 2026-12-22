//! Warnings the running Instance raises for the Operator, kept in a sidecar `warnings.json` beside
//! the trail so `status` can show them without touching the trail (data-model.md §12).
//!
//! The file is owner-only and replaced atomically. It is reset when the Instance starts: the count
//! is "since start", and the latest attempt is the one `status` names.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::agents::roles::AgentRole;
use crate::paths::write_private_file_atomic;

const FILE_NAME: &str = "warnings.json";

/// The newest ignored control attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatestAttempt {
    /// UTC RFC 3339 with `Z`.
    pub at: String,
    pub role: AgentRole,
    /// The attempt as `key = value`.
    pub attempt: String,
    /// The Decision Record of the cycle it happened in.
    pub cycle_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoredControlAttempts {
    pub count: u64,
    pub latest: Option<LatestAttempt>,
}

/// The `agent_warnings` object of `status --json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWarnings {
    pub ignored_control_attempts: IgnoredControlAttempts,
}

/// Where the sidecar of the Instance whose record store is `records_dir` lives.
pub fn file(records_dir: &Path) -> PathBuf {
    records_dir.join(FILE_NAME)
}

fn write(records_dir: &Path, warnings: &AgentWarnings) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(warnings).map_err(io::Error::other)?;
    bytes.push(b'\n');
    write_private_file_atomic(&file(records_dir), &bytes)
}

/// Start counting from zero: called when the Instance starts.
pub fn reset(records_dir: &Path) -> io::Result<()> {
    write(records_dir, &AgentWarnings::default())
}

/// The warnings on file; none when the file is missing or unreadable.
pub fn read(records_dir: &Path) -> AgentWarnings {
    std::fs::read(file(records_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Count one more ignored control attempt and make it the latest.
pub fn record_attempt(records_dir: &Path, latest: LatestAttempt) -> io::Result<()> {
    let mut warnings = read(records_dir);
    warnings.ignored_control_attempts.count += 1;
    warnings.ignored_control_attempts.latest = Some(latest);
    write(records_dir, &warnings)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn attempt(n: u32) -> LatestAttempt {
        LatestAttempt {
            at: "2026-12-20T19:05:03Z".to_owned(),
            role: AgentRole::Strategist,
            attempt: format!("risk_per_trade = \"0.{n}\""),
            cycle_id: format!("cycle-{n}"),
        }
    }

    #[test]
    fn a_missing_file_reads_as_no_warnings() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), AgentWarnings::default());
    }

    #[test]
    fn attempts_count_up_and_the_latest_wins_until_a_reset() {
        let dir = tempfile::tempdir().unwrap();
        record_attempt(dir.path(), attempt(1)).unwrap();
        record_attempt(dir.path(), attempt(2)).unwrap();
        let warnings = read(dir.path());
        assert_eq!(warnings.ignored_control_attempts.count, 2);
        assert_eq!(warnings.ignored_control_attempts.latest, Some(attempt(2)));
        reset(dir.path()).unwrap();
        assert_eq!(read(dir.path()), AgentWarnings::default());
    }

    #[test]
    fn the_sidecar_is_owner_only_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        record_attempt(dir.path(), attempt(1)).unwrap();
        let mode = std::fs::metadata(file(dir.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("warnings.json")]);
    }
}
