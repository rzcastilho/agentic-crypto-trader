//! User Story 6 (feature 009), scenarios 6.1 to 6.3: two sessions acting on one request, or one
//! session acting twice, resolve it once. The first valid action wins, at most one order is
//! placed, and the loser is told the recorded outcome and nothing else (FR-023, SC-006).
//!
//! Hermetic: scripted agents, manual clock, paused tokio time, fake exchange.
mod common;

use actrader::approval::decision::{OperatorAction, OperatorDecision};
use actrader::approval::desk::{DeskError, DeskReply};
use actrader::approval::request::{RequestId, Status};
use actrader::approval::threshold::AutonomyThreshold;
use actrader::audit::record::OperatorActionKind;
use common::approval::DashboardClient;
use common::dashboard::{Fixture, LiveDashboard, market_view, paper_file, start_live_with_desk};
use common::gated::{GatedRig, T0, dec, entry_of_quantity};
use serde_json::Value;

fn act(decision: OperatorDecision, session: &str) -> OperatorAction {
    OperatorAction {
        decision,
        session: session.to_owned(),
        received_at: T0,
    }
}

fn approve(session: &str) -> OperatorAction {
    act(OperatorDecision::Approve, session)
}

fn reject(session: &str) -> OperatorAction {
    act(OperatorDecision::Reject { note: None }, session)
}

async fn parked() -> (GatedRig, RequestId) {
    let mut rig = GatedRig::start(Some(AutonomyThreshold::Limit(dec("50"))));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let pending = rig.desk.snapshot().await.unwrap().pending.expect("parked");
    (rig, pending.request_id)
}

fn entry_orders(rig: &GatedRig) -> usize {
    rig.bodies("execution")
        .iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == "entry")
        .count()
}

/// The `status` entries of the request: its resolutions, one per terminal transition.
fn resolutions(rig: &GatedRig) -> Vec<Value> {
    rig.bodies("approval")
        .into_iter()
        .filter(|e| e["event"] == "status")
        .collect()
}

fn actions(rig: &GatedRig) -> Vec<Value> {
    rig.bodies("approval")
        .into_iter()
        .filter(|e| e["event"] == "operator_action")
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_hundred_and_twenty_pairs_of_actions_resolve_once_with_at_most_one_order() {
    // Approve+reject both ways, approve+approve (two sessions), reject+reject, and a double-click
    // (the same session twice): 30 runs of each shape.
    type Pair = (fn(&str) -> OperatorAction, fn(&str) -> OperatorAction);
    let shapes: [(Pair, &str, &str); 5] = [
        ((approve, reject), "session-a", "session-b"),
        ((reject, approve), "session-a", "session-b"),
        ((approve, approve), "session-a", "session-b"),
        ((reject, reject), "session-a", "session-b"),
        ((approve, approve), "session-a", "session-a"),
    ];
    let mut runs = 0;
    for round in 0..24 {
        for ((first, second), session_a, session_b) in shapes {
            runs += 1;
            let (rig, request_id) = parked().await;
            let other = rig.desk.clone();
            let (a, b) = tokio::join!(
                rig.desk.decide(request_id, first(session_a)),
                other.decide(request_id, second(session_b)),
            );
            let context = format!("round {round}, {session_a}/{session_b}: {a:?} / {b:?}");

            // The first to reach the desk wins; the other is refused with the recorded outcome.
            let won = a.expect(&context);
            let Err(DeskError::AlreadyResolved(outcome)) = b else {
                panic!("the second action must lose: {context}");
            };
            let approved = matches!(won, DeskReply::Approved { .. });
            assert!(
                approved || matches!(won, DeskReply::Rejected { .. }),
                "{context}"
            );
            assert_eq!(
                (outcome.status, outcome.action),
                if approved {
                    (Status::Approved, OperatorActionKind::Approve)
                } else {
                    (Status::Rejected, OperatorActionKind::Reject)
                },
                "{context}"
            );
            assert_eq!(outcome.session, session_a, "{context}");

            // One resolution on the trail, one action, at most one order.
            assert_eq!(resolutions(&rig).len(), 1, "{context}");
            assert_eq!(actions(&rig).len(), 1, "{context}");
            assert_eq!(entry_orders(&rig), usize::from(approved), "{context}");
            assert!(rig.desk.snapshot().await.unwrap().pending.is_none());
        }
    }
    assert!(runs >= 100, "{runs} runs");
}

#[tokio::test(start_paused = true)]
async fn a_late_action_changes_nothing_and_never_adds_an_order() {
    let (rig, request_id) = parked().await;
    rig.desk
        .decide(request_id, approve("session-a"))
        .await
        .unwrap();
    let before = rig.bodies("approval").len();
    for late in [approve("session-b"), reject("session-b")] {
        let Err(DeskError::AlreadyResolved(outcome)) = rig.desk.decide(request_id, late).await
        else {
            panic!("a late action must be refused with the outcome");
        };
        assert_eq!(outcome.status, Status::Approved);
        assert_eq!(outcome.session, "session-a");
    }
    assert_eq!(rig.bodies("approval").len(), before, "nothing recorded");
    assert_eq!(entry_orders(&rig), 1);
}

async fn serving(rig: &GatedRig) -> (LiveDashboard, DashboardClient) {
    let fixture = Fixture::new().with_paper_account(&paper_file("360", true));
    let live = start_live_with_desk(
        fixture,
        Some(market_view(Some("100"), false)),
        Some(rig.desk.clone()),
    )
    .await;
    let client = DashboardClient::new(live.addr, live.secret.clone());
    (live, client)
}

#[tokio::test(start_paused = true)]
async fn the_second_session_is_told_the_outcome_and_never_the_secret() {
    let (rig, request_id) = parked().await;
    let (live, client) = serving(&rig).await;
    let desk = common::approval::DeskClient::new(&client);
    let id = request_id.to_string();

    let first = desk.approve(&id).await;
    assert_eq!(first.status, 200, "{}", first.body);

    for second in [desk.reject(&id, None).await, desk.approve(&id).await] {
        assert_eq!(second.status, 409, "{}", second.body);
        let body: Value = serde_json::from_str(&second.body).unwrap();
        assert_eq!(body["error"], "already_resolved");
        assert_eq!(body["status"], "approved");
        assert_eq!(body["action"], "approve");
        // `10:15:03 UTC`: a time of day in UTC.
        let at = body["at"].as_str().unwrap();
        assert!(
            at.len() == 12 && at.ends_with(" UTC") && at.as_bytes()[2] == b':',
            "{at}"
        );
        let session = body["session"].as_str().unwrap();
        assert!(!session.is_empty());
        assert!(!second.body.contains(&live.secret), "{}", second.body);
        assert_ne!(session, live.secret);
    }
    assert_eq!(entry_orders(&rig), 1);
    assert_eq!(resolutions(&rig).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_rejected_request_cannot_be_approved_by_a_stale_page() {
    let (rig, request_id) = parked().await;
    let (_live, client) = serving(&rig).await;
    let desk = common::approval::DeskClient::new(&client);
    let id = request_id.to_string();
    assert_eq!(desk.reject(&id, Some("no")).await.status, 200);

    let stale = desk.approve(&id).await;
    assert_eq!(stale.status, 409, "{}", stale.body);
    let body: Value = serde_json::from_str(&stale.body).unwrap();
    assert_eq!(body["status"], "rejected");
    assert_eq!(body["action"], "reject");
    assert_eq!(entry_orders(&rig), 0);
}

/// The page script shows the outcome and takes the controls away when its action lost; it cannot
/// be driven without a browser, so its handling of the refusal is checked in the source.
#[test]
fn the_page_script_removes_the_controls_of_a_request_that_was_resolved_elsewhere() {
    let script = include_str!("../src/dashboard/assets/app.js");
    let at = script.find("already_resolved").expect("handled");
    let handling = &script[at..at + 400];
    assert!(handling.contains("hidden = true"), "{handling}");
}
