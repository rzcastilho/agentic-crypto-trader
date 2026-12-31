//! US1 (003): starting an Instance creates its record store before the Starting record; failure
//! to create it ends the start with exit 1 and no Instance record; a second writer on the same
//! trail is refused (FR-009, FR-010, FR-023).

mod common;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::trail::{TrailError, TrailWriter};
use actrader::clock::SystemClock;
use common::Home;
use std::sync::Arc;

#[test]
fn start_creates_the_store_with_only_the_settings_entry_and_a_one_entry_checkpoint() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let records = home.path().join("state/records").join(&s.id);

    let line = s
        .summary
        .lines()
        .find(|l| l.starts_with("Records:"))
        .unwrap_or_else(|| panic!("no Records line in:\n{}", s.summary));
    assert_eq!(
        line.trim_start_matches("Records:").trim(),
        records.display().to_string()
    );

    assert!(records.join("trail.jsonl").is_file());
    // The cap and prices in force are the only entry before the first cycle (012, FR-025).
    let trail = std::fs::read_to_string(records.join("trail.jsonl")).unwrap();
    assert_eq!(trail.lines().count(), 1, "{trail}");
    assert!(trail.contains("ai_spend_event"), "{trail}");
    assert!(records.join("oplog.jsonl").is_file());
    assert!(records.join("market").is_dir());
    let checkpoint = Checkpoint::read(
        &home
            .path()
            .join("state/instances")
            .join(format!("{}.checkpoint.json", s.id)),
    )
    .unwrap();
    assert_eq!(checkpoint.count, 1);
    assert!(checkpoint.last_hash.is_some());
}

#[test]
fn an_unwritable_record_store_ends_the_start_with_exit_1_and_no_instance_record() {
    let home = Home::new();
    std::fs::create_dir_all(home.path().join("state")).unwrap();
    // A file where the records directory belongs: the store cannot be created.
    let blocker = home.path().join("state/records");
    std::fs::write(&blocker, b"in the way").unwrap();
    let out = home
        .command()
        .args(["start", "BTC/USDT", "1h"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("the record store could not be created at"),
        "{stderr}"
    );
    assert!(stderr.contains(&blocker.display().to_string()), "{stderr}");
    assert!(stderr.contains("done: no Instance was started"), "{stderr}");
    assert!(stderr.contains("fix:"), "{stderr}");
    let instances = home.path().join("state/instances");
    let leftovers: Vec<_> = std::fs::read_dir(&instances)
        .map(|d| {
            d.map(|e| e.unwrap().file_name())
                // `keys/` only holds the empty lock files of resume matching (feature 014).
                .filter(|name| name != "keys")
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "no record, lock or checkpoint: {leftovers:?}"
    );
}

#[test]
fn a_second_writer_on_a_running_trail_is_refused_naming_the_trail() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let trail = home
        .path()
        .join("state/records")
        .join(&s.id)
        .join("trail.jsonl");
    let checkpoint = home
        .path()
        .join("state/instances")
        .join(format!("{}.checkpoint.json", s.id));
    let error = TrailWriter::open(&trail, &checkpoint, Arc::new(SystemClock))
        .err()
        .expect("a second writer must be refused");
    assert!(matches!(error, TrailError::Locked { .. }), "{error}");
    assert!(error.to_string().contains(&trail.display().to_string()));
    let app = error.into_app_error();
    assert_eq!(app.exit_code(), 1);
    assert!(app.render().contains(&trail.display().to_string()));
}
