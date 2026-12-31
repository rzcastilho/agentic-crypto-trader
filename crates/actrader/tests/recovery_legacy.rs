//! FR-025 (feature 014, plan assumption 6): an Instance written before this feature has no
//! liveness log and no venue log. It is shown as Failed "stopped unexpectedly" with the time of
//! its last trail entry as offline-since, and the next start resumes it: the last trail entry time
//! stands in for liveness, a venue log is created for it and it is reconciled normally.
//!
//! Hermetic: paused tokio time, `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use std::time::Duration;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::record::{RecoveryEntry, RecoveryEvent, Superseded};
use actrader::audit::trail::TrailWriter;
use actrader::dashboard::source::Liveness;
use actrader::domain::state::InstanceState;
use actrader::ids::IdGenerator;
use actrader::instance::StopCause;
use actrader::output::{RecoveryView, STOPPED_UNEXPECTEDLY};
use actrader::store::read_record;
use common::recovery::{RecoveryHarness, START};

#[tokio::test(start_paused = true)]
async fn a_pre_feature_instance_resumes_from_its_last_trail_entry() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;

    // Make it a pre-feature Instance: no liveness log, no venue log, no liveness time on the
    // record; its trail's last entry is at START + 2 min.
    let _ = std::fs::remove_dir_all(h.paths.liveness_dir(&id));
    let _ = std::fs::remove_file(h.paths.venue_log_file(&id));
    let record_path = h.paths.record_file(&id);
    let mut record = read_record(&record_path).expect("the record");
    record.last_liveness_at = None;
    std::fs::write(&record_path, serde_json::to_vec(&record).unwrap()).expect("the record");
    let last_entry = START + time::Duration::minutes(2);
    {
        let checkpoint = h.paths.checkpoint_file(&id);
        if !checkpoint.exists() {
            Checkpoint::create_empty(&checkpoint, h.clock.as_ref()).expect("checkpoint");
        }
        let mut writer = TrailWriter::open(&h.paths.trail_file(&id), &checkpoint, h.clock.clone())
            .expect("the trail");
        let entry = RecoveryEntry::new(
            h.ids.next_id(),
            id,
            last_entry,
            RecoveryEvent::Superseded(Superseded {
                by: h.ids.next_id(),
            }),
        );
        writer.append_recovery(&entry).expect("a trail entry");
    }
    assert!(h.liveness_segments(&id).is_empty());

    // Read-only views: derived Failed, offline since the last trail entry.
    let record = read_record(&record_path).expect("the record");
    let view = RecoveryView::read(&h.paths, &record, Liveness::NotAlive);
    assert!(view.derived_failed);
    assert_eq!(view.offline_since, Some(last_entry), "{view:?}");
    assert_eq!(STOPPED_UNEXPECTEDLY, "stopped unexpectedly");

    // It resumes: the offline period starts at the last trail entry.
    h.serve_history(3);
    h.advance(Duration::from_secs(16 * 60));
    tokio::time::advance(Duration::from_secs(16 * 60)).await;
    let second = h.restart().await.expect("a pre-feature Instance resumes");
    assert_eq!(second.snapshot().id, id);
    assert_eq!(second.snapshot().state, InstanceState::Running);
    let recovered = second.recovery().expect("a summary");
    assert_eq!(recovered.offline.since, last_entry);
    assert_eq!(recovered.summary.how_stopped, "stopped unexpectedly");
    assert!(
        !h.liveness_segments(&id).is_empty(),
        "a liveness log is started"
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}
