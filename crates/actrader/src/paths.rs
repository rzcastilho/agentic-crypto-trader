//! Per-user locations and owner-only file helpers (research R8, FR-015).
//!
//! `ACTRADER_HOME=<h>` puts configuration in `<h>/config` and state in `<h>/state`; otherwise the
//! platform locations from `directories` are used. Permissions use std `*Ext` traits only.

use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::error::AppError;
use crate::ids::InstanceId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    config_dir: PathBuf,
    state_dir: PathBuf,
}

impl Paths {
    pub fn from_home(home: &Path) -> Self {
        Self {
            config_dir: home.join("config"),
            state_dir: home.join("state"),
        }
    }

    /// `home_override` is the value of `ACTRADER_HOME`, when set. An empty value counts as unset.
    pub fn resolve(home_override: Option<OsString>) -> Result<Self, AppError> {
        if let Some(home) = home_override.filter(|h| !h.is_empty()) {
            return Ok(Self::from_home(Path::new(&home)));
        }
        let dirs = ProjectDirs::from("", "", "actrader").ok_or_else(|| {
            AppError::runtime(
                "cannot determine the per-user configuration and state locations",
                "nothing was read or written",
                "set ACTRADER_HOME to a directory you own",
            )
        })?;
        Ok(Self {
            config_dir: dirs.config_dir().to_path_buf(),
            state_dir: dirs.data_local_dir().to_path_buf(),
        })
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// The operator's secret store (feature 004): owner-only, never written by the program.
    pub fn secrets_file(&self) -> PathBuf {
        self.config_dir.join("secrets.toml")
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.config_dir.join("profiles")
    }

    pub fn profile_file(&self, name: &str) -> PathBuf {
        self.profiles_dir().join(format!("{name}.toml"))
    }

    pub fn instances_dir(&self) -> PathBuf {
        self.state_dir.join("instances")
    }

    pub fn record_file(&self, id: &InstanceId) -> PathBuf {
        self.instances_dir().join(format!("{id}.json"))
    }

    pub fn lock_file(&self, id: &InstanceId) -> PathBuf {
        self.instances_dir().join(format!("{id}.lock"))
    }

    pub fn stop_file(&self, id: &InstanceId) -> PathBuf {
        self.instances_dir().join(format!("{id}.stop"))
    }

    /// The Operator's resume request for a halted Instance, read by the owner process.
    pub fn resume_file(&self, id: &InstanceId) -> PathBuf {
        self.instances_dir().join(format!("{id}.resume.json"))
    }

    /// The CLI request inbox for an Instance (feature 010): `<request_id>.json` requests and
    /// `<request_id>.answer.json` answers, transient and not part of any record. The directory is
    /// 0700 and its files 0600; create it with [`Paths::ensure_control_dir`].
    pub fn control_dir(&self, id: &InstanceId) -> PathBuf {
        self.instances_dir().join(format!("{id}.control"))
    }

    /// Create the control inbox directory (mode 0700), tightening it if it already existed.
    pub fn ensure_control_dir(&self, id: &InstanceId) -> io::Result<PathBuf> {
        let dir = self.control_dir(id);
        create_private_dir_all(&dir)?;
        Ok(dir)
    }

    /// Market snapshot written by the Instance's owner process; replaced atomically, mode 0600
    /// (research M19).
    pub fn market_file(&self, id: &InstanceId) -> PathBuf {
        self.instances_dir().join(format!("{id}.market.json"))
    }

    /// Per-Instance record store directory, mode 0700 (003 research A13).
    pub fn records_dir(&self, id: &InstanceId) -> PathBuf {
        self.state_dir.join("records").join(id.to_string())
    }

    /// Append-only audit trail, mode 0600.
    pub fn trail_file(&self, id: &InstanceId) -> PathBuf {
        self.records_dir(id).join("trail.jsonl")
    }

    /// Operational log written by the tracing JSON layer, mode 0600.
    pub fn oplog_file(&self, id: &InstanceId) -> PathBuf {
        self.records_dir(id).join("oplog.jsonl")
    }

    /// Raw market-data store (candles and bid/ask segments), mode 0700.
    pub fn market_store_dir(&self, id: &InstanceId) -> PathBuf {
        self.records_dir(id).join("market")
    }

    /// Trail checkpoint, beside the lifecycle record, replaced atomically, mode 0600.
    pub fn checkpoint_file(&self, id: &InstanceId) -> PathBuf {
        self.instances_dir().join(format!("{id}.checkpoint.json"))
    }

    /// The account store directory (feature 013): alerts, notifications and notification
    /// settings shared by every Instance of the data directory, mode 0700.
    pub fn account_dir(&self) -> PathBuf {
        self.state_dir.join("account")
    }

    /// Append-only, hash-chained account log, mode 0600.
    pub fn account_store_file(&self) -> PathBuf {
        self.account_dir().join("alerts.jsonl")
    }

    /// Exclusive lock around the account log's read-tail, decide, append, fsync section.
    pub fn account_lock_file(&self) -> PathBuf {
        self.account_dir().join("alerts.lock")
    }

    /// Held by the one process that currently runs the notification sender.
    pub fn sender_lock_file(&self) -> PathBuf {
        self.account_dir().join("sender.lock")
    }

    /// Durable record of every simulated venue mutation (feature 014), mode 0600.
    pub fn venue_log_file(&self, id: &InstanceId) -> PathBuf {
        self.records_dir(id).join("venue.jsonl")
    }

    /// Liveness log directory of an Instance, one segment per UTC day, mode 0700.
    /// Written when a scheduled cycle starts and removed when its Decision Record is stored: a
    /// file left behind is a cycle the process ended in the middle of (feature 014, FR-014).
    pub fn cycle_in_flight_file(&self, id: &InstanceId) -> PathBuf {
        self.records_dir(id).join("cycle_in_flight")
    }

    /// The open offline period of a running Instance, `{since, reason}`: written when it begins
    /// and removed when the reconciliation that closes it finishes (feature 014, FR-017). The
    /// dashboard and `status` read it to say "offline since".
    pub fn offline_open_file(&self, id: &InstanceId) -> PathBuf {
        self.records_dir(id).join("offline_open.json")
    }

    pub fn liveness_dir(&self, id: &InstanceId) -> PathBuf {
        self.records_dir(id).join("liveness")
    }

    /// The liveness segment of one UTC day, `<YYYY-MM-DD>.jsonl`, mode 0600.
    pub fn liveness_segment(&self, id: &InstanceId, date: time::Date) -> PathBuf {
        self.liveness_dir(id).join(format!("{date}.jsonl"))
    }

    /// Create the liveness directory (mode 0700), tightening it if it already existed.
    pub fn ensure_liveness_dir(&self, id: &InstanceId) -> io::Result<PathBuf> {
        let dir = self.liveness_dir(id);
        create_private_dir_all(&dir)?;
        Ok(dir)
    }

    /// Directory of the resume-key locks (feature 014), mode 0700.
    pub fn keys_dir(&self) -> PathBuf {
        self.instances_dir().join("keys")
    }

    /// The empty lock file of one resume key; `hash` is the first 16 hex digits of the key's
    /// SHA-256. Create it with [`create_new_private_file`] inside [`Paths::ensure_keys_dir`].
    pub fn key_lock_file(&self, hash: &str) -> PathBuf {
        self.keys_dir().join(format!("{hash}.lock"))
    }

    /// Create the key lock directory (mode 0700), tightening it if it already existed.
    pub fn ensure_keys_dir(&self) -> io::Result<PathBuf> {
        let dir = self.keys_dir();
        create_private_dir_all(&dir)?;
        Ok(dir)
    }
}

/// Create `path` and any missing parents with mode 0700; tighten `path` itself if it existed.
pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    tighten_permissions(path)
}

/// Create a new file with mode 0600; fails with `AlreadyExists` rather than overwriting.
pub fn create_new_private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Replace `path` with `contents` atomically (temporary file in the same directory, then rename).
/// The result is owner-only.
pub fn write_private_file_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);
    let _ = std::fs::remove_file(&tmp);
    let result = (|| {
        let mut file = create_new_private_file(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    tighten_permissions(path)
}

/// Clear group and other permission bits, keeping the owner bits.
pub fn tighten_permissions(path: &Path) -> io::Result<()> {
    let mode = std::fs::metadata(path)?.permissions().mode();
    if mode & 0o077 != 0 {
        std::fs::set_permissions(path, Permissions::from_mode(mode & !0o077))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode_of(p: &std::path::Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn actrader_home_splits_config_and_state() {
        let p = Paths::from_home("/h".as_ref());
        assert_eq!(p.config_dir(), std::path::Path::new("/h/config"));
        assert_eq!(p.state_dir(), std::path::Path::new("/h/state"));
    }

    #[test]
    fn accessors_follow_the_documented_layout() {
        let p = Paths::from_home("/h".as_ref());
        let id: InstanceId = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a".parse().unwrap();
        assert_eq!(
            p.config_file(),
            std::path::Path::new("/h/config/config.toml")
        );
        assert_eq!(
            p.profile_file("fast"),
            std::path::Path::new("/h/config/profiles/fast.toml")
        );
        assert_eq!(
            p.instances_dir(),
            std::path::Path::new("/h/state/instances")
        );
        assert_eq!(
            p.record_file(&id),
            std::path::Path::new("/h/state/instances/0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.json")
        );
        assert_eq!(
            p.lock_file(&id),
            std::path::Path::new("/h/state/instances/0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.lock")
        );
        assert_eq!(
            p.stop_file(&id),
            std::path::Path::new("/h/state/instances/0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.stop")
        );
    }

    #[test]
    fn account_store_paths_sit_in_one_account_directory() {
        let p = Paths::from_home("/h".as_ref());
        assert_eq!(p.account_dir(), std::path::Path::new("/h/state/account"));
        assert_eq!(
            p.account_store_file(),
            std::path::Path::new("/h/state/account/alerts.jsonl")
        );
        assert_eq!(
            p.account_lock_file(),
            std::path::Path::new("/h/state/account/alerts.lock")
        );
        assert_eq!(
            p.sender_lock_file(),
            std::path::Path::new("/h/state/account/sender.lock")
        );
    }

    #[test]
    fn record_store_paths_follow_the_audit_layout() {
        let p = Paths::from_home("/h".as_ref());
        let id: InstanceId = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a".parse().unwrap();
        let store = "/h/state/records/0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";
        assert_eq!(p.records_dir(&id), std::path::Path::new(store));
        assert_eq!(
            p.trail_file(&id),
            std::path::Path::new(&format!("{store}/trail.jsonl"))
        );
        assert_eq!(
            p.oplog_file(&id),
            std::path::Path::new(&format!("{store}/oplog.jsonl"))
        );
        assert_eq!(
            p.market_store_dir(&id),
            std::path::Path::new(&format!("{store}/market"))
        );
        // The checkpoint sits beside the lifecycle record, not in the record store.
        assert_eq!(
            p.checkpoint_file(&id),
            std::path::Path::new(
                "/h/state/instances/0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.checkpoint.json"
            )
        );
        assert_eq!(p.checkpoint_file(&id).parent(), p.record_file(&id).parent());
    }

    #[test]
    fn control_inbox_dir_sits_beside_the_record_and_is_owner_only() {
        let id: InstanceId = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a".parse().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let p = Paths::from_home(tmp.path());
        let dir = p.control_dir(&id);
        assert_eq!(
            dir,
            tmp.path()
                .join("state/instances/0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.control")
        );
        assert_eq!(dir.parent(), p.record_file(&id).parent());

        assert_eq!(p.ensure_control_dir(&id).unwrap(), dir);
        assert_eq!(mode_of(&dir), 0o700);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.ensure_control_dir(&id).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
    }

    #[test]
    fn recovery_paths_follow_the_documented_layout() {
        let id: InstanceId = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a".parse().unwrap();
        let p = Paths::from_home("/h".as_ref());
        let store = "/h/state/records/0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";
        assert_eq!(
            p.venue_log_file(&id),
            std::path::Path::new(&format!("{store}/venue.jsonl"))
        );
        assert_eq!(
            p.liveness_dir(&id),
            std::path::Path::new(&format!("{store}/liveness"))
        );
        assert_eq!(
            p.liveness_segment(&id, time::macros::date!(2026 - 12 - 03)),
            std::path::Path::new(&format!("{store}/liveness/2026-12-03.jsonl"))
        );
        assert_eq!(
            p.keys_dir(),
            std::path::Path::new("/h/state/instances/keys")
        );
        assert_eq!(
            p.key_lock_file("0123456789abcdef"),
            std::path::Path::new("/h/state/instances/keys/0123456789abcdef.lock")
        );
    }

    #[test]
    fn recovery_directories_and_files_are_owner_only() {
        let id: InstanceId = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a".parse().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let p = Paths::from_home(tmp.path());

        let liveness = p.ensure_liveness_dir(&id).unwrap();
        assert_eq!(mode_of(&liveness), 0o700);
        let segment = p.liveness_segment(&id, time::macros::date!(2026 - 12 - 30));
        drop(create_new_private_file(&segment).unwrap());
        assert_eq!(mode_of(&segment), 0o600);

        std::fs::set_permissions(&liveness, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.ensure_liveness_dir(&id).unwrap();
        assert_eq!(mode_of(&liveness), 0o700);

        let keys = p.ensure_keys_dir().unwrap();
        assert_eq!(mode_of(&keys), 0o700);
        let lock = p.key_lock_file("0123456789abcdef");
        drop(create_new_private_file(&lock).unwrap());
        assert_eq!(mode_of(&lock), 0o600);
    }

    #[test]
    fn override_wins_and_empty_override_is_ignored() {
        let p = Paths::resolve(Some("/custom".into())).unwrap();
        assert_eq!(p.config_dir(), std::path::Path::new("/custom/config"));
        // An empty value falls through to the platform default (or an error when none exists),
        // never to a relative path.
        if let Ok(p) = Paths::resolve(Some("".into())) {
            assert!(p.config_dir().is_absolute());
        }
    }

    #[test]
    fn platform_default_ends_in_actrader_when_home_is_known() {
        if let Ok(p) = Paths::resolve(None) {
            assert!(p.config_dir().ends_with("actrader"));
            assert!(p.state_dir().is_absolute());
        }
    }

    #[test]
    fn creates_nested_directories_owner_only() {
        let tmp = tempfile::tempdir().unwrap();
        let deep = tmp.path().join("a/b/c");
        create_private_dir_all(&deep).unwrap();
        for d in [tmp.path().join("a"), tmp.path().join("a/b"), deep] {
            assert_eq!(mode_of(&d), 0o700, "{d:?}");
        }
    }

    #[test]
    fn tightens_existing_directory_group_and_other_bits() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("loose");
        std::fs::create_dir(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir_all(&d).unwrap();
        assert_eq!(mode_of(&d), 0o700);
    }

    #[test]
    fn create_new_file_is_owner_only_and_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("x.lock");
        drop(create_new_private_file(&f).unwrap());
        assert_eq!(mode_of(&f), 0o600);
        let err = create_new_private_file(&f).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn atomic_write_replaces_content_with_owner_only_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("rec.json");
        write_private_file_atomic(&f, b"one").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o666)).unwrap();
        write_private_file_atomic(&f, b"two").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"two");
        assert_eq!(mode_of(&f), 0o600);
        let leftovers: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "temp file left behind");
    }

    #[test]
    fn tighten_permissions_clears_group_and_other_only() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f");
        std::fs::write(&f, b"x").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o664)).unwrap();
        tighten_permissions(&f).unwrap();
        assert_eq!(mode_of(&f), 0o600);
    }

    #[test]
    fn market_snapshot_sits_next_to_the_record_and_is_replaced_atomically_owner_only() {
        let id: InstanceId = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a".parse().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let p = Paths::from_home(tmp.path());
        assert_eq!(
            p.market_file(&id),
            tmp.path()
                .join("state/instances/0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.market.json")
        );
        assert_eq!(p.market_file(&id).parent(), p.record_file(&id).parent());

        create_private_dir_all(&p.instances_dir()).unwrap();
        let f = p.market_file(&id);
        write_private_file_atomic(&f, b"{\"n\":1}").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o666)).unwrap();
        write_private_file_atomic(&f, b"{\"n\":2}").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"{\"n\":2}");
        assert_eq!(mode_of(&f), 0o600);
        let names: Vec<_> = std::fs::read_dir(p.instances_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "temporary file left behind: {names:?}");
    }
}
