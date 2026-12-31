//! Feature 010 (research R1, R3, R4): the Executor takes Operator and kill-switch actions only
//! with an approval bound to that exact action and control cycle; each approval covers one order
//! command; and after a kill no entry is placed. Hermetic like `execution_position_actions`:
//! manual clock, paused tokio time, the `FakeExchange`, ticks the test sends.
mod common;

use actrader::execution::RecordRef;
use actrader::execution::executor::{
    DiscardReason, EntryOrigin, EntryRefused, ExecutableAction, RefuseReason,
};
use actrader::execution::task::ExecutionReport;
use actrader::market::MarketTick;
use actrader::policy::input::{Action, ActionType, Phase};
use actrader::policy::risk_state::OpenPosition;
use common::control::{open_position, place_resting_entry};
use common::execution::{ExecRig, approved_with, book, forming_candle, px};
use common::policy::{PolicyInput, T0};
use serde_json::Value;
use uuid::Uuid;

/// An approved Operator or kill-switch evaluation on a held position of 1.0 (stop 98): the
/// approval is issued in `phase`, for the cycle the evaluation names.
fn control(
    kind: ActionType,
    phase: Phase,
    stop: Option<&str>,
    quantity: Option<&str>,
) -> (Action, Uuid, ExecutableAction) {
    control_at(kind, phase, stop, quantity, 0)
}

/// [`control`] with evaluation index `index`: a retried command is evaluated afresh, so its
/// evaluation id `<cycle>:<index>` and its approval are its own.
fn control_at(
    kind: ActionType,
    phase: Phase,
    stop: Option<&str>,
    quantity: Option<&str>,
    index: u32,
) -> (Action, Uuid, ExecutableAction) {
    let held = OpenPosition {
        quantity: px("1"),
        cost_basis: px("100.3"),
        stop_price: px("98"),
        ..OpenPosition::default()
    };
    let input = PolicyInput::new()
        .action_type(kind)
        .quantity("0.5")
        .risk(|risk| risk.position = Some(held));
    let (evaluation, approval) = approved_with(&input, |evaluation| {
        evaluation.phase = phase;
        evaluation.evaluation_id = format!("{}:{index}", evaluation.cycle_id);
        let action = &mut evaluation.action;
        action.method = None;
        action.reference_price = None;
        action.tolerance = None;
        action.target_price = None;
        action.proposal_figures = None;
        action.stop_price = stop.map(px);
        action.quantity = quantity.map(px);
    });
    let cycle_id = evaluation.cycle_id;
    (
        evaluation.action.clone(),
        cycle_id,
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
    )
}

fn entry() -> ExecutableAction {
    common::execution::entry_action()
}

fn refusals(rig: &ExecRig) -> Vec<Value> {
    rig.execution_entries()
        .into_iter()
        .filter(|e| e["event"] == "action_refused")
        .collect()
}

fn order_requests(rig: &ExecRig, purpose: &str) -> usize {
    rig.execution_entries()
        .iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == purpose)
        .count()
}

#[tokio::test(start_paused = true)]
async fn an_entry_after_a_kill_is_refused_before_any_order_request_and_placed_after_resume() {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.set_killed(true).await;

    let report = rig.handle.execute(entry()).await;

    assert_eq!(report, ExecutionReport::Refused(EntryRefused::Killed));
    assert_eq!(report, ExecutionReport::Refused(RefuseReason::Killed));
    assert_eq!(order_requests(&rig, "entry"), 0, "no order request built");
    let refused = refusals(&rig);
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0]["reason"], "killed");
    assert!(rig.handle.snapshot().await.position.is_none());

    rig.handle.set_killed(false).await;
    let report = rig.handle.execute(entry()).await;
    assert!(
        matches!(report, ExecutionReport::EntryPlaced { .. }),
        "{report:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_close_with_an_operator_approval_sells_the_position_once() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let held = rig.handle.snapshot().await.position.expect("a position");
    let (_, _, close) = control(
        ActionType::ManualClose,
        Phase::OperatorAction,
        None,
        Some(&held.quantity.to_string()),
    );

    let report = rig.handle.execute(close.clone()).await;
    assert!(
        matches!(report, ExecutionReport::ExitFilled { closed: true, .. }),
        "{report:?}"
    );
    assert_eq!(order_requests(&rig, "exit"), 1);

    // The same approval does not cover a second command.
    let again = rig.handle.execute(close).await;
    assert_eq!(again, ExecutionReport::Refused(RefuseReason::NotBound));
    assert_eq!(order_requests(&rig, "exit"), 1);
}

#[tokio::test(start_paused = true)]
async fn an_approval_for_another_action_or_another_cycle_is_not_bound() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let held = rig
        .handle
        .snapshot()
        .await
        .position
        .expect("a position")
        .quantity;

    // Approved for a smaller sale, presented with a larger one.
    let (mut action, cycle_id, approved) =
        control(ActionType::KillSell, Phase::KillSwitch, None, Some("0.5"));
    let ExecutableAction::Approved {
        approval,
        record_ref,
        ..
    } = approved.clone()
    else {
        unreachable!()
    };
    action.quantity = Some(held);
    let swapped = ExecutableAction::Approved {
        origin: EntryOrigin::Automatic,
        action,
        approval: approval.clone(),
        cycle_id,
        record_ref: record_ref.clone(),
        time_exit_candles: None,
        approving_close: T0,
    };
    assert_eq!(
        rig.handle.execute(swapped).await,
        ExecutionReport::Refused(RefuseReason::NotBound)
    );

    // Approved for one control cycle, presented under another.
    let (action, _, _) = control(ActionType::KillSell, Phase::KillSwitch, None, Some("0.5"));
    let other_cycle = ExecutableAction::Approved {
        origin: EntryOrigin::Automatic,
        action,
        approval,
        cycle_id: Uuid::from_u128(0xdead),
        record_ref,
        time_exit_candles: None,
        approving_close: T0,
    };
    assert_eq!(
        rig.handle.execute(other_cycle).await,
        ExecutionReport::Refused(RefuseReason::NotBound)
    );
    assert_eq!(order_requests(&rig, "exit"), 0, "nothing was sold");
    assert_eq!(refusals(&rig).len(), 2, "both refusals are recorded");
    assert_eq!(rig.handle.snapshot().await.position.unwrap().quantity, held);
}

#[tokio::test(start_paused = true)]
async fn each_kill_sale_needs_its_own_approval_and_a_partial_one_leaves_the_rest() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let held = rig.handle.snapshot().await.position.unwrap().quantity;
    let half = (held / px("2")).round_dp(3);
    let (_, _, first) = control(
        ActionType::KillSell,
        Phase::KillSwitch,
        None,
        Some(&half.to_string()),
    );
    let report = rig.handle.execute(first).await;
    assert!(
        matches!(report, ExecutionReport::ExitFilled { closed: false, .. }),
        "{report:?}"
    );
    let left = rig.handle.snapshot().await.position.unwrap().quantity;
    assert!(left > px("0") && left < held);

    // The retried sale is evaluated afresh for what remains: its own approval, its own order.
    let (_, _, second) = control_at(
        ActionType::KillSell,
        Phase::KillSwitch,
        None,
        Some(&left.to_string()),
        1,
    );
    let report = rig.handle.execute(second).await;
    assert!(
        matches!(report, ExecutionReport::ExitFilled { closed: true, .. }),
        "{report:?}"
    );
    assert_eq!(order_requests(&rig, "exit"), 2);
}

#[tokio::test(start_paused = true)]
async fn cancel_entry_cancels_the_resting_order_and_a_second_cancel_is_discarded() {
    let rig = ExecRig::start();
    place_resting_entry(&rig).await;
    let (_, _, cancel) = control(ActionType::CancelEntry, Phase::OperatorAction, None, None);
    let report = rig.handle.execute(cancel).await;
    match report {
        ExecutionReport::EntryCancelled { client_ids } => assert_eq!(client_ids.len(), 1),
        other => panic!("{other:?}"),
    }
    assert!(!rig.handle.snapshot().await.pending_entry);

    let (_, _, again) = control_at(
        ActionType::CancelEntry,
        Phase::OperatorAction,
        None,
        None,
        1,
    );
    assert_eq!(
        rig.handle.execute(again).await,
        ExecutionReport::Discarded {
            reason: DiscardReason::NoEntryOrder,
            requested: None,
            held: None,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn a_cancel_of_a_partly_filled_entry_keeps_the_filled_part_protected() {
    let rig = ExecRig::start();
    common::control::open_partial_fill(&rig).await;
    let before = rig.handle.snapshot().await;
    let held = before.position.expect("a partial position").quantity;
    assert!(before.pending_entry, "the remainder still rests");

    let (_, _, cancel) = control(ActionType::KillCancel, Phase::KillSwitch, None, None);
    let report = rig.handle.execute(cancel).await;
    assert!(
        matches!(report, ExecutionReport::EntryCancelled { .. }),
        "{report:?}"
    );

    let after = rig.handle.snapshot().await;
    assert!(!after.pending_entry);
    let position = after.position.expect("the filled part is still held");
    assert_eq!(position.quantity, held);
    assert_eq!(
        position.stop_price,
        px("98"),
        "and the stop is still in force"
    );
    let stops_open = rig
        .execution_entries()
        .iter()
        .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == "protective_stop")
        .count();
    assert!(
        stops_open >= 1,
        "a protective stop was placed for the filled part"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tightened_stop_with_an_operator_approval_replaces_the_stop() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    rig.feed([MarketTick::Book(book("100.9", "101", T0))]).await;
    let (_, _, tighten) = control(
        ActionType::TightenStop,
        Phase::OperatorAction,
        Some("99"),
        None,
    );
    assert_eq!(
        rig.handle.execute(tighten).await,
        ExecutionReport::StopTightened
    );
    assert_eq!(
        rig.handle.snapshot().await.position.unwrap().stop_price,
        px("99")
    );
}

#[tokio::test(start_paused = true)]
async fn restore_protection_puts_the_stop_and_target_back_for_what_is_held() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let position = rig.handle.snapshot().await.position.unwrap();
    let (_, _, restore) = control(
        ActionType::RestoreProtection,
        Phase::KillSwitch,
        Some("98"),
        Some(&position.quantity.to_string()),
    );
    let before = order_requests(&rig, "protective_stop");
    assert_eq!(
        rig.handle.execute(restore).await,
        ExecutionReport::ProtectionRestored
    );
    assert!(order_requests(&rig, "protective_stop") > before);
    let _ = forming_candle; // the helper module keeps one import path for all rig tests
}
