//! Decision Record format 6 and the `approval` entry (feature 009, contracts/trail-entries-v6.md):
//! a parked entry's record names its request, the two new discard reasons exist, every approval
//! event appends, verifies and folds, readers accept formats 1-6, and nothing stored is
//! rewritten. Hermetic.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::approval::fold::fold_trail;
use actrader::approval::request::{RequestId, Status};
use actrader::approval::threshold::AutonomyThreshold;
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{
    DecodeError, decode_approval, decode_decision_v4, decode_entry, decode_envelope,
};
use actrader::audit::record::{
    ApprovalEvent, ApprovalReason, DecisionRecordV4, Discard, NoActionReason, OriginalDecision,
    OutcomeReason, Reason,
};
use actrader::audit::trail::{TrailError, TrailWriter};
use actrader::audit::verify::{FailureKind, VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::domain::mode::Mode;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use common::approval::{all_six_events, approval_entry, cancelled_by_re_check, sample_request};
use common::policy::dec;
use common::trail::{TrailBuilder, V2Kind, decision_v5, decision_v6, modify_line, read_lines};
use serde_json::Value;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

const AT: OffsetDateTime = datetime!(2026-12-20 18:00:00 UTC);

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

    fn v6(&self, index: u64, kind: V2Kind) -> DecisionRecordV4 {
        decision_v6(&self.ids, self.instance, index, kind)
    }

    fn request_id(&self) -> RequestId {
        RequestId::generate(&self.ids)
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

fn discard(reason: &str, no_action: NoActionReason, record: &mut DecisionRecordV4) {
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
}

#[test]
fn a_new_decision_is_written_as_format_6() {
    let rig = Rig::new();
    let record = rig.v6(0, V2Kind::Declined);
    assert_eq!(record.base.base.versions.record_format, 6);
    rig.writer().append_decision_v6(&record).unwrap();
    let envelope = envelopes(&rig.trail).remove(0);
    assert_eq!(envelope.v, 6);
    let body: Value = serde_json::from_str(envelope.entry_bytes()).unwrap();
    assert_eq!(body["versions"]["record_format"], 6);
    assert!(
        body.get("approval_request_id").is_none(),
        "absent unless awaiting"
    );
    assert_eq!(decode_decision_v4(&envelope).unwrap(), record);
    rig.assert_verifies(1);
}

#[test]
fn append_decision_v6_refuses_an_older_format() {
    let rig = Rig::new();
    let old = decision_v5(&rig.ids, rig.instance, 0, V2Kind::Declined);
    let refused = rig.writer().append_decision_v6(&old);
    assert!(
        matches!(refused, Err(TrailError::Rejected(_))),
        "{refused:?}"
    );
}

#[test]
fn an_entry_awaiting_approval_names_its_request_and_reads_back() {
    let rig = Rig::new();
    let request = rig.request_id();
    let record = rig.v6(0, V2Kind::EntryProposed).awaiting_approval(request);
    let (appended, receipt) = rig.writer().append_decision_v6(&record).unwrap();
    assert_eq!(receipt.seq(), appended.seq);

    let envelope = envelopes(&rig.trail).remove(0);
    let body: Value = serde_json::from_str(envelope.entry_bytes()).unwrap();
    assert_eq!(body["outcome"], "entry_proposed");
    assert_eq!(body["outcome_reason"]["reason"], "awaiting_approval");
    assert_eq!(body["approval_request_id"], request.to_string());
    let read = decode_decision_v4(&envelope).unwrap();
    assert_eq!(read, record);
    assert_eq!(read.approval_request_id, Some(request));
    rig.assert_verifies(1);
}

#[test]
fn awaiting_approval_and_its_request_id_go_together_and_need_format_6() {
    let rig = Rig::new();
    let request = rig.request_id();

    let mut no_id = rig.v6(0, V2Kind::EntryProposed).awaiting_approval(request);
    no_id.approval_request_id = None;
    assert_eq!(no_id.to_json().unwrap_err().field, "approval_request_id");

    let mut stray = rig.v6(0, V2Kind::EntryProposed);
    stray.approval_request_id = Some(request);
    assert_eq!(stray.to_json().unwrap_err().field, "approval_request_id");

    let mut old = rig.v6(0, V2Kind::EntryProposed).awaiting_approval(request);
    old.base.base.versions.record_format = 5;
    old.strategy_choice = None;
    assert!(old.to_json().is_err(), "format 5 has no awaiting_approval");

    // Only an entry proposal can be waiting.
    let mut declined = rig.v6(0, V2Kind::Declined);
    declined.base.base.outcome_reason = Some(OutcomeReason {
        reason: Reason::Approval(ApprovalReason::AwaitingApproval),
        detail: String::new(),
    });
    declined.approval_request_id = Some(request);
    assert_eq!(declined.to_json().unwrap_err().field, "outcome_reason");
}

#[test]
fn the_two_new_discard_reasons_are_format_6_only() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    for (index, (reason, no_action)) in [
        (
            "approval_request_pending",
            NoActionReason::ApprovalRequestPending,
        ),
        (
            "approval_request_not_recorded",
            NoActionReason::ApprovalRequestNotRecorded,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut record = rig.v6(index as u64, V2Kind::Declined);
        discard(reason, no_action, &mut record);
        assert_eq!(no_action.entry_discard(), Some(reason));
        writer.append_decision_v6(&record).unwrap();

        let mut old = record.clone();
        old.base.base.versions.record_format = 5;
        old.strategy_choice = None;
        assert_eq!(old.to_json().unwrap_err().field, "discard.reason");
    }
    drop(writer);

    let all = envelopes(&rig.trail);
    let reasons: Vec<_> = all
        .iter()
        .map(|e| decode_decision_v4(e).unwrap().discard.unwrap().reason)
        .collect();
    assert_eq!(
        reasons,
        ["approval_request_pending", "approval_request_not_recorded"]
    );
    rig.assert_verifies(2);
}

#[test]
fn every_approval_event_appends_verifies_and_folds() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    let record = rig.v6(0, V2Kind::EntryProposed);
    let cycle = *record.base.base.record_id.as_uuid();
    let request = common::approval::sample_request(&rig.ids, rig.instance, cycle, cycle, AT);
    let awaiting = record.awaiting_approval(request.request_id);
    writer.append_decision_v6(&awaiting).unwrap();

    let events = all_six_events(&request);
    let names: Vec<_> = events.iter().map(ApprovalEvent::name).collect();
    assert_eq!(
        names,
        [
            "threshold_changed",
            "created",
            "control_attempt",
            "operator_action",
            "re_check",
            "status"
        ]
    );
    let mut receipts = Vec::new();
    for (i, event) in events.iter().cloned().enumerate() {
        let at = AT + Duration::seconds(i as i64);
        let (_, receipt) = writer
            .append_approval(&approval_entry(&rig.ids, rig.instance, at, event))
            .unwrap();
        receipts.push(receipt.seq());
    }
    drop(writer);
    assert_eq!(receipts, [2, 3, 4, 5, 6, 7]);
    rig.assert_verifies(7);

    // Each entry decodes to what was appended, and names its time and id for the chain check.
    let all = envelopes(&rig.trail);
    for (envelope, event) in all[1..].iter().zip(&events) {
        assert_eq!(envelope.kind, EntryKind::Approval);
        assert_eq!(envelope.v, 1);
        let entry = decode_approval(envelope).unwrap();
        assert_eq!(&entry.event, event);
        assert_eq!(entry.instance_id, rig.instance);
        let facts = decode_entry(envelope).unwrap();
        assert_eq!(facts.record_id, entry.record_id.to_string());
        assert!(facts.written_at.ends_with('Z'));
    }
    let body: Value = serde_json::from_str(all[2].entry_bytes()).unwrap();
    assert_eq!(body["event"], "created");
    assert_eq!(body["request_id"], request.request_id.to_string());
    assert_eq!(body["cycle_id"], cycle.to_string());
    assert_eq!(body["first_evaluation_id"], format!("{cycle}:0"));
    assert_eq!(body["threshold_at_creation"], "50");
    assert!(body["expires_at"].is_string());

    // Folded: approved at the reduced quantity, with the threshold the entry set.
    let fold = fold_trail(&rig.trail, Mode::Live).unwrap();
    let outcome = fold.outcome(request.request_id).unwrap();
    assert_eq!(outcome.status, Status::ApprovedReduced);
    assert_eq!(outcome.approved_quantity, Some(dec("2")));
    assert_eq!(outcome.re_checks.len(), 1);
    assert_eq!(fold.threshold.current, AutonomyThreshold::Limit(dec("50")));
}

#[test]
fn a_cancelled_status_keeps_its_reason_and_failing_rules() {
    let rig = Rig::new();
    let cycle = Uuid::from_u128(77);
    let request = sample_request(&rig.ids, rig.instance, cycle, cycle, AT);
    let mut writer = rig.writer();
    writer
        .append_approval(&approval_entry(
            &rig.ids,
            rig.instance,
            AT,
            ApprovalEvent::Created(Box::new(request.clone())),
        ))
        .unwrap();
    writer
        .append_approval(&approval_entry(
            &rig.ids,
            rig.instance,
            AT + Duration::seconds(5),
            cancelled_by_re_check(request.request_id),
        ))
        .unwrap();
    drop(writer);
    let body: Value = serde_json::from_str(envelopes(&rig.trail)[1].entry_bytes()).unwrap();
    assert_eq!(body["status"], "cancelled");
    assert_eq!(body["reason"], "re_check_failed");
    assert_eq!(body["failed_rules"][0], "entry_tolerance");
    let outcome = fold_trail(&rig.trail, Mode::Paper).unwrap();
    assert_eq!(
        outcome.outcome(request.request_id).unwrap().status,
        Status::Cancelled
    );
    rig.assert_verifies(2);
}

#[test]
fn an_approval_entry_that_breaks_its_own_rules_is_refused() {
    let rig = Rig::new();
    let cycle = Uuid::from_u128(77);
    let request = sample_request(&rig.ids, rig.instance, cycle, cycle, AT);
    let mut writer = rig.writer();

    // A status event records a terminal status.
    let mut pending = all_six_events(&request).pop().unwrap();
    if let ApprovalEvent::Status(status) = &mut pending {
        status.status = Status::Pending;
    }
    let refused = writer.append_approval(&approval_entry(&rig.ids, rig.instance, AT, pending));
    assert!(
        matches!(refused, Err(TrailError::Rejected(_))),
        "{refused:?}"
    );

    // A re-check is a re-check phase evaluation.
    let mut first_pass = all_six_events(&request).remove(4);
    if let ApprovalEvent::ReCheck(re_check) = &mut first_pass {
        re_check.evaluation = common::approval::first_pass(cycle);
    }
    let refused = writer.append_approval(&approval_entry(&rig.ids, rig.instance, AT, first_pass));
    assert!(
        matches!(refused, Err(TrailError::Rejected(_))),
        "{refused:?}"
    );

    // A UTC time only.
    let local = AT.to_offset(time::UtcOffset::from_hms(2, 0, 0).unwrap());
    let event = all_six_events(&request).remove(0);
    let refused = writer.append_approval(&approval_entry(&rig.ids, rig.instance, local, event));
    assert!(
        matches!(refused, Err(TrailError::Rejected(_))),
        "{refused:?}"
    );
}

#[test]
fn readers_accept_formats_1_to_6_with_approval_entries_among_them() {
    let rig = Rig::new();
    let built = TrailBuilder::new(rig.trail.parent().unwrap())
        .entries(2)
        .v2_entries(&[V2Kind::Declined])
        .v3_entries(&[V2Kind::EntryProposed])
        .build();
    let mut writer = rig.writer();
    let mut v4 = decision_v5(&rig.ids, built.instance_id, 4, V2Kind::Declined);
    v4.base.base.versions.record_format = 4;
    v4.strategy_choice = None;
    for usage in &mut v4.base.base.usage {
        usage.provider = None;
    }
    writer.append_decision_v4(&v4).unwrap();
    writer
        .append_decision_v4(&decision_v5(
            &rig.ids,
            built.instance_id,
            5,
            V2Kind::Declined,
        ))
        .unwrap();
    let v6 = decision_v6(&rig.ids, built.instance_id, 6, V2Kind::EntryProposed);
    let cycle = *v6.base.base.record_id.as_uuid();
    let request = sample_request(&rig.ids, built.instance_id, cycle, cycle, AT);
    writer
        .append_decision_v6(&v6.awaiting_approval(request.request_id))
        .unwrap();
    for (i, event) in all_six_events(&request).into_iter().enumerate() {
        writer
            .append_approval(&approval_entry(
                &rig.ids,
                built.instance_id,
                AT + Duration::seconds(i as i64),
                event,
            ))
            .unwrap();
    }
    // A decision after approval entries is still a format 6 decision.
    writer
        .append_decision_v6(&decision_v6(
            &rig.ids,
            built.instance_id,
            7,
            V2Kind::Declined,
        ))
        .unwrap();
    drop(writer);

    let all = envelopes(&rig.trail);
    assert_eq!(
        all.iter().map(|e| e.v).collect::<Vec<_>>(),
        [1, 1, 2, 3, 4, 5, 6, 1, 1, 1, 1, 1, 1, 6]
    );
    for envelope in &all {
        decode_entry(envelope).unwrap();
        if envelope.kind == EntryKind::Decision {
            decode_decision_v4(envelope).unwrap();
        }
    }
    let report = verify(&built.instance_id, &rig.trail, &rig.checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 14);
}

#[test]
fn a_trail_never_goes_from_format_6_back_to_an_older_decision_format() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    writer
        .append_decision_v6(&rig.v6(0, V2Kind::Declined))
        .unwrap();
    let old = decision_v5(&rig.ids, rig.instance, 1, V2Kind::Declined);
    let refused = writer.append_decision_v4(&old);
    assert!(
        matches!(refused, Err(TrailError::Rejected(_))),
        "{refused:?}"
    );
}

#[test]
fn a_higher_approval_body_version_is_an_unsupported_format_version() {
    let rig = Rig::new();
    let cycle = Uuid::from_u128(77);
    let request = sample_request(&rig.ids, rig.instance, cycle, cycle, AT);
    let mut writer = rig.writer();
    writer
        .append_approval(&approval_entry(
            &rig.ids,
            rig.instance,
            AT,
            ApprovalEvent::Created(Box::new(request)),
        ))
        .unwrap();
    drop(writer);

    // Re-seal the line with body `v = 2`, keeping the chain valid, so only the version differs.
    let line = read_lines(&rig.trail).remove(0);
    let envelope = decode_envelope(line.as_bytes()).unwrap();
    let body = envelope.entry_bytes().replacen("\"v\":1", "\"v\":2", 1);
    assert_ne!(body, envelope.entry_bytes());
    let sealed =
        Envelope::seal(1, envelope.seq, EntryKind::Approval, &envelope.prev, body).unwrap();
    assert_eq!(
        decode_approval(&sealed).unwrap_err(),
        DecodeError::Unsupported { version: 2 }
    );
    modify_line(&rig.trail, 0, |_| sealed.to_line().trim_end().to_owned());

    let report = verify(&rig.instance, &rig.trail, &rig.checkpoint, None);
    assert_eq!(report.result, VerifyResult::Fail, "{report:#?}");
    let failure = report.failure.unwrap();
    assert_eq!(failure.kind, FailureKind::UnsupportedFormatVersion);
    assert_eq!(failure.format_version, Some(2));
}

#[test]
fn an_unknown_event_or_field_in_an_approval_entry_is_unreadable() {
    let rig = Rig::new();
    let cycle = Uuid::from_u128(77);
    let request = sample_request(&rig.ids, rig.instance, cycle, cycle, AT);
    let mut writer = rig.writer();
    writer
        .append_approval(&approval_entry(
            &rig.ids,
            rig.instance,
            AT,
            cancelled_by_re_check(request.request_id),
        ))
        .unwrap();
    drop(writer);
    let line = read_lines(&rig.trail).remove(0);
    let envelope = decode_envelope(line.as_bytes()).unwrap();
    for body in [
        envelope
            .entry_bytes()
            .replacen("\"status\"", "\"surprise\"", 1),
        envelope
            .entry_bytes()
            .replacen("\"v\":1}", "\"v\":1,\"future\":true}", 1),
    ] {
        let sealed =
            Envelope::seal(1, envelope.seq, EntryKind::Approval, &envelope.prev, body).unwrap();
        assert!(
            matches!(decode_approval(&sealed), Err(DecodeError::Unreadable(_))),
            "{sealed:?}"
        );
    }
}

#[test]
fn the_committed_older_fixtures_still_verify_unchanged() {
    for name in [
        "trail-v1",
        "trail-v1-v2",
        "trail-v1-v2-v3",
        "trail-v1-v2-v3-v4",
        "trail-v1-v2-v3-v4-v5",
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
