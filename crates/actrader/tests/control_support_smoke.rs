//! Smoke test for the shared operator-control test support (tests/common/control.rs).
mod common;

use std::os::unix::fs::PermissionsExt;

use common::control::{InboxDriver, advance_candle, open_partial_fill, open_position};
use common::execution::{ExecRig, px};
use common::policy::T0;
use serde_json::json;

#[tokio::test(start_paused = true)]
async fn open_position_leaves_a_filled_position_and_no_resting_entry() {
    let rig = ExecRig::start();
    open_position(&rig).await;
    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.position.expect("a position").quantity, px("4.173"));
    assert!(!snapshot.pending_entry);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn open_partial_fill_leaves_a_partial_position_and_a_resting_remainder() {
    let rig = ExecRig::start();
    open_partial_fill(&rig).await;
    let snapshot = rig.handle.snapshot().await;
    assert_eq!(snapshot.position.expect("a position").quantity, px("1.67"));
    assert!(snapshot.pending_entry);
    rig.finish().await;
}

#[tokio::test(start_paused = true)]
async fn advance_candle_moves_to_the_next_open_time() {
    let rig = ExecRig::start();
    let next = advance_candle(&rig, T0, ["100", "101", "99", "100.5"], "10").await;
    assert_eq!(next, T0 + time::Duration::minutes(5));
    rig.finish().await;
}

#[test]
fn the_inbox_driver_writes_owner_only_reads_in_name_order_and_removes_answers() {
    let tmp = tempfile::tempdir().unwrap();
    let inbox = InboxDriver::new(tmp.path().join("i.control"));
    let second = inbox.submit("0002", &json!({"n": 2}));
    inbox.submit("0001", &json!({"n": 1}));
    assert_eq!(
        std::fs::metadata(&second).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let names: Vec<_> = inbox
        .pending()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["0001.json", "0002.json"]);

    assert_eq!(inbox.answer("0001"), None);
    std::fs::write(inbox.answer_path("0001"), br#"{"outcome":"done"}"#).unwrap();
    assert_eq!(inbox.pending().len(), 2, "answers are not pending requests");
    assert_eq!(inbox.take_answer("0001"), Some(json!({"outcome": "done"})));
    assert_eq!(inbox.answer("0001"), None);
}
