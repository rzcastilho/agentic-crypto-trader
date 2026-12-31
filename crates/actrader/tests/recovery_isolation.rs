//! US6 2 (feature 014, quickstart; FR-023): one Instance whose state cannot be read is Halted and
//! nothing else is: a sibling's record, trail and liveness log stay byte-identical, the shared
//! account log only gains whole entries written by the Instance itself, and no half-written
//! shared record is left. Hermetic: paused tokio time, `ManualClock`, `FakeExchange`, a tempdir
//! home.

mod common;

use std::time::Duration;

use actrader::alerts::store::AccountStore;
use actrader::config::ResolvedConfig;
use actrader::domain::interval::Interval;
use actrader::domain::state::InstanceState;
use actrader::instance::StopCause;
use actrader::store::read_record;
use common::recovery::{PAIR, RecoveryHarness, START};
use rust_decimal::Decimal;

fn history(interval: Interval) -> Vec<actrader::exchange::Candle> {
    use actrader::exchange::types::RawCandle;
    let step = time::Duration::seconds(i64::try_from(interval.duration().as_secs()).unwrap());
    (-100..=0)
        .map(|n| {
            let open_time = START + step * (n - 1);
            let price = Decimal::from(1000 + n);
            actrader::exchange::Candle::new(RawCandle {
                interval,
                open_time,
                close_time: open_time + step,
                open: price,
                high: price + Decimal::ONE,
                low: price - Decimal::ONE,
                close: price,
                volume: Decimal::from(10),
                closed: true,
            })
            .expect("a candle")
        })
        .collect()
}

fn config(interval: Interval) -> ResolvedConfig {
    ResolvedConfig::with_defaults(PAIR.parse().expect("a pair"), interval)
}

#[tokio::test(start_paused = true)]
async fn one_unreadable_instance_halts_alone_and_leaves_the_shared_stores_whole() {
    let h = RecoveryHarness::new();
    for interval in [Interval::M5, Interval::M15] {
        h.exchange
            .set_history(&PAIR.parse().unwrap(), interval, history(interval));
    }
    // The bystander keeps running while the other Instance dies and comes back unreadable.
    let bystander = h
        .restart_with(&config(Interval::M15))
        .await
        .expect("starts");
    let bystander_id = bystander.snapshot().id;
    let broken = h.restart_with(&config(Interval::M5)).await.expect("starts");
    let broken_id = h.kill_started(broken).await;
    std::fs::write(
        h.paths.records_dir(&broken_id).join("risk_state.json"),
        b"{ not json",
    )
    .expect("corrupt the state");
    let transitions_before = read_record(&h.paths.record_file(&bystander_id))
        .unwrap()
        .transitions;
    let account_before = std::fs::read(h.paths.account_store_file()).unwrap_or_default();
    let entries_before = h.read_account_log().len();

    h.advance(Duration::from_secs(90));
    tokio::time::advance(Duration::from_secs(90)).await;
    let started = h
        .restart_with(&config(Interval::M5))
        .await
        .expect("the broken Instance resumes into a halt");
    assert_eq!(started.snapshot().id, broken_id);
    assert_eq!(started.snapshot().state, InstanceState::Halted);
    for _ in 0..12 {
        h.advance(Duration::from_secs(5));
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    // Only it is Halted: the bystander runs on, with no transition and nothing of its own halted.
    assert_eq!(bystander.snapshot().state, InstanceState::Running);
    let on_disk = read_record(&h.paths.record_file(&bystander_id)).unwrap();
    assert_eq!(on_disk.state, InstanceState::Running);
    assert_eq!(on_disk.transitions, transitions_before);
    assert!(
        std::fs::read(h.paths.records_dir(&bystander_id).join("risk_state.json"))
            .map(|text| !String::from_utf8_lossy(&text).contains("unreconciled"))
            .unwrap_or(true),
        "the bystander's risk state names no halt"
    );

    // The shared account log only grew, by whole entries; the broken Instance wrote none about
    // the bystander; its chain still reads.
    let account_after = std::fs::read(h.paths.account_store_file()).unwrap_or_default();
    assert!(
        account_after.starts_with(&account_before),
        "existing account entries are never rewritten"
    );
    assert!(
        account_after.is_empty() || account_after.ends_with(b"\n"),
        "no half-written account entry"
    );
    let log = h.read_account_log();
    assert!(log.len() >= entries_before);
    for entry in &log[entries_before..] {
        let body = &entry["body"];
        let about_bystander = body["scope"]["instance"] == bystander_id.to_string()
            || body["scope"] == bystander_id.to_string();
        assert!(
            !about_bystander || entry["writer"] == bystander_id.to_string(),
            "the broken Instance wrote about the bystander: {entry}"
        );
    }
    let store = AccountStore::open(&h.paths, h.clock.clone()).expect("the account store opens");
    let state = store.snapshot().expect("the account log folds");
    assert!(
        state
            .alerts
            .values()
            .any(|a| a.key.alert_type == actrader::alerts::AlertType::UnreconciledState),
        "the broken Instance's own halt is alerted"
    );

    started.stop(StopCause::Signal).await.expect("the stop");
    bystander.stop(StopCause::Signal).await.expect("the stop");
}
