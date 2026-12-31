//! The simulated venue's durable record (feature 014, research R5, data-model.md §3, FR-007).
//!
//! Every accept, reject, fill, cancel and amend is one hash-chained `venue.jsonl` line, on disk
//! (`sync_data`) before the venue answers; a repeated client id returns the existing order and
//! writes nothing; folding the file rebuilds the venue; two different operations never share a
//! client id.
mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use actrader::exchange::types::{FeeSchedule, FeeSource, TradingRules};
use actrader::execution::client_id::INTENT_PURPOSES;
use actrader::execution::venue_log::{VENUE_FORMAT, VenueLog, VenueLogError, verify_chain};
use actrader::execution::{
    CancelOutcome, ClientOrderId, FaultPlan, IntentPurpose, NewOrder, Order, OrderKind,
    OrderPurpose, OrderStatus, Origin, PlaceOutcome, RuleViolation,
};
use proptest::prelude::*;
use rust_decimal::Decimal;
use serde_json::Value;
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);
const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn rules() -> TradingRules {
    TradingRules {
        pair: "BTC/USDT".parse().unwrap(),
        price_increment: dec("0.01"),
        quantity_increment: dec("0.001"),
        min_order_size: dec("0.001"),
        max_order_size: dec("100"),
        min_order_value: dec("10"),
        fees: FeeSchedule {
            maker: dec("0.001"),
            taker: dec("0.002"),
            source: FeeSource::ExchangeDefaultTier,
        },
        fetched_at: T0,
    }
}

fn order(n: u128, purpose: OrderPurpose, price: &str, quantity: &str) -> Order {
    let (kind, limit, stop) = match purpose {
        OrderPurpose::ProtectiveStop => (OrderKind::StopMarket, None, Some(dec(price))),
        OrderPurpose::Exit | OrderPurpose::ForcedExit => (OrderKind::Market, None, None),
        _ => (OrderKind::Limit, Some(dec(price)), None),
    };
    Order::new(
        NewOrder {
            order_id: Uuid::from_u128(n),
            client_id: ClientOrderId::derive(
                "instance",
                &format!("cause-{n}"),
                IntentPurpose::from(purpose),
                0,
            ),
            purpose,
            kind,
            entry_method: None,
            limit_price: limit,
            bound_price: None,
            stop_price: stop,
            reference_price: dec(price),
            quantity: dec(quantity),
            origin: Origin::SystemRule {
                rule: "test".into(),
                entry_order_id: Uuid::from_u128(99),
            },
            oco_group: None,
            window_ends_at: None,
            reservation: Decimal::ZERO,
        },
        T0,
    )
}

fn lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .expect("the venue log")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect()
}

fn events(path: &Path) -> Vec<String> {
    lines(path)
        .iter()
        .map(|line| line["event"].as_str().unwrap().to_owned())
        .collect()
}

fn log_in(dir: &tempfile::TempDir) -> (VenueLog, std::path::PathBuf) {
    let path = dir.path().join("venue.jsonl");
    (
        VenueLog::open(&path, FaultPlan::none(), T0).expect("open"),
        path,
    )
}

#[test]
fn every_mutation_is_a_chained_line_on_disk_before_the_venue_answers() {
    let dir = tempfile::tempdir().unwrap();
    let (mut log, path) = log_in(&dir);
    let entry = order(1, OrderPurpose::Entry, "100", "1");
    let stop = order(2, OrderPurpose::ProtectiveStop, "95", "1");
    let target = order(3, OrderPurpose::ProfitTarget, "110", "1");
    let bad = order(4, OrderPurpose::Entry, "100", "0.0001");
    let (entry_id, stop_id, target_id) = (
        entry.client_id.clone(),
        stop.client_id.clone(),
        target.client_id.clone(),
    );

    assert_eq!(
        log.place(entry, &rules(), T0).unwrap(),
        PlaceOutcome::Accepted
    );
    assert_eq!(events(&path), ["accepted"], "on disk when place returned");
    assert!(matches!(
        log.place(bad, &rules(), T0).unwrap(),
        PlaceOutcome::Rejected(RuleViolation::QuantityBelowMinimum)
    ));
    assert_eq!(events(&path), ["accepted", "rejected"]);
    log.place(stop, &rules(), T0).unwrap();
    log.place(target, &rules(), T0).unwrap();
    log.apply_fill(&entry_id, dec("0.4"), dec("100"), dec("0.04"), T0)
        .unwrap();
    assert_eq!(events(&path).last().unwrap(), "filled");
    log.amend(&stop_id, dec("0.4"), Some(dec("96")), T0)
        .unwrap();
    assert_eq!(events(&path).last().unwrap(), "amended");
    assert_eq!(
        log.cancel(&target_id, "oco partner", T0).unwrap(),
        CancelOutcome::Cancelled
    );
    assert_eq!(
        events(&path),
        [
            "accepted",
            "rejected",
            "accepted",
            "accepted",
            "filled",
            "amended",
            "cancelled"
        ]
    );

    // Hash chain: sequence 1.., each `prev` the line before, genesis first, and the file verifies.
    let all = lines(&path);
    let mut prev = GENESIS.to_owned();
    for (i, line) in all.iter().enumerate() {
        assert_eq!(line["v"], VENUE_FORMAT);
        assert_eq!(line["seq"], i as u64 + 1);
        assert_eq!(line["prev"], prev.as_str());
        assert!(line["at"].is_string());
        prev = line["hash"].as_str().unwrap().to_owned();
        assert_eq!(prev.len(), 64);
    }
    assert_eq!(verify_chain(&path).unwrap(), all.len() as u64);
}

#[test]
fn the_lines_carry_the_fields_of_data_model_section_3() {
    let dir = tempfile::tempdir().unwrap();
    let (mut log, path) = log_in(&dir);
    let entry = order(1, OrderPurpose::Entry, "100", "1");
    let stop = order(2, OrderPurpose::ProtectiveStop, "95", "1");
    let target = order(3, OrderPurpose::ProfitTarget, "110", "1");
    let bad = order(4, OrderPurpose::Entry, "100", "0.0001");
    let (entry_id, stop_id, bad_id) = (
        entry.client_id.clone(),
        stop.client_id.clone(),
        bad.client_id.clone(),
    );
    for o in [entry, stop, target, bad] {
        log.place(o, &rules(), T0).unwrap();
    }
    log.apply_fill(&entry_id, dec("0.4"), dec("100"), dec("0.04"), T0)
        .unwrap();
    log.amend(&stop_id, dec("0.4"), Some(dec("96")), T0)
        .unwrap();
    log.cancel(&stop_id, "position closed", T0).unwrap();
    let all = lines(&path);

    let accepted: Vec<_> = all.iter().filter(|l| l["event"] == "accepted").collect();
    let kinds: Vec<_> = accepted
        .iter()
        .map(|l| l["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["limit", "stop", "target"]);
    assert_eq!(accepted[0]["client_id"], entry_id.as_str());
    assert_eq!(accepted[0]["purpose"], "entry");
    assert_eq!(accepted[0]["side"], "buy");
    assert_eq!(accepted[0]["qty"], "1");
    assert_eq!(accepted[0]["price"], "100");
    assert_eq!(accepted[1]["trigger"], "95");
    assert!(accepted[0].get("migrated").is_none());

    let rejected = all.iter().find(|l| l["event"] == "rejected").unwrap();
    assert_eq!(rejected["client_id"], bad_id.as_str());
    assert!(rejected["violation"].is_string());

    let filled = all.iter().find(|l| l["event"] == "filled").unwrap();
    assert_eq!(filled["client_id"], entry_id.as_str());
    assert_eq!(filled["qty"], "0.4");
    assert_eq!(filled["price"], "100");
    assert_eq!(filled["fee"], "0.04");
    assert_eq!(filled["partial"], true);
    assert!(filled["simulated_at"].is_string());

    let amended = all.iter().find(|l| l["event"] == "amended").unwrap();
    assert_eq!(amended["new_qty"], "0.4");
    assert_eq!(amended["new_trigger"], "96");

    let cancelled = all.iter().find(|l| l["event"] == "cancelled").unwrap();
    assert_eq!(cancelled["reason"], "position closed");
}

#[test]
fn a_repeated_client_id_returns_the_existing_order_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut log, path) = log_in(&dir);
    let entry = order(1, OrderPurpose::Entry, "100", "1");
    let id = entry.client_id.clone();
    log.place(entry.clone(), &rules(), T0).unwrap();
    let before = std::fs::read(&path).unwrap();

    let again = log
        .place(entry, &rules(), T0 + time::Duration::seconds(5))
        .unwrap();
    let PlaceOutcome::Existing(existing) = again else {
        panic!("expected the existing order, got {again:?}");
    };
    assert_eq!(existing.client_id, id);
    assert_eq!(existing.status, OrderStatus::Open);
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was written");
    assert_eq!(log.orders().count(), 1);

    // A rejected order is also kept: its retry is the existing order, never a second attempt.
    let bad = order(2, OrderPurpose::Entry, "100", "0.0001");
    log.place(bad.clone(), &rules(), T0).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert!(matches!(
        log.place(bad, &rules(), T0).unwrap(),
        PlaceOutcome::Existing(o) if o.status == OrderStatus::Rejected
    ));
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn folding_the_file_rebuilds_the_venue() {
    let dir = tempfile::tempdir().unwrap();
    let (mut log, path) = log_in(&dir);
    let entry = order(1, OrderPurpose::Entry, "100", "1");
    let stop = order(2, OrderPurpose::ProtectiveStop, "95", "1");
    let target = order(3, OrderPurpose::ProfitTarget, "110", "1");
    let bad = order(4, OrderPurpose::Entry, "100", "0.0001");
    let (entry_id, stop_id, target_id) = (
        entry.client_id.clone(),
        stop.client_id.clone(),
        target.client_id.clone(),
    );
    for o in [entry, stop, target, bad] {
        log.place(o, &rules(), T0).unwrap();
    }
    let t1 = T0 + time::Duration::minutes(1);
    log.apply_fill(&entry_id, dec("0.4"), dec("100"), dec("0.04"), t1)
        .unwrap();
    log.amend(&stop_id, dec("0.4"), Some(dec("96")), t1)
        .unwrap();
    log.cancel(&target_id, "oco partner", t1).unwrap();
    let expected: Vec<Order> = log.orders().cloned().collect();
    drop(log);

    let reopened = VenueLog::open(&path, FaultPlan::none(), T0).unwrap();
    let rebuilt: Vec<Order> = reopened.orders().cloned().collect();
    assert_eq!(rebuilt, expected);
    assert_eq!(
        reopened.lookup(&entry_id).unwrap().status,
        OrderStatus::PartiallyFilled
    );
    assert_eq!(reopened.lookup(&stop_id).unwrap().quantity, dec("0.4"));
    assert_eq!(
        reopened.lookup(&stop_id).unwrap().stop_price,
        Some(dec("96"))
    );
    assert_eq!(
        reopened.lookup(&target_id).unwrap().status,
        OrderStatus::Cancelled
    );
    assert_eq!(reopened.open_orders().count(), 2);
}

#[test]
fn appending_after_a_reopen_continues_the_chain() {
    let dir = tempfile::tempdir().unwrap();
    let (mut log, path) = log_in(&dir);
    log.place(order(1, OrderPurpose::Entry, "100", "1"), &rules(), T0)
        .unwrap();
    drop(log);
    let mut log = VenueLog::open(&path, FaultPlan::none(), T0).unwrap();
    log.place(order(2, OrderPurpose::Entry, "101", "1"), &rules(), T0)
        .unwrap();
    let all = lines(&path);
    assert_eq!(all[1]["seq"], 2);
    assert_eq!(all[1]["prev"], all[0]["hash"]);
    assert_eq!(verify_chain(&path).unwrap(), 2);
}

#[test]
fn a_scripted_fault_rejection_is_logged_and_the_order_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("venue.jsonl");
    let mut log = VenueLog::open(
        &path,
        FaultPlan::none().reject(OrderPurpose::ProtectiveStop, 1),
        T0,
    )
    .unwrap();
    let stop = order(1, OrderPurpose::ProtectiveStop, "95", "1");
    assert!(matches!(
        log.place(stop, &rules(), T0).unwrap(),
        PlaceOutcome::Rejected(RuleViolation::Fault(_))
    ));
    assert_eq!(events(&path), ["rejected"]);
}

#[test]
fn a_legacy_snapshot_is_written_as_accepted_lines_marked_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let (mut log, path) = log_in(&dir);
    let mut resting = order(1, OrderPurpose::ProtectiveStop, "95", "1");
    resting.transition(OrderStatus::Open, T0).unwrap();
    let id = resting.client_id.clone();
    log.append_migrated(resting, T0).unwrap();
    let all = lines(&path);
    assert_eq!(all[0]["event"], "accepted");
    assert_eq!(all[0]["migrated"], true);
    drop(log);
    let reopened = VenueLog::open(&path, FaultPlan::none(), T0).unwrap();
    assert_eq!(reopened.lookup(&id).unwrap().status, OrderStatus::Open);
}

#[test]
fn the_file_is_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let (_log, path) = log_in(&dir);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn an_edited_complete_line_fails_integrity_and_leaves_the_file_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let (mut log, path) = log_in(&dir);
    log.place(order(1, OrderPurpose::Entry, "100", "1"), &rules(), T0)
        .unwrap();
    log.place(order(2, OrderPurpose::Entry, "101", "1"), &rules(), T0)
        .unwrap();
    drop(log);
    let text = std::fs::read_to_string(&path).unwrap();
    let edited = text.replacen("\"qty\":\"1\"", "\"qty\":\"2\"", 1);
    assert_ne!(edited, text);
    std::fs::write(&path, &edited).unwrap();

    let error = VenueLog::open(&path, FaultPlan::none(), T0).unwrap_err();
    assert!(matches!(error, VenueLogError::IntegrityFailed { .. }));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
}

#[test]
fn a_torn_final_line_is_quarantined_and_the_complete_lines_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (mut log, path) = log_in(&dir);
    let entry = order(1, OrderPurpose::Entry, "100", "1");
    let id = entry.client_id.clone();
    log.place(entry, &rules(), T0).unwrap();
    drop(log);
    let complete = std::fs::read(&path).unwrap();
    let torn = b"{\"v\":1,\"seq\":2,\"at\":\"2026-12-20T12:00";
    let mut bytes = complete.clone();
    bytes.extend_from_slice(torn);
    std::fs::write(&path, &bytes).unwrap();

    let mut log = VenueLog::open(&path, FaultPlan::none(), T0).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), complete);
    assert_eq!(log.lookup(&id).unwrap().status, OrderStatus::Open);
    let quarantined: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".quarantine-"))
        .collect();
    assert_eq!(quarantined.len(), 1);
    assert_eq!(std::fs::read(quarantined[0].path()).unwrap(), torn);
    let mode = quarantined[0].metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(
        log.take_discarded().expect("reported").byte_len,
        torn.len() as u64
    );
    // The chain continues from the last complete line.
    log.place(order(2, OrderPurpose::Entry, "101", "1"), &rules(), T0)
        .unwrap();
    assert_eq!(verify_chain(&path).unwrap(), 2);
}

fn purposes() -> impl Strategy<Value = IntentPurpose> {
    proptest::sample::select(INTENT_PURPOSES.to_vec())
}

proptest! {
    /// Two different operations never share a client id; the same stored inputs always do.
    #[test]
    fn different_operations_never_share_a_client_id(
        a in ("[a-f0-9]{8}", "[a-z0-9:-]{1,24}", purposes(), 0u32..6),
        b in ("[a-f0-9]{8}", "[a-z0-9:-]{1,24}", purposes(), 0u32..6),
    ) {
        let id = |x: &(String, String, IntentPurpose, u32)| {
            ClientOrderId::derive(&x.0, &x.1, x.2, x.3)
        };
        if a == b {
            prop_assert_eq!(id(&a), id(&b));
        } else {
            prop_assert_ne!(id(&a), id(&b));
        }
    }

    /// Whatever the sequence of placements, folding the file gives back the same venue.
    #[test]
    fn the_fold_of_any_placement_sequence_is_the_venue(
        steps in proptest::collection::vec((0u128..6, 0usize..3), 1..12),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (mut log, path) = log_in(&dir);
        for (n, which) in steps {
            let purpose = [
                OrderPurpose::Entry,
                OrderPurpose::ProtectiveStop,
                OrderPurpose::ProfitTarget,
            ][which];
            log.place(order(n, purpose, "100", "1"), &rules(), T0).unwrap();
        }
        let expected: Vec<Order> = log.orders().cloned().collect();
        drop(log);
        let reopened = VenueLog::open(&path, FaultPlan::none(), T0).unwrap();
        let rebuilt: Vec<Order> = reopened.orders().cloned().collect();
        prop_assert_eq!(rebuilt, expected);
        // Lines written = distinct client ids (a repeated id writes nothing).
        let written = lines(&path).len();
        prop_assert_eq!(written, reopened.orders().count());
    }
}
