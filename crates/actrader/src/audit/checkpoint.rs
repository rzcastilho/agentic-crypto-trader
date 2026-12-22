//! Trail checkpoint: entry count and last hash, replaced atomically (data-model.md §5).

use std::fmt;
use std::fs::File;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::clock::Clock;
use crate::paths::write_private_file_atomic;

/// `Checkpoint.schema_version` in this feature.
pub const CHECKPOINT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub schema_version: u32,
    /// Entries durably appended.
    pub count: u64,
    /// `hash` of entry `count`; `None` exactly when `count` is 0.
    pub last_hash: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug)]
pub enum CheckpointError {
    /// The file does not exist.
    Missing,
    /// The file exists but is not a valid checkpoint.
    Invalid(String),
    Io(io::Error),
}

impl fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("the checkpoint file does not exist"),
            Self::Invalid(why) => write!(f, "the checkpoint file is not valid: {why}"),
            Self::Io(e) => write!(f, "the checkpoint file cannot be read: {e}"),
        }
    }
}

impl std::error::Error for CheckpointError {}

impl Checkpoint {
    /// Write the checkpoint of an empty trail (`count` 0, no hash). Done when the record store is
    /// created, before the Starting record.
    pub fn create_empty(path: &Path, clock: &dyn Clock) -> io::Result<Self> {
        Self::write(path, 0, None, clock)
    }

    /// Atomically replace the checkpoint after entry `count` (with hash `last_hash`) is durable.
    pub fn replace(
        path: &Path,
        count: u64,
        last_hash: &str,
        clock: &dyn Clock,
    ) -> io::Result<Self> {
        Self::write(path, count, Some(last_hash.to_owned()), clock)
    }

    fn write(
        path: &Path,
        count: u64,
        last_hash: Option<String>,
        clock: &dyn Clock,
    ) -> io::Result<Self> {
        let checkpoint = Self {
            schema_version: CHECKPOINT_SCHEMA_VERSION,
            count,
            last_hash,
            updated_at: clock.now(),
        };
        checkpoint
            .validate()
            .map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why))?;
        let mut bytes = serde_json::to_vec(&checkpoint)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        bytes.push(b'\n');
        write_private_file_atomic(path, &bytes)?;
        sync_parent_dir(path)?;
        Ok(checkpoint)
    }

    pub fn read(path: &Path) -> Result<Self, CheckpointError> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(CheckpointError::Missing),
            Err(e) => return Err(CheckpointError::Io(e)),
        };
        let checkpoint: Self =
            serde_json::from_slice(&bytes).map_err(|e| CheckpointError::Invalid(e.to_string()))?;
        checkpoint.validate().map_err(CheckpointError::Invalid)?;
        Ok(checkpoint)
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema_version != CHECKPOINT_SCHEMA_VERSION {
            return Err(format!(
                "schema_version {} is not supported (expected {CHECKPOINT_SCHEMA_VERSION})",
                self.schema_version
            ));
        }
        match (&self.last_hash, self.count) {
            (None, 0) => Ok(()),
            (None, _) => Err("last_hash is missing although count is above 0".into()),
            (Some(_), 0) => Err("last_hash must be null when count is 0".into()),
            (Some(hash), _) => {
                if hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                {
                    Ok(())
                } else {
                    Err("last_hash must be 64 lower-case hex digits".into())
                }
            }
        }
    }
}

/// Make the rename durable: flush the directory entry.
fn sync_parent_dir(path: &Path) -> io::Result<()> {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => File::open(dir)?.sync_all(),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use std::os::unix::fs::PermissionsExt;
    use time::macros::datetime;

    const HASH: &str = "669b77c9f047909b62f2b60e3b2710798f2ae3697f8290866f2caeb9db8970f1";

    fn clock() -> ManualClock {
        ManualClock::new(datetime!(2026-12-20 16:05:00 UTC))
    }

    fn mode_of(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn create_empty_writes_count_zero_with_no_hash_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.checkpoint.json");
        let made = Checkpoint::create_empty(&path, &clock()).unwrap();
        assert_eq!(made.count, 0);
        assert_eq!(made.last_hash, None);
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(Checkpoint::read(&path).unwrap(), made);
    }

    #[test]
    fn stored_json_has_exactly_the_contract_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.json");
        Checkpoint::replace(&path, 3, HASH, &clock()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n'));
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let object = value.as_object().unwrap();
        let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["count", "last_hash", "schema_version", "updated_at"]);
        assert_eq!(object["schema_version"], 1);
        assert_eq!(object["count"], 3);
        assert_eq!(object["last_hash"], HASH);
        assert_eq!(object["updated_at"], "2026-12-20T16:05:00Z");

        Checkpoint::create_empty(&path, &clock()).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["last_hash"], serde_json::Value::Null);
    }

    #[test]
    fn replace_is_atomic_leaves_no_temp_file_and_keeps_the_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.json");
        Checkpoint::create_empty(&path, &clock()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        let c = clock();
        c.advance(std::time::Duration::from_secs(300));
        let replaced = Checkpoint::replace(&path, 1, HASH, &c).unwrap();
        assert_eq!(replaced.updated_at, datetime!(2026-12-20 16:10:00 UTC));
        assert_eq!(Checkpoint::read(&path).unwrap(), replaced);
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn read_reports_missing_and_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.json");
        assert!(matches!(
            Checkpoint::read(&path),
            Err(CheckpointError::Missing)
        ));
        for bad in [
            "not json",
            r#"{"schema_version":2,"count":0,"last_hash":null,"updated_at":"2026-12-20T16:05:00Z"}"#,
            r#"{"schema_version":1,"count":1,"last_hash":null,"updated_at":"2026-12-20T16:05:00Z"}"#,
            r#"{"schema_version":1,"count":0,"last_hash":"abc","updated_at":"2026-12-20T16:05:00Z"}"#,
            r#"{"schema_version":1,"count":1,"last_hash":"ABC","updated_at":"2026-12-20T16:05:00Z"}"#,
            r#"{"schema_version":1,"count":0,"last_hash":null,"updated_at":"2026-12-20T16:05:00Z","x":1}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(
                matches!(Checkpoint::read(&path), Err(CheckpointError::Invalid(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn replace_refuses_an_inconsistent_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.json");
        assert!(Checkpoint::replace(&path, 0, HASH, &clock()).is_err());
        assert!(Checkpoint::replace(&path, 2, "short", &clock()).is_err());
        assert!(!path.exists());
    }
}
