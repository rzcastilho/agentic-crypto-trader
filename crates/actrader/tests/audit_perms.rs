//! US1 (003, SC-007): the record store is owner-only from the moment it exists and stays so as
//! records are written: the directory 0700, trail, oplog and checkpoint 0600.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::Home;
use common::trail::TrailBuilder;

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn a_started_instances_store_is_owner_only() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let state = home.path().join("state");
    let records = state.join("records").join(&s.id);
    assert_eq!(mode(&state.join("records")), 0o700);
    assert_eq!(mode(&records), 0o700);
    assert_eq!(mode(&records.join("market")), 0o700);
    assert_eq!(mode(&records.join("trail.jsonl")), 0o600);
    assert_eq!(mode(&records.join("oplog.jsonl")), 0o600);
    assert_eq!(
        mode(
            &state
                .join("instances")
                .join(format!("{}.checkpoint.json", s.id))
        ),
        0o600
    );
}

#[test]
fn files_stay_owner_only_after_records_are_written() {
    let dir = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(dir.path()).entries(3).build();
    assert_eq!(mode(&built.trail), 0o600);
    assert_eq!(mode(&built.checkpoint), 0o600);
}
