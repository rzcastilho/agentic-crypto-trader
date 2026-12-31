//! User Story 2 (feature 006), spec FR-014: when the trail cannot record the protective stop, the
//! stop is not placed, the Instance halts as unprotected, nothing is sold, and the chain still
//! verifies.
//!
//! A write failure poisons the trail writer for good (`TrailWriter::is_failed`), so the
//! "a retry succeeds" half of FR-014 is a property of the retry loop in `Core::append`, which the
//! unit tests of `execution::task` cover; here every attempt fails, as it does with a real sink.
mod common;

use std::io;

use actrader::audit::paper_account_file::TRAIL_UNWRITABLE_UNPROTECTED;
use actrader::audit::trail::TrailSink;
use actrader::audit::verify::{VerifyResult, verify};
use actrader::execution::RecordRef;
use actrader::execution::executor::ExecutableAction;
use actrader::market::MarketTick;
use actrader::policy::input::OrderMethod;
use common::execution::{ExecRig, approved_with, book, forming_candle, px};
use common::policy::{PolicyInput, T0};
use serde_json::Value;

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

fn entry() -> ExecutableAction {
    let (evaluation, approval) = approved_with(&PolicyInput::new(), |evaluation| {
        evaluation.action.method = Some(OrderMethod::Limit);
    });
    let cycle_id = evaluation.cycle_id;
    ExecutableAction::Approved {
        origin: actrader::execution::executor::EntryOrigin::Automatic,
        action: evaluation.action,
        approval,
        cycle_id,
        record_ref: RecordRef {
            cycle_id,
            record_seq: 3,
        },
        time_exit_candles: Some(12),
        approving_close: T0,
    }
}

#[tokio::test(start_paused = true)]
async fn an_unwritable_trail_leaves_the_position_unprotected_and_halts_without_a_sale() {
    // Appends 1–6 are account_opened, the entry's request and update, the fill, position_opened,
    // and the entry's filled update. The 7th is the protective stop's `order_request`.
    let rig = ExecRig::start_with(|writer| {
        writer.with_sink_wrapper(|inner| {
            Box::new(FailFrom {
                inner,
                calls: 0,
                from: 7,
            })
        })
    });
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry()).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;

    // The position exists, still holds everything, and nothing was sold.
    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.position.expect("held").quantity, px("4.173"));
    let events = rig.events();
    assert_eq!(events.last().map(String::as_str), Some("order_update"));
    let entries = rig.execution_entries();
    assert!(
        entries
            .iter()
            .filter(|e| e["event"] == "order_request")
            .all(|e| e["order"]["purpose"] == "entry"),
        "no stop (and no forced exit) reached the trail"
    );
    assert!(events.iter().all(|e| e != "position_closed"));

    // Halted with the fixed reason, and the sidecar says the position is unprotected.
    assert_eq!(
        rig.halts.lock().unwrap().as_slice(),
        [TRAIL_UNWRITABLE_UNPROTECTED]
    );
    let sidecar: Value = serde_json::from_str(
        &std::fs::read_to_string(rig.dir.path().join("paper_account.json")).expect("the sidecar"),
    )
    .expect("json");
    assert_eq!(sidecar["unprotected_reason"], TRAIL_UNWRITABLE_UNPROTECTED);

    // What was recorded is a valid chain.
    let trail = rig.dir.path().join("trail.jsonl");
    let first: Value = serde_json::from_str(
        std::fs::read_to_string(&trail)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let instance = first["entry"]["instance_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let report = verify(
        &instance,
        &trail,
        &rig.dir.path().join("checkpoint.json"),
        None,
    );
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    rig.finish().await;
}
