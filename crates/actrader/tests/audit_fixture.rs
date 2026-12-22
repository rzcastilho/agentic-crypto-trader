//! US5 (003): the committed v1 trail keeps verifying under later program versions, and an entry
//! written by a newer record format is reported as a version problem, not as tampering
//! (FR-034, FR-035, SC-009). Hermetic: reads committed files, copies them to a tempdir.
//!
//! The fixture under `fixtures/audit/trail-v1/` is written once by the `#[ignore]` generator
//! (`mise run fixtures-audit`) and never rewritten afterwards: its purpose is to be an old file.

mod common;

use std::path::{Path, PathBuf};

use actrader::audit::verify::{FailureKind, VerifyResult, verify};
use actrader::ids::InstanceId;
use common::trail::{TrailBuilder, V2Kind, modify_line, read_lines};

/// Entries in the committed fixture.
const FIXTURE_ENTRIES: u64 = 12;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audit/trail-v1")
}

/// The Instance the fixture trail belongs to, read from its first entry.
fn instance_id(trail: &Path) -> InstanceId {
    let first = read_lines(trail).remove(0);
    let value: serde_json::Value = serde_json::from_str(&first).unwrap();
    value["entry"]["instance_id"]
        .as_str()
        .expect("the first entry names its Instance")
        .parse()
        .unwrap()
}

/// A scratch copy of the fixture, so a test can damage it without touching the committed files.
fn copy_of_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    std::fs::copy(fixture_dir().join("trail.jsonl"), &trail).unwrap();
    std::fs::copy(fixture_dir().join("checkpoint.json"), &checkpoint).unwrap();
    (dir, trail, checkpoint)
}

#[test]
fn the_committed_v1_trail_verifies() {
    let trail = fixture_dir().join("trail.jsonl");
    let checkpoint = fixture_dir().join("checkpoint.json");
    let report = verify(&instance_id(&trail), &trail, &checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, FIXTURE_ENTRIES);
    assert!(
        report.failure.is_none() && report.notes.is_empty(),
        "{report:#?}"
    );
}

#[test]
fn the_fixture_is_unchanged_by_verification() {
    let before = std::fs::read(fixture_dir().join("trail.jsonl")).unwrap();
    let trail = fixture_dir().join("trail.jsonl");
    verify(
        &instance_id(&trail),
        &trail,
        &fixture_dir().join("checkpoint.json"),
        None,
    );
    assert_eq!(std::fs::read(&trail).unwrap(), before);
}

#[test]
fn an_entry_from_a_newer_format_is_a_version_problem_naming_the_entry_not_tampering() {
    let (_dir, trail, checkpoint) = copy_of_fixture();
    let id = instance_id(&trail);
    // Entry 7 claims `v` = 3 and carries a field this program has never heard of.
    modify_line(&trail, 6, |l| {
        l.replacen("\"v\":1", "\"v\":3", 1)
            .replace("\"seq\":7,", "\"seq\":7,\"future\":true,")
    });
    let report = verify(&id, &trail, &checkpoint, None);
    assert_eq!(report.result, VerifyResult::Fail, "{report:#?}");
    let failure = report.failure.expect("a failure");
    assert_eq!(failure.kind, FailureKind::UnsupportedFormatVersion);
    assert_eq!(failure.position, Some(7));
    assert_eq!(failure.format_version, Some(3));
    assert_eq!(report.entries_checked, 6);
}

/// Writes the committed fixture. Run once by `mise run fixtures-audit`; never rewrite a fixture
/// that is already committed.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures() {
    let dir = fixture_dir();
    assert!(
        !dir.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        dir.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    TrailBuilder::new(&dir).entries(FIXTURE_ENTRIES).build();
}

/// The mixed fixture: v1 entries, then v2 entries covering every outcome (contracts/trail-entry-v2.md).
pub const MIXED_V1_ENTRIES: u64 = 4;

pub fn mixed_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audit/trail-v1-v2")
}

/// Writes the committed mixed fixture. Run by `mise run fixtures-audit`; refuses to overwrite.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures_v1_v2() {
    let dir = mixed_fixture_dir();
    assert!(
        !dir.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        dir.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    TrailBuilder::new(&dir)
        .entries(MIXED_V1_ENTRIES)
        .v2_entries(&V2Kind::ALL)
        .build();
}
