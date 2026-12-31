//! US7 (013): the account log cannot be written (quickstart #25, FR-034). The alert is kept in
//! memory and shown as not yet stored, still sent once, stored when writing resumes without a
//! second notification, and the failure is itself an Action-required alert that clears when the
//! next append succeeds. Hermetic: manual clock, scripted channel.

#[path = "common/alerts_eval.rs"]
mod alerts_eval;
mod common;
#[path = "common/notify_rig.rs"]
mod notify_rig;

use std::path::PathBuf;
use std::time::Duration;

use actrader::alerts::fold::{AlertState, NotificationKind, NotificationState};
use actrader::alerts::{AlertType, Severity};
use alerts_eval::Eval;

const TEN_00: Duration = Duration::from_secs(10 * 60);

/// A log that cannot be opened for writing, for root as for anyone: a directory in its place.
struct BrokenLog {
    log: PathBuf,
    kept: PathBuf,
}

impl BrokenLog {
    fn new(e: &Eval) -> Self {
        let log = e.rig.account.paths.account_store_file();
        let kept = log.with_extension("kept");
        std::fs::rename(&log, &kept).expect("move the log aside");
        std::fs::create_dir(&log).expect("put a directory in its place");
        Self { log, kept }
    }

    fn repair(self) {
        std::fs::remove_dir(&self.log).expect("remove the directory");
        std::fs::rename(&self.kept, &self.log).expect("put the log back");
    }
}

#[tokio::test]
async fn an_alert_the_log_cannot_take_is_kept_sent_once_and_stored_later() {
    let e = Eval::new();
    let mut sender = e.rig.sender();
    // The log has been read once while it worked.
    e.evaluate();
    sender.tick().await.expect("first tick");
    assert!(e.rig.account.account_entries("alert_raised").is_empty());

    let broken = BrokenLog::new(&e);
    e.stale_for(TEN_00);
    e.evaluate();

    // Kept in memory, shown with the not-yet-stored mark; nothing reached the log.
    assert!(e.rig.store.is_unwritable());
    let shown = e.rig.store.snapshot().expect("the held fold is shown");
    let stale = shown
        .alerts
        .values()
        .find(|a| a.key.alert_type == AlertType::StaleData)
        .expect("the stale-data alert is shown");
    assert!(!stale.stored);
    assert_eq!(stale.severity, Severity::Warning);
    let failure = shown
        .alerts
        .values()
        .find(|a| a.key.alert_type == AlertType::AlertStoreUnwritable)
        .expect("the storage failure is an alert");
    assert_eq!(failure.severity, Severity::ActionRequired);
    assert!(!failure.stored);
    assert_eq!(failure.state(), AlertState::Active);

    // Further evaluations do not multiply them.
    e.evaluate();
    let again = e.rig.store.snapshot().expect("held fold");
    assert_eq!(again.alerts.len(), 2);

    // Still sent, once each, although nothing can be queued in the log.
    sender.tick().await.expect("tick while unwritable");
    assert_eq!(e.rig.channel.sent().len(), 2);
    sender.tick().await.expect("second tick while unwritable");
    assert_eq!(e.rig.channel.sent().len(), 2, "each alert is sent once");

    // Writing resumes: both alerts are stored, the failure clears.
    broken.repair();
    e.evaluate();
    assert!(!e.rig.store.is_unwritable());
    let state = e.rig.state();
    assert!(state.alerts.values().all(|a| a.stored));
    let stored_stale = e.alerts_of(AlertType::StaleData);
    assert_eq!(stored_stale.len(), 1, "stored once");
    let failure = e.alerts_of(AlertType::AlertStoreUnwritable);
    assert_eq!(failure.len(), 1);
    assert_eq!(failure[0].state(), AlertState::Resolved);
    assert_eq!(e.rig.account.account_entries("alert_raised").len(), 2);

    // Their notifications are recorded as delivered; nothing is sent a second time.
    sender.tick().await.expect("tick after repair");
    for alert in [&stored_stale[0], &failure[0]] {
        let sent = e
            .rig
            .notifications_of(alert.alert_id, NotificationKind::Alert);
        assert_eq!(sent.len(), 1);
        assert!(matches!(sent[0].state, NotificationState::Delivered { .. }));
        assert_eq!(sent[0].attempts.len(), 1);
    }
    let recoveries = e.rig.all_of(NotificationKind::Recovery).len();
    assert_eq!(
        e.rig.channel.sent().len(),
        2 + recoveries,
        "after the repair only recovery notices go out"
    );
}

#[tokio::test]
async fn the_failure_clears_when_the_next_append_succeeds_even_with_nothing_else_to_say() {
    let e = Eval::new();
    e.evaluate();
    let broken = BrokenLog::new(&e);
    e.evaluate();
    assert!(e.rig.store.is_unwritable());
    assert_eq!(
        e.rig
            .store
            .snapshot()
            .unwrap()
            .alerts
            .values()
            .filter(|a| a.key.alert_type == AlertType::AlertStoreUnwritable)
            .count(),
        1
    );
    broken.repair();
    e.evaluate();
    assert!(e.active_of(AlertType::AlertStoreUnwritable).is_empty());
    assert_eq!(e.alerts_of(AlertType::AlertStoreUnwritable).len(), 1);
}
