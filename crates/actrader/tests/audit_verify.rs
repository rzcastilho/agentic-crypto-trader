//! US2 (003): the verifier names the first failing entry and its kind for every way a trail can
//! be damaged, and never changes a byte (FR-013..FR-017, SC-002, SC-003, SC-009).
//! Hermetic: tempdir files, `ManualClock`, deterministic ids; no network, no system clock.

mod common;

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::record::Correction;
use actrader::audit::trail::{TrailError, TrailWriter};
use actrader::audit::verify::{FailureKind, NoteKind, VerificationReport, VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, SequenceIdGenerator, UuidV7Generator};
use common::schema;
use common::trail::{BuiltTrail, FIRST_CLOSE, TrailBuilder, decision, read_lines, write_lines};
use proptest::prelude::*;
use serde_json::{Map, Value};

fn built(entries: u64) -> (tempfile::TempDir, BuiltTrail) {
    let dir = tempfile::tempdir().unwrap();
    let trail = TrailBuilder::new(dir.path()).entries(entries).build();
    (dir, trail)
}

fn check(t: &BuiltTrail) -> VerificationReport {
    let report = verify(&t.instance_id, &t.trail, &t.checkpoint, None);
    // Every report, pass or fail, is a document the contract describes (T040).
    let json = serde_json::to_value(&report).unwrap();
    schema::check(schema::VERIFY_REPORT, &json).unwrap_or_else(|e| panic!("{e}\n{json:#}"));
    report
}

#[track_caller]
fn assert_failure(report: &VerificationReport, kind: FailureKind, position: u64) {
    assert_eq!(report.result, VerifyResult::Fail, "{report:#?}");
    let failure = report.failure.as_ref().expect("a failure");
    assert_eq!(failure.kind, kind, "{report:#?}");
    assert_eq!(failure.position, Some(position), "{report:#?}");
    assert_eq!(report.entries_checked, position - 1, "{report:#?}");
}

/// Change a value inside line `position` (1-based) without touching its stored hash.
fn edit(t: &BuiltTrail, position: usize) {
    common::trail::modify_line(&t.trail, position - 1, |l| {
        assert!(l.contains("\"cycle_duration_ms\":100"));
        l.replace("\"cycle_duration_ms\":100", "\"cycle_duration_ms\":999")
    });
}

fn positions(n: usize) -> [usize; 3] {
    [1, n / 2, n]
}

#[test]
fn an_untouched_trail_passes() {
    let (_dir, t) = built(10);
    let report = check(&t);
    assert_eq!(report.result, VerifyResult::Pass);
    assert_eq!(report.entries_checked, 10);
    assert!(report.failure.is_none() && report.notes.is_empty());
    assert_eq!(report.instance_id, t.instance_id.to_string());
    assert_eq!(
        report.first_entry_at.as_deref(),
        Some("2026-12-20T16:05:00.3Z")
    );
    assert!(report.last_entry_at.is_some());
}

#[test]
fn the_trail_and_checkpoint_follow_their_contract_schemas() {
    let (_dir, t) = built(3);
    for line in read_lines(&t.trail) {
        let value: Value = serde_json::from_str(&line).unwrap();
        schema::check(schema::TRAIL_ENTRY, &value).unwrap_or_else(|e| panic!("{e}\n{value:#}"));
    }
    let checkpoint: Value =
        serde_json::from_str(&std::fs::read_to_string(&t.checkpoint).unwrap()).unwrap();
    schema::check(schema::CHECKPOINT, &checkpoint).unwrap();
    // The checker really rejects: a wrong hash shape and an extra field.
    let mut bad = checkpoint.clone();
    bad["last_hash"] = Value::from("xyz");
    assert!(schema::check(schema::CHECKPOINT, &bad).is_err());
    bad = checkpoint;
    bad["extra"] = Value::from(1);
    assert!(schema::check(schema::CHECKPOINT, &bad).is_err());
}

#[test]
fn an_empty_trail_passes_with_or_without_a_checkpoint() {
    let (_dir, t) = built(0);
    let report = check(&t);
    assert_eq!(report.result, VerifyResult::Pass);
    assert_eq!((report.entries_checked, report.first_entry_at), (0, None));
    std::fs::remove_file(&t.checkpoint).unwrap();
    assert_eq!(check(&t).result, VerifyResult::Pass);
}

#[test]
fn an_edited_entry_is_content_altered_at_that_entry() {
    for position in positions(10) {
        let (_dir, t) = built(10);
        edit(&t, position);
        assert_failure(&check(&t), FailureKind::ContentAltered, position as u64);
    }
}

#[test]
fn a_removed_entry_is_named_at_the_entry_after_the_gap() {
    for position in [1usize, 5] {
        let (_dir, t) = built(10);
        common::trail::remove_line(&t.trail, position - 1);
        assert_failure(&check(&t), FailureKind::EntryMissing, position as u64);
    }
    // Removing the last entry leaves a clean chain: only the checkpoint knows.
    let (_dir, t) = built(10);
    common::trail::remove_line(&t.trail, 9);
    let report = check(&t);
    assert_failure(&report, FailureKind::TrailTruncated, 10);
    assert_eq!(report.failure.unwrap().expected_entries, Some(10));
}

#[test]
fn an_inserted_or_duplicated_entry_is_out_of_order() {
    for position in [1usize, 5, 10] {
        let (_dir, t) = built(10);
        let mut lines = read_lines(&t.trail);
        let copy = lines[position - 1].clone();
        lines.insert(position, copy);
        write_lines(&t.trail, &lines);
        assert_failure(
            &check(&t),
            FailureKind::OutOfOrderOrInserted,
            position as u64 + 1,
        );
    }
}

#[test]
fn swapped_entries_are_found_at_the_first_of_the_two() {
    for position in [1usize, 5, 9] {
        let (_dir, t) = built(10);
        let mut lines = read_lines(&t.trail);
        lines.swap(position - 1, position);
        write_lines(&t.trail, &lines);
        assert_failure(&check(&t), FailureKind::EntryMissing, position as u64);
    }
}

#[test]
fn a_truncated_end_is_reported_with_both_counts() {
    let (_dir, t) = built(10);
    let lines = read_lines(&t.trail);
    write_lines(&t.trail, &lines[..7]);
    let report = check(&t);
    assert_failure(&report, FailureKind::TrailTruncated, 8);
    let failure = report.failure.unwrap();
    assert_eq!(failure.expected_entries, Some(10));
    assert!(
        failure
            .message
            .contains("checkpoint expects 10 entries, trail has 7")
    );
    // Everything cut away.
    write_lines(&t.trail, &[]);
    assert_failure(&check(&t), FailureKind::TrailTruncated, 1);
}

fn correction_json(id: &dyn IdGenerator, t: &BuiltTrail, seq: u64, target: &str) -> String {
    let correction = Correction {
        record_id: id.next_id(),
        instance_id: t.instance_id,
        written_at: FIRST_CLOSE,
        corrects_seq: seq,
        corrects_record_id: target.parse().unwrap(),
        corrected: Map::new(),
        reason: "fixture".into(),
    };
    serde_json::to_string(&correction).unwrap()
}

#[test]
fn a_bad_correction_is_named_at_its_own_position() {
    let ids = UuidV7Generator;
    for position in positions(6) {
        let (_dir, t) = built(6);
        let mut lines = read_lines(&t.trail);
        let prev = if position == 1 {
            actrader::audit::envelope::GENESIS_PREV.to_owned()
        } else {
            t.hashes[position - 2].clone()
        };
        let own = position as u64;
        // Points at itself (never an earlier entry), then at an earlier entry under the wrong id.
        let wrong_id = t.record_ids[0].to_string();
        let candidates = [
            (own, wrong_id.clone()),
            (own.saturating_sub(1).max(1), wrong_id),
        ];
        for (target_seq, target_id) in candidates {
            if target_seq < own
                && position > 1
                && target_id == t.record_ids[(target_seq - 1) as usize].to_string()
            {
                continue; // that pointer is correct; covered by the passing test below
            }
            let json = correction_json(&ids, &t, target_seq, &target_id);
            let line = Envelope::seal(1, own, EntryKind::Correction, &prev, json)
                .unwrap()
                .to_line();
            let mut damaged = lines.clone();
            damaged.insert(position - 1, line.trim_end().to_owned());
            write_lines(&t.trail, &damaged);
            assert_failure(&check(&t), FailureKind::BadCorrectionReference, own);
        }
        write_lines(&t.trail, &lines);
        lines.clear();
    }
}

#[test]
fn a_correction_naming_an_earlier_entry_passes_and_a_wrong_one_is_refused_up_front() {
    let (_dir, t) = built(5);
    let ids = UuidV7Generator;
    let clock = Arc::new(ManualClock::new(FIRST_CLOSE));
    let mut writer = TrailWriter::open(&t.trail, &t.checkpoint, clock).unwrap();
    let mut corrected = Map::new();
    corrected.insert("cycle_duration_ms".into(), Value::from(101));
    writer
        .append_correction(
            &ids,
            t.instance_id,
            2,
            t.record_ids[1],
            corrected.clone(),
            "typo",
        )
        .unwrap();
    // The writer refuses what the verifier would flag: wrong id, itself, a later entry, no reason.
    for (seq, target, reason) in [
        (2, t.record_ids[3], "x"),
        (6, t.record_ids[1], "x"),
        (7, t.record_ids[1], "x"),
        (0, t.record_ids[1], "x"),
        (2, t.record_ids[1], "  "),
    ] {
        let got =
            writer.append_correction(&ids, t.instance_id, seq, target, corrected.clone(), reason);
        assert!(
            matches!(got, Err(TrailError::Rejected(_))),
            "{seq}: {got:?}"
        );
    }
    drop(writer);
    let report = check(&t);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 6);
    let last = read_lines(&t.trail).pop().unwrap();
    let value: Value = serde_json::from_str(&last).unwrap();
    assert_eq!(value["kind"], "correction");
    schema::check(schema::TRAIL_ENTRY, &value).unwrap();
    // The corrected entry itself is untouched.
    assert!(read_lines(&t.trail)[1].contains("\"cycle_duration_ms\":100"));
}

#[test]
fn an_unreadable_entry_and_a_newer_format_are_told_apart_from_tampering() {
    for position in positions(10) {
        let (_dir, t) = built(10);
        common::trail::modify_line(&t.trail, position - 1, |_| "this is not json".into());
        assert_failure(&check(&t), FailureKind::UnreadableEntry, position as u64);
    }
    let (_dir, t) = built(10);
    common::trail::modify_line(&t.trail, 4, |l| {
        l.replacen("\"v\":1", "\"v\":11", 1)
            .replace("\"seq\":5,", "\"seq\":5,\"future\":true,")
    });
    let report = check(&t);
    assert_failure(&report, FailureKind::UnsupportedFormatVersion, 5);
    assert_eq!(report.failure.unwrap().format_version, Some(11));
}

#[test]
fn a_partly_written_final_entry_is_an_interrupted_write_when_nobody_is_writing() {
    let (_dir, t) = built(10);
    let mut text = std::fs::read_to_string(&t.trail).unwrap();
    text.truncate(text.len() - 60);
    std::fs::write(&t.trail, text).unwrap();
    assert_failure(&check(&t), FailureKind::InterruptedFinalWrite, 10);
}

#[test]
fn an_append_in_progress_is_not_a_finding() {
    let (_dir, t) = built(10);
    let clock = Arc::new(ManualClock::new(FIRST_CLOSE));
    let _writer = TrailWriter::open(&t.trail, &t.checkpoint, clock).unwrap();
    let mut file = OpenOptions::new().append(true).open(&t.trail).unwrap();
    file.write_all(b"{\"v\":1,\"seq\":11,\"kind\":\"deci")
        .unwrap();
    let report = check(&t);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 10);
    drop(_writer);
    assert_failure(&check(&t), FailureKind::InterruptedFinalWrite, 11);
}

fn replace_checkpoint(t: &BuiltTrail, count: u64, hash: &str) {
    let clock = ManualClock::new(FIRST_CLOSE);
    Checkpoint::replace(&t.checkpoint, count, hash, &clock).unwrap();
}

#[test]
fn a_checkpoint_ahead_of_the_trail_is_truncation_and_one_behind_is_a_note() {
    let (_dir, t) = built(10);
    replace_checkpoint(&t, 12, &"a".repeat(64));
    let report = check(&t);
    assert_failure(&report, FailureKind::TrailTruncated, 11);
    assert_eq!(report.failure.unwrap().expected_entries, Some(12));

    replace_checkpoint(&t, 8, &t.hashes[7]);
    let report = check(&t);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 10);
    assert_eq!(report.notes.len(), 1);
    assert_eq!(report.notes[0].kind, NoteKind::CheckpointBehind);
    assert_eq!(report.notes[0].entries, Some(2));

    replace_checkpoint(&t, 9, &t.hashes[8]);
    assert!(check(&t).notes[0].message.contains("1 entry"));
}

#[test]
fn a_checkpoint_fingerprint_that_differs_is_content_altered_at_that_entry() {
    let (_dir, t) = built(10);
    replace_checkpoint(&t, 10, &"b".repeat(64));
    assert_failure(&check(&t), FailureKind::ContentAltered, 10);
    replace_checkpoint(&t, 4, &t.hashes[5]);
    assert_failure(&check(&t), FailureKind::ContentAltered, 4);
}

#[test]
fn a_rewritten_chain_is_caught_by_the_checkpoint() {
    // Edit entry 3 and re-seal every entry after it so the chain is self-consistent.
    let (_dir, t) = built(6);
    let lines = read_lines(&t.trail);
    let mut prev = t.hashes[1].clone();
    let mut rewritten = lines[..2].to_vec();
    for (i, line) in lines.iter().enumerate().skip(2) {
        let mut envelope = Envelope::parse(line).unwrap();
        let mut entry = envelope.entry_bytes().to_owned();
        if i == 2 {
            entry = entry.replace("\"cycle_duration_ms\":100", "\"cycle_duration_ms\":7");
        }
        envelope = Envelope::seal(1, i as u64 + 1, envelope.kind, &prev, entry).unwrap();
        prev = envelope.hash.clone();
        rewritten.push(envelope.to_line().trim_end().to_owned());
    }
    write_lines(&t.trail, &rewritten);
    assert_failure(&check(&t), FailureKind::ContentAltered, 6);
}

#[test]
fn a_missing_checkpoint_or_trail_is_reported_by_name() {
    let (_dir, t) = built(5);
    std::fs::remove_file(&t.checkpoint).unwrap();
    let report = check(&t);
    assert_eq!(report.result, VerifyResult::Fail);
    let failure = report.failure.unwrap();
    assert_eq!(
        (failure.kind, failure.position),
        (FailureKind::CheckpointMissing, None)
    );
    assert!(failure.message.contains("checkpoint"));

    std::fs::remove_file(&t.trail).unwrap();
    let report = check(&t);
    let failure = report.failure.unwrap();
    assert_eq!(
        (failure.kind, failure.position),
        (FailureKind::TrailNotFound, None)
    );
    assert!(failure.message.contains("no audit trail found at"));
    assert_eq!(report.entries_checked, 0);
}

fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
    let mut all: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let meta = e.metadata().unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read(e.path()).unwrap(),
                meta.modified().unwrap(),
            )
        })
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

#[test]
fn verification_changes_no_byte_and_no_modification_time() {
    let (dir, t) = built(20);
    for damage in [false, true] {
        if damage {
            edit(&t, 7);
        }
        let before = snapshot(dir.path());
        let _ = check(&t);
        assert_eq!(snapshot(dir.path()), before, "damage: {damage}");
    }
}

#[test]
fn a_thousand_entries_pass() {
    let (_dir, t) = built(1_000);
    let report = check(&t);
    assert_eq!(report.result, VerifyResult::Pass);
    assert_eq!(report.entries_checked, 1_000);
}

/// SC-002: 100,000 entries in under a minute. Run in release:
/// `cargo test --release -p actrader --test audit_verify -- --ignored verify_100k_entries`.
#[test]
#[ignore = "slow; run in release mode"]
fn verify_100k_entries() {
    const COUNT: u64 = 100_000;
    let dir = tempfile::tempdir().unwrap();
    let ids = SequenceIdGenerator::new();
    let instance_id = ids.next_id();
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    let mut out = std::io::BufWriter::new(std::fs::File::create(&trail).unwrap());
    let mut prev = actrader::audit::envelope::GENESIS_PREV.to_owned();
    for index in 0..COUNT {
        // Spread the closes over the calendar; the writer's ordering rule is not under test here.
        let json = decision(&ids, instance_id, index).to_json().unwrap();
        let envelope = Envelope::seal(1, index + 1, EntryKind::Decision, &prev, json).unwrap();
        out.write_all(envelope.to_line().as_bytes()).unwrap();
        prev = envelope.hash;
    }
    out.flush().unwrap();
    Checkpoint::replace(&checkpoint, COUNT, &prev, &ManualClock::new(FIRST_CLOSE)).unwrap();

    let started = Instant::now();
    let report = verify(&instance_id, &trail, &checkpoint, None);
    let took = started.elapsed();
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, COUNT);
    assert!(
        took.as_secs() < 60,
        "verifying {COUNT} entries took {took:?}"
    );
}

#[derive(Debug, Clone, Copy)]
enum Tamper {
    Edit,
    Remove,
    Duplicate,
    Swap,
    Truncate,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Any single tampering is found at the right entry with the right kind (SC-003).
    #[test]
    fn random_tampering_names_the_first_failing_entry(
        n in 2usize..=12,
        at in 0usize..1_000,
        kind in prop_oneof![
            Just(Tamper::Edit), Just(Tamper::Remove), Just(Tamper::Duplicate),
            Just(Tamper::Swap), Just(Tamper::Truncate),
        ],
    ) {
        let (_dir, t) = built(n as u64);
        let mut position = at % n + 1; // 1..=n
        let mut lines = read_lines(&t.trail);
        let (expected_kind, expected_position) = match kind {
            Tamper::Edit => {
                edit(&t, position);
                (FailureKind::ContentAltered, position)
            }
            Tamper::Remove => {
                lines.remove(position - 1);
                write_lines(&t.trail, &lines);
                if position < n {
                    (FailureKind::EntryMissing, position)
                } else {
                    (FailureKind::TrailTruncated, n)
                }
            }
            Tamper::Duplicate => {
                let copy = lines[position - 1].clone();
                lines.insert(position, copy);
                write_lines(&t.trail, &lines);
                (FailureKind::OutOfOrderOrInserted, position + 1)
            }
            Tamper::Swap => {
                position = position.min(n - 1);
                lines.swap(position - 1, position);
                write_lines(&t.trail, &lines);
                (FailureKind::EntryMissing, position)
            }
            Tamper::Truncate => {
                write_lines(&t.trail, &lines[..position - 1]);
                (FailureKind::TrailTruncated, position)
            }
        };
        let report = check(&t);
        prop_assert_eq!(report.result, VerifyResult::Fail);
        let failure = report.failure.as_ref().unwrap();
        prop_assert_eq!(failure.kind, expected_kind);
        prop_assert_eq!(failure.position, Some(expected_position as u64));
        prop_assert_eq!(report.entries_checked, expected_position as u64 - 1);
    }
}
