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
    // Entry 7 claims `v` = 10 and carries a field this program has never heard of.
    modify_line(&trail, 6, |l| {
        l.replacen("\"v\":1", "\"v\":10", 1)
            .replace("\"seq\":7,", "\"seq\":7,\"future\":true,")
    });
    let report = verify(&id, &trail, &checkpoint, None);
    assert_eq!(report.result, VerifyResult::Fail, "{report:#?}");
    let failure = report.failure.expect("a failure");
    assert_eq!(failure.kind, FailureKind::UnsupportedFormatVersion);
    assert_eq!(failure.position, Some(7));
    assert_eq!(failure.format_version, Some(10));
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
        "trail-v1-v2-v3-v4-v5-v6-v7",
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
        ai_spend: None,
        settings: None,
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

/// Format 8 (feature 011) reads every committed older entry as before: a decision names
/// `trend_following@1` with no style, an order or trade entry names the same profile, and an
/// `operator_action` body v1 still decodes (data-model.md `DecisionRecord.strategy_choice`,
/// `Execution entries.strategy`).
#[test]
fn the_v7_fixture_reads_as_trend_following_one_with_no_style() {
    use actrader::agents::strategy_profiles::{StrategyChoice, StrategyProfile};
    use actrader::audit::formats::decode_operator_action;
    use actrader::audit::record::ExecutionEntry;

    let lines = read_lines(&v7_fixture_dir().join("trail.jsonl"));
    let (mut decisions, mut strategy_events, mut actions) = (0, 0, 0);
    for line in &lines {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        match envelope.kind {
            EntryKind::Decision => {
                let record = decode_decision_v4(&envelope).unwrap();
                assert!(
                    record.strategy_choice.is_none(),
                    "stored bytes are not rewritten"
                );
                let choice = record.strategy_choice();
                assert_eq!(choice, StrategyChoice::default());
                assert_eq!(choice.profile(), StrategyProfile::TrendFollowing);
                assert_eq!(choice.version(), 1);
                assert_eq!(choice.chosen_style(), None);
                assert_eq!(
                    record.base.base.versions.strategy_profile,
                    "trend_following@1"
                );
                decisions += 1;
            }
            EntryKind::Execution => {
                let entry = ExecutionEntry::from_json(envelope.entry_bytes()).unwrap();
                assert!(entry.strategy.is_none());
                if matches!(entry.event.name(), "order_request" | "position_closed") {
                    assert_eq!(entry.strategy_choice(), StrategyChoice::default());
                    strategy_events += 1;
                }
            }
            EntryKind::OperatorAction => {
                let entry = decode_operator_action(&envelope).unwrap();
                assert_eq!(envelope.v, 1);
                assert_eq!(entry.v, 1);
                assert!(entry.settings.is_none());
                actions += 1;
            }
            _ => {}
        }
    }
    assert!(decisions > 0 && strategy_events > 0 && actions > 0);
}

/// The format 8 fixture: the committed `trail-v1-v2-v3-v4-v5-v6-v7` plus the entries feature 011
/// adds: format 8 decisions naming a strategy profile, a trade close carrying `strategy`, and
/// `operator_action` body v2 entries for a pending limit change, its promotion and a saved
/// profile (contracts/trail-entries-v8.md).
fn v8_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/audit/trail-v1-v2-v3-v4-v5-v6-v7-v8")
}

#[test]
fn the_committed_v1_to_v8_trail_verifies_unchanged_and_keeps_the_older_bytes() {
    let trail = v8_fixture_dir().join("trail.jsonl");
    let before = std::fs::read(&trail).unwrap();
    let report = verify(
        &instance_id(&trail),
        &trail,
        &v8_fixture_dir().join("checkpoint.json"),
        None,
    );
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert!(report.notes.is_empty(), "{report:#?}");
    assert_eq!(report.entries_checked, read_lines(&trail).len() as u64);
    assert_eq!(std::fs::read(&trail).unwrap(), before);

    let older = read_lines(&v7_fixture_dir().join("trail.jsonl"));
    let lines = read_lines(&trail);
    assert!(lines.len() > older.len(), "format 8 entries were appended");
    assert_eq!(lines[..older.len()], older[..], "older bytes are untouched");
}

#[test]
fn the_v1_to_v8_trail_holds_the_format_8_entries() {
    use actrader::agents::strategy_profiles::StrategyProfile;
    use actrader::audit::formats::decode_operator_action;
    use actrader::audit::record::ExecutionEntry;
    use actrader::control::request::ActionType;

    let older = read_lines(&v7_fixture_dir().join("trail.jsonl")).len();
    let lines = read_lines(&v8_fixture_dir().join("trail.jsonl"));
    let mut profiles = Vec::new();
    let mut closes = Vec::new();
    let mut actions = Vec::new();
    for line in &lines[older..] {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        match envelope.kind {
            EntryKind::Decision => {
                let record = decode_decision_v4(&envelope).unwrap();
                let choice = record.strategy_choice();
                assert_eq!(
                    record.base.base.versions.strategy_profile,
                    choice.profile().id()
                );
                profiles.push((choice.profile(), choice.chosen_style()));
            }
            EntryKind::Execution => {
                let entry = ExecutionEntry::from_json(envelope.entry_bytes()).unwrap();
                closes.push(entry.strategy_choice().profile());
            }
            EntryKind::OperatorAction => {
                let entry = decode_operator_action(&envelope).unwrap();
                assert_eq!(entry.v, 2);
                assert!(entry.settings.is_some());
                actions.push(entry.action_type);
            }
            other => panic!("unexpected {other:?} entry"),
        }
    }
    assert_eq!(
        profiles,
        [
            (StrategyProfile::Breakout, None),
            (
                StrategyProfile::Discretionary,
                Some(actrader::agents::strategy_profiles::Style::MeanReversion)
            ),
        ]
    );
    assert_eq!(closes, [StrategyProfile::Breakout]);
    assert_eq!(
        actions,
        [
            ActionType::LimitChange,
            ActionType::SettingsPromoted,
            ActionType::ConfigProfileSaved
        ]
    );
}

/// Writes the committed format 8 fixture. Refuses to overwrite.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures_v1_v2_v3_v4_v5_v6_v7_v8() {
    use actrader::agents::strategy_profiles::{StrategyChoice, StrategyProfile, Style};
    use actrader::audit::record::{
        ActionValues, ExecutionEntry, ExecutionEvent, ExitType, OperatorActionEntry,
        PositionClosed, SettingsChange, SettingsChangeKind, SettingsPromoted,
    };
    use actrader::control::request::{ActionType, Origin, Outcome};
    use actrader::domain::state::InstanceState;
    use common::policy::dec;
    use time::Duration;
    use uuid::Uuid;

    let dir = v8_fixture_dir();
    assert!(
        !dir.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        dir.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["trail.jsonl", "checkpoint.json"] {
        std::fs::copy(v7_fixture_dir().join(file), dir.join(file)).unwrap();
    }
    let trail = dir.join("trail.jsonl");
    let instance = instance_id(&trail);
    let at = datetime!(2026-12-30 09:00:00 UTC);
    let clock = Arc::new(ManualClock::new(at));
    let mut writer = TrailWriter::open(&trail, &dir.join("checkpoint.json"), clock).unwrap();
    // Past every id the older entries used.
    let ids = SequenceIdGenerator::new();
    for _ in 0..3000 {
        ids.next_id();
    }
    let mut tick = 0i64;
    let mut stamp = || {
        tick += 1;
        at + Duration::seconds(tick)
    };

    // One decision under `breakout@1`, one discretionary cycle whose Strategist chose a style.
    let choices = [
        StrategyChoice::new(StrategyProfile::Breakout, None).unwrap(),
        StrategyChoice::new(StrategyProfile::Discretionary, Some(Style::MeanReversion)).unwrap(),
    ];
    for (index, choice) in [(50, choices[0]), (51, choices[1])] {
        let mut record = decision_v6(&ids, instance, index, V2Kind::Declined);
        record.base.base.versions.record_format = 8;
        writer
            .append_decision_v6(&record.with_strategy(choice))
            .unwrap();
    }

    // A trade closed under the breakout profile.
    let closed = ExecutionEvent::PositionClosed(PositionClosed {
        exit_type: ExitType::Stop,
        gross_result: dec("-2.5"),
        fees_quote: dec("0.2"),
        net_result: dec("-2.7"),
        gap_risk_quote: dec("0.5"),
        dust_quantity: dec("0"),
        closed_at: stamp(),
    });
    let entry = ExecutionEntry::new(ids.next_id(), instance, stamp(), closed)
        .with_position(Uuid::now_v7())
        .with_strategy(choices[0]);
    writer.append_execution(&entry).unwrap();

    // A loosened limit that waits, the promotion that put it in force, and a saved profile.
    let values = ActionValues {
        state: InstanceState::Running,
        position_qty: None,
        stop: None,
        peak: Some(dec("10000")),
        threshold: "unlimited".to_owned(),
    };
    let action = |ids: &SequenceIdGenerator,
                  action_type: ActionType,
                  outcome: Outcome,
                  confirmed: bool,
                  text: &str,
                  settings: SettingsChange,
                  at: time::OffsetDateTime| OperatorActionEntry {
        v: 2,
        record_id: ids.next_id(),
        instance_id: instance,
        action_id: *ids.next_id().as_uuid(),
        action_type,
        origin: Origin::dashboard("3f9a1c2b4d5e6f70"),
        confirmation_text: text.to_owned(),
        confirmation_given: confirmed,
        outcome,
        refusal: None,
        before: values.clone(),
        after: values.clone(),
        kill: None,
        decision_ref: None,
        evaluation: None,
        ai_spend: None,
        settings: Some(settings),
        at,
    };
    let base_change = SettingsChange {
        setting: "instance_daily_loss".to_owned(),
        previous: "3%".to_owned(),
        new: "5%".to_owned(),
        in_force_before: "3%".to_owned(),
        kind: SettingsChangeKind::Loosen,
        bound: None,
        figures_used: vec![(
            "Instance capital at start of UTC day".to_owned(),
            "500 USDT".to_owned(),
        )],
        profile: None,
        profile_values: None,
        promoted: None,
    };
    let limit = action(
        &ids,
        ActionType::LimitChange,
        Outcome::Pending,
        true,
        "Instance daily loss 3 % → 5 %. The Instance halts after losing 25 USDT in one UTC day \
         (previously 15 USDT), based on Instance capital at the start of the UTC day: 500 USDT.",
        base_change.clone(),
        stamp(),
    );
    writer.append_operator_action(&limit).unwrap();
    let promoted_at = stamp();
    let promoted = action(
        &ids,
        ActionType::SettingsPromoted,
        Outcome::Done,
        false,
        "",
        SettingsChange {
            promoted: Some(SettingsPromoted {
                action_ids: vec![limit.action_id],
                in_force_from: promoted_at,
            }),
            ..base_change
        },
        promoted_at,
    );
    writer.append_operator_action(&promoted).unwrap();
    let saved = action(
        &ids,
        ActionType::ConfigProfileSaved,
        Outcome::Done,
        true,
        "Save the settings in force as the profile `cautious`.",
        SettingsChange {
            setting: "profile".to_owned(),
            previous: String::new(),
            new: "cautious".to_owned(),
            in_force_before: String::new(),
            kind: SettingsChangeKind::Unchanged,
            bound: None,
            figures_used: vec![],
            profile: Some("cautious".to_owned()),
            profile_values: Some(
                [("instance_daily_loss".to_owned(), "5%".to_owned())]
                    .into_iter()
                    .collect(),
            ),
            promoted: None,
        },
        stamp(),
    );
    writer.append_operator_action(&saved).unwrap();
}

// ---------------------------------------------------------------------------------------------
// Format 9 (feature 012): a committed v8 trail with usage entries still verifies, reads as v9
// with the new fields absent, and its spend figures are recomputed from the stored usage, where a
// usage with no computable cost is unknown, never zero (contracts/trail-entries-v9.md, QS24).
// ---------------------------------------------------------------------------------------------

/// Where the committed v8 trail with usage entries lives.
fn v8_to_v9_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/audit/v8_to_v9")
}

/// Entries in the committed `v8_to_v9` trail: three cycles of three usage entries each.
const V8_TO_V9_ENTRIES: u64 = 3;

/// `(known sum, unknown count)` over every usage entry of the trail's decisions.
fn recomputed_spend(trail: &Path) -> (rust_decimal::Decimal, usize) {
    let mut known = rust_decimal::Decimal::ZERO;
    let mut unknown = 0;
    for line in read_lines(trail) {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        if envelope.kind != EntryKind::Decision {
            continue;
        }
        for usage in decode_decision_v4(&envelope).unwrap().base.base.usage {
            match usage.cost.parse::<rust_decimal::Decimal>() {
                Ok(cost) => known += cost,
                Err(_) => unknown += 1,
            }
        }
    }
    (known, unknown)
}

#[test]
fn the_committed_v8_to_v9_trail_verifies_unchanged() {
    let dir = v8_to_v9_fixture_dir();
    let trail = dir.join("trail.jsonl");
    let before = std::fs::read(&trail).unwrap();
    let report = verify(
        &instance_id(&trail),
        &trail,
        &dir.join("checkpoint.json"),
        None,
    );
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert!(report.notes.is_empty(), "{report:#?}");
    assert_eq!(report.entries_checked, V8_TO_V9_ENTRIES);
    assert_eq!(std::fs::read(&trail).unwrap(), before);
}

#[test]
fn the_v8_to_v9_trail_recomputes_spend_with_the_uncomputable_usage_as_unknown() {
    let trail = v8_to_v9_fixture_dir().join("trail.jsonl");
    let (known, unknown) = recomputed_spend(&trail);
    assert_eq!(unknown, 1, "exactly one usage has no computable cost");
    assert_eq!(known.to_string(), "0.0095");
    for line in read_lines(&trail) {
        let envelope = decode_envelope(line.as_bytes()).unwrap();
        assert_eq!(envelope.v, 8);
        let record = decode_decision_v4(&envelope).unwrap();
        assert_eq!(record.base.base.versions.record_format, 8);
        assert!(record.ai_spend.is_none(), "format 8 has no ai_spend block");
    }
}

/// Writes the committed v8 trail with usage entries. Run while the program still writes format 8;
/// refuses to overwrite.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures_v8_to_v9() {
    let dir = v8_to_v9_fixture_dir();
    assert!(
        !dir.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        dir.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    use actrader::agents::strategy_profiles::StrategyChoice;
    use actrader::audit::checkpoint::Checkpoint;
    use actrader::gateway::usage::ai_cost;

    let clock = Arc::new(ManualClock::new(datetime!(2026-12-30 09:00:00 UTC)));
    let trail = dir.join("trail.jsonl");
    let checkpoint = dir.join("checkpoint.json");
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let mut writer = TrailWriter::open(&trail, &checkpoint, clock).unwrap();
    let ids = SequenceIdGenerator::new();
    let instance = ids.next_id();
    let at = datetime!(2026-12-30 09:00:00 UTC);
    let cycles = [
        ["0.001", "0.002", "0.0035"],
        ["0.001", "unknown", "0.002"],
        ["0", "0", "0"],
    ];
    for (index, costs) in cycles.into_iter().enumerate() {
        let mut record = decision_v6(&ids, instance, index as u64, V2Kind::Declined);
        record.base.base.versions.record_format = 8;
        let when = at + time::Duration::minutes(15 * index as i64);
        let usage: Vec<_> = record
            .base
            .base
            .usage
            .iter()
            .zip(costs)
            .map(|(u, cost)| common::spend::usage_entry(u.role, cost, when))
            .collect();
        assert_eq!(usage.len(), costs.len());
        record.base.base.ai_cost = ai_cost(&usage);
        record.base.base.usage = usage;
        writer
            .append_decision_v6(&record.with_strategy(StrategyChoice::default()))
            .unwrap();
    }
}
