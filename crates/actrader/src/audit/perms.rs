//! Owner-only permission checks and tightening for the record store (FR-036, research A14).

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::paths::{create_new_private_file, create_private_dir_all, tighten_permissions};

/// Mode bits that give a group or any other user access.
const GROUP_OTHER: u32 = 0o077;

/// A path under the record store that other users could reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionWarning {
    pub path: PathBuf,
    /// The permission bits found (`mode & 0o777`).
    pub mode: u32,
    /// Whether the group and other bits were cleared.
    pub tightened: bool,
    /// For the Operator: names the path, what was found and what was done.
    pub message: String,
}

/// Create `path` (and missing parents) as a directory only the owner can use (0700).
pub fn create_dir_owner_only(path: &Path) -> io::Result<()> {
    create_private_dir_all(path)
}

/// Create a new file only the owner can use (0600); never overwrites an existing file.
pub fn create_file_owner_only(path: &Path) -> io::Result<File> {
    create_new_private_file(path)
}

/// Check `store` and everything under it. Any path with group or other bits is reported by name
/// and tightened (group and other bits cleared); failing to tighten is a warning only.
/// A missing store gives no warnings. Symbolic links are not followed.
pub fn inspect(store: &Path) -> Vec<PermissionWarning> {
    inspect_with(store, &tighten_permissions)
}

/// The same check for one file outside the store, such as the checkpoint.
pub fn inspect_path(path: &Path) -> Option<PermissionWarning> {
    inspect_one(path, &tighten_permissions)
}

fn inspect_with(store: &Path, tighten: &dyn Fn(&Path) -> io::Result<()>) -> Vec<PermissionWarning> {
    let mut warnings = Vec::new();
    walk(store, tighten, &mut warnings);
    warnings
}

fn walk(
    path: &Path,
    tighten: &dyn Fn(&Path) -> io::Result<()>,
    warnings: &mut Vec<PermissionWarning>,
) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    warnings.extend(inspect_one(path, tighten));
    if meta.is_dir() {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        let mut children: Vec<_> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        children.sort();
        for child in children {
            walk(&child, tighten, warnings);
        }
    }
}

fn inspect_one(
    path: &Path,
    tighten: &dyn Fn(&Path) -> io::Result<()>,
) -> Option<PermissionWarning> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & GROUP_OTHER == 0 {
        return None;
    }
    let (tightened, message) = match tighten(path) {
        Ok(()) => (
            true,
            format!(
                "{} was readable or writable by other users (mode {mode:04o}); it is now owner-only",
                path.display()
            ),
        ),
        Err(e) => (
            false,
            format!(
                "{} is readable or writable by other users (mode {mode:04o}) and could not be restricted: {e}; restrict it yourself, for example with chmod go-rwx",
                path.display()
            ),
        ),
    };
    Some(PermissionWarning {
        path: path.to_owned(),
        mode,
        tightened,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::Permissions;

    fn mode_of(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn set(p: &Path, mode: u32) {
        fs::set_permissions(p, Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn creates_directories_0700_and_files_0600() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("records/abc/market");
        create_dir_owner_only(&dir).unwrap();
        for d in [
            tmp.path().join("records"),
            tmp.path().join("records/abc"),
            dir.clone(),
        ] {
            assert_eq!(mode_of(&d), 0o700, "{d:?}");
        }
        let file = dir.join("trail.jsonl");
        drop(create_file_owner_only(&file).unwrap());
        assert_eq!(mode_of(&file), 0o600);
        assert_eq!(
            create_file_owner_only(&file).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn a_private_store_gives_no_warnings() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join("store");
        create_dir_owner_only(&store.join("market")).unwrap();
        drop(create_file_owner_only(&store.join("trail.jsonl")).unwrap());
        assert!(inspect(&store).is_empty());
    }

    #[test]
    fn a_missing_store_gives_no_warnings() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(inspect(&tmp.path().join("nope")).is_empty());
        assert!(inspect_path(&tmp.path().join("nope")).is_none());
    }

    #[test]
    fn widened_paths_are_named_and_tightened() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join("store");
        create_dir_owner_only(&store.join("market")).unwrap();
        let trail = store.join("trail.jsonl");
        drop(create_file_owner_only(&trail).unwrap());
        set(&trail, 0o644);
        set(&store.join("market"), 0o755);

        let warnings = inspect(&store);
        let paths: Vec<_> = warnings.iter().map(|w| w.path.clone()).collect();
        assert_eq!(paths, vec![store.join("market"), trail.clone()]);
        assert_eq!(warnings[0].mode, 0o755);
        assert_eq!(warnings[1].mode, 0o644);
        for w in &warnings {
            assert!(w.tightened);
            assert!(w.message.contains(&w.path.display().to_string()));
        }
        assert_eq!(mode_of(&trail), 0o600);
        assert_eq!(mode_of(&store.join("market")), 0o700);
        assert!(inspect(&store).is_empty(), "second pass finds nothing");
    }

    #[test]
    fn the_store_directory_itself_is_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join("store");
        create_dir_owner_only(&store).unwrap();
        set(&store, 0o750);
        let warnings = inspect(&store);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].path, store);
        assert_eq!(mode_of(&store), 0o700);
    }

    #[test]
    fn owner_bits_are_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("f");
        fs::write(&file, b"x").unwrap();
        set(&file, 0o664);
        assert!(inspect_path(&file).unwrap().tightened);
        assert_eq!(mode_of(&file), 0o600);
        set(&file, 0o400);
        assert!(inspect_path(&file).is_none());
        assert_eq!(mode_of(&file), 0o400);
    }

    #[test]
    fn failure_to_tighten_is_a_warning_only() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("f");
        fs::write(&file, b"x").unwrap();
        set(&file, 0o666);
        let refuse =
            |_: &Path| -> io::Result<()> { Err(io::Error::from(io::ErrorKind::PermissionDenied)) };
        let warnings = inspect_with(&file, &refuse);
        assert_eq!(warnings.len(), 1);
        assert!(!warnings[0].tightened);
        assert_eq!(warnings[0].mode, 0o666);
        assert!(warnings[0].message.contains("could not be restricted"));
        assert!(warnings[0].message.contains(&file.display().to_string()));
        assert_eq!(mode_of(&file), 0o666);
    }

    #[test]
    fn symbolic_links_are_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::write(&outside, b"x").unwrap();
        set(&outside, 0o644);
        let store = tmp.path().join("store");
        create_dir_owner_only(&store).unwrap();
        std::os::unix::fs::symlink(&outside, store.join("link")).unwrap();
        assert!(inspect(&store).is_empty());
        assert_eq!(mode_of(&outside), 0o644);
    }
}
