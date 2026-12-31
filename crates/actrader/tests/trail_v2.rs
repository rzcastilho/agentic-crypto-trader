//! Record format v2 (feature 004, contracts/trail-entry-v2.md): the committed v1 trail keeps
//! verifying (SC-011), a mixed v1→v2 trail verifies, a trail never goes back from v2 to v1, a
//! newer format is a version problem, and v1 records read through the v2 view. Hermetic:
//! committed files, tempdirs, `ManualClock`, deterministic ids.

mod common;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{decode_decision, decode_envelope};
use actrader::audit::record::{DecisionRecordV2, LegacyReason, Outcome, Reason};
use actrader::audit::trail::{TrailError, TrailWriter};
use actrader::audit::verify::{FailureKind, VerificationReport, VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::ids::{InstanceId, SequenceIdGenerator};
use common::trail::{
    FIRST_CLOSE, TrailBuilder, V2Kind, decision, decision_v2, modify_line, read_lines,
};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/audit")
        .join(name)
}

fn instance_of(trail: &Path) -> InstanceId {
    let first: serde_json::Value = serde_json::from_str(&read_lines(trail)[0]).unwrap();
    first["entry"]["instance_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

fn check(trail: &Path, checkpoint: &Path) -> VerificationReport {
    verify(&instance_of(trail), trail, checkpoint, None)
}

/// A scratch copy of a committed fixture directory.
fn copy_of(name: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    std::fs::copy(fixture(name).join("trail.jsonl"), &trail).unwrap();
    std::fs::copy(fixture(name).join("checkpoint.json"), &checkpoint).unwrap();
    (dir, trail, checkpoint)
}

#[track_caller]
fn assert_failure(report: &VerificationReport, kind: FailureKind, position: u64) {
    assert_eq!(report.result, VerifyResult::Fail, "{report:#?}");
    let failure = report.failure.as_ref().expect("a failure");
    assert_eq!(failure.kind, kind, "{report:#?}");
    assert_eq!(failure.position, Some(position), "{report:#?}");
}

#[test]
fn the_committed_v1_fixture_still_passes_verify() {
    let trail = fixture("trail-v1").join("trail.jsonl");
    let report = check(&trail, &fixture("trail-v1").join("checkpoint.json"));
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 12);
    assert!(report.notes.is_empty());
}

#[test]
fn v1_entries_read_through_the_v2_view_without_being_rewritten() {
    let trail = fixture("trail-v1").join("trail.jsonl");
    let before = std::fs::read(&trail).unwrap();
    for line in read_lines(&trail) {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        assert_eq!(envelope.v, 1);
        let record = decode_decision(&envelope).unwrap();
        assert!(!record.agents_ran);
        assert!(
            record.reports.is_empty() && record.proposals.is_empty() && record.usage.is_empty()
        );
        assert_eq!(record.ai_cost, "0");
        assert_eq!(record.invocations, 0);
        assert_eq!(
            record.outcome_reason.unwrap().reason,
            Reason::Legacy(LegacyReason::NoAgentsInThisVersion)
        );
    }
    assert_eq!(std::fs::read(&trail).unwrap(), before);
}

#[test]
fn the_committed_mixed_fixture_verifies_and_covers_every_outcome() {
    let trail = fixture("trail-v1-v2").join("trail.jsonl");
    let report = check(&trail, &fixture("trail-v1-v2").join("checkpoint.json"));
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    let lines = read_lines(&trail);
    assert_eq!(report.entries_checked, lines.len() as u64);
    let versions: Vec<u32> = lines
        .iter()
        .map(|l| decode_envelope(l.as_bytes()).unwrap().v)
        .collect();
    assert_eq!(versions, [1, 1, 1, 1, 2, 2, 2, 2, 2]);
    let outcomes: Vec<Outcome> = lines
        .iter()
        .map(|l| {
            decode_decision(&decode_envelope(l.as_bytes()).unwrap())
                .unwrap()
                .outcome
        })
        .collect();
    for wanted in [
        Outcome::NoAction,
        Outcome::EntryProposed,
        Outcome::Abandoned,
        Outcome::Skipped,
    ] {
        assert!(outcomes[4..].contains(&wanted), "{wanted:?} missing");
    }
}

#[test]
fn a_freshly_built_mixed_trail_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(dir.path())
        .entries(2)
        .v2_entries(&V2Kind::ALL)
        .build();
    let report = verify(&built.instance_id, &built.trail, &built.checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 7);
    let lines = read_lines(&built.trail);
    assert!(lines[1].starts_with("{\"v\":1,"));
    assert!(lines[2].starts_with("{\"v\":2,"));
}

#[test]
fn the_writer_writes_v2_for_new_decisions_and_never_steps_back_to_v1() {
    let dir = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(dir.path())
        .v2_entries(&[V2Kind::Declined])
        .build();
    assert!(read_lines(&built.trail)[0].starts_with("{\"v\":2,"));

    // Reopened: the version of the last entry is recovered from the file.
    let clock = Arc::new(ManualClock::new(FIRST_CLOSE));
    let mut writer = TrailWriter::open(&built.trail, &built.checkpoint, clock).unwrap();
    assert_eq!(writer.head().last_version, 2);
    let ids = SequenceIdGenerator::new();
    let v1 = decision(&ids, built.instance_id, 5);
    assert!(matches!(
        writer.append_decision(&v1),
        Err(TrailError::Rejected(e)) if e.field == "v"
    ));
    let v2 = decision_v2(&ids, built.instance_id, 5, V2Kind::GatedNoAction);
    writer.append_decision_v2(&v2).unwrap();
    // A v2 decision that breaks the §10 rules is never stored.
    let mut bad = decision_v2(&ids, built.instance_id, 6, V2Kind::Declined);
    bad.invocations = 7;
    assert!(matches!(
        writer.append_decision_v2(&bad),
        Err(TrailError::Rejected(_))
    ));
}

#[test]
fn a_v1_entry_after_a_v2_entry_fails_verify() {
    let dir = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(dir.path())
        .entries(1)
        .v2_entries(&[V2Kind::Declined])
        .build();
    // Forge a well-chained v1 entry after the v2 one.
    let ids = SequenceIdGenerator::new();
    let record = decision(&ids, built.instance_id, 9);
    let envelope = Envelope::seal(
        1,
        3,
        EntryKind::Decision,
        built.hashes.last().unwrap(),
        record.to_json().unwrap(),
    )
    .unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&built.trail)
        .unwrap();
    file.write_all(envelope.to_line().as_bytes()).unwrap();
    drop(file);
    let report = verify(&built.instance_id, &built.trail, &built.checkpoint, None);
    assert_failure(&report, FailureKind::OutOfOrderOrInserted, 3);
    assert_eq!(report.entries_checked, 2);
}

#[test]
fn a_format_newer_than_two_is_a_version_problem() {
    let (_dir, trail, checkpoint) = copy_of("trail-v1-v2");
    modify_line(&trail, 6, |l| {
        l.replacen("\"v\":2", "\"v\":10", 1)
            .replace("\"seq\":7,", "\"seq\":7,\"future\":true,")
    });
    let report = check(&trail, &checkpoint);
    assert_failure(&report, FailureKind::UnsupportedFormatVersion, 7);
    assert_eq!(report.failure.unwrap().format_version, Some(10));
    assert_eq!(report.entries_checked, 6);
}

/// Re-seal line `position` (1-based) with an edited body, keeping the chain valid up to it.
fn reseal(trail: &Path, position: usize, edit: impl FnOnce(&mut serde_json::Value)) {
    let lines = read_lines(trail);
    let envelope = decode_envelope(lines[position - 1].as_bytes()).unwrap();
    let mut body: serde_json::Value = serde_json::from_str(envelope.entry_bytes()).unwrap();
    edit(&mut body);
    let sealed = Envelope::seal(
        envelope.v,
        envelope.seq,
        envelope.kind,
        &envelope.prev,
        body.to_string(),
    )
    .unwrap();
    modify_line(trail, position - 1, |_| {
        sealed.to_line().trim_end().to_owned()
    });
}

#[test]
fn a_v2_entry_that_breaks_the_record_rules_is_unreadable() {
    type Edit = fn(&mut serde_json::Value);
    let cases: [(&str, Edit); 4] = [
        ("more than six invocations", |b| b["invocations"] = 7.into()),
        ("an unknown skip reason", |b| {
            b["skip_reason"] = "overslept".into()
        }),
        ("an unknown field", |b| b["surprise"] = true.into()),
        ("an outcome_reason of another set", |b| {
            b["outcome_reason"]["reason"] = "provider_failure".into();
        }),
    ];
    for (name, edit) in cases {
        let dir = tempfile::tempdir().unwrap();
        let built = TrailBuilder::new(dir.path())
            .v2_entries(&[V2Kind::Declined])
            .build();
        reseal(&built.trail, 1, edit);
        let report = verify(&built.instance_id, &built.trail, &built.checkpoint, None);
        assert_failure(&report, FailureKind::UnreadableEntry, 1);
        assert_eq!(report.entries_checked, 0, "{name}");
    }
}

#[test]
fn a_skipped_v2_record_carries_a_skip_reason_from_the_closed_set() {
    let dir = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(dir.path())
        .v2_entries(&[V2Kind::Skipped])
        .build();
    let line = &read_lines(&built.trail)[0];
    let record: DecisionRecordV2 =
        serde_json::from_str(decode_envelope(line.as_bytes()).unwrap().entry_bytes()).unwrap();
    assert_eq!(record.outcome, Outcome::Skipped);
    assert!(!record.agents_ran && record.reports.is_empty());
    // A skipped record without its reason is unreadable.
    reseal(&built.trail, 1, |b| {
        b["skip_reason"] = serde_json::Value::Null
    });
    let report = verify(&built.instance_id, &built.trail, &built.checkpoint, None);
    assert_failure(&report, FailureKind::UnreadableEntry, 1);
}

#[test]
fn a_v1_trail_is_never_rewritten_by_the_current_program() {
    let (_dir, trail, checkpoint) = copy_of("trail-v1");
    let before = std::fs::read(&trail).unwrap();
    let report = check(&trail, &checkpoint);
    assert_eq!(report.result, VerifyResult::Pass);
    // Opening for write and appending a v2 entry only adds bytes after the v1 ones.
    let clock = Arc::new(ManualClock::new(FIRST_CLOSE));
    let mut writer = TrailWriter::open(&trail, &checkpoint, clock).unwrap();
    assert_eq!(writer.head().last_version, 1);
    let ids = SequenceIdGenerator::new();
    let mut record = decision_v2(&ids, instance_of(&trail), 40, V2Kind::GatedNoAction);
    record.candle_close_time = FIRST_CLOSE + time::Duration::days(2);
    record.cycle_time = record.candle_close_time + time::Duration::milliseconds(200);
    record.written_at = record.candle_close_time + time::Duration::milliseconds(300);
    record.deadline = record.candle_close_time + time::Duration::seconds(75);
    writer.append_decision_v2(&record).unwrap();
    drop(writer);
    let after = std::fs::read(&trail).unwrap();
    assert!(after.starts_with(&before));
    let report = check(&trail, &checkpoint);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 13);
}
