//! Smoke test for the shared recovery test support (tests/common/recovery.rs).
mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use actrader::clock::Clock;
use actrader::domain::state::InstanceState;
use actrader::ids::IdGenerator;
use common::recovery::{RecoveryHarness, START, first_four_lines, read_jsonl};

#[test]
fn kill_leaves_the_record_as_written_and_releases_the_lock() {
    let harness = RecoveryHarness::new();
    let owned = harness.create_instance();
    assert_eq!(owned.snapshot().state, InstanceState::Starting);
    let id = harness.kill(owned);

    let record = actrader::store::read_record(&harness.paths.record_file(&id)).unwrap();
    assert_eq!(
        record.state,
        InstanceState::Starting,
        "no orderly stop was written"
    );
    assert!(record.stopped_at.is_none());
    assert!(
        harness.paths.trail_file(&id).exists(),
        "the record store was created"
    );
}

#[test]
fn the_wall_and_monotonic_readings_move_independently() {
    let harness = RecoveryHarness::new();
    assert_eq!(harness.clock.now(), START);
    harness.advance(Duration::from_secs(60));
    assert_eq!(harness.clock.monotonic(), Duration::from_secs(60));
    harness.sleep_through(Duration::from_secs(3600));
    assert_eq!(harness.clock.now(), START + time::Duration::seconds(3660));
    assert_eq!(harness.clock.monotonic(), Duration::from_secs(60));
}

#[test]
fn the_terminal_flag_is_injectable_and_shared() {
    let harness = RecoveryHarness::new();
    assert!(!harness.is_interactive());
    harness.set_interactive(true);
    assert!(harness.is_interactive());
    assert!(
        harness
            .interactive_flag()
            .load(std::sync::atomic::Ordering::SeqCst)
    );
}

#[test]
fn readers_return_nothing_for_absent_stores_and_parse_present_ones() {
    let harness = RecoveryHarness::new();
    let id = harness.ids.next_id();
    assert!(harness.read_venue_log(&id).is_empty());
    assert!(harness.read_liveness(&id).is_empty());
    assert!(harness.read_account_log().is_empty());

    let segments = harness.paths.ensure_liveness_dir(&id).unwrap();
    for (day, line) in [("2026-12-30", "{\"n\":2}\n"), ("2026-12-29", "{\"n\":1}\n")] {
        let file = segments.join(format!("{day}.jsonl"));
        drop(actrader::paths::create_new_private_file(&file).unwrap());
        std::fs::write(&file, line).unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let lines = harness.read_liveness(&id);
    assert_eq!(
        lines
            .iter()
            .map(|l| l["n"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(
        read_jsonl(&segments.join("absent.jsonl")),
        Vec::<serde_json::Value>::new()
    );
}

#[test]
fn first_four_lines_takes_the_leading_lines_in_order() {
    let [a, b, c, d] =
        first_four_lines("offline: x\nposition: y\nstate: z\naction needed: none\nmore");
    assert_eq!(
        (a.as_str(), b.as_str(), c.as_str(), d.as_str()),
        (
            "offline: x",
            "position: y",
            "state: z",
            "action needed: none"
        )
    );
}

#[test]
#[should_panic(expected = "the summary has no line 3")]
fn first_four_lines_panics_on_a_short_summary() {
    first_four_lines("offline: x\nposition: y");
}

#[tokio::test]
async fn restart_starts_an_instance_over_the_same_directory() {
    let harness = RecoveryHarness::new();
    let started = harness.restart().await.expect("start");
    let id = started.snapshot().id;
    assert_eq!(started.snapshot().state, InstanceState::Running);
    assert!(!harness.read_trail(&id).is_empty() || harness.paths.trail_file(&id).exists());
    started
        .stop(actrader::instance::StopCause::Operator)
        .await
        .expect("stop");
}
