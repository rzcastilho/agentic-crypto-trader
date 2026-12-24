//! The AI availability sidecar `records/<id>/ai_availability.json` (feature 008,
//! contracts/ai-availability.md §2), written for `status` and the dashboard. Owner-only and
//! replaced atomically, like `risk_state.json`.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::domain::state::InstanceState;
use crate::gateway::availability::{AiAvailability, FORMAT};
use crate::paths::write_private_file_atomic;

const FILE_NAME: &str = "ai_availability.json";

/// What a reader says of a file it cannot read.
pub const UNKNOWN_DETAIL: &str = "the availability file could not be read";

/// Where the sidecar of the Instance whose record store is `records_dir` lives.
pub fn file(records_dir: &Path) -> PathBuf {
    records_dir.join(FILE_NAME)
}

/// Replace the sidecar with `state`.
pub fn write(records_dir: &Path, state: &AiAvailability) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(state).map_err(io::Error::other)?;
    bytes.push(b'\n');
    write_private_file_atomic(&file(records_dir), &bytes)
}

/// The state on file, or `None` when there is no file. An unreadable file or one in an unknown
/// `format` is an error.
pub fn read(records_dir: &Path) -> io::Result<Option<AiAvailability>> {
    let bytes = match std::fs::read(file(records_dir)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let state: AiAvailability = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if state.format != FORMAT {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown format"));
    }
    Ok(Some(state))
}

/// What there is to report of an Instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reported {
    Known(AiAvailability),
    /// The file cannot be read: never taken as available. Readers alone produce this.
    Unknown,
}

impl Reported {
    /// The `ai_availability` object of `status --json` (§3).
    pub fn json(&self) -> Value {
        match self {
            Self::Known(state) => json!({
                "provider": state.provider,
                "available": state.available,
                "reason": state.reason,
                "detail": state.detail,
                "since": state.since,
            }),
            Self::Unknown => json!({
                "provider": null,
                "available": null,
                "reason": "unknown",
                "detail": UNKNOWN_DETAIL,
                "since": null,
            }),
        }
    }
}

/// `None` with no file, and for an Instance in a terminal state whatever the file says.
pub fn report(records_dir: &Path, instance: InstanceState) -> Option<Reported> {
    if instance.is_terminal() {
        return None;
    }
    match read(records_dir) {
        Ok(state) => state.map(Reported::Known),
        Err(_) => Some(Reported::Unknown),
    }
}
