//! Decision Record format 5 (feature 008, contracts/trail-entry-v5.md): every usage entry names
//! its provider, older formats carry none, and nothing stored is rewritten. Hermetic.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{DecodeError, decode_decision_v4, decode_entry, decode_envelope};
use actrader::audit::record::{DecisionRecordV4, RiskEventEntry};
use actrader::audit::trail::{TrailError, TrailWriter};
use actrader::audit::verify::{FailureKind, VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::policy::risk_state::RiskEventKind;
use common::trail::{TrailBuilder, V2Kind, decision_v3, decision_v5, modify_line, read_lines};
use serde_json::{Map, Value};
use time::macros::datetime;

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
        let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 18:00:00 UTC)));
        TrailWriter::open(&self.trail, &self.checkpoint, clock).unwrap()
    }

    fn v5(&self, index: u64) -> DecisionRecordV4 {
        decision_v5(&self.ids, self.instance, index, V2Kind::EntryProposed)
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

#[test]
fn a_new_decision_is_written_as_format_5_and_names_its_providers() {
    let rig = Rig::new();
    let record = rig.v5(0);
    assert_eq!(record.base.base.versions.record_format, 5);
    rig.writer().append_decision_v4(&record).unwrap();

    let envelope = envelopes(&rig.trail).remove(0);
    assert_eq!(envelope.v, 5);
    let body: Value = serde_json::from_str(envelope.entry_bytes()).unwrap();
    assert_eq!(body["versions"]["record_format"], 5);
    let usage = body["usage"].as_array().unwrap();
    assert!(!usage.is_empty());
    assert!(usage.iter().all(|u| u["provider"] == "anthropic"), "{body}");
    assert_eq!(decode_decision_v4(&envelope).unwrap(), record);
    rig.assert_verifies(1);
}

#[test]
fn format_5_requires_a_non_empty_provider_and_older_formats_forbid_it() {
    let rig = Rig::new();
    let mut missing = rig.v5(0);
    missing.base.base.usage[0].provider = None;
    assert_eq!(missing.to_json().unwrap_err().field, "usage.provider");

    let mut empty = rig.v5(0);
    empty.base.base.usage[0].provider = Some(String::new());
    assert_eq!(empty.to_json().unwrap_err().field, "usage.provider");

    // Format 4 with a name, and without one.
    let mut old = rig.v5(0);
    old.base.base.versions.record_format = 4;
    old.strategy_choice = None;
    assert_eq!(old.to_json().unwrap_err().field, "usage.provider");
    for usage in &mut old.base.base.usage {
        usage.provider = None;
    }
    let json = old.to_json().unwrap();
    assert!(!json.contains("\"provider\""), "older bytes are unchanged");

    // Formats 2 and 3 likewise.
    let mut v3 = decision_v3(&rig.ids, rig.instance, 0, V2Kind::Declined);
    v3.base.usage[0].provider = Some("anthropic".into());
    assert!(v3.to_json().is_err());
    let mut v2 = v3.base;
    v2.versions.record_format = 2;
    assert_eq!(v2.validate().unwrap_err().field, "usage.provider");
}

#[test]
fn older_entries_followed_by_format_5_read_and_verify() {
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
    let v5 = decision_v5(&rig.ids, built.instance_id, 5, V2Kind::EntryProposed);
    writer.append_decision_v4(&v5).unwrap();
    drop(writer);

    let all = envelopes(&rig.trail);
    assert_eq!(
        all.iter().map(|e| e.v).collect::<Vec<_>>(),
        [1, 1, 2, 3, 4, 5]
    );
    for (envelope, named) in all.iter().zip([false, false, false, false, false, true]) {
        let record = decode_decision_v4(envelope).unwrap();
        assert!(
            record
                .base
                .base
                .usage
                .iter()
                .all(|u| u.provider.is_some() == named)
        );
    }
    let report = verify(&built.instance_id, &rig.trail, &rig.checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
}

#[test]
fn a_format_4_decision_is_refused_after_a_format_5_one() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    writer.append_decision_v4(&rig.v5(0)).unwrap();
    let mut old = rig.v5(1);
    old.base.base.versions.record_format = 4;
    old.strategy_choice = None;
    for usage in &mut old.base.base.usage {
        usage.provider = None;
    }
    let refused = writer.append_decision_v4(&old);
    assert!(
        matches!(refused, Err(TrailError::Rejected(_))),
        "{refused:?}"
    );
}

#[test]
fn an_envelope_that_disagrees_with_its_body_is_unreadable() {
    let rig = Rig::new();
    rig.writer().append_decision_v4(&rig.v5(0)).unwrap();
    modify_line(&rig.trail, 0, |l| l.replacen("\"v\":5", "\"v\":4", 1));
    let envelope = envelopes(&rig.trail).remove(0);
    assert!(matches!(
        decode_decision_v4(&envelope),
        Err(DecodeError::Unreadable(_))
    ));
}

#[test]
fn format_7_is_an_unsupported_version() {
    let rig = Rig::new();
    rig.writer().append_decision_v4(&rig.v5(0)).unwrap();
    modify_line(&rig.trail, 0, |l| l.replacen("\"v\":5", "\"v\":10", 1));
    let report = verify(&rig.instance, &rig.trail, &rig.checkpoint, None);
    assert_eq!(report.result, VerifyResult::Fail, "{report:#?}");
    let failure = report.failure.unwrap();
    assert_eq!(failure.kind, FailureKind::UnsupportedFormatVersion);
    assert_eq!(failure.format_version, Some(10));
}

#[test]
fn a_correction_and_a_risk_event_after_format_5_read_back() {
    let rig = Rig::new();
    let mut writer = rig.writer();
    let record = rig.v5(0);
    writer.append_decision_v4(&record).unwrap();
    let mut corrected = Map::new();
    corrected.insert("cycle_duration_ms".into(), Value::from(101));
    writer
        .append_correction(
            &rig.ids,
            rig.instance,
            1,
            record.base.base.record_id,
            corrected,
            "typo",
        )
        .unwrap();
    writer
        .append_risk_event(&RiskEventEntry {
            event_id: rig.ids.next_id(),
            instance_id: rig.instance,
            at: datetime!(2026-12-20 18:01:00 UTC),
            event: RiskEventKind::DailyReset,
            rule: None,
            measured: None,
            limit: None,
            resume: None,
            reason: "daily reset".into(),
            operator_action: None,
            state_before: "Running".into(),
            state_after: "Running".into(),
        })
        .unwrap();
    drop(writer);

    let all = envelopes(&rig.trail);
    assert_eq!(all[1].kind, EntryKind::Correction);
    assert_eq!(all[2].kind, EntryKind::RiskEvent);
    for envelope in &all {
        decode_entry(envelope).unwrap();
    }
    assert_eq!(decode_entry(&all[1]).unwrap().corrects.unwrap().0, 1);
    rig.assert_verifies(3);
}
