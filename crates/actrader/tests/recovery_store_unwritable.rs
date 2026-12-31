//! A store that cannot be written never costs a duplicated or unrecorded order (feature 014, user
//! story 2 scenario 4, EC-5.8, FR-006): when the order intent cannot be written no request is
//! sent and the Instance is unsure (`Unreconciled{store_unwritable}`), the protection that stands
//! is kept, and no entry request is ever made without its Decision Record already stored.
mod common;

use std::io;

use actrader::audit::trail::TrailSink;
use actrader::execution::executor::{EntryOrigin, ExecutableAction};
use actrader::execution::task::ExecutionReport;
use actrader::execution::{FaultPlan, RecordRef};
use actrader::market::MarketTick;
use actrader::policy::input::ActionType;
use actrader::policy::risk_state::{HaltRule, OpenPosition, UnreconciledCause};
use common::control::open_position;
use common::execution::{ExecRig, approved_with, book, entry_action, px};
use common::policy::{PolicyInput, T0};
use serde_json::Value;

/// Every write fails from the first one on, as a full or read-only disk does.
struct Unwritable(Box<dyn TrailSink>);

impl TrailSink for Unwritable {
    fn append(&mut self, _bytes: &[u8]) -> io::Result<()> {
        Err(io::Error::other("injected write failure"))
    }

    fn sync(&mut self) -> io::Result<()> {
        self.0.sync()
    }
}

fn venue_lines(rig: &ExecRig) -> Vec<Value> {
    std::fs::read_to_string(rig.dir.path().join("venue.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn partial_exit() -> ExecutableAction {
    let held = OpenPosition {
        quantity: px("4.173"),
        cost_basis: px("418.6"),
        stop_price: px("98"),
        ..OpenPosition::default()
    };
    let input = PolicyInput::new()
        .action_type(ActionType::PartialExit)
        .quantity("1")
        .risk(|risk| risk.position = Some(held));
    let (evaluation, approval) = approved_with(&input, |evaluation| {
        evaluation.action.quantity = Some(px("1"));
    });
    let cycle_id = evaluation.cycle_id;
    ExecutableAction::Approved {
        origin: EntryOrigin::Automatic,
        action: evaluation.action,
        approval,
        cycle_id,
        record_ref: RecordRef {
            cycle_id,
            record_seq: 9,
        },
        time_exit_candles: None,
        approving_close: T0,
    }
}

#[tokio::test(start_paused = true)]
async fn an_unwritable_intent_sends_nothing_halts_and_keeps_the_stop() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let before = venue_lines(&rig);
    let held = rig.handle.snapshot().await.position.expect("a position");

    // The process starts again and from then on the trail cannot be written.
    let rig = rig
        .restart_with(FaultPlan::none(), |writer| {
            writer.with_sink_wrapper(|inner| Box::new(Unwritable(inner)))
        })
        .await;
    rig.feed([MarketTick::Book(book("100.9", "101", T0))]).await;
    let report = rig.handle.execute(partial_exit()).await;
    assert!(matches!(report, ExecutionReport::Failed(_)), "{report:?}");

    // No request reached the venue: its log is as it was.
    assert_eq!(venue_lines(&rig), before, "no venue request was made");

    // The Instance is unsure and says why.
    let halts = rig.risk.lock().unwrap().active_halts.clone();
    assert!(
        halts.iter().any(|halt| halt.rule
            == HaltRule::Unreconciled {
                cause: UnreconciledCause::StoreUnwritable
            }),
        "{halts:?}"
    );
    assert!(!rig.halts.lock().unwrap().is_empty(), "the Instance halts");

    // The protection that stood still stands: the position and its stop are untouched.
    let after = rig.handle.snapshot().await.position.expect("a position");
    assert_eq!(after.quantity, held.quantity);
    assert_eq!(after.stop_price, held.stop_price);
    let resting = before
        .iter()
        .filter(|l| l["event"] == "accepted" && l["purpose"] == "protective_stop")
        .filter(|stop| {
            !before.iter().any(|l| {
                (l["event"] == "cancelled" || l["event"] == "filled")
                    && l["client_id"] == stop["client_id"]
            })
        })
        .count();
    assert_eq!(resting, 1, "the stop rests on the venue");
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_unwritable_intent_before_an_entry_sends_no_entry_request() {
    let rig =
        ExecRig::start_with(|writer| writer.with_sink_wrapper(|inner| Box::new(Unwritable(inner))));
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let report = rig.handle.execute(entry_action()).await;
    assert!(matches!(report, ExecutionReport::Failed(_)), "{report:?}");
    assert!(venue_lines(&rig).is_empty(), "no venue request");
    assert!(!rig.handle.snapshot().await.pending_entry);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_entry_without_its_decision_record_stored_makes_no_request() {
    // Strict: the Decision Record must be on the trail, and this one never was.
    let rig = ExecRig::start_strict();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let ExecutableAction::Approved {
        action,
        approval,
        cycle_id,
        ..
    } = entry_action()
    else {
        unreachable!()
    };
    let unstored = ExecutableAction::Approved {
        action,
        approval,
        origin: EntryOrigin::Automatic,
        cycle_id,
        record_ref: RecordRef {
            cycle_id,
            record_seq: 10_000,
        },
        time_exit_candles: Some(12),
        approving_close: T0,
    };
    let report = rig.handle.execute(unstored).await;
    assert!(matches!(report, ExecutionReport::Failed(_)), "{report:?}");
    let intents = rig
        .execution_entries()
        .into_iter()
        .filter(|e| e["event"] == "order_intent")
        .count();
    assert_eq!(intents, 0, "no intent without the Decision Record");
    assert!(venue_lines(&rig).is_empty(), "no venue request");
    rig.finish().await;
}
