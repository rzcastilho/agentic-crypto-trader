//! Decision Record v4 and the `execution` entry (feature 006, contracts/trail-entries-v4.md): a
//! trail mixing v1, v2, v3 and v4 decisions with `execution` entries of every `event` verifies and
//! reads, older decisions read as v4 with the scheduled defaults, the per-order ordering rule
//! holds, and an unknown `event` is a format error.
//!
//! The fixture `fixtures/audit/trail-v1-v2-v3-v4/` is the committed `trail-v1-v2-v3` plus one v4
//! decision, an `execution` entry of every `event`, and one v4 event-cycle decision with a
//! discard. It is written once by the `#[ignore]` generator and never rewritten.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::envelope::{EntryKind, Envelope};
use actrader::audit::formats::{
    DecodeError, decode_decision_v4, decode_envelope, decode_execution,
};
use actrader::audit::record::{
    AccountOpened, ActionDiscarded, ActionRefused, AllowedOutcomes, DecisionOrigin,
    DecisionRecordV4, DecisionRef, Discard, EntryMethodRecord, ExecOrigin, ExecutionEntry,
    ExecutionEvent, ExitType, FillEvent, FillRecord, FillTrigger, Liquidity, MonitoringStopped,
    OrderKind, OrderOperation, OrderPurpose, OrderRecord, OrderRequest, OrderSide, OrderStatus,
    OrderUpdate, OriginalDecision, PositionChangeWhy, PositionChanged, PositionClosed,
    PositionOpened, PositionRecord, PositionStatus, ProtectionCorrected, ProtectionFound,
    StatusChange, Trigger,
};
use actrader::audit::trail::TrailWriter;
use actrader::audit::verify::{FailureKind, VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use common::trail::{V2Kind, decision_v3, read_lines};
use rust_decimal::Decimal;
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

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

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

const T0: OffsetDateTime = datetime!(2026-12-20 16:56:00 UTC);

fn uuid(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn order(
    client_id: &str,
    n: u128,
    purpose: OrderPurpose,
    side: OrderSide,
    kind: OrderKind,
    origin: ExecOrigin,
) -> OrderRecord {
    let entry = purpose == OrderPurpose::Entry;
    OrderRecord {
        order_id: uuid(n),
        client_id: client_id.into(),
        purpose,
        side,
        kind,
        entry_method: entry.then_some(EntryMethodRecord::Limit),
        limit_price: matches!(kind, OrderKind::Limit).then(|| dec("100")),
        bound_price: entry.then(|| dec("100.5")),
        stop_price: matches!(kind, OrderKind::StopMarket).then(|| dec("98")),
        reference_price: dec("100"),
        quantity: dec("1"),
        filled_quantity: Decimal::ZERO,
        status: OrderStatus::PendingSubmission,
        status_history: vec![StatusChange {
            status: OrderStatus::PendingSubmission,
            at: T0,
        }],
        origin,
        oco_group: (!entry).then(|| uuid(900)),
        window_ends_at: entry.then_some(datetime!(2026-12-20 17:05:00 UTC)),
        last_seen_volume: None,
        reservation: if entry { dec("101") } else { Decimal::ZERO },
        simulated: true,
    }
}

fn fill(client_id: &str, n: u128, order_id: u128, side: OrderSide, price: &str) -> FillRecord {
    FillRecord {
        fill_id: uuid(n),
        order_id: uuid(order_id),
        client_id: client_id.into(),
        price: dec(price),
        quantity: dec("1"),
        fee: dec("0.1"),
        fee_asset: "USDT".into(),
        fee_quote: dec("0.1"),
        liquidity: if side == OrderSide::Buy {
            Liquidity::Maker
        } else {
            Liquidity::Taker
        },
        reference_price: dec("100"),
        slippage_quote: Decimal::ZERO,
        slippage_fraction: Decimal::ZERO,
        gap_risk_quote: (side == OrderSide::Sell).then(|| dec("0.5")),
        observed_at: T0,
        trigger: FillTrigger::Book,
    }
}

fn position(status: PositionStatus) -> PositionRecord {
    PositionRecord {
        position_id: uuid(300),
        status,
        quantity: dec("1"),
        average_entry: dec("100"),
        cost_basis: dec("100.1"),
        stop_price: dec("98"),
        target_price: Some(dec("110")),
        stop_order_id: Some(uuid(102)),
        target_order_id: Some(uuid(103)),
        protection_generation: 0,
        time_exit_at: None,
        entry_order_id: uuid(101),
        opened_at: T0,
        closed_at: None,
        exit_type: None,
        gross_result: Decimal::ZERO,
        fees_quote: dec("0.1"),
        net_result: Decimal::ZERO,
        gap_risk_quote: Decimal::ZERO,
        decision_refs: vec![],
        dust_quantity: Decimal::ZERO,
    }
}

fn update(client_id: &str, status: OrderStatus) -> ExecutionEvent {
    ExecutionEvent::OrderUpdate(OrderUpdate {
        client_id: client_id.into(),
        status,
        reason: None,
        at: T0,
    })
}

fn request(order: OrderRecord, operation: OrderOperation) -> ExecutionEvent {
    ExecutionEvent::OrderRequest(OrderRequest { order, operation })
}

/// One entry of every `event`, in an order the ordering rule accepts. `cycle` and `record_seq`
/// name the decision that approved the entry.
fn every_event(cycle: Uuid, record_seq: u64) -> Vec<ExecutionEvent> {
    let decision = ExecOrigin::Decision(DecisionOrigin {
        cycle_id: cycle,
        record_seq,
        record_hash: None,
        evaluation_id: None,
    });
    let rule = || ExecOrigin::SystemRule("place_protection".into());
    let entry = || {
        order(
            "act-entry",
            101,
            OrderPurpose::Entry,
            OrderSide::Buy,
            OrderKind::Limit,
            decision.clone(),
        )
    };
    let stop = order(
        "act-stop",
        102,
        OrderPurpose::ProtectiveStop,
        OrderSide::Sell,
        OrderKind::StopMarket,
        rule(),
    );
    let target = order(
        "act-target",
        103,
        OrderPurpose::ProfitTarget,
        OrderSide::Sell,
        OrderKind::Limit,
        rule(),
    );
    let mut closed = position(PositionStatus::Closed);
    closed.closed_at = Some(T0);
    closed.exit_type = Some(ExitType::Stop);
    closed.decision_refs = vec![DecisionRef {
        cycle_id: cycle,
        record_seq,
    }];
    vec![
        ExecutionEvent::AccountOpened(AccountOpened {
            quote_asset: "USDT".into(),
            base_asset: "BTC".into(),
            allocation: dec("1000"),
            slippage: dec("0.001"),
            event_move: dec("0.03"),
        }),
        request(entry(), OrderOperation::Place),
        update("act-entry", OrderStatus::Open),
        ExecutionEvent::Fill(FillEvent {
            fill: fill("act-entry", 201, 101, OrderSide::Buy, "100"),
        }),
        update("act-entry", OrderStatus::Filled),
        ExecutionEvent::PositionOpened(PositionOpened {
            position: position(PositionStatus::Open),
        }),
        request(stop, OrderOperation::Place),
        update("act-stop", OrderStatus::Open),
        request(target, OrderOperation::Place),
        update("act-target", OrderStatus::Open),
        ExecutionEvent::PositionChanged(PositionChanged {
            quantity: dec("1"),
            stop_price: dec("98"),
            target_price: Some(dec("110")),
            why: PositionChangeWhy::EntryFill,
        }),
        ExecutionEvent::ProtectionCorrected(ProtectionCorrected {
            found: ProtectionFound::SizeMismatch,
            old_quantity: Some(dec("0.9")),
            new_quantity: dec("1"),
        }),
        ExecutionEvent::ActionRefused(ActionRefused {
            action: serde_json::json!({"type": "entry", "quantity": "1"}),
            reason: "not_bound".into(),
        }),
        ExecutionEvent::ActionDiscarded(ActionDiscarded {
            action: serde_json::json!({"type": "entry", "quantity": "1"}),
            reason: "insufficient_cash".into(),
            requested: Some(dec("2")),
            held: None,
        }),
        ExecutionEvent::Fill(FillEvent {
            fill: fill("act-stop", 202, 102, OrderSide::Sell, "97.5"),
        }),
        update("act-stop", OrderStatus::Filled),
        request(
            order(
                "act-target",
                103,
                OrderPurpose::ProfitTarget,
                OrderSide::Sell,
                OrderKind::Limit,
                rule(),
            ),
            OrderOperation::Cancel,
        ),
        update("act-target", OrderStatus::Cancelled),
        ExecutionEvent::PositionClosed(PositionClosed {
            exit_type: ExitType::Stop,
            gross_result: dec("-2.5"),
            fees_quote: dec("0.2"),
            net_result: dec("-2.7"),
            gap_risk_quote: dec("0.5"),
            dust_quantity: Decimal::ZERO,
            closed_at: T0,
        }),
        ExecutionEvent::MonitoringStopped(MonitoringStopped {
            quantity: dec("1"),
            stop_price: dec("98"),
        }),
    ]
}

fn wrap(
    ids: &SequenceIdGenerator,
    instance_id: InstanceId,
    event: ExecutionEvent,
    cycle: Uuid,
) -> ExecutionEntry {
    let needs_position = matches!(
        event,
        ExecutionEvent::PositionOpened(_)
            | ExecutionEvent::PositionChanged(_)
            | ExecutionEvent::PositionClosed(_)
            | ExecutionEvent::MonitoringStopped(_)
    );
    let entry = ExecutionEntry::new(ids.next_id(), instance_id, T0, event).with_cycle(cycle);
    if needs_position {
        entry.with_position(uuid(300))
    } else {
        entry
    }
}

fn v4_decision(
    ids: &SequenceIdGenerator,
    instance_id: InstanceId,
    index: u64,
    kind: V2Kind,
) -> DecisionRecordV4 {
    as_format_4(DecisionRecordV4::scheduled(decision_v3(
        ids,
        instance_id,
        index,
        kind,
    )))
}

/// New records are format 5; this file is about the format 4 ones.
fn as_format_4(mut record: DecisionRecordV4) -> DecisionRecordV4 {
    record.base.base.versions.record_format = 4;
    record.strategy_choice = None;
    record
}

fn event_decision(
    ids: &SequenceIdGenerator,
    instance_id: InstanceId,
    index: u64,
) -> DecisionRecordV4 {
    let mut v3 = decision_v3(ids, instance_id, index, V2Kind::Declined);
    v3.base.trigger = Trigger::Event;
    as_format_4(DecisionRecordV4::new(
        v3,
        Some(dec("100.89")),
        AllowedOutcomes::PositionActionsOnly,
        Some(Discard {
            reason: "entries_not_permitted_in_event_cycle".into(),
            requested: Some(dec("1")),
            held: None,
            original_decision: OriginalDecision::Entry,
        }),
    ))
}

/// Writes the committed mixed fixture. Refuses to overwrite.
#[test]
#[ignore = "writes the committed fixture"]
fn generate_fixtures_v1_v2_v3_v4() {
    let target = fixture("trail-v1-v2-v3-v4");
    assert!(
        !target.join("trail.jsonl").exists(),
        "{} is committed and must never be rewritten",
        target.display()
    );
    std::fs::create_dir_all(&target).unwrap();
    let source = fixture("trail-v1-v2-v3");
    std::fs::copy(source.join("trail.jsonl"), target.join("trail.jsonl")).unwrap();
    std::fs::copy(
        source.join("checkpoint.json"),
        target.join("checkpoint.json"),
    )
    .unwrap();
    let instance_id = instance_of(&target.join("trail.jsonl"));
    let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 17:10:00 UTC)));
    let mut writer = TrailWriter::open(
        &target.join("trail.jsonl"),
        &target.join("checkpoint.json"),
        clock,
    )
    .unwrap();
    let ids = later_ids();
    let record = v4_decision(&ids, instance_id, 10, V2Kind::EntryProposed);
    let cycle = *record.base.base.record_id.as_uuid();
    let (appended, _) = writer.append_decision_v4(&record).unwrap();
    for event in every_event(cycle, appended.seq) {
        writer
            .append_execution(&wrap(&ids, instance_id, event, cycle))
            .unwrap();
    }
    writer
        .append_decision_v4(&event_decision(&ids, instance_id, 11))
        .unwrap();
}

const EVENTS: [&str; 11] = [
    "account_opened",
    "order_request",
    "order_update",
    "fill",
    "position_opened",
    "position_changed",
    "position_closed",
    "protection_corrected",
    "action_refused",
    "action_discarded",
    "monitoring_stopped",
];

#[test]
fn a_trail_mixing_v1_to_v4_and_every_execution_event_verifies() {
    let (_dir, trail, checkpoint) = copy_of("trail-v1-v2-v3-v4");
    let report = verify(&instance_of(&trail), &trail, &checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert!(report.notes.is_empty(), "{report:#?}");

    let lines = read_lines(&trail);
    assert_eq!(report.entries_checked, lines.len() as u64);
    let envelopes: Vec<Envelope> = lines
        .iter()
        .map(|l| decode_envelope(l.as_bytes()).unwrap())
        .collect();
    let decision_versions: Vec<u32> = envelopes
        .iter()
        .filter(|e| e.kind == EntryKind::Decision)
        .map(|e| e.v)
        .collect();
    assert_eq!(decision_versions, [1, 1, 1, 1, 2, 2, 2, 2, 2, 3, 4, 4]);
    let events: BTreeSet<String> = envelopes
        .iter()
        .filter(|e| e.kind == EntryKind::Execution)
        .map(|e| {
            assert_eq!(e.v, 1);
            decode_execution(e).unwrap().event.name().to_owned()
        })
        .collect();
    assert_eq!(events, EVENTS.iter().map(|s| (*s).to_owned()).collect());
}

#[test]
fn reading_upgrades_v1_to_v3_decisions_to_v4_with_the_scheduled_defaults() {
    let (_dir, trail, _checkpoint) = copy_of("trail-v1-v2-v3-v4");
    let decisions: Vec<(u32, DecisionRecordV4)> = read_lines(&trail)
        .iter()
        .map(|l| decode_envelope(l.as_bytes()).unwrap())
        .filter(|e| e.kind == EntryKind::Decision)
        .map(|e| (e.v, decode_decision_v4(&e).unwrap()))
        .collect();
    assert_eq!(decisions.len(), 12);
    for (version, record) in &decisions[..11] {
        assert_eq!(record.base.base.trigger, Trigger::Scheduled, "v{version}");
        assert_eq!(record.event_reference_bid, None, "v{version}");
        assert_eq!(record.allowed_outcomes, AllowedOutcomes::All, "v{version}");
        assert_eq!(record.discard, None, "v{version}");
    }
    let (version, event) = &decisions[11];
    assert_eq!(*version, 4);
    assert_eq!(event.base.base.trigger, Trigger::Event);
    assert_eq!(event.event_reference_bid, Some(dec("100.89")));
    assert_eq!(event.allowed_outcomes, AllowedOutcomes::PositionActionsOnly);
    let discard = event.discard.as_ref().unwrap();
    assert_eq!(discard.original_decision, OriginalDecision::Entry);
    assert_eq!(discard.requested, Some(dec("1")));
}

#[test]
fn a_v4_record_round_trips_through_its_stored_json() {
    let ids = SequenceIdGenerator::new();
    let scheduled = v4_decision(&ids, ids.next_id(), 0, V2Kind::EntryProposed);
    let event = event_decision(&ids, ids.next_id(), 1);
    for record in [scheduled, event] {
        let json = record.to_json().unwrap();
        assert_eq!(DecisionRecordV4::from_json(&json).unwrap(), record);
    }
}

#[test]
fn validation_rejects_the_shapes_the_contract_forbids() {
    let ids = SequenceIdGenerator::new();
    let instance = ids.next_id();
    // A scheduled cycle has no reference bid.
    let mut bid = v4_decision(&ids, instance, 0, V2Kind::Declined);
    bid.event_reference_bid = Some(dec("1"));
    assert_eq!(bid.to_json().unwrap_err().field, "event_reference_bid");
    // A discarded cycle's outcome is no_action.
    let mut discarded = event_decision(&ids, instance, 1);
    discarded.base = decision_v3(&ids, instance, 2, V2Kind::EntryProposed);
    discarded.base.base.trigger = Trigger::Event;
    let discarded = as_format_4(DecisionRecordV4::new(
        discarded.base,
        None,
        AllowedOutcomes::PositionActionsOnly,
        event_decision(&ids, instance, 3).discard,
    ));
    assert_eq!(discarded.to_json().unwrap_err().field, "discard");
    // Only the pre-policy reasons belong in a record.
    let mut reason = event_decision(&ids, instance, 4);
    reason.discard.as_mut().unwrap().reason = "insufficient_cash".into();
    assert_eq!(reason.to_json().unwrap_err().field, "discard.reason");
    // An unknown field, or a missing v4 field, is unreadable.
    let json = event_decision(&ids, instance, 5).to_json().unwrap();
    assert!(DecisionRecordV4::from_json(&json.replacen('{', "{\"future\":true,", 1)).is_err());
    assert!(DecisionRecordV4::from_json(&json.replace("\"allowed_outcomes\"", "\"x\"")).is_err());
}

/// A trail of `entries` appended through the writer, in a scratch directory.
fn written(entries: &[ExecutionEntry]) -> (tempfile::TempDir, PathBuf, PathBuf, InstanceId) {
    let dir = tempfile::tempdir().unwrap();
    let trail = dir.path().join("trail.jsonl");
    let checkpoint = dir.path().join("checkpoint.json");
    let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 17:10:00 UTC)));
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let mut writer = TrailWriter::open(&trail, &checkpoint, clock).unwrap();
    for entry in entries {
        writer.append_execution(entry).unwrap();
    }
    drop(writer);
    let instance = entries[0].instance_id;
    (dir, trail, checkpoint, instance)
}

fn entries_of(events: Vec<ExecutionEvent>) -> Vec<ExecutionEntry> {
    let ids = SequenceIdGenerator::new();
    let instance = ids.next_id();
    events
        .into_iter()
        .map(|e| wrap(&ids, instance, e, uuid(1)))
        .collect()
}

#[test]
fn an_unknown_execution_event_is_a_format_error() {
    // The entry is well chained and hashed: only its `event` is unknown.
    let entries = entries_of(every_event(uuid(1), 1)[..1].to_vec());
    let (_dir, trail, checkpoint, instance) = written(&entries);
    let good = read_lines(&trail);
    let prev: serde_json::Value = serde_json::from_str(&good[0]).unwrap();
    let mut body = entries[0].to_value().unwrap();
    body["event"] = "teleport".into();
    let bad = Envelope::seal(
        1,
        2,
        EntryKind::Execution,
        prev["hash"].as_str().unwrap(),
        body.to_string(),
    )
    .unwrap();
    assert!(ExecutionEntry::from_json(bad.entry_bytes()).is_err());
    assert!(matches!(
        decode_execution(&bad),
        Err(DecodeError::Unreadable(_))
    ));
    let mut text = good.join("\n");
    text.push('\n');
    text.push_str(&bad.to_line());
    std::fs::write(&trail, text).unwrap();
    let report = verify(&instance, &trail, &checkpoint, None);
    assert_eq!(report.result, VerifyResult::Fail);
    let failure = report.failure.unwrap();
    assert_eq!(failure.kind, FailureKind::UnreadableEntry);
    assert_eq!(failure.position, Some(2));
}

#[test]
fn an_unknown_field_on_an_execution_entry_is_a_format_error() {
    let entries = entries_of(every_event(uuid(1), 1)[..1].to_vec());
    let json = entries[0].to_json().unwrap();
    assert!(ExecutionEntry::from_json(&json.replacen('{', "{\"future\":1,", 1)).is_err());
}

fn verdict_of(events: Vec<ExecutionEvent>) -> Option<(FailureKind, Option<u64>)> {
    let (_dir, trail, checkpoint, instance) = written(&entries_of(events));
    let report = verify(&instance, &trail, &checkpoint, None);
    report.failure.map(|f| (f.kind, f.position))
}

#[test]
fn the_per_order_ordering_rule_is_enforced() {
    let all = every_event(uuid(1), 1);
    // The scripted order is accepted.
    assert_eq!(verdict_of(all.clone()), None);
    let [opened, requested, open, filled_fill, filled] = [
        all[0].clone(),
        all[1].clone(),
        all[2].clone(),
        all[3].clone(),
        all[4].clone(),
    ];
    // A fill before the order opened.
    assert_eq!(
        verdict_of(vec![opened.clone(), requested.clone(), filled_fill.clone()]),
        Some((FailureKind::OutOfOrderOrInserted, Some(3)))
    );
    // An update of an order never requested.
    assert_eq!(
        verdict_of(vec![opened.clone(), open.clone()]),
        Some((FailureKind::OutOfOrderOrInserted, Some(2)))
    );
    // Filled with no fill.
    assert_eq!(
        verdict_of(vec![
            opened.clone(),
            requested.clone(),
            open.clone(),
            filled.clone()
        ]),
        Some((FailureKind::OutOfOrderOrInserted, Some(4)))
    );
    // Anything after the final status.
    assert_eq!(
        verdict_of(vec![
            opened.clone(),
            requested.clone(),
            open.clone(),
            filled_fill.clone(),
            filled.clone(),
            filled_fill.clone()
        ]),
        Some((FailureKind::OutOfOrderOrInserted, Some(6)))
    );
    // The same client id placed twice.
    assert_eq!(
        verdict_of(vec![opened, requested.clone(), requested]),
        Some((FailureKind::OutOfOrderOrInserted, Some(3)))
    );
}
