//! US5 (003): the committed v1 trail keeps verifying under later program versions, and an entry
//! written by a newer record format is reported as a version problem, not as tampering
//! (FR-034, FR-035, SC-009). Hermetic: reads committed files, copies them to a tempdir.
//!
//! The fixture under `fixtures/audit/trail-v1/` is written once by the `#[ignore]` generator
//! (`mise run fixtures-audit`) and never rewritten afterwards: its purpose is to be an old file.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::audit::envelope::EntryKind;
use actrader::audit::formats::{decode_decision_v4, decode_envelope};
use actrader::audit::trail::TrailWriter;
use actrader::audit::verify::{FailureKind, VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use common::approval::{all_six_events, approval_entry, cancelled_by_re_check, sample_request};
use common::trail::{
    TrailBuilder, V2Kind, decision_v5, decision_v6, decision_v7, modify_line, read_lines,
};
use time::macros::datetime;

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
    // Entry 7 claims `v` = 8 and carries a field this program has never heard of.
    modify_line(&trail, 6, |l| {
        l.replacen("\"v\":1", "\"v\":8", 1)
            .replace("\"seq\":7,", "\"seq\":7,\"future\":true,")
    });
    let report = verify(&id, &trail, &checkpoint, None);
    assert_eq!(report.result, VerifyResult::Fail, "{report:#?}");
    let failure = report.failure.expect("a failure");
    assert_eq!(failure.kind, FailureKind::UnsupportedFormatVersion);
    assert_eq!(failure.position, Some(7));
    assert_eq!(failure.format_version, Some(8));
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

/// The format 5 fixture: the committed `trail-v1-v2-v3-v4` plus two format 5 decisions, one for
/// each provider (contracts/trail-entry-v5.md).
fn v5_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audit/trail-v1-v2-v3-v4-v5")
}

#[test]
fn the_committed_v1_to_v5_trail_verifies_unchanged() {
    let trail = v5_fixture_dir().join("trail.jsonl");
    let before = std::fs::read(&trail).unwrap();
    let report = verify(
        &instance_id(&trail),
        &trail,
        &v5_fixture_dir().join("checkpoint.json"),
        None,
    );
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert!(report.notes.is_empty(), "{report:#?}");
    assert_eq!(report.entries_checked, read_lines(&trail).len() as u64);
    assert_eq!(std::fs::read(&trail).unwrap(), before);
}

#[test]
fn the_v1_to_v5_trail_reads_with_providers_only_on_format_5() {
    let older = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/audit/trail-v1-v2-v3-v4/trail.jsonl");
    let lines = read_lines(&v5_fixture_dir().join("trail.jsonl"));
    let older = read_lines(&older);
    assert_eq!(lines[..older.len()], older[..], "older bytes are untouched");

    let mut providers = Vec::new();
    for line in &lines {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        if envelope.kind != EntryKind::Decision {
            continue;
        }
        for usage in decode_decision_v4(&envelope).unwrap().base.base.usage {
            assert_eq!(usage.provider.is_some(), envelope.v == 5, "v{}", envelope.v);
            providers.extend(usage.provider);
        }
    }
    assert!(providers.iter().any(|p| p == "anthropic"));
    assert!(providers.iter().any(|p| p == "claude_code"));
}

/// Writes the committed format 5 fixture. Refuses to overwrite.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures_v1_v2_v3_v4_v5() {
    let dir = v5_fixture_dir();
    assert!(
        !dir.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        dir.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audit/trail-v1-v2-v3-v4");
    for file in ["trail.jsonl", "checkpoint.json"] {
        std::fs::copy(source.join(file), dir.join(file)).unwrap();
    }
    let trail = dir.join("trail.jsonl");
    let instance = instance_id(&trail);
    let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 18:00:00 UTC)));
    let mut writer = TrailWriter::open(&trail, &dir.join("checkpoint.json"), clock).unwrap();
    // Past every id the older entries used.
    let ids = SequenceIdGenerator::new();
    for _ in 0..500 {
        ids.next_id();
    }
    let first = decision_v5(&ids, instance, 20, V2Kind::EntryProposed);
    writer.append_decision_v4(&first).unwrap();
    let mut second = decision_v5(&ids, instance, 21, V2Kind::Declined);
    for usage in &mut second.base.base.usage {
        usage.provider = Some("claude_code".into());
    }
    writer.append_decision_v4(&second).unwrap();
}

/// The format 6 fixture: the committed `trail-v1-v2-v3-v4-v5` plus a decision awaiting approval,
/// every `approval` event of one request, a second request cancelled by its re-check, and the two
/// new discard reasons (contracts/trail-entries-v6.md).
fn v6_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6")
}

#[test]
fn the_committed_v1_to_v6_trail_verifies_unchanged_and_keeps_the_older_bytes() {
    let trail = v6_fixture_dir().join("trail.jsonl");
    let before = std::fs::read(&trail).unwrap();
    let report = verify(
        &instance_id(&trail),
        &trail,
        &v6_fixture_dir().join("checkpoint.json"),
        None,
    );
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert!(report.notes.is_empty(), "{report:#?}");
    assert_eq!(report.entries_checked, read_lines(&trail).len() as u64);
    assert_eq!(std::fs::read(&trail).unwrap(), before);

    let older = read_lines(&v5_fixture_dir().join("trail.jsonl"));
    let lines = read_lines(&trail);
    assert_eq!(lines[..older.len()], older[..], "older bytes are untouched");
}

#[test]
fn the_v1_to_v6_trail_holds_format_6_decisions_and_every_approval_event() {
    let lines = read_lines(&v6_fixture_dir().join("trail.jsonl"));
    let mut events = std::collections::BTreeSet::new();
    let mut awaiting = 0;
    let mut discards = Vec::new();
    for line in &lines {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        match envelope.kind {
            EntryKind::Approval => {
                let entry = actrader::audit::formats::decode_approval(&envelope).unwrap();
                events.insert(entry.event.name());
            }
            EntryKind::Decision if envelope.v == 6 => {
                let record = decode_decision_v4(&envelope).unwrap();
                awaiting += usize::from(record.approval_request_id.is_some());
                discards.extend(record.discard.map(|d| d.reason));
            }
            _ => {}
        }
    }
    assert_eq!(
        events.into_iter().collect::<Vec<_>>(),
        [
            "control_attempt",
            "created",
            "operator_action",
            "re_check",
            "status",
            "threshold_changed"
        ]
    );
    assert_eq!(awaiting, 2);
    assert_eq!(
        discards,
        ["approval_request_pending", "approval_request_not_recorded"]
    );
}

/// Writes the committed format 6 fixture. Refuses to overwrite.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures_v1_v2_v3_v4_v5_v6() {
    use actrader::audit::record::{
        Discard, NoActionReason, OriginalDecision, OutcomeReason, Reason,
    };
    use time::Duration;

    let dir = v6_fixture_dir();
    assert!(
        !dir.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        dir.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["trail.jsonl", "checkpoint.json"] {
        std::fs::copy(v5_fixture_dir().join(file), dir.join(file)).unwrap();
    }
    let trail = dir.join("trail.jsonl");
    let instance = instance_id(&trail);
    let clock = Arc::new(ManualClock::new(datetime!(2026-12-21 09:00:00 UTC)));
    let mut writer = TrailWriter::open(&trail, &dir.join("checkpoint.json"), clock).unwrap();
    // Past every id the older entries used.
    let ids = SequenceIdGenerator::new();
    for _ in 0..1000 {
        ids.next_id();
    }
    let at = datetime!(2026-12-21 09:00:00 UTC);
    let mut tick = 0i64;
    let mut stamp = || {
        tick += 1;
        at + Duration::seconds(tick)
    };

    // First request: threshold set, parked, a control attempt, approved reduced.
    let first_record = decision_v6(&ids, instance, 30, V2Kind::EntryProposed);
    let first_cycle = *first_record.base.base.record_id.as_uuid();
    let first = sample_request(&ids, instance, first_cycle, first_cycle, at);
    writer
        .append_decision_v6(&first_record.awaiting_approval(first.request_id))
        .unwrap();
    for event in all_six_events(&first) {
        writer
            .append_approval(&approval_entry(&ids, instance, stamp(), event))
            .unwrap();
    }

    // Second request: parked, then cancelled because its re-check failed.
    let second_record = decision_v6(&ids, instance, 31, V2Kind::EntryProposed);
    let second_cycle = *second_record.base.base.record_id.as_uuid();
    let second = sample_request(&ids, instance, second_cycle, second_cycle, at);
    writer
        .append_decision_v6(&second_record.awaiting_approval(second.request_id))
        .unwrap();
    writer
        .append_approval(&approval_entry(
            &ids,
            instance,
            stamp(),
            actrader::audit::record::ApprovalEvent::Created(Box::new(second.clone())),
        ))
        .unwrap();
    writer
        .append_approval(&approval_entry(
            &ids,
            instance,
            stamp(),
            cancelled_by_re_check(second.request_id),
        ))
        .unwrap();

    // The two discard reasons, each in its own cycle.
    for (index, reason, no_action) in [
        (
            32,
            "approval_request_pending",
            NoActionReason::ApprovalRequestPending,
        ),
        (
            33,
            "approval_request_not_recorded",
            NoActionReason::ApprovalRequestNotRecorded,
        ),
    ] {
        let mut record = decision_v6(&ids, instance, index, V2Kind::Declined);
        record.discard = Some(Discard {
            reason: reason.to_owned(),
            requested: None,
            held: None,
            original_decision: OriginalDecision::Entry,
        });
        record.base.base.outcome_reason = Some(OutcomeReason {
            reason: Reason::NoAction(no_action),
            detail: "discarded".to_owned(),
        });
        writer.append_decision_v6(&record).unwrap();
    }
}

/// The format 7 fixture: the committed `trail-v1-v2-v3-v4-v5-v6` plus the entries feature 010
/// adds: a kill and a refused close as `operator_action` entries, decisions taken by the Operator
/// and by the kill switch, and the `residual`, `flatten_attempt` and `protection_restored`
/// execution entries (contracts/trail-entries-v7.md).
fn v7_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7")
}

/// Every older fixture, oldest first, with the directory the next one was copied from.
fn older_fixture_dirs() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audit");
    [
        "trail-v1",
        "trail-v1-v2",
        "trail-v1-v2-v3",
        "trail-v1-v2-v3-v4",
        "trail-v1-v2-v3-v4-v5",
        "trail-v1-v2-v3-v4-v5-v6",
    ]
    .iter()
    .map(|name| root.join(name))
    .collect()
}

#[test]
fn the_committed_v1_to_v7_trail_verifies_unchanged_and_keeps_the_older_bytes() {
    let trail = v7_fixture_dir().join("trail.jsonl");
    let before = std::fs::read(&trail).unwrap();
    let report = verify(
        &instance_id(&trail),
        &trail,
        &v7_fixture_dir().join("checkpoint.json"),
        None,
    );
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert!(report.notes.is_empty(), "{report:#?}");
    assert_eq!(report.entries_checked, read_lines(&trail).len() as u64);
    assert_eq!(std::fs::read(&trail).unwrap(), before);

    let older = read_lines(&v6_fixture_dir().join("trail.jsonl"));
    let lines = read_lines(&trail);
    assert!(lines.len() > older.len(), "format 7 entries were appended");
    assert_eq!(lines[..older.len()], older[..], "older bytes are untouched");
}

#[test]
fn every_older_fixture_still_verifies_and_is_byte_for_byte_unchanged() {
    // The bytes the fixtures had when committed: each one is a prefix of the next.
    let dirs = older_fixture_dirs();
    for dir in &dirs {
        let trail = dir.join("trail.jsonl");
        let report = verify(
            &instance_id(&trail),
            &trail,
            &dir.join("checkpoint.json"),
            None,
        );
        assert_eq!(
            report.result,
            VerifyResult::Pass,
            "{}: {report:#?}",
            dir.display()
        );
    }
    for pair in dirs.windows(2).skip(1) {
        let older = read_lines(&pair[0].join("trail.jsonl"));
        let newer = read_lines(&pair[1].join("trail.jsonl"));
        assert_eq!(
            newer[..older.len()],
            older[..],
            "{} extends {} without touching it",
            pair[1].display(),
            pair[0].display()
        );
    }
}

#[test]
fn the_v1_to_v7_trail_holds_the_format_7_entries() {
    let lines = read_lines(&v7_fixture_dir().join("trail.jsonl"));
    let mut actions = Vec::new();
    let mut initiators = Vec::new();
    let mut events = Vec::new();
    for line in &lines {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        match envelope.kind {
            EntryKind::OperatorAction => {
                let entry = actrader::audit::formats::decode_operator_action(&envelope).unwrap();
                actions.push((entry.action_type, entry.outcome));
            }
            EntryKind::Decision if envelope.v == 7 => {
                initiators.push(decode_decision_v4(&envelope).unwrap().initiator);
            }
            EntryKind::Execution => {
                let entry =
                    actrader::audit::record::ExecutionEntry::from_json(envelope.entry_bytes())
                        .unwrap();
                events.push(serde_json::to_value(&entry.event).unwrap()["event"].to_string());
            }
            _ => {}
        }
    }
    use actrader::audit::record::Initiator;
    use actrader::control::request::{ActionType, Outcome};
    assert!(
        actions.contains(&(ActionType::Kill, Outcome::Done)),
        "{actions:?}"
    );
    assert!(
        actions.contains(&(ActionType::ClosePosition, Outcome::Refused)),
        "{actions:?}"
    );
    assert_eq!(initiators, [Initiator::Operator, Initiator::KillSwitch]);
    for name in ["residual", "flatten_attempt", "protection_restored"] {
        assert!(
            events.iter().any(|e| e.contains(name)),
            "{name} missing from {events:?}"
        );
    }
}

/// Writes the committed format 7 fixture. Refuses to overwrite.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures_v1_v2_v3_v4_v5_v6_v7() {
    use actrader::audit::record::{
        ActionValues, ExecutionEntry, ExecutionEvent, FlattenAttempt, FlattenAttemptOutcome,
        Initiator, KillDetail, OperatorActionEntry, ProtectionRestored, Refusal, Residual,
    };
    use actrader::control::request::{ActionType, KillChoice, Origin, Outcome};
    use actrader::domain::state::InstanceState;
    use common::policy::dec;
    use time::Duration;
    use uuid::Uuid;

    let dir = v7_fixture_dir();
    assert!(
        !dir.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        dir.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["trail.jsonl", "checkpoint.json"] {
        std::fs::copy(v6_fixture_dir().join(file), dir.join(file)).unwrap();
    }
    let trail = dir.join("trail.jsonl");
    let instance = instance_id(&trail);
    let at = datetime!(2026-12-28 10:15:03 UTC);
    let clock = Arc::new(ManualClock::new(at));
    let mut writer = TrailWriter::open(&trail, &dir.join("checkpoint.json"), clock).unwrap();
    // Past every id the older entries used.
    let ids = SequenceIdGenerator::new();
    for _ in 0..2000 {
        ids.next_id();
    }
    let mut tick = 0i64;
    let mut stamp = || {
        tick += 1;
        at + Duration::seconds(tick)
    };
    let values = |state: InstanceState, quantity: &str| ActionValues {
        state,
        position_qty: Some(dec(quantity)),
        stop: Some(dec("90.00")),
        peak: Some(dec("10000")),
        threshold: "unlimited".to_owned(),
    };

    // The Operator's kill, keeping the position; then a close the desk refused.
    let kill = OperatorActionEntry {
        v: 1,
        record_id: ids.next_id(),
        instance_id: instance,
        action_id: *ids.next_id().as_uuid(),
        action_type: ActionType::Kill,
        origin: Origin::dashboard("3f9a1c2b4d5e6f70"),
        confirmation_text: "Cancels the pending entry order and keeps the position.".to_owned(),
        confirmation_given: true,
        outcome: Outcome::Done,
        refusal: None,
        before: values(InstanceState::Running, "0.5"),
        after: values(InstanceState::Killed, "0.5"),
        kill: Some(KillDetail {
            choice: KillChoice::KeepPositions,
        }),
        decision_ref: None,
        evaluation: None,
        at: stamp(),
    };
    writer.append_operator_action(&kill).unwrap();
    let mut refused = kill.clone();
    refused.record_id = ids.next_id();
    refused.action_id = *ids.next_id().as_uuid();
    refused.action_type = ActionType::ClosePosition;
    refused.origin = Origin::CommandLine;
    refused.kill = None;
    refused.outcome = Outcome::Refused;
    refused.after = refused.before.clone();
    refused.refusal = Some(Refusal {
        rule_id: "residual_below_minimum".to_owned(),
        measured: Some("0.0004".to_owned()),
        limit: Some("0.001".to_owned()),
        message: "residual below the minimum order size".to_owned(),
    });
    refused.at = stamp();
    writer.append_operator_action(&refused).unwrap();

    // One decision taken by the Operator, one by the kill switch.
    for (index, initiator) in [(40, Initiator::Operator), (41, Initiator::KillSwitch)] {
        let record = decision_v7(&ids, instance, index, V2Kind::Declined).initiated_by(initiator);
        writer.append_decision_v6(&record).unwrap();
    }

    // The three execution entries the flatten and the loss halt add.
    let position = Uuid::now_v7();
    for event in [
        ExecutionEvent::Residual(Residual {
            quantity: dec("0.0004"),
            min_quantity: dec("0.001"),
            at: stamp(),
        }),
        ExecutionEvent::FlattenAttempt(FlattenAttempt {
            attempt: 2,
            outcome: FlattenAttemptOutcome::NoPrice,
            next_at: Some(at + Duration::seconds(30)),
        }),
        ExecutionEvent::ProtectionRestored(ProtectionRestored {
            stop_order: Uuid::now_v7(),
            target_order: None,
            quantity: dec("0.5"),
        }),
    ] {
        let entry =
            ExecutionEntry::new(ids.next_id(), instance, stamp(), event).with_position(position);
        writer.append_execution(&entry).unwrap();
    }
}
