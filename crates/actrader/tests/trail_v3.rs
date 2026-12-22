//! Decision Record v3 and `risk_event` (feature 005, contracts/trail-entries-v3.md, FR-036): a trail
//! mixing v1, v2 and v3 entries verifies and reads, older entries read as v3 with empty policy
//! fields, and the v3 validation holds.
//!
//! The fixture `fixtures/audit/trail-v1-v2-v3/` is the committed `trail-v1-v2` plus one appended v3
//! decision. It is written once by the `#[ignore]` generator and never rewritten.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::formats::{decode_decision_v3, decode_envelope};
use actrader::audit::record::{DecisionRecordV3, NO_POLICY_EVALUATION, Outcome, RiskEventEntry};
use actrader::audit::trail::TrailWriter;
use actrader::audit::verify::{VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::policy::Verdict;
use actrader::policy::risk_state::RiskEventKind;
use common::trail::{V2Kind, decision_v3, read_lines};
use time::macros::datetime;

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

/// A scratch copy of a committed fixture directory.
fn copy_of(name: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    std::fs::copy(fixture(name).join("trail.jsonl"), &trail).unwrap();
    std::fs::copy(fixture(name).join("checkpoint.json"), &checkpoint).unwrap();
    (dir, trail, checkpoint)
}

/// A generator of ids that cannot clash with the ones of the committed `trail-v1-v2`.
fn later_ids() -> SequenceIdGenerator {
    let ids = SequenceIdGenerator::new();
    for _ in 0..50 {
        ids.next_id();
    }
    ids
}

/// Writes the committed mixed fixture. Refuses to overwrite.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures_v1_v2_v3() {
    let target = fixture("trail-v1-v2-v3");
    assert!(
        !target.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        target.display()
    );
    std::fs::create_dir_all(&target).unwrap();
    let source = fixture("trail-v1-v2");
    std::fs::copy(source.join("trail.jsonl"), target.join("trail.jsonl")).unwrap();
    std::fs::copy(
        source.join("checkpoint.json"),
        target.join("checkpoint.json"),
    )
    .unwrap();
    let instance_id = instance_of(&target.join("trail.jsonl"));
    let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 16:50:00 UTC)));
    let mut writer = TrailWriter::open(
        &target.join("trail.jsonl"),
        &target.join("checkpoint.json"),
        clock,
    )
    .unwrap();
    let record = decision_v3(&later_ids(), instance_id, 9, V2Kind::EntryProposed);
    writer.append_decision_v3(&record).unwrap();
}

#[test]
fn a_trail_mixing_v1_v2_and_v3_verifies_and_reads() {
    let (_dir, trail, checkpoint) = copy_of("trail-v1-v2-v3");
    let report = verify(&instance_of(&trail), &trail, &checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 10);

    let lines = read_lines(&trail);
    let versions: Vec<u32> = lines
        .iter()
        .map(|l| decode_envelope(l.as_bytes()).unwrap().v)
        .collect();
    assert_eq!(versions, [1, 1, 1, 1, 2, 2, 2, 2, 2, 3]);
    for line in &lines {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        let record = decode_decision_v3(&envelope).unwrap();
        if envelope.v < 3 {
            assert!(record.policy_evaluations.is_empty(), "v{}", envelope.v);
            assert_eq!(record.policy_note, None);
            assert_eq!(record.risk_state, None);
        } else {
            assert_eq!(record.policy_evaluations.len(), 1);
            assert_eq!(record.policy_evaluations[0].verdict, Verdict::Approved);
            assert_eq!(record.policy_note, None);
            assert!(!record.base.pending_policy);
        }
    }
}

#[test]
fn a_v3_record_round_trips_through_its_stored_json() {
    let ids = SequenceIdGenerator::new();
    for kind in [V2Kind::EntryProposed, V2Kind::Declined, V2Kind::Skipped] {
        let record = decision_v3(&ids, ids.next_id(), 0, kind);
        let json = record.to_json().unwrap();
        assert_eq!(DecisionRecordV3::from_json(&json).unwrap(), record);
    }
}

#[test]
fn an_outcome_with_nothing_to_act_on_carries_the_note_and_no_evaluation() {
    let ids = SequenceIdGenerator::new();
    let record = decision_v3(&ids, ids.next_id(), 0, V2Kind::Declined);
    assert!(record.policy_evaluations.is_empty());
    assert_eq!(record.policy_note.as_deref(), Some(NO_POLICY_EVALUATION));
}

#[test]
fn validation_rejects_the_shapes_the_contract_forbids() {
    let ids = SequenceIdGenerator::new();
    let entry = decision_v3(&ids, ids.next_id(), 0, V2Kind::EntryProposed);
    assert_eq!(entry.base.outcome, Outcome::EntryProposed);

    // An entry proposal with no evaluation.
    let none = DecisionRecordV3::new(
        entry.base.clone(),
        Vec::new(),
        Some(NO_POLICY_EVALUATION.into()),
        None,
    );
    assert_eq!(none.to_json().unwrap_err().field, "policy_evaluations");
    // An entry proposal that also carries the "nothing to act on" note.
    let noted = DecisionRecordV3::new(
        entry.base.clone(),
        entry.policy_evaluations.clone(),
        Some(NO_POLICY_EVALUATION.into()),
        None,
    );
    assert_eq!(noted.to_json().unwrap_err().field, "policy_note");
    // A declined cycle with an evaluation, or without the note.
    let declined = decision_v3(&ids, ids.next_id(), 1, V2Kind::Declined);
    let with_eval = DecisionRecordV3::new(
        declined.base.clone(),
        entry.policy_evaluations.clone(),
        None,
        None,
    );
    assert!(with_eval.to_json().is_err());
    let no_note = DecisionRecordV3::new(declined.base.clone(), Vec::new(), None, None);
    assert_eq!(no_note.to_json().unwrap_err().field, "policy_note");
    // An evaluation of another cycle.
    let mut other = entry.clone();
    other.policy_evaluations[0].cycle_id = uuid::Uuid::from_u128(99);
    assert!(other.to_json().is_err());
}

#[test]
fn a_stored_v3_record_with_an_unknown_field_is_unreadable() {
    let ids = SequenceIdGenerator::new();
    let record = decision_v3(&ids, ids.next_id(), 0, V2Kind::Declined);
    let json = record
        .to_json()
        .unwrap()
        .replacen('{', "{\"future\":true,", 1);
    assert!(DecisionRecordV3::from_json(&json).is_err());
}

#[test]
fn a_v1_risk_event_after_a_v3_decision_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 16:05:00 UTC)));
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let mut writer = TrailWriter::open(&trail, &checkpoint, clock).unwrap();
    let ids = SequenceIdGenerator::new();
    let instance_id = ids.next_id();
    let record = decision_v3(&ids, instance_id, 0, V2Kind::EntryProposed);
    writer.append_decision_v3(&record).unwrap();
    let event = RiskEventEntry {
        event_id: ids.next_id(),
        instance_id,
        at: datetime!(2026-12-20 16:06:00 UTC),
        event: RiskEventKind::DailyReset,
        rule: None,
        measured: None,
        limit: None,
        resume: None,
        reason: "daily reset".into(),
        operator_action: None,
        state_before: "Running".into(),
        state_after: "Running".into(),
    };
    writer.append_risk_event(&event).unwrap();
    // A decision may follow the event.
    let next = decision_v3(&ids, instance_id, 1, V2Kind::Declined);
    writer.append_decision_v3(&next).unwrap();
    drop(writer);
    let report = verify(&instance_id, &trail, &checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 3);
    let lines = read_lines(&trail);
    assert!(lines[1].starts_with("{\"v\":1,") && lines[1].contains("\"kind\":\"risk_event\""));
}
