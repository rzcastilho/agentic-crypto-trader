//! Interrupting an order operation never duplicates an order (feature 014, user story 2, SC-003,
//! FR-006, FR-026): for each of the seven operation types and each persistence boundary B0-B3 of
//! data-model.md §4, the process dies there and starts again. The simulated venue then holds zero
//! or one order for the operation, never two, and the trail and the venue log agree. A start
//! settles what the stop left open by client-id lookup (reconciliation step 1) and sends nothing.
mod common;

use std::collections::BTreeSet;
use std::path::Path;

use actrader::audit::execution_entry::IntentOutcome;
use actrader::execution::executor::{EntryOrigin, ExecutableAction};
use actrader::execution::task::{ExecutionReport, IntentResolution};
use actrader::execution::{Boundary, FaultPlan, OrderPurpose, RecordRef};
use actrader::market::MarketTick;
use actrader::policy::input::{Action, ActionType, Phase};
use actrader::policy::risk_state::OpenPosition;
use common::control::open_position;
use common::execution::{ExecRig, approved_with, book, entry_action, forming_candle, px};
use common::policy::{PolicyInput, T0};
use serde_json::Value;

const BOUNDARIES: [Boundary; 4] = [
    Boundary::BeforeIntent,
    Boundary::AfterIntent,
    Boundary::AfterVenue,
    Boundary::AfterOutcome,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operation {
    Entry,
    StopPlacement,
    StopAmendment,
    Cancellation,
    Exit,
    ManualClose,
    KillFlatten,
}

const OPERATIONS: [Operation; 7] = [
    Operation::Entry,
    Operation::StopPlacement,
    Operation::StopAmendment,
    Operation::Cancellation,
    Operation::Exit,
    Operation::ManualClose,
    Operation::KillFlatten,
];

/// An approved Operator, kill-switch or agent evaluation on a held position of 4.173 (stop 98).
fn approved_action(
    kind: ActionType,
    phase: Option<Phase>,
    stop: Option<&str>,
    quantity: Option<&str>,
) -> ExecutableAction {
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
        if let Some(phase) = phase {
            evaluation.phase = phase;
        }
        evaluation.evaluation_id = format!("{}:0", evaluation.cycle_id);
        let action: &mut Action = &mut evaluation.action;
        action.method = None;
        action.reference_price = None;
        action.tolerance = None;
        action.target_price = None;
        action.proposal_figures = None;
        action.stop_price = stop.map(px);
        action.quantity = quantity.map(px);
    });
    let cycle_id = evaluation.cycle_id;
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
    }
}

fn lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn venue(rig: &ExecRig) -> Vec<Value> {
    lines(&rig.dir.path().join("venue.jsonl"))
}

fn executions(rig: &ExecRig, event: &str) -> Vec<Value> {
    rig.execution_entries()
        .into_iter()
        .filter(|e| e["event"] == event)
        .collect()
}

/// Every client id the venue log accepted, in order; a repeat is a duplicated order.
fn accepted(rig: &ExecRig) -> Vec<String> {
    venue(rig)
        .iter()
        .filter(|line| line["event"] == "accepted")
        .map(|line| line["client_id"].as_str().unwrap().to_owned())
        .collect()
}

/// The protective stops the venue log holds that are still resting.
fn live_stops(rig: &ExecRig) -> Vec<Value> {
    let events = venue(rig);
    events
        .iter()
        .filter(|l| l["event"] == "accepted" && l["purpose"] == "protective_stop")
        .filter(|stop| {
            !events.iter().any(|l| {
                ["cancelled", "filled"].contains(&l["event"].as_str().unwrap())
                    && l["client_id"] == stop["client_id"]
            })
        })
        .cloned()
        .collect()
}

/// The intents on the trail that no `intent_resolved` settles.
fn open_intents(rig: &ExecRig) -> Vec<Value> {
    let resolved: BTreeSet<String> = executions(rig, "intent_resolved")
        .iter()
        .map(|e| e["intent_id"].as_str().unwrap().to_owned())
        .collect();
    executions(rig, "order_intent")
        .into_iter()
        .filter(|e| !resolved.contains(e["intent_id"].as_str().unwrap()))
        .collect()
}

/// The rig as it stands once the operation's own state is built (before the crash), with the
/// crash armed at `boundary` for the operation, plus the operation to run.
async fn arm(operation: Operation, boundary: Boundary) -> (ExecRig, Option<ExecutableAction>) {
    let held = approved_action(
        ActionType::ManualClose,
        Some(Phase::OperatorAction),
        None,
        Some("1"),
    );
    match operation {
        Operation::Entry => {
            let rig = ExecRig::start_with_faults(
                FaultPlan::none().crash_at(boundary, OrderPurpose::Entry),
            );
            rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
                .await;
            (rig, Some(entry_action()))
        }
        Operation::StopPlacement => {
            // The first stop order of the Instance is the one the entry's fill places.
            let rig = ExecRig::start_with_faults(
                FaultPlan::none().crash_at(boundary, OrderPurpose::ProtectiveStop),
            );
            rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
                .await;
            let report = rig.handle.execute(entry_action()).await;
            assert!(
                matches!(report, ExecutionReport::EntryPlaced { .. }),
                "{report:?}"
            );
            // The fill opens the position; placing its stop is what dies.
            let _ = rig
                .ticks
                .send(MarketTick::Forming(forming_candle(
                    T0,
                    ["100.5", "101", "100.19", "100.4"],
                    "200",
                )))
                .await;
            (rig, None)
        }
        Operation::StopAmendment | Operation::Cancellation => {
            let rig = ExecRig::start();
            open_position(&rig).await;
            // A tighter stop cancels the old stop (the first stop operation), then places the
            // amended one (the second).
            let skip = u32::from(operation == Operation::StopAmendment);
            let faults =
                FaultPlan::none().crash_after(boundary, OrderPurpose::ProtectiveStop, skip);
            let rig = rig.restart(faults).await;
            rig.feed([MarketTick::Book(book("100.9", "101", T0))]).await;
            let tighten = approved_action(
                ActionType::TightenStop,
                Some(Phase::OperatorAction),
                Some("99"),
                None,
            );
            (rig, Some(tighten))
        }
        Operation::Exit | Operation::ManualClose | Operation::KillFlatten => {
            let rig = ExecRig::start();
            open_position(&rig).await;
            let rig = rig
                .restart(FaultPlan::none().crash_at(boundary, OrderPurpose::Exit))
                .await;
            rig.feed([MarketTick::Book(book("100.9", "101", T0))]).await;
            let action = match operation {
                Operation::Exit => approved_action(ActionType::PartialExit, None, None, Some("1")),
                Operation::ManualClose => held,
                _ => approved_action(
                    ActionType::KillSell,
                    Some(Phase::KillSwitch),
                    None,
                    Some("1"),
                ),
            };
            (rig, Some(action))
        }
    }
}

/// Runs the operation until the scripted crash stops the task, then starts again over the same
/// records and settles what is open. Returns the restarted rig, what step 1 did, the client ids
/// the venue held before the operation and the last intent the crashed run stored (if any).
async fn crash_and_restart(
    operation: Operation,
    boundary: Boundary,
) -> (ExecRig, IntentResolution, BTreeSet<String>, Option<Value>) {
    let (rig, action) = arm(operation, boundary).await;
    let before: BTreeSet<String> = accepted(&rig).into_iter().collect();
    if let Some(action) = action {
        let report = rig.handle.execute(action).await;
        assert_eq!(
            report,
            ExecutionReport::TaskStopped,
            "{operation:?} at {boundary:?}: the task died"
        );
    } else {
        rig.settle().await;
        assert!(
            rig.task.is_finished(),
            "{operation:?} at {boundary:?}: the task died"
        );
    }
    rig.harness.advance(std::time::Duration::from_millis(1));
    // The intent the crash left open, if it left one: operations that take several orders to
    // complete have settled the earlier ones.
    let crashed = open_intents(&rig).last().cloned();

    let rig = rig.restart(FaultPlan::none()).await;
    rig.feed([MarketTick::Book(book("100.9", "101", T0))]).await;
    let resolution = rig.handle.resolve_open_intents().await;
    (rig, resolution, before, crashed)
}

#[tokio::test(start_paused = true)]
async fn no_operation_is_duplicated_at_any_boundary() {
    for operation in OPERATIONS {
        for boundary in BOUNDARIES {
            let label = format!("{operation:?} at {boundary:?}");
            let (rig, resolution, before, crashed) = crash_and_restart(operation, boundary).await;

            // Never two orders under one client id, and at most one new order for the operation.
            let all = accepted(&rig);
            let distinct: BTreeSet<_> = all.iter().collect();
            assert_eq!(distinct.len(), all.len(), "{label}: a duplicated order");
            // The profit target beside a stop is its partner, not the operation.
            let targets: BTreeSet<String> = venue(&rig)
                .iter()
                .filter(|l| l["event"] == "accepted" && l["purpose"] == "profit_target")
                .map(|l| l["client_id"].as_str().unwrap().to_owned())
                .collect();
            let new: Vec<_> = all
                .iter()
                .filter(|id| !before.contains(*id) && !targets.contains(*id))
                .collect();
            assert!(new.len() <= 1, "{label}: new orders {new:?}");

            // Records agree with the venue: no intent stays open, and each settled one names what
            // the venue holds.
            assert!(
                open_intents(&rig).is_empty(),
                "{label}: an open intent {resolution:?}"
            );
            let settled = executions(&rig, "intent_resolved");
            for step in &resolution.resolved {
                let line = settled
                    .iter()
                    .find(|e| e["intent_id"] == step.intent_id.to_string())
                    .unwrap_or_else(|| panic!("{label}: {step:?} is on the trail"));
                assert_eq!(line["resolved_by"], "recovery", "{label}");
                assert_eq!(line["outcome"], serde_json::to_value(step.outcome).unwrap());
                let held = all.contains(&step.client_id);
                match step.outcome {
                    IntentOutcome::NotPlaced => assert!(!held, "{label}: not_placed but held"),
                    IntentOutcome::Placed | IntentOutcome::Filled => {
                        assert!(held, "{label}: {:?} but not on the venue", step.outcome)
                    }
                    _ => {}
                }
            }

            match (boundary, &crashed) {
                // B0: nothing was stored and nothing sent.
                (Boundary::BeforeIntent, _) => {
                    assert!(crashed.is_none(), "{label}");
                    assert!(resolution.resolved.is_empty(), "{label}");
                    // The one order a start may add is the stop of an unprotected position.
                    assert!(
                        new.len() <= usize::from(operation == Operation::StopPlacement),
                        "{label}"
                    );
                }
                // B1: the intent is settled as not placed, never re-sent.
                (Boundary::AfterIntent, Some(intent)) => {
                    assert_eq!(resolution.resolved.len(), 1, "{label}");
                    assert_eq!(resolution.resolved[0].outcome, IntentOutcome::NotPlaced);
                    assert_eq!(resolution.resolved[0].client_id, intent["client_id"]);
                    // The interrupted request itself never reached the venue; recovery does not
                    // send it: its client id is not among the venue's orders.
                    assert!(
                        !all.contains(&resolution.resolved[0].client_id),
                        "{label}: nothing reached the venue"
                    );
                    assert!(
                        new.len() <= usize::from(operation == Operation::StopPlacement),
                        "{label}"
                    );
                }
                // B2: the outcome comes from the venue; nothing is placed again.
                (Boundary::AfterVenue, Some(intent)) => {
                    assert_eq!(resolution.resolved.len(), 1, "{label}");
                    assert_eq!(resolution.resolved[0].client_id, intent["client_id"]);
                    assert_ne!(
                        resolution.resolved[0].outcome,
                        IntentOutcome::NotPlaced,
                        "{label}"
                    );
                }
                // B3: the executor had already recorded the outcome.
                (Boundary::AfterOutcome, _) => {
                    assert!(crashed.is_none(), "{label}");
                    assert!(resolution.resolved.is_empty(), "{label}");
                }
                (_, None) => panic!("{label}: the crashed run left no intent open"),
            }

            // A second settling finds nothing open.
            let again = rig.handle.resolve_open_intents().await;
            assert!(again.resolved.is_empty(), "{label}: settled twice");
            rig.finish().await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_stop_request_leaves_exactly_one_full_quantity_stop() {
    for boundary in BOUNDARIES {
        let label = format!("{boundary:?}");
        let (rig, resolution, _, _) = crash_and_restart(Operation::StopPlacement, boundary).await;
        let stops = live_stops(&rig);
        assert!(
            stops.len() <= 1,
            "{label}: {} stops rest on the venue",
            stops.len()
        );
        // The settling leaves the position protected before any cycle runs: B0 and B1 placed
        // none, so exactly one is placed now; B2 and B3 had one, which is adopted.
        let snapshot = rig.handle.snapshot().await;
        let Some(position) = snapshot.position else {
            // The entry's fill did not survive the crash: nothing to protect.
            continue;
        };
        assert_eq!(stops.len(), 1, "{label}: {resolution:?}");
        assert_eq!(
            stops[0]["qty"].as_str().unwrap().parse::<f64>().unwrap(),
            position.quantity.to_string().parse::<f64>().unwrap(),
            "{label}: the stop covers the whole position"
        );
        rig.finish().await;
    }
}
