//! Decision Record format 7, the `operator_action` entry and the three new execution entries
//! (feature 010, contracts/trail-entries-v7.md): `initiator` defaults to `agents` below format 7,
//! the new triggers and reasons are format 7 only, every new entry appends, verifies and reads
//! back, and readers keep accepting formats 1-6. Hermetic.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{
    DecodeError, decode_decision_v4, decode_envelope, decode_operator_action,
};
use actrader::audit::record::{
    AbandonReason, ActionValues, ApprovalReason, DecisionRecordV4, ExecutionEntry, ExecutionEvent,
    FlattenAttempt, FlattenAttemptOutcome, Initiator, KillDetail, OperatorActionEntry,
    OutcomeReason, ProtectionRestored, Reason, Refusal, Residual, Trigger,
};
use actrader::audit::trail::{TrailError, TrailWriter};
use actrader::audit::verify::{FailureKind, VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::control::request::{ActionType, KillChoice, Origin, Outcome};
use actrader::domain::state::InstanceState;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use common::policy::dec;
use common::trail::{V2Kind, decision_v5, decision_v6, decision_v7, modify_line, read_lines};
use serde_json::Value;
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

const AT: OffsetDateTime = datetime!(2026-12-28 10:15:03 UTC);

struct Rig {
    _dir: tempfile::TempDir,
    trail: PathBuf,
    checkpoint: PathBuf,
    ids: SequenceIdGenerator,
    instance: InstanceId,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let trail = dir.path().join("trail.jsonl");
        let checkpoint = dir.path().join("checkpoint.json");
        let clock = ManualClock::new(datetime!(2026-12-20 16:05:00 UTC));
        Checkpoint::create_empty(&checkpoint, &clock).unwrap();
        let ids = SequenceIdGenerator::new();
        let instance = ids.next_id();
        Self {
            _dir: dir,
            trail,
            checkpoint,
            ids,
            instance,
        }
    }

    fn writer(&self) -> TrailWriter {
        let clock = Arc::new(ManualClock::new(AT));
        TrailWriter::open(&self.trail, &self.checkpoint, clock).unwrap()
    }

    fn v7(&self, index: u64, kind: V2Kind) -> DecisionRecordV4 {
        decision_v7(&self.ids, self.instance, index, kind)
    }

    fn assert_verifies(&self, entries: u64) {
        let report = verify(&self.instance, &self.trail, &self.checkpoint, None);
        assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
        assert_eq!(report.entries_checked, entries);
    }
}

fn envelopes(trail: &Path) -> Vec<Envelope> {
    read_lines(trail)
        .iter()
        .map(|l| decode_envelope(l.as_bytes()).unwrap())
        .collect()
}

fn values(state: InstanceState) -> ActionValues {
    ActionValues {
        state,
        position_qty: Some(dec("0.5")),
        stop: Some(dec("90.00")),
        peak: Some(dec("10000")),
        threshold: "unlimited".to_owned(),
    }
}

fn kill_entry(rig: &Rig) -> OperatorActionEntry {
    OperatorActionEntry {
        v: 1,
        record_id: rig.ids.next_id(),
        instance_id: rig.instance,
        action_id: *rig.ids.next_id().as_uuid(),
        action_type: ActionType::Kill,
        origin: Origin::dashboard("3f9a1c2b4d5e6f70"),
        confirmation_text: "Cancels the pending entry order and keeps the position.".to_owned(),
        confirmation_given: true,
        outcome: Outcome::Done,
        refusal: None,
        before: values(InstanceState::Running),
        after: values(InstanceState::Killed),
        kill: Some(KillDetail {
            choice: KillChoice::KeepPositions,
        }),
        decision_ref: None,
        evaluation: None,
        settings: None,
        ai_spend: None,
        at: AT,
    }
}

#[test]
fn a_new_decision_is_written_as_format_7_with_its_initiator() {
    let rig = Rig::new();
    let record = rig.v7(0, V2Kind::Declined);
    assert_eq!(record.base.base.versions.record_format, 7);
    assert_eq!(record.initiator, Initiator::Agents);
    rig.writer().append_decision_v6(&record).unwrap();
    let envelope = envelopes(&rig.trail).remove(0);
    assert_eq!(envelope.v, 7);
    let body: Value = serde_json::from_str(envelope.entry_bytes()).unwrap();
    assert_eq!(body["versions"]["record_format"], 7);
    assert_eq!(body["initiator"], "agents");
    assert_eq!(decode_decision_v4(&envelope).unwrap(), record);
    rig.assert_verifies(1);
}

#[test]
fn initiator_round_trips_and_is_absent_from_older_formats() {
    let rig = Rig::new();
    for initiator in [Initiator::Operator, Initiator::KillSwitch] {
        let record = rig.v7(0, V2Kind::Declined).initiated_by(initiator);
        let json = record.to_json().unwrap();
        assert_eq!(DecisionRecordV4::from_json(&json).unwrap(), record);
    }
    // Format 6 stores no `initiator`; reading it back gives `agents`.
    let v6 = decision_v6(&rig.ids, rig.instance, 0, V2Kind::Declined);
    let body: Value = serde_json::from_str(&v6.to_json().unwrap()).unwrap();
    assert!(body.get("initiator").is_none());
    assert_eq!(
        DecisionRecordV4::from_json(&v6.to_json().unwrap())
            .unwrap()
            .initiator,
        Initiator::Agents
    );
}

#[test]
fn format_7_only_values_are_refused_in_older_formats() {
    let rig = Rig::new();
    let mut old = decision_v6(&rig.ids, rig.instance, 0, V2Kind::Declined);
    old.initiator = Initiator::Operator;
    assert!(old.to_json().is_err(), "initiator needs format 7");
    for trigger in [Trigger::Requested, Trigger::Operator, Trigger::KillSwitch] {
        let mut old = decision_v5(&rig.ids, rig.instance, 0, V2Kind::Declined);
        old.base.base.trigger = trigger;
        assert!(old.to_json().is_err(), "{trigger:?} needs format 7");
        let mut new = rig.v7(0, V2Kind::Declined);
        new.base.base.trigger = trigger;
        assert!(new.to_json().is_ok(), "{trigger:?} is valid in format 7");
    }
}

#[test]
fn the_kill_reasons_exist_from_format_7() {
    assert_eq!(
        serde_json::to_string(&AbandonReason::Kill).unwrap(),
        "\"kill\""
    );
    assert_eq!(
        serde_json::to_string(&ApprovalReason::KillSwitch).unwrap(),
        "\"kill_switch\""
    );
    let rig = Rig::new();
    let mut abandoned = rig.v7(0, V2Kind::Declined);
    abandoned.base.base.outcome_reason = Some(OutcomeReason {
        reason: Reason::Abandoned(AbandonReason::Kill),
        detail: "abandoned by kill".to_owned(),
    });
    // The reason belongs to the abandoned outcome: a no_action record refuses it.
    assert!(abandoned.to_json().is_err());
}

#[test]
fn an_operator_action_appends_verifies_and_reads_back() {
    let rig = Rig::new();
    let entry = kill_entry(&rig);
    rig.writer().append_operator_action(&entry).unwrap();
    let envelope = envelopes(&rig.trail).remove(0);
    assert_eq!(envelope.kind, EntryKind::OperatorAction);
    assert_eq!(envelope.v, 1);
    let body: Value = serde_json::from_str(envelope.entry_bytes()).unwrap();
    assert_eq!(body["action_type"], "kill");
    assert_eq!(body["origin"]["kind"], "dashboard");
    assert_eq!(body["origin"]["session"], "3f9a1c2b4d5e6f70");
    assert_eq!(body["kill"]["choice"], "keep_positions");
    assert_eq!(body["before"]["position_qty"], "0.5");
    assert_eq!(decode_operator_action(&envelope).unwrap(), entry);
    rig.assert_verifies(1);
}

#[test]
fn a_refused_operator_action_keeps_its_reason_and_changes_nothing() {
    let rig = Rig::new();
    let mut entry = kill_entry(&rig);
    entry.action_type = ActionType::ClosePosition;
    entry.kill = None;
    entry.outcome = Outcome::Refused;
    entry.after = entry.before.clone();
    entry.refusal = Some(Refusal {
        rule_id: "residual_below_minimum".to_owned(),
        measured: Some("0.0001".to_owned()),
        limit: Some("0.001".to_owned()),
        message: "residual below the minimum order size".to_owned(),
    });
    rig.writer().append_operator_action(&entry).unwrap();
    let back = decode_operator_action(&envelopes(&rig.trail).remove(0)).unwrap();
    assert_eq!(back, entry);
    rig.assert_verifies(1);
}

#[test]
fn an_operator_action_that_breaks_its_own_rules_is_refused() {
    let rig = Rig::new();
    type Edit = Box<dyn Fn(&mut OperatorActionEntry)>;
    let cases: Vec<(&str, Edit)> = vec![
        ("v", Box::new(|e| e.v = 4)),
        (
            "confirmation_given",
            Box::new(|e| e.confirmation_given = false),
        ),
        ("refusal", Box::new(|e| e.outcome = Outcome::Refused)),
        (
            "after",
            Box::new(|e| {
                e.outcome = Outcome::NoChange;
                e.after = values(InstanceState::Stopped);
            }),
        ),
        ("kill", Box::new(|e| e.kill = None)),
    ];
    for (field, edit) in cases {
        let mut entry = kill_entry(&rig);
        edit(&mut entry);
        let refused = rig.writer().append_operator_action(&entry);
        match refused {
            Err(TrailError::Rejected(e)) => assert_eq!(e.field, field),
            other => panic!("{field}: {other:?}"),
        }
    }
}

#[test]
fn an_unknown_field_in_an_operator_action_is_unreadable() {
    let rig = Rig::new();
    rig.writer()
        .append_operator_action(&kill_entry(&rig))
        .unwrap();
    assert!(
        rig.writer()
            .append_operator_action(&kill_entry(&rig))
            .is_ok()
    );
    modify_line(&rig.trail, 1, |line| {
        line.replace(
            "\"confirmation_given\":true",
            "\"confirmation_given\":true,\"x\":1",
        )
    });
    let report = verify(&rig.instance, &rig.trail, &rig.checkpoint, None);
    assert_eq!(report.result, VerifyResult::Fail);
    assert!(matches!(
        report.failure.map(|f| f.kind),
        Some(FailureKind::UnreadableEntry | FailureKind::ContentAltered)
    ));
}

#[test]
fn a_higher_operator_action_body_version_is_unsupported() {
    let rig = Rig::new();
    let mut entry = kill_entry(&rig);
    rig.writer().append_operator_action(&entry).unwrap();
    entry.v = 4;
    let envelope = envelopes(&rig.trail).remove(0);
    let body = envelope.entry_bytes().replace("\"v\":1", "\"v\":4");
    let sealed = Envelope::seal(
        1,
        envelope.seq,
        EntryKind::OperatorAction,
        &envelope.prev,
        body,
    )
    .unwrap();
    assert_eq!(
        decode_operator_action(&sealed).unwrap_err(),
        DecodeError::Unsupported { version: 4 }
    );
}

#[test]
fn the_three_new_execution_entries_append_verify_and_read_back() {
    let rig = Rig::new();
    let position = Uuid::now_v7();
    let events = [
        ExecutionEvent::Residual(Residual {
            quantity: dec("0.0004"),
            min_quantity: dec("0.001"),
            at: AT,
        }),
        ExecutionEvent::FlattenAttempt(FlattenAttempt {
            attempt: 2,
            outcome: FlattenAttemptOutcome::NoPrice,
            next_at: Some(AT + time::Duration::seconds(2)),
        }),
        ExecutionEvent::ProtectionRestored(ProtectionRestored {
            stop_order: Uuid::now_v7(),
            target_order: None,
            quantity: dec("0.5"),
        }),
    ];
    let mut writer = rig.writer();
    for event in &events {
        let entry = ExecutionEntry::new(rig.ids.next_id(), rig.instance, AT, event.clone())
            .with_position(position);
        writer.append_execution(&entry).unwrap();
    }
    drop(writer);
    for (envelope, event) in envelopes(&rig.trail).iter().zip(&events) {
        let back = ExecutionEntry::from_json(envelope.entry_bytes()).unwrap();
        assert_eq!(&back.event, event);
    }
    let names: Vec<String> = read_lines(&rig.trail)
        .iter()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            v["entry"]["event"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(
        names,
        ["residual", "flatten_attempt", "protection_restored"]
    );
    rig.assert_verifies(3);
}

#[test]
fn a_residual_needs_its_position() {
    let rig = Rig::new();
    let entry = ExecutionEntry::new(
        rig.ids.next_id(),
        rig.instance,
        AT,
        ExecutionEvent::Residual(Residual {
            quantity: dec("0.0004"),
            min_quantity: dec("0.001"),
            at: AT,
        }),
    );
    assert!(entry.to_json().is_err());
}

#[test]
fn readers_accept_formats_1_to_7_with_operator_actions_among_them() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    let old = decision_v6(&rig.ids, rig.instance, 0, V2Kind::Declined);
    writer.append_decision_v6(&old).unwrap();
    writer.append_operator_action(&kill_entry(&rig)).unwrap();
    writer
        .append_decision_v6(&rig.v7(1, V2Kind::Declined))
        .unwrap();
    drop(writer);
    let versions: Vec<u32> = envelopes(&rig.trail).iter().map(|e| e.v).collect();
    assert_eq!(versions, [6, 1, 7]);
    rig.assert_verifies(3);
}

#[test]
fn a_trail_never_goes_from_format_7_back_to_an_older_decision_format() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    writer
        .append_decision_v6(&rig.v7(0, V2Kind::Declined))
        .unwrap();
    let older = decision_v6(&rig.ids, rig.instance, 1, V2Kind::Declined);
    assert!(writer.append_decision_v6(&older).is_err());
}

#[test]
fn the_committed_older_fixtures_still_verify_unchanged() {
    for name in [
        "trail-v1",
        "trail-v1-v2",
        "trail-v1-v2-v3",
        "trail-v1-v2-v3-v4",
        "trail-v1-v2-v3-v4-v5",
        "trail-v1-v2-v3-v4-v5-v6",
    ] {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audit")
            .join(name);
        let trail = dir.join("trail.jsonl");
        let before = std::fs::read(&trail).unwrap();
        let first = read_lines(&trail).remove(0);
        let value: Value = serde_json::from_str(&first).unwrap();
        let instance: InstanceId = value["entry"]["instance_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let report = verify(&instance, &trail, &dir.join("checkpoint.json"), None);
        assert_eq!(report.result, VerifyResult::Pass, "{name}: {report:#?}");
        assert_eq!(std::fs::read(&trail).unwrap(), before, "{name} untouched");
    }
}

// ---------------------------------------------------------------------------------------------
// Feature 011: body v2 of the `operator_action` entry rides in a format 8 envelope.
// ---------------------------------------------------------------------------------------------

fn limit_change(rig: &Rig) -> OperatorActionEntry {
    use actrader::audit::record::{SettingsChange, SettingsChangeKind};
    let mut entry = kill_entry(rig);
    entry.v = 2;
    entry.action_type = ActionType::LimitChange;
    entry.kill = None;
    entry.outcome = Outcome::Pending;
    entry.confirmation_text = "Instance daily loss 3 % → 5 %.".to_owned();
    entry.settings = Some(SettingsChange {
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
    });
    entry.after = entry.before.clone();
    entry
}

#[test]
fn a_settings_action_is_a_body_v2_entry_in_a_format_8_envelope_and_reads_back() {
    let rig = Rig::new();
    let entry = limit_change(&rig);
    rig.writer().append_operator_action(&entry).unwrap();
    let envelope = envelopes(&rig.trail).remove(0);
    assert_eq!(envelope.v, 8);
    let body: Value = serde_json::from_str(envelope.entry_bytes()).unwrap();
    assert_eq!(body["v"], 2);
    assert_eq!(body["action_type"], "limit_change");
    assert_eq!(body["outcome"], "pending");
    assert_eq!(body["settings"]["kind"], "loosen");
    assert_eq!(decode_operator_action(&envelope).unwrap(), entry);
    rig.assert_verifies(1);
    // A 010 entry keeps its bytes: body v1 in a version 1 envelope, no `settings` key.
    rig.writer()
        .append_operator_action(&kill_entry(&rig))
        .unwrap();
    let old = envelopes(&rig.trail).remove(1);
    assert_eq!(old.v, 1);
    assert!(!old.entry_bytes().contains("\"settings\""));
}

#[test]
fn a_settings_action_needs_body_v2_and_its_settings_and_a_promotion_needs_its_ids() {
    let rig = Rig::new();
    type Edit = Box<dyn Fn(&mut OperatorActionEntry)>;
    let cases: Vec<(&str, Edit)> = vec![
        ("v", Box::new(|e| e.v = 1)),
        ("settings", Box::new(|e| e.settings = None)),
        (
            "settings",
            Box::new(|e| {
                e.action_type = ActionType::Kill;
                e.outcome = Outcome::Done;
            }),
        ),
        (
            "confirmation_given",
            Box::new(|e| e.action_type = ActionType::SettingsPromoted),
        ),
    ];
    for (field, edit) in cases {
        let mut entry = limit_change(&rig);
        edit(&mut entry);
        match rig.writer().append_operator_action(&entry) {
            Err(TrailError::Rejected(e)) => assert_eq!(e.field, field),
            other => panic!("{field}: {other:?}"),
        }
    }
    // A promotion is the system's own entry: unconfirmed, no text, and it names what it promoted.
    let mut promoted = limit_change(&rig);
    promoted.action_type = ActionType::SettingsPromoted;
    promoted.outcome = Outcome::Done;
    promoted.confirmation_given = false;
    promoted.confirmation_text = String::new();
    match rig.writer().append_operator_action(&promoted) {
        Err(TrailError::Rejected(e)) => assert_eq!(e.field, "settings.promoted"),
        other => panic!("{other:?}"),
    }
    promoted.settings.as_mut().unwrap().promoted =
        Some(actrader::audit::record::SettingsPromoted {
            action_ids: vec![Uuid::now_v7()],
            in_force_from: AT,
        });
    rig.writer().append_operator_action(&promoted).unwrap();
    rig.assert_verifies(1);
}
