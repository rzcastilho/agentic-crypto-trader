//! The executor's intent flow (feature 014, FR-006, research R6, data-model.md §4 and §5):
//! `order_intent` is appended and fsynced before the venue-log write, `intent_resolved` after it;
//! an entry whose Decision Record is not stored is refused; a failed intent write sends nothing
//! and raises `Unreconciled{store_unwritable}`; `FaultPlan::crash_at` stops at each of B0-B3 with
//! the trail and `venue.jsonl` as that boundary defines; the stored intent's client id is the one
//! `ClientOrderId::derive` gives for its stored cause.
mod common;

use std::io;
use std::path::Path;
use std::time::Duration as StdDuration;

use actrader::audit::trail::TrailSink;
use actrader::execution::client_id::{INTENT_PURPOSES, intent_purpose_name};
use actrader::execution::executor::{EntryOrigin, ExecutableAction};
use actrader::execution::task::ExecutionReport;
use actrader::execution::{
    Boundary, ClientOrderId, FaultPlan, IntentPurpose, OrderPurpose, RecordRef,
};
use actrader::market::MarketTick;
use actrader::policy::risk_state::{HaltRule, UnreconciledCause};
use common::execution::{ExecRig, book, entry_action, forming_candle};
use common::policy::T0;
use serde_json::Value;

fn venue_events(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("venue.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn named(rig: &ExecRig, event: &str) -> Vec<Value> {
    rig.execution_entries()
        .into_iter()
        .filter(|e| e["event"] == event)
        .collect()
}

/// The §5 cause of a stored intent, rebuilt from what the intent and its entry store.
fn stored_cause(entry: &Value) -> String {
    let purpose = entry["purpose"].as_str().unwrap();
    let seq = entry["cause_seq"].as_u64().unwrap();
    match purpose {
        // `position_id:stop_rev`, `position_id:exit_seq`.
        "stop_place" | "stop_amend" | "exit" => {
            format!("{}:{seq}", entry["position_id"].as_str().unwrap())
        }
        // The Decision Record, the Operator Action.
        _ => entry["cause_record_id"].as_str().unwrap().to_owned(),
    }
}

async fn traded() -> ExecRig {
    let rig = ExecRig::start();
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let report = rig.handle.execute(entry_action()).await;
    assert!(
        matches!(report, ExecutionReport::EntryPlaced { .. }),
        "{report:?}"
    );
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
    rig
}

#[tokio::test(start_paused = true)]
async fn the_intent_comes_before_the_venue_write_and_the_resolution_after_it() {
    let rig = traded().await;
    let events = rig.events();
    let at = |name: &str| events.iter().position(|e| e == name).unwrap();
    assert!(at("order_intent") < at("order_request"));
    assert!(at("order_request") < at("order_update"));
    assert!(at("order_update") < at("intent_resolved"));

    let intents = named(&rig, "order_intent");
    let resolved = named(&rig, "intent_resolved");
    assert_eq!(intents[0]["purpose"], "entry");
    assert_eq!(resolved[0]["intent_id"], intents[0]["intent_id"]);
    assert_eq!(resolved[0]["outcome"], "placed");
    assert_eq!(resolved[0]["resolved_by"], "executor");

    // The venue log holds the order the intent names, accepted.
    let lines = venue_events(rig.dir.path());
    assert_eq!(lines[0]["event"], "accepted");
    assert_eq!(lines[0]["client_id"], intents[0]["client_id"]);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn the_stored_client_id_derives_from_the_stored_cause_for_entry_and_stop() {
    let rig = traded().await;
    let mut seen = Vec::new();
    for entry in named(&rig, "order_intent") {
        let instance = rig.execution_entries()[0]["instance_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let purpose: IntentPurpose = serde_json::from_value(entry["purpose"].clone()).unwrap();
        // The target is the stop's partner: its cause carries the suffix.
        let target = rig.execution_entries().iter().any(|e| {
            e["event"] == "order_request"
                && e["order"]["client_id"] == entry["client_id"]
                && e["order"]["purpose"] == "profit_target"
        });
        let cause = if target {
            format!("{}:target", stored_cause(&entry))
        } else {
            stored_cause(&entry)
        };
        let cause_seq = u32::try_from(entry["cause_seq"].as_u64().unwrap()).unwrap();
        let derived = ClientOrderId::derive(&instance, &cause, purpose, cause_seq);
        assert_eq!(entry["client_id"], derived.as_str(), "{}", entry["purpose"]);
        seen.push(intent_purpose_name(purpose));
    }
    assert!(seen.contains(&"entry"), "{seen:?}");
    assert!(seen.contains(&"stop_place"), "{seen:?}");
    // Every purpose has a distinct name the derivation hashes in.
    let names: std::collections::BTreeSet<_> = INTENT_PURPOSES
        .iter()
        .map(|p| intent_purpose_name(*p))
        .collect();
    assert_eq!(names.len(), INTENT_PURPOSES.len());
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn an_entry_whose_decision_record_is_not_stored_is_refused() {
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
    let missing = ExecutableAction::Approved {
        action,
        approval,
        origin: EntryOrigin::Automatic,
        cycle_id,
        // Far beyond the trail's length: that record was never written.
        record_ref: RecordRef {
            cycle_id,
            record_seq: 10_000,
        },
        time_exit_candles: Some(12),
        approving_close: T0,
    };
    let report = rig.handle.execute(missing).await;
    assert!(matches!(report, ExecutionReport::Failed(_)), "{report:?}");
    assert!(named(&rig, "order_intent").is_empty());
    assert!(venue_events(rig.dir.path()).is_empty(), "no venue request");
    assert!(!rig.handle.snapshot().await.pending_entry);
    rig.finish().await;
}

/// Writes through until its `from`-th append, then fails every write.
struct FailFrom {
    inner: Box<dyn TrailSink>,
    calls: usize,
    from: usize,
}

impl TrailSink for FailFrom {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.calls += 1;
        if self.calls >= self.from {
            return Err(io::Error::other("injected write failure"));
        }
        self.inner.append(bytes)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.inner.sync()
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_intent_write_sends_nothing_and_raises_the_unsure_halt() {
    // Append 1 is `account_opened`; the 2nd is the entry's `order_intent`.
    let rig = ExecRig::start_with(|writer| {
        writer.with_sink_wrapper(|inner| {
            Box::new(FailFrom {
                inner,
                calls: 0,
                from: 2,
            })
        })
    });
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let report = rig.handle.execute(entry_action()).await;
    assert!(matches!(report, ExecutionReport::Failed(_)), "{report:?}");
    assert!(venue_events(rig.dir.path()).is_empty(), "no venue request");
    assert!(!rig.handle.snapshot().await.pending_entry);
    let halts = rig.risk.lock().unwrap().active_halts.clone();
    assert!(
        halts.iter().any(|h| h.rule
            == HaltRule::Unreconciled {
                cause: UnreconciledCause::StoreUnwritable
            }),
        "{halts:?}"
    );
    rig.finish().await;
}

/// Crashes an entry at `boundary` and returns the rig with the dead task.
async fn crashed_at(boundary: Boundary) -> ExecRig {
    let rig = ExecRig::start_with_faults(FaultPlan::none().crash_at(boundary, OrderPurpose::Entry));
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    let report = rig.handle.execute(entry_action()).await;
    assert_eq!(report, ExecutionReport::TaskStopped, "the task died");
    rig.harness.advance(StdDuration::from_millis(1));
    rig
}

#[tokio::test(start_paused = true)]
async fn b0_crashes_before_anything_is_stored() {
    let rig = crashed_at(Boundary::BeforeIntent).await;
    assert!(named(&rig, "order_intent").is_empty());
    assert!(venue_events(rig.dir.path()).is_empty());
}

#[tokio::test(start_paused = true)]
async fn b1_crashes_with_the_intent_stored_and_the_venue_untouched() {
    let rig = crashed_at(Boundary::AfterIntent).await;
    assert_eq!(named(&rig, "order_intent").len(), 1);
    assert!(named(&rig, "intent_resolved").is_empty());
    assert!(venue_events(rig.dir.path()).is_empty());
}

#[tokio::test(start_paused = true)]
async fn b2_crashes_with_the_venue_log_written_and_no_outcome() {
    let rig = crashed_at(Boundary::AfterVenue).await;
    assert_eq!(named(&rig, "order_intent").len(), 1);
    assert!(named(&rig, "intent_resolved").is_empty());
    assert!(
        named(&rig, "order_update").is_empty(),
        "no outcome recorded"
    );
    let lines = venue_events(rig.dir.path());
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["event"], "accepted");
    assert_eq!(
        lines[0]["client_id"],
        named(&rig, "order_intent")[0]["client_id"]
    );
}

#[tokio::test(start_paused = true)]
async fn b3_crashes_with_the_outcome_recorded() {
    let rig = crashed_at(Boundary::AfterOutcome).await;
    assert_eq!(named(&rig, "order_intent").len(), 1);
    assert_eq!(named(&rig, "intent_resolved").len(), 1);
    assert_eq!(venue_events(rig.dir.path()).len(), 1);
}

/// A partial exit approved on the held position, as `execution_position_actions` builds one.
fn partial_exit(quantity: &str) -> ExecutableAction {
    use actrader::policy::input::ActionType;
    use actrader::policy::risk_state::OpenPosition;
    use common::execution::{approved_with, px};
    use common::policy::PolicyInput;
    let held = OpenPosition {
        quantity: px("4"),
        cost_basis: px("400"),
        stop_price: px("98"),
        ..OpenPosition::default()
    };
    let input = PolicyInput::new()
        .action_type(ActionType::PartialExit)
        .quantity(quantity)
        .risk(|risk| risk.position = Some(held));
    let (evaluation, approval) = approved_with(&input, |evaluation| {
        evaluation.action.quantity = Some(px(quantity));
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
async fn exit_cancel_and_stop_amend_intents_derive_from_their_stored_causes() {
    let rig = traded().await;
    let report = rig.handle.execute(partial_exit("1")).await;
    assert!(
        matches!(report, ExecutionReport::ExitFilled { .. }),
        "{report:?}"
    );
    let instance = rig.execution_entries()[0]["instance_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let intents = named(&rig, "order_intent");
    let of = |purpose: &str| -> Vec<&Value> {
        intents.iter().filter(|i| i["purpose"] == purpose).collect()
    };
    let derived = |cause: &str, intent: &Value| {
        let purpose: IntentPurpose = serde_json::from_value(intent["purpose"].clone()).unwrap();
        let seq = u32::try_from(intent["cause_seq"].as_u64().unwrap()).unwrap();
        ClientOrderId::derive(&instance, cause, purpose, seq)
    };

    // An agent exit follows from its cycle's Decision Record.
    let exit = of("exit");
    assert_eq!(exit.len(), 1, "{intents:?}");
    let cause = exit[0]["cause_record_id"].as_str().unwrap();
    assert_eq!(exit[0]["client_id"], derived(cause, exit[0]).as_str());

    // Each cancellation follows from the client id of the order it cancels.
    let cancels = of("cancel");
    assert!(!cancels.is_empty(), "the old stop and target are cancelled");
    for cancel in cancels {
        let cancelled = rig
            .execution_entries()
            .into_iter()
            .filter(|e| e["event"] == "order_request" && e["operation"] == "cancel")
            .map(|e| e["order"]["client_id"].as_str().unwrap().to_owned())
            .find(|id| cancel["client_id"] == derived(id, cancel).as_str());
        assert!(cancelled.is_some(), "{cancel:?}");
    }

    // The replacement stop is an amendment of generation 1: `position_id:stop_rev`.
    let amends = of("stop_amend");
    assert!(!amends.is_empty(), "{intents:?}");
    for amend in amends {
        assert_eq!(amend["cause_seq"], 1);
        let cause = stored_cause(amend);
        let target = rig.execution_entries().iter().any(|e| {
            e["event"] == "order_request"
                && e["order"]["client_id"] == amend["client_id"]
                && e["order"]["purpose"] == "profit_target"
        });
        let cause = if target {
            format!("{cause}:target")
        } else {
            cause
        };
        assert_eq!(amend["client_id"], derived(&cause, amend).as_str());
    }
    rig.finish().await;
}
