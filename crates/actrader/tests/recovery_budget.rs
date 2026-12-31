//! SC-002 (feature 014, quickstart; research R13): after a 7-day outage on a 30-day history the
//! restarted Instance is Running with its summary within 60 seconds — measured on the manual
//! clock (recovery waits for nothing: the clock does not move) and bounded on the wall clock.
//!
//! Hermetic: `ManualClock`, `FakeExchange`, a tempdir home.

mod common;

use std::time::{Duration, Instant};

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::trail::TrailWriter;
use actrader::clock::Clock;
use actrader::domain::state::InstanceState;
use actrader::instance::StopCause;
use common::recovery::{RecoveryHarness, START};
use common::trail::decision;

/// 30 days of closes on the 5-minute interval.
const HISTORY_CLOSES: u64 = 30 * 288;
/// 7 days of closes missed.
const OUTAGE_CLOSES: i64 = 7 * 288;
/// The bound of SC-002, for the optimised binary the Operator runs.
const BUDGET: Duration = Duration::from_secs(60);
/// A debug build, which `mise run test` uses, is far slower at decoding the 30-day trail (the same
/// reason `spend_figures` widens its budget), so it only has to stay in the same league.
const DEBUG_BUDGET: Duration = Duration::from_secs(180);

#[tokio::test(start_paused = true)]
async fn a_seven_day_outage_on_a_thirty_day_history_recovers_within_the_budget() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let first = h.restart().await.expect("the Instance starts");
    let id = first.snapshot().id;
    let _ = h.kill_started(first).await;

    // Thirty days of decisions ending at START, the last before the process died.
    {
        let checkpoint = h.paths.checkpoint_file(&id);
        if !checkpoint.exists() {
            Checkpoint::create_empty(&checkpoint, h.clock.as_ref()).expect("checkpoint");
        }
        let mut writer = TrailWriter::open(&h.paths.trail_file(&id), &checkpoint, h.clock.clone())
            .expect("the trail");
        for n in 0..HISTORY_CLOSES {
            let mut record = decision(h.ids.as_ref(), id, n);
            let back = i64::try_from(HISTORY_CLOSES - n).unwrap();
            let close = START - time::Duration::minutes(5 * (back - 1));
            record.candle_close_time = close;
            record.cycle_time = close + time::Duration::milliseconds(200);
            record.written_at = close + time::Duration::milliseconds(300);
            writer.append_decision(&record).expect("a history record");
        }
    }

    h.serve_history(OUTAGE_CLOSES);
    let outage = Duration::from_secs(u64::try_from(OUTAGE_CLOSES).unwrap() * 5 * 60 + 60);
    h.advance(outage);
    tokio::time::advance(outage).await;
    let manual_before = h.clock.now();

    let began = Instant::now();
    let second = h.restart().await.expect("resumed");
    let wall = began.elapsed();

    assert_eq!(second.snapshot().state, InstanceState::Running);
    let recovered = second.recovery().expect("a summary");
    assert_eq!(
        recovered.summary.skipped.total,
        u64::try_from(OUTAGE_CLOSES).unwrap()
    );
    assert_eq!(recovered.summary.skipped.individually_recorded, 288);
    let spent = h.clock.now() - manual_before;
    assert!(
        spent <= time::Duration::seconds(60),
        "recovery moved the manual clock by {spent}"
    );
    let budget = if cfg!(debug_assertions) {
        DEBUG_BUDGET
    } else {
        BUDGET
    };
    assert!(
        wall <= budget,
        "recovery took {wall:?} of wall time, budget {budget:?}"
    );
    second.stop(StopCause::Signal).await.expect("the stop");
}
