//! Evaluator rig for the US4 tests (013): the notify rig plus an `AlertEvaluator` over a
//! scripted `SourceSnapshot`. Include after `notify_rig`:
//! `#[path = "common/alerts_eval.rs"] mod alerts_eval;`. Hermetic: manual clock, no network.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use actrader::alerts::evaluator::AlertEvaluator;
use actrader::alerts::fold::{Alert, AlertState, NotificationKind};
use actrader::alerts::sources::{SourceSnapshot, StaleReading};
use actrader::alerts::store::AccountStore;
use actrader::alerts::{AlertId, AlertType};
use actrader::clock::Clock;
use actrader::ids::{IdGenerator, InstanceId};
use serde_json::json;

use crate::notify_rig::Rig;

pub struct Eval {
    pub rig: Rig,
    pub snapshot: Arc<Mutex<SourceSnapshot>>,
    pub evaluator: AlertEvaluator,
}

impl Eval {
    pub fn new() -> Self {
        let rig = Rig::new();
        let snapshot = Arc::new(Mutex::new(SourceSnapshot::new(
            rig.me,
            "BTCUSDT",
            Some(json!({"name": "alpha", "mode": "paper", "pair": "BTCUSDT"})),
        )));
        let evaluator = Self::evaluator_over(&rig, rig.store.clone(), rig.me, &snapshot);
        Self {
            rig,
            snapshot,
            evaluator,
        }
    }

    /// An evaluator of `instance` over `store`, reading `snapshot`.
    pub fn evaluator_over(
        rig: &Rig,
        store: Arc<AccountStore>,
        instance: InstanceId,
        snapshot: &Arc<Mutex<SourceSnapshot>>,
    ) -> AlertEvaluator {
        let clock: Arc<dyn Clock> = rig.account.clock.clone();
        let ids: Arc<dyn IdGenerator> = rig.account.ids.clone();
        let snapshot = snapshot.clone();
        AlertEvaluator::new(
            store,
            clock,
            ids,
            instance,
            Arc::new(move || snapshot.lock().unwrap().clone()),
        )
    }

    /// A second evaluator of the same Instance in a "second process": its own store handle over
    /// the same files, and no memory of the first.
    pub fn restarted(&self) -> AlertEvaluator {
        let store = Arc::new(
            AccountStore::open(&self.rig.account.paths, self.rig.account.clock.clone())
                .expect("open a second store handle"),
        );
        Self::evaluator_over(&self.rig, store, self.rig.me, &self.snapshot)
    }

    pub fn set(&self, f: impl FnOnce(&mut SourceSnapshot)) {
        f(&mut self.snapshot.lock().unwrap());
    }

    pub fn stale_for(&self, stale_for: Duration) {
        self.set(|s| {
            s.stale_data = vec![StaleReading {
                kind: "market".to_owned(),
                stale_for,
            }]
        });
    }

    pub fn fresh(&self) {
        self.set(|s| s.stale_data.clear());
    }

    pub fn evaluate(&self) {
        self.evaluate_with(&self.evaluator);
    }

    pub fn evaluate_with(&self, evaluator: &AlertEvaluator) {
        evaluator.evaluate(self.rig.now()).expect("evaluate");
    }

    pub fn alerts_of(&self, alert_type: AlertType) -> Vec<Alert> {
        let state = self.rig.state();
        let mut found: Vec<Alert> = state
            .alerts
            .values()
            .filter(|a| a.key.alert_type == alert_type)
            .cloned()
            .collect();
        found.sort_by_key(|a| a.seq);
        found
    }

    pub fn active_of(&self, alert_type: AlertType) -> Vec<Alert> {
        self.alerts_of(alert_type)
            .into_iter()
            .filter(|a| a.state() != AlertState::Resolved)
            .collect()
    }

    pub fn count(&self, alert: AlertId, kind: NotificationKind) -> usize {
        self.rig.notifications_of(alert, kind).len()
    }
}
