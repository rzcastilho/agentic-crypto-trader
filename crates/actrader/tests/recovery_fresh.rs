//! US5 4 (feature 014; FR-003): `--fresh` starts a new Instance on a new simulated account and
//! leaves the earlier one readable and superseded; an open position it held is abandoned, not
//! closed and not counted; a later start matches the new Instance; live mode has no fresh start
//! (quickstart `recovery_fresh.rs`). Hermetic: paused tokio time, `ManualClock`, `FakeExchange`.

mod common;

use actrader::audit::paper_account_file::{self, PaperAccountFile};
use actrader::dashboard::source::Liveness;
use actrader::domain::mode::Mode;
use actrader::instance::StopCause;
use actrader::store::read_record;
use common::recovery::RecoveryHarness;
use serde_json::{Value, json};

fn recovery_events(h: &RecoveryHarness, id: &actrader::ids::InstanceId) -> Vec<Value> {
    h.trail_entries(id, "recovery")
        .into_iter()
        .map(|e| e["entry"].clone())
        .collect()
}

fn start_fresh_actions(h: &RecoveryHarness, id: &actrader::ids::InstanceId) -> Vec<Value> {
    h.trail_entries(id, "operator_action")
        .into_iter()
        .filter(|e| e["entry"]["action"]["type"] == "start_fresh")
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_fresh_start_supersedes_the_earlier_instance_and_leaves_it_readable() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let (first, _) = h.start_with(&[], "").await;
    let first = first.expect("starts");
    let old = first.snapshot().id;
    first
        .stop(StopCause::Operator)
        .await
        .expect("a normal stop");
    let old_trail = h.read_trail(&old).len();

    let (second, _) = h.start_with(&["--fresh"], "").await;
    let second = second.expect("a fresh start");
    let new = second.snapshot().id;
    assert_ne!(new, old, "a new identity");
    assert_eq!(
        second.left_behind().map(|l| l.prior),
        Some(old),
        "the start says what it left behind"
    );
    assert!(
        second.left_behind().unwrap().line().contains("superseded"),
        "{}",
        second.left_behind().unwrap().line()
    );
    assert_ne!(
        h.paths.venue_log_file(&old),
        h.paths.venue_log_file(&new),
        "a new simulated account"
    );

    // The earlier records are unchanged but for the markers appended.
    let record = read_record(&h.paths.record_file(&old)).unwrap();
    assert_eq!(record.superseded_by, Some(new));
    let trail = h.read_trail(&old);
    assert!(trail.len() > old_trail, "the markers were appended");
    let events = recovery_events(&h, &old);
    let superseded: Vec<&Value> = events
        .iter()
        .filter(|e| e["event"] == "superseded")
        .collect();
    assert_eq!(superseded.len(), 1, "{events:?}");
    assert_eq!(superseded[0]["by"], json!(new.to_string()));
    assert!(
        events
            .iter()
            .all(|e| e["event"] != "abandoned_by_fresh_start"),
        "no position was open"
    );
    assert_eq!(
        start_fresh_actions(&h, &old).len(),
        1,
        "on the earlier trail"
    );
    let on_new = start_fresh_actions(&h, &new);
    assert_eq!(on_new.len(), 1, "on the new trail");
    assert_eq!(
        on_new[0]["entry"]["action"]["prior_instance"],
        json!(old.to_string())
    );

    // `list` says so.
    let records = [record];
    let views = [actrader::output::RecoveryView::read(
        &h.paths,
        &records[0],
        Liveness::NotAlive,
    )];
    let table = actrader::output::list_table_recovery(&records, &views);
    assert!(
        table.contains(&format!("superseded by {new} (fresh start)")),
        "{table}"
    );
    second
        .stop(StopCause::Operator)
        .await
        .expect("a normal stop");

    // A later start matches the new Instance.
    let (third, _) = h.start_with(&[], "").await;
    let third = third.expect("resumes");
    assert_eq!(third.snapshot().id, new);
    third.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn an_open_position_is_abandoned_not_closed_and_not_counted() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let (first, _) = h.start_with(&[], "").await;
    let first = first.expect("starts");
    let old = first.snapshot().id;
    first
        .stop(StopCause::Operator)
        .await
        .expect("a normal stop");
    // The earlier account holds 0.010 BTC open.
    let position_id = uuid::Uuid::from_u128(7);
    paper_account_file::write(
        &h.paths.records_dir(&old),
        &PaperAccountFile {
            format: paper_account_file::FORMAT,
            account: json!({}),
            position: Some(json!({
                "position_id": position_id,
                "status": "open",
                "quantity": "0.010",
                "average_entry": "62000",
            })),
            open_orders: vec![],
            last_event_cycle_at: None,
            monitored: true,
            unprotected_reason: None,
            trail_seq: 0,
        },
    )
    .expect("the sidecar");

    let (second, _) = h.start_with(&["--fresh"], "").await;
    let second = second.expect("a fresh start");
    let left = second.left_behind().expect("it left something behind");
    let line = left.line();
    assert!(
        line.contains("0.01 BTC")
            && line.contains("abandoned by fresh start, not closed, not counted"),
        "{line}"
    );
    let events = recovery_events(&h, &old);
    let abandoned: Vec<&Value> = events
        .iter()
        .filter(|e| e["event"] == "abandoned_by_fresh_start")
        .collect();
    assert_eq!(abandoned.len(), 1, "{events:?}");
    assert_eq!(abandoned[0]["position_id"], json!(position_id.to_string()));
    assert_eq!(abandoned[0]["quantity"], "0.010");
    assert_eq!(abandoned[0]["avg_entry"], "62000");
    // No P&L was realised: the earlier trail holds no execution entry for it.
    assert!(h.trail_entries(&old, "execution").is_empty());
    // The new Instance has a new account: nothing of the position is in its figures.
    let on_new = recovery_events(&h, &second.snapshot().id);
    assert!(
        on_new
            .iter()
            .all(|e| e["event"] != "abandoned_by_fresh_start")
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_fresh_start_with_nothing_to_replace_just_creates() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let (first, _) = h.start_with(&["--fresh"], "").await;
    let first = first.expect("starts");
    assert!(first.left_behind().is_none());
    assert_eq!(start_fresh_actions(&h, &first.snapshot().id).len(), 1);
    first.stop(StopCause::Signal).await.expect("the stop");
}

#[test]
fn live_mode_has_no_fresh_start() {
    let error = actrader::recovery::choice::check_fresh_allowed(Mode::Live).unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(
        error
            .render()
            .contains("the fresh option is not available in live mode"),
        "{}",
        error.render()
    );
    assert!(actrader::recovery::choice::check_fresh_allowed(Mode::Paper).is_ok());
}
