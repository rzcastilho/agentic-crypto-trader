//! An interrupted kill flatten or manual close never sells twice (feature 014, user story 2
//! scenario 5, FR-006): the sale already sent is looked up through the client id its intent
//! stored and is not repeated; a flatten not yet confirmed stays unconfirmed (so the kill's
//! alert stays active) until the position says otherwise; a sale that never reached the venue is
//! issued under the same client id, so asking again still leaves one order.
mod common;

use actrader::audit::execution_entry::IntentOutcome;
use actrader::control::flatten::{Event, Flatten, SaleCheck, verify_sale};
use actrader::execution::executor::{EntryOrigin, ExecutableAction};
use actrader::execution::task::{ExecutionReport, IntentResolution};
use actrader::execution::{Boundary, FaultPlan, OrderPurpose, RecordRef};
use actrader::market::MarketTick;
use actrader::policy::input::{ActionType, Phase};
use actrader::policy::risk_state::OpenPosition;
use common::control::open_position;
use common::execution::{ExecRig, approved_with, book, px};
use common::policy::{PolicyInput, T0};
use serde_json::Value;
use uuid::Uuid;

/// An approved sale of `quantity` on a held position of 4.173 (stop 98), as the Operator's
/// control cycle or the kill switch issues it.
fn sale(kind: ActionType, phase: Phase, quantity: &str) -> (ExecutableAction, Uuid) {
    let held = OpenPosition {
        quantity: px("4.173"),
        cost_basis: px("418.6"),
        stop_price: px("98"),
        ..OpenPosition::default()
    };
    let input = PolicyInput::new()
        .action_type(kind)
        .quantity("1")
        .risk(|risk| risk.position = Some(held));
    let (evaluation, approval) = approved_with(&input, |evaluation| {
        evaluation.phase = phase;
        evaluation.evaluation_id = format!("{}:0", evaluation.cycle_id);
        let action = &mut evaluation.action;
        action.method = None;
        action.reference_price = None;
        action.tolerance = None;
        action.target_price = None;
        action.proposal_figures = None;
        action.stop_price = None;
        action.quantity = Some(px(quantity));
    });
    let cycle_id = evaluation.cycle_id;
    (
        ExecutableAction::Approved {
            origin: EntryOrigin::Automatic,
            action: evaluation.action,
            approval,
            cycle_id,
            record_ref: RecordRef {
                cycle_id,
                record_seq: 4,
            },
            time_exit_candles: None,
            approving_close: T0,
        },
        cycle_id,
    )
}

fn exits_on_the_venue(rig: &ExecRig) -> Vec<String> {
    std::fs::read_to_string(rig.dir.path().join("venue.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|l| l["event"] == "accepted" && l["purpose"] == "exit")
        .map(|l| l["client_id"].as_str().unwrap().to_owned())
        .collect()
}

/// A position is open and protected; the sale is sent and the process dies at `boundary`; it
/// starts again and settles what the stop left open. Returns the rig, the sale (to ask again) and
/// what step 1 did.
async fn interrupted(
    kind: ActionType,
    phase: Phase,
    boundary: Boundary,
) -> (ExecRig, ExecutableAction, Uuid, IntentResolution) {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let held = rig.handle.snapshot().await.position.expect("a position");
    let rig = rig
        .restart(FaultPlan::none().crash_at(boundary, OrderPurpose::Exit))
        .await;
    rig.feed([MarketTick::Book(book("100.9", "101", T0))]).await;
    let (action, cause) = sale(kind, phase, &held.quantity.to_string());
    let report = rig.handle.execute_caused(action.clone(), Some(cause)).await;
    assert_eq!(report, ExecutionReport::TaskStopped, "the task died");
    let rig = rig.restart(FaultPlan::none()).await;
    rig.feed([MarketTick::Book(book("100.9", "101", T0))]).await;
    let resolution = rig.handle.resolve_open_intents().await;
    (rig, action, cause, resolution)
}

#[tokio::test(start_paused = true)]
async fn a_kill_sale_already_sent_is_looked_up_not_repeated_and_the_kill_stays_unconfirmed() {
    for kind in [ActionType::KillSell, ActionType::ManualClose] {
        let label = format!("{kind:?}");
        let phase = if kind == ActionType::KillSell {
            Phase::KillSwitch
        } else {
            Phase::OperatorAction
        };
        let (rig, _, _, resolution) = interrupted(kind, phase, Boundary::AfterVenue).await;

        // The sale is found on the venue through its stored client id: one order, a verified
        // outcome, and the summary line says so.
        assert_eq!(exits_on_the_venue(&rig).len(), 1, "{label}: one sale only");
        assert_eq!(resolution.sales.len(), 1, "{label}: {resolution:?}");
        let found = &resolution.resolved[0];
        assert_eq!(found.client_id, resolution.sales[0]);
        assert_eq!(found.client_id, exits_on_the_venue(&rig)[0], "{label}");
        assert_ne!(found.outcome, IntentOutcome::NotPlaced, "{label}");

        // Looked up is not confirmed: the flatten is unconfirmed while the position is held, so
        // the kill's alert stays active until the position says otherwise.
        let held = rig.handle.snapshot().await.position;
        let remaining = held.map_or_else(Default::default, |p| p.quantity);
        let mut flatten = Flatten::new(px("0.001"));
        flatten.step(Event::SellIssued, T0);
        if let Some(event) = verify_sale(found.outcome).event(remaining) {
            flatten.step(event, T0);
        }
        assert!(!flatten.is_confirmed(), "{label}: confirmed from a lookup");
        rig.finish().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_sale_that_never_reached_the_venue_is_not_placed_and_asking_again_leaves_one_order() {
    for kind in [ActionType::KillSell, ActionType::ManualClose] {
        let label = format!("{kind:?}");
        let phase = if kind == ActionType::KillSell {
            Phase::KillSwitch
        } else {
            Phase::OperatorAction
        };
        let (rig, action, cause, resolution) =
            interrupted(kind, phase, Boundary::AfterIntent).await;

        // Settled as not placed; recovery sent nothing.
        assert_eq!(resolution.resolved.len(), 1, "{label}");
        assert_eq!(resolution.resolved[0].outcome, IntentOutcome::NotPlaced);
        assert_eq!(resolution.sales, [resolution.resolved[0].client_id.clone()]);
        assert!(exits_on_the_venue(&rig).is_empty(), "{label}");
        assert_eq!(
            verify_sale(IntentOutcome::NotPlaced),
            SaleCheck::NotSent,
            "{label}"
        );

        // The flatten goes on, unconfirmed; asking again is one sale however often it is asked:
        // the same stored cause gives the same client id.
        let first = rig.handle.execute_caused(action.clone(), Some(cause)).await;
        assert!(
            matches!(first, ExecutionReport::ExitFilled { .. }),
            "{label}: {first:?}"
        );
        assert_eq!(exits_on_the_venue(&rig).len(), 1, "{label}");
        rig.finish().await;
    }
}
