//! Approval binding (feature 005, FR-009): an approval exists only for an approved evaluation
//! whose record is stored, and only for that action in that cycle.

mod common;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::record::DecisionRecordV3;
use actrader::audit::trail::{Appended, TrailError, TrailWriter};
use actrader::clock::ManualClock;
use actrader::ids::IdGenerator;
use actrader::ids::SequenceIdGenerator;
use actrader::policy::approval::{AppendReceipt, Approval, NotBound, action_digest};
use actrader::policy::input::{ActionType, OrderMethod, Phase};
use actrader::policy::{PolicyEvaluation, evaluate, evaluate_indexed};
use common::policy::{PolicyInput, T0, dec};
use common::trail::{V2Kind, decision_v2};
use uuid::Uuid;

/// Append `record` through a real writer; `fail` makes the sink refuse the write.
fn append(record: &DecisionRecordV3, fail: bool) -> Result<(Appended, AppendReceipt), TrailError> {
    let dir = tempfile::tempdir().unwrap();
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    let clock = Arc::new(ManualClock::new(T0));
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let switch = Arc::new(AtomicBool::new(fail));
    let mut writer = TrailWriter::open(&trail, &checkpoint, clock)
        .unwrap()
        .with_failing_sink(switch, std::io::ErrorKind::Other);
    writer.append_decision_v3(record)
}

/// A v3 record holding the evaluation of `input`, which names the record's own cycle.
fn stored(input: PolicyInput) -> (DecisionRecordV3, PolicyEvaluation) {
    let ids = SequenceIdGenerator::new();
    let base = decision_v2(&ids, ids.next_id(), 0, V2Kind::EntryProposed);
    let built = input.cycle(*base.record_id.as_uuid()).build();
    let evaluation = evaluate(&built);
    (
        DecisionRecordV3::new(base, vec![evaluation.clone()], None, None),
        evaluation,
    )
}

fn receipt() -> AppendReceipt {
    let (record, _) = stored(PolicyInput::new());
    append(&record, false).expect("appended").1
}

#[test]
fn the_digest_follows_the_canonical_form() {
    use sha2::{Digest, Sha256};
    let action = PolicyInput::new().build().action;
    let canonical = "actrader-action\nentry\nlimit\n100\n98\n104\n4.173\n";
    let expected: String = Sha256::digest(canonical.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(action_digest(&action), expected);
    assert_eq!(action_digest(&action), action_digest(&action.clone()));
}

#[test]
fn the_digest_ignores_decimal_scale_and_marks_absent_fields() {
    let a = PolicyInput::new().reference("100").build().action;
    let b = PolicyInput::new().reference("100.00").build().action;
    assert_eq!(action_digest(&a), action_digest(&b));
    let no_target = PolicyInput::new().target(None).build().action;
    assert_ne!(action_digest(&a), action_digest(&no_target));
}

#[test]
fn any_change_to_the_action_changes_the_digest() {
    let base = PolicyInput::new().build().action;
    let changed = [
        PolicyInput::new().reference("100.1"),
        PolicyInput::new().stop(Some("97")),
        PolicyInput::new().target(Some("105")),
        PolicyInput::new().quantity("4"),
        PolicyInput::new().method(Some(OrderMethod::Market)),
        PolicyInput::new().action_type(ActionType::FullExit),
    ];
    for other in changed {
        assert_ne!(action_digest(&other.build().action), action_digest(&base));
    }
}

#[test]
fn an_approval_accepts_only_its_action_in_its_cycle() {
    let input = PolicyInput::new().build();
    let evaluation = evaluate(&input);
    let approval = Approval::issue(&evaluation, &receipt()).expect("approved");
    assert_eq!(approval.accepts(&input.action, input.cycle_id), Ok(()));

    let other_action = PolicyInput::new().stop(Some("97.5")).build().action;
    assert_eq!(
        approval.accepts(&other_action, input.cycle_id),
        Err(NotBound)
    );
    assert_eq!(
        approval.accepts(&input.action, Uuid::from_u128(42)),
        Err(NotBound)
    );
    assert_eq!(NotBound.to_string(), "approval not bound to this action");
}

#[test]
fn a_rejected_evaluation_yields_no_approval() {
    let input = PolicyInput::new().stop(Some("99.7")).build();
    let evaluation = evaluate(&input);
    assert!(Approval::issue(&evaluation, &receipt()).is_none());
}

#[test]
fn the_figures_do_not_enter_the_digest() {
    let a = PolicyInput::new().build().action;
    let mut b = a.clone();
    b.proposal_figures = None;
    b.tolerance = Some(dec("0.5"));
    assert_eq!(action_digest(&a), action_digest(&b));
}

#[test]
fn an_approval_needs_a_record_that_was_durably_appended() {
    let (record, evaluation) = stored(PolicyInput::new());
    let (appended, receipt) = append(&record, false).expect("the append succeeds");
    assert_eq!(receipt.seq(), appended.seq);
    assert!(Approval::issue(&evaluation, &receipt).is_some());

    // The append fails: there is no receipt, so no approval can be built.
    let failed = append(&record, true);
    assert!(failed.is_err(), "the failing sink refuses the write");
}

// Feature 009 (research R2, R3): the approval of a re-check says so.

#[test]
fn the_approval_copies_the_phase_of_its_evaluation() {
    let first = evaluate(&PolicyInput::new().build());
    assert_eq!(first.phase, Phase::Initial);
    let approval = Approval::issue(&first, &receipt()).expect("approved");
    assert_eq!(approval.phase(), Phase::Initial);
    assert_eq!(approval.evaluation_id(), format!("{}:0", first.cycle_id));

    let mut input = PolicyInput::new().build();
    input.phase = Phase::ReCheckOnApproval;
    let re_check = evaluate_indexed(&input, 1);
    assert_eq!(re_check.phase, Phase::ReCheckOnApproval);
    assert_eq!(re_check.evaluation_id, format!("{}:1", input.cycle_id));
    let approval = Approval::issue(&re_check, &receipt()).expect("approved");
    assert_eq!(approval.phase(), Phase::ReCheckOnApproval);
    assert_eq!(approval.evaluation_id(), format!("{}:1", input.cycle_id));
    // Same action, same cycle: the digest binds either; the phase is what tells them apart.
    assert_eq!(approval.action_digest(), first.action_digest);
}

#[test]
fn the_re_check_phase_serialises_as_re_check_on_approval() {
    assert_eq!(
        serde_json::to_string(&Phase::ReCheckOnApproval).unwrap(),
        "\"re_check_on_approval\""
    );
    assert_eq!(
        serde_json::to_string(&Phase::Initial).unwrap(),
        "\"initial\""
    );
    assert_eq!(
        serde_json::from_str::<Phase>("\"re_check_on_approval\"").unwrap(),
        Phase::ReCheckOnApproval
    );
    let mut input = PolicyInput::new().build();
    input.phase = Phase::ReCheckOnApproval;
    let value = serde_json::to_value(evaluate_indexed(&input, 1)).unwrap();
    assert_eq!(value["phase"], "re_check_on_approval");
}

#[test]
fn evaluation_ids_follow_the_index_and_the_default_is_zero() {
    let input = PolicyInput::new().build();
    assert_eq!(evaluate(&input), evaluate_indexed(&input, 0));
    assert_eq!(
        evaluate_indexed(&input, 3).evaluation_id,
        format!("{}:3", input.cycle_id)
    );
}
