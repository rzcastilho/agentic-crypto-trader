//! User Story 1 (feature 009), scenario 1.3: approving a parked entry re-checks it, and only the
//! re-check's approval lets the Executor place it, protected by its stop (SC-001, FR-017, FR-024).
//!
//! Hermetic: scripted agents, manual clock, paused tokio time, fake exchange.
mod common;

use actrader::approval::decision::{DecisionError, OperatorAction, OperatorDecision};
use actrader::approval::desk::{DeskError, DeskReply};
use actrader::approval::request::RequestId;
use actrader::approval::threshold::AutonomyThreshold;
use actrader::market::MarketTick;
use common::execution::{book, forming_candle};
use common::gated::{GatedRig, T0, dec, entry_of_quantity};
use serde_json::Value;
use time::Duration;

fn approve() -> OperatorAction {
    OperatorAction {
        decision: OperatorDecision::Approve,
        session: "1f2e3d4c5b6a7988".to_owned(),
        received_at: T0,
    }
}

async fn parked() -> (GatedRig, RequestId, String) {
    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(dec("50"))));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");
    (rig, pending.request_id, pending.cycle_id.to_string())
}

fn events(rig: &GatedRig) -> Vec<String> {
    rig.bodies("approval")
        .iter()
        .map(|e| {
            let name = e["event"].as_str().unwrap();
            match e["status"].as_str() {
                Some(status) if name == "status" => format!("status:{status}"),
                _ => name.to_owned(),
            }
        })
        .collect()
}

fn placed(rig: &GatedRig, purpose: &str) -> Vec<Value> {
    rig.bodies("execution")
        .into_iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == purpose)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn approving_re_checks_then_places_one_entry_bound_to_the_re_check() {
    let (rig, request_id, cycle) = parked().await;
    assert!(
        placed(&rig, "entry").is_empty(),
        "nothing before the Operator acts"
    );

    rig.clock.advance(std::time::Duration::from_secs(30));
    let reply = rig.desk.decide(request_id, approve()).await.unwrap();
    let DeskReply::Approved {
        evaluation_id,
        placed: entry_placed,
        ..
    } = reply
    else {
        panic!("expected an approval, got {reply:?}");
    };
    assert_eq!(evaluation_id, format!("{cycle}:1"));
    assert!(entry_placed);

    // Everything is recorded, in order, before the order exists.
    assert_eq!(
        events(&rig),
        ["created", "operator_action", "re_check", "status:approved"]
    );
    let approvals = rig.bodies("approval");
    assert_eq!(approvals[1]["action"], "approve");
    assert_eq!(approvals[1]["session"], "1f2e3d4c5b6a7988");
    let re_check = &approvals[2]["evaluation"];
    assert_eq!(re_check["phase"], "re_check_on_approval");
    assert_eq!(re_check["evaluation_id"], format!("{cycle}:1"));
    assert_eq!(re_check["verdict"], "approved");

    // Exactly one entry order, and the request is no longer pending.
    assert_eq!(placed(&rig, "entry").len(), 1);
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());

    // A fill opens the position and the protective stop follows.
    rig.feed([
        MarketTick::Book(book("100.10", "100.12", rig.clock_now())),
        MarketTick::Forming(forming_candle(
            T0 + Duration::hours(1),
            ["100.5", "101", "99.0", "100.4"],
            "100000",
        )),
    ])
    .await;
    assert_eq!(placed(&rig, "protective_stop").len(), 1);
    assert!(rig.halts.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_request_and_its_decision_record_name_each_other() {
    let (rig, request_id, _) = parked().await;
    let record = rig.bodies("decision").remove(0);
    assert_eq!(record["approval_request_id"], request_id.to_string());
    assert_eq!(record["outcome_reason"]["reason"], "awaiting_approval");
    // The request names the record it was made in.
    let created = rig.bodies("approval").remove(0);
    assert_eq!(created["decision_record_id"], record["record_id"]);
}

#[tokio::test(start_paused = true)]
async fn an_unknown_request_id_changes_nothing() {
    let (rig, _, _) = parked().await;
    let other = RequestId::generate(&actrader::ids::SequenceIdGenerator::new());
    assert_eq!(
        rig.desk.decide(other, approve()).await,
        Err(DeskError::UnknownRequest)
    );
    assert_eq!(events(&rig), ["created"]);
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_request_that_cannot_be_recorded_places_nothing_and_waits_for_no_one() {
    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(dec("50"))));
    rig.script(entry_of_quantity("1"));
    rig.failing.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.clock
        .set_wall(T0 + Duration::hours(1) + Duration::milliseconds(200));
    let handled = rig.runner.handle_async(common::gated::ready_close(1)).await;
    assert!(handled.is_err(), "the writer refuses; the runner halts");
    assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
    assert!(placed(&rig, "entry").is_empty());
    assert!(rig.runner.approval().is_none());
}

fn reduced(quantity: &str) -> OperatorAction {
    OperatorAction {
        decision: OperatorDecision::ApproveReduced {
            quantity: dec(quantity),
        },
        session: "1f2e3d4c5b6a7988".to_owned(),
        received_at: T0,
    }
}

/// A request for 1 unit at 100.12: the rules allow 0.04995 up to (not including) 1 in steps of 0.00001.
#[tokio::test(start_paused = true)]
async fn a_reduced_approval_re_checks_and_places_the_smaller_quantity() {
    let (rig, request_id, cycle) = parked().await;
    let proposed = rig.desk.snapshot().await.unwrap().pending.unwrap();
    rig.clock.advance(std::time::Duration::from_secs(30));
    let reply = rig.desk.decide(request_id, reduced("0.4")).await.unwrap();
    let DeskReply::Approved {
        evaluation_id,
        placed: entry_placed,
        approved_quantity,
        ..
    } = reply
    else {
        panic!("expected an approval, got {reply:?}");
    };
    assert_eq!(evaluation_id, format!("{cycle}:1"));
    assert!(entry_placed);
    assert_eq!(approved_quantity, Some(dec("0.4")));

    assert_eq!(
        events(&rig),
        [
            "created",
            "operator_action",
            "re_check",
            "status:approved_reduced"
        ]
    );
    let approvals = rig.bodies("approval");
    assert_eq!(approvals[1]["action"], "approve_reduced");
    assert_eq!(approvals[1]["quantity"], "0.4");
    // The re-check judged the smaller order; stop and target are the proposal's own.
    let action = &approvals[2]["evaluation"]["action"];
    assert_eq!(action["quantity"], "0.4");
    assert_eq!(action["stop_price"], proposed.stop_price.to_string());
    assert_eq!(
        action["target_price"],
        proposed.target_price.unwrap().to_string()
    );
    assert_eq!(approvals[2]["evaluation"]["verdict"], "approved");
    assert_eq!(approvals[3]["approved_quantity"], "0.4");
    // The request itself is frozen at the proposed quantity.
    assert_eq!(approvals[0]["quantity"], "1.00000");

    let orders = placed(&rig, "entry");
    assert_eq!(orders.len(), 1);
    assert_eq!(
        dec(orders[0]["order"]["quantity"].as_str().unwrap()),
        dec("0.4")
    );
}

#[tokio::test(start_paused = true)]
async fn a_quantity_equal_to_the_proposed_one_is_a_plain_approval() {
    let (rig, request_id, _) = parked().await;
    let reply = rig.desk.decide(request_id, reduced("1.000")).await.unwrap();
    let DeskReply::Approved {
        approved_quantity, ..
    } = reply
    else {
        panic!("expected an approval, got {reply:?}");
    };
    assert_eq!(approved_quantity, None);
    assert_eq!(
        events(&rig),
        ["created", "operator_action", "re_check", "status:approved"]
    );
    assert_eq!(rig.bodies("approval")[1]["action"], "approve");
    assert_eq!(placed(&rig, "entry").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn each_invalid_quantity_is_refused_and_the_request_stays_pending() {
    let (rig, request_id, _) = parked().await;
    for (quantity, reason) in [
        ("0", "not_positive"),
        ("-1", "not_positive"),
        ("1.5", "above_proposed"),
        ("0.123456", "off_increment"),
        ("0.04", "below_min_notional"),
    ] {
        let refused = rig.desk.decide(request_id, reduced(quantity)).await;
        let Err(DeskError::Invalid(DecisionError::Quantity(error))) = refused else {
            panic!("{quantity}: {refused:?}");
        };
        assert_eq!(error.reason.as_str(), reason, "{quantity}");
        assert_eq!(error.allowed_range.max_exclusive, dec("1"));
        assert_eq!(error.allowed_range.increment, dec("0.00001"));
        assert_eq!(error.allowed_range.min, dec("0.04995"));
    }
    // Nothing was appended and nothing placed: the Operator can still decide.
    assert_eq!(events(&rig), ["created"]);
    assert!(placed(&rig, "entry").is_empty());
    assert!(rig.desk.snapshot().await.unwrap().pending.is_some());
    assert!(matches!(
        rig.desk.decide(request_id, reduced("0.5")).await,
        Ok(DeskReply::Approved { .. })
    ));
}
