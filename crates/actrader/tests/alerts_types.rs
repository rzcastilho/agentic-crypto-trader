//! Quickstart #1 (FR-001, FR-003, FR-035): one alert of every type with its fixed severity, raised
//! once when the condition holds and not at all when it does not (or sits just inside its
//! threshold); descriptions are typed and external text never appears unescaped.

mod common;

use std::sync::{Arc, Mutex};

use actrader::alerts::describe::{DescriptionFields, describe};
use actrader::alerts::evaluator::AlertEvaluator;
use actrader::alerts::fold::{AccountState, ClearReason};
use actrader::alerts::sources::{
    BacktestEvent, IgnoredAttempt, LimitShare, RecoveryEvent, SourceSnapshot, SpendReading,
    TradeEvent, TradeEventKind,
};
use actrader::alerts::store::AccountStore;
use actrader::alerts::{AlertType, Scope, Severity};
use actrader::clock::Clock;
use actrader::ids::{IdGenerator, InstanceId};
use common::account::AccountHarness;
use rust_decimal::Decimal;
use serde_json::json;

struct Rig {
    h: AccountHarness,
    instance: InstanceId,
    store: Arc<AccountStore>,
    snapshot: Arc<Mutex<SourceSnapshot>>,
    evaluator: AlertEvaluator,
}

impl Rig {
    fn new() -> Self {
        let mut h = AccountHarness::new();
        let instance = h.add_instance();
        let clock: Arc<dyn Clock> = h.clock.clone();
        let ids: Arc<dyn IdGenerator> = h.ids.clone();
        let store = Arc::new(AccountStore::open(&h.paths, clock.clone()).expect("open store"));
        let snapshot = Arc::new(Mutex::new(SourceSnapshot::new(
            instance,
            "BTCUSDT",
            Some(json!({"name": "alpha", "mode": "paper", "pair": "BTCUSDT"})),
        )));
        let provider = {
            let snapshot = snapshot.clone();
            Arc::new(move || snapshot.lock().unwrap().clone())
        };
        let evaluator = AlertEvaluator::new(store.clone(), clock, ids, instance, provider);
        Self {
            h,
            instance,
            store,
            snapshot,
            evaluator,
        }
    }

    fn set(&self, f: impl FnOnce(&mut SourceSnapshot)) {
        f(&mut self.snapshot.lock().unwrap());
    }

    fn evaluate(&self) -> Arc<AccountState> {
        self.evaluator
            .evaluate(self.h.clock.now())
            .expect("evaluate");
        self.store.snapshot().expect("snapshot")
    }

    fn raised_entries(&self) -> usize {
        self.h.account_entries("alert_raised").len()
    }
}

type Setup = fn(&mut SourceSnapshot);

/// One row per type the US1 sources cover: how to make the condition hold, and a state that is
/// absent or just inside its threshold.
fn cases() -> Vec<(AlertType, Setup, Setup)> {
    fn reset(s: &mut SourceSnapshot) {
        *s = SourceSnapshot::new(s.instance_id, "BTCUSDT", s.instance_label.clone());
    }
    vec![
        (
            AlertType::ApprovalPending,
            |s| s.pending_approval = Some("req-1".into()),
            reset,
        ),
        (
            AlertType::UnprotectedPosition,
            |s| s.unprotected_positions = vec!["pos-1".into()],
            reset,
        ),
        (
            AlertType::UnreconciledState,
            |s| s.unreconciled_run = Some("run-1".into()),
            reset,
        ),
        (
            AlertType::KillNotConfirmed,
            |s| s.kill_unconfirmed = Some("kill-1".into()),
            reset,
        ),
        (
            AlertType::EntryHaltedInsufficientBalance,
            |s| s.insufficient_balance_halts = vec!["halt-1".into()],
            reset,
        ),
        (
            AlertType::PairSuspendedWithPosition,
            |s| s.suspended_with_position = vec!["BTCUSDT".into()],
            reset,
        ),
        (
            AlertType::Halt,
            |s| s.halts = vec!["daily-loss".into()],
            reset,
        ),
        (
            AlertType::LimitAbove80,
            |s| {
                s.limit_shares = vec![LimitShare {
                    limit: "daily_loss".into(),
                    share_percent: 80,
                }]
            },
            |s| {
                s.limit_shares = vec![LimitShare {
                    limit: "daily_loss".into(),
                    share_percent: 79,
                }]
            },
        ),
        (
            AlertType::SpendCap,
            |s| {
                s.spend = Some(SpendReading {
                    day_spend: Decimal::new(80, 0),
                    cap: Some(Decimal::new(100, 0)),
                })
            },
            |s| {
                s.spend = Some(SpendReading {
                    day_spend: Decimal::new(7999, 2),
                    cap: Some(Decimal::new(100, 0)),
                })
            },
        ),
        (
            AlertType::Spend30DayWarning,
            |s| s.spend_30_day_warning = true,
            reset,
        ),
        (
            AlertType::AgentLimitChangeAttempt,
            |s| {
                s.ignored_attempts = vec![IgnoredAttempt {
                    record_id: "cycle-1:1".into(),
                    limit: "daily_loss".into(),
                }]
            },
            reset,
        ),
        (
            AlertType::Entry,
            |s| {
                s.trade_events = vec![TradeEvent {
                    kind: TradeEventKind::Entry,
                    trade_id: "trade-1".into(),
                    pair: "BTCUSDT".into(),
                    trail_seq: 7,
                }]
            },
            reset,
        ),
        (
            AlertType::Exit,
            |s| {
                s.trade_events = vec![TradeEvent {
                    kind: TradeEventKind::Exit,
                    trade_id: "trade-1".into(),
                    pair: "BTCUSDT".into(),
                    trail_seq: 9,
                }]
            },
            reset,
        ),
        (
            AlertType::BacktestFinished,
            |s| {
                s.backtests_finished = vec![BacktestEvent {
                    backtest_id: "bt-1".into(),
                    trail_seq: 11,
                }]
            },
            reset,
        ),
        (
            AlertType::InstanceRecovered,
            |s| {
                s.recoveries = vec![RecoveryEvent {
                    summary_id: "sum-1".into(),
                    offline_seconds: 600,
                    trail_seq: 13,
                }]
            },
            reset,
        ),
    ]
}

#[test]
fn each_condition_raises_one_alert_with_the_fixed_severity() {
    for (alert_type, pass, _) in cases() {
        let rig = Rig::new();
        rig.set(pass);
        let state = rig.evaluate();
        let of_type: Vec<_> = state
            .alerts_in_order()
            .into_iter()
            .filter(|a| a.key.alert_type == alert_type)
            .collect();
        assert_eq!(of_type.len(), 1, "{alert_type}: exactly one alert");
        let alert = of_type[0];
        assert_eq!(alert.severity, alert_type.severity(), "{alert_type}");
        assert_eq!(
            alert.key.scope,
            Scope::Instance(rig.instance),
            "{alert_type}"
        );
        let fields: DescriptionFields =
            serde_json::from_value(alert.description.clone()).expect("typed description");
        assert_eq!(
            fields.alert_type(),
            alert_type,
            "{alert_type}: typed fields"
        );
        assert!(!describe(&fields).is_empty());
        // Evaluating again changes nothing about how many alerts exist (FR-006); the seen count
        // reaches the log once a minute (R14), so a minute passes first.
        rig.h.advance(std::time::Duration::from_secs(60));
        let again = rig.evaluate();
        let count = again
            .alerts
            .values()
            .filter(|a| a.key.alert_type == alert_type)
            .count();
        assert_eq!(
            count, 1,
            "{alert_type}: still one after a second evaluation"
        );
        assert_eq!(
            rig.raised_entries(),
            1,
            "{alert_type}: one alert_raised entry"
        );
        if alert_type.is_point_event() {
            assert!(
                !again.active.contains_key(&alert.key),
                "{alert_type}: born resolved"
            );
            assert_eq!(
                again.alerts[&alert.alert_id].clear_reason,
                Some(ClearReason::SourceResolved)
            );
        } else {
            assert_eq!(again.alerts[&alert.alert_id].seen_count, 2, "{alert_type}");
        }
    }
}

#[test]
fn an_absent_or_just_inside_condition_raises_nothing() {
    for (alert_type, _, fail) in cases() {
        let rig = Rig::new();
        rig.set(fail);
        let state = rig.evaluate();
        assert!(
            state
                .alerts
                .values()
                .all(|a| a.key.alert_type != alert_type),
            "{alert_type}: no alert"
        );
        assert_eq!(rig.raised_entries(), 0, "{alert_type}: nothing appended");
    }
}

#[test]
fn a_condition_that_goes_away_clears_its_alert_and_a_recurrence_is_a_new_episode() {
    for (alert_type, pass, fail) in cases() {
        if alert_type.is_point_event() {
            continue;
        }
        let rig = Rig::new();
        rig.set(pass);
        let first = rig.evaluate();
        let id = first.active.values().next().copied().expect("raised");
        rig.set(fail);
        let after = rig.evaluate();
        assert!(after.active.is_empty(), "{alert_type}: cleared");
        assert_eq!(
            after.alerts[&id].clear_reason,
            Some(ClearReason::ConditionAbsent),
            "{alert_type}"
        );
        rig.set(pass);
        let again = rig.evaluate();
        assert_eq!(again.alerts.len(), 2, "{alert_type}: a new episode");
        assert_eq!(rig.raised_entries(), 2, "{alert_type}");
    }
}

#[test]
fn point_events_are_raised_once_per_source_record() {
    let rig = Rig::new();
    rig.set(|s| {
        s.trade_events = vec![TradeEvent {
            kind: TradeEventKind::Entry,
            trade_id: "trade-1".into(),
            pair: "BTCUSDT".into(),
            trail_seq: 7,
        }]
    });
    for _ in 0..3 {
        rig.evaluate();
    }
    assert_eq!(rig.raised_entries(), 1);
    let cursors = rig.h.account_entries("source_cursor");
    assert_eq!(cursors.len(), 1, "the cursor is written once");
    assert_eq!(cursors[0]["body"]["trail_seq"], 7);
    // A second trade is a second alert; the first is not raised again.
    rig.set(|s| {
        s.trade_events.push(TradeEvent {
            kind: TradeEventKind::Exit,
            trade_id: "trade-1".into(),
            pair: "BTCUSDT".into(),
            trail_seq: 9,
        })
    });
    let state = rig.evaluate();
    assert_eq!(rig.raised_entries(), 2);
    assert_eq!(state.source_cursors[&rig.instance.to_string()], 9);
}

#[test]
fn a_decided_approval_resolves_its_alert() {
    let rig = Rig::new();
    rig.set(|s| s.pending_approval = Some("req-1".into()));
    rig.evaluate();
    rig.set(|s| s.pending_approval = None);
    let state = rig.evaluate();
    assert!(state.active.is_empty());
    assert_eq!(
        state.alerts_in_order()[0].clear_reason,
        Some(ClearReason::ConditionAbsent)
    );
}

#[test]
fn external_text_is_never_raw_in_a_description() {
    let rig = Rig::new();
    let hostile = "<script>alert('x')</script>&\"\n";
    rig.set(|s| {
        s.pair = hostile.into();
        s.unprotected_positions = vec!["pos-1".into()];
        s.ignored_attempts = vec![IgnoredAttempt {
            record_id: "cycle-1:1".into(),
            limit: hostile.into(),
        }];
    });
    let state = rig.evaluate();
    assert_eq!(state.alerts.len(), 2);
    for alert in state.alerts.values() {
        let fields: DescriptionFields = serde_json::from_value(alert.description.clone()).unwrap();
        let text = describe(&fields);
        assert!(!text.contains('<') && !text.contains('>'), "{text}");
        assert!(!text.contains('"') && !text.contains('\n'), "{text}");
        assert!(text.contains("&lt;script&gt;"), "{text}");
    }
}

/// Types owned by later phases are asserted at the type-table level only: their severity is fixed
/// by the type (data-model.md §2). Their raise/no-raise cases belong to the tasks named here.
#[test]
fn later_phase_types_have_their_fixed_severity() {
    // stale_data, exchange_degraded: US4 health sources (T055).
    // clock_offset, request-limit limit_above_80, channel_failure, daily_summary,
    // content_guard_blocked, alert_store_unwritable: sender and health tasks (US2/US3/US5/US6).
    let table = [
        (AlertType::StaleData, Severity::Warning),
        (AlertType::ExchangeDegraded, Severity::Warning),
        (AlertType::ClockOffset, Severity::Warning),
        (AlertType::LimitAbove80, Severity::Warning),
        (AlertType::ChannelFailure, Severity::Warning),
        (AlertType::ContentGuardBlocked, Severity::Warning),
        (AlertType::DailySummary, Severity::Info),
        (AlertType::AlertStoreUnwritable, Severity::ActionRequired),
        // Raised from the sibling check of T079; the account-scoped row is asserted below.
        (AlertType::InstanceStoppedUnexpectedly, Severity::Warning),
    ];
    for (alert_type, severity) in table {
        assert_eq!(alert_type.severity(), severity, "{alert_type}");
    }
    // Every type of the closed list is covered by this file, one way or the other.
    let covered: Vec<AlertType> = cases()
        .iter()
        .map(|c| c.0)
        .chain(table.iter().map(|t| t.0))
        .collect();
    for t in AlertType::ALL {
        assert!(covered.contains(&t), "{t} is not covered");
    }
}

fn stopped(id: actrader::ids::InstanceId) -> actrader::recovery::siblings::Stopped {
    actrader::recovery::siblings::Stopped {
        id,
        pair: "BTC/USDT".to_owned(),
        offline_since: time::macros::datetime!(2026-12-30 08:00:00 UTC),
    }
}

/// data-model.md section 14: `instance_stopped_unexpectedly` is a Warning in the account scope,
/// its subject is the failed Instance, and one failed Instance is one alert however often it is
/// seen. (Clearing it when the Instance runs again is the evaluator wiring of T079.)
#[test]
fn an_unexpectedly_stopped_instance_raises_one_account_scoped_warning_named_by_the_failed_instance()
{
    let rig = Rig::new();
    let failed = rig.h.ids.next_id();
    rig.set(|s| s.stopped_unexpectedly = vec![stopped(failed)]);
    let state = rig.evaluate();
    let alerts = state.alerts_in_order();
    assert_eq!(alerts.len(), 1);
    let alert = alerts[0];
    assert_eq!(alert.key.alert_type, AlertType::InstanceStoppedUnexpectedly);
    assert_eq!(alert.key.scope, Scope::Account);
    assert_eq!(alert.key.subject, failed.to_string());
    assert_eq!(alert.severity, Severity::Warning);
    let fields: DescriptionFields = serde_json::from_value(alert.description.clone()).unwrap();
    assert_eq!(fields.alert_type(), AlertType::InstanceStoppedUnexpectedly);
    assert!(!describe(&fields).is_empty());

    rig.h.advance(std::time::Duration::from_secs(60));
    rig.evaluate();
    assert_eq!(rig.raised_entries(), 1, "seen again, not raised again");

    // A second failed Instance is a second alert; the first is not raised again.
    let other = rig.h.ids.next_id();
    rig.set(|s| s.stopped_unexpectedly = vec![stopped(failed), stopped(other)]);
    rig.evaluate();
    assert_eq!(rig.raised_entries(), 2);
}

#[test]
fn a_finished_recovery_raises_one_info_alert_born_resolved_from_its_typed_fields() {
    use actrader::alerts::sources::{instance_recovered_event, raise_instance_recovered};
    use actrader::audit::record::{
        DetectedBy, OfflinePeriod, OfflineReason, RecoverySummary, SummaryApprovals,
        SummarySettings, SummarySkipped,
    };
    use actrader::domain::state::InstanceState;
    use time::macros::datetime;

    let rig = Rig::new();
    let at = datetime!(2026-12-30 09:03:41 UTC);
    let period = OfflinePeriod {
        period_id: rig.h.ids.next_id(),
        since: datetime!(2026-12-30 09:00:15 UTC),
        until: at,
        duration_s: 206,
        reason: OfflineReason::InstanceNotRunning,
        missed_cycles: 3,
        detected_by: DetectedBy::Start,
    };
    let summary = RecoverySummary {
        summary_id: rig.h.ids.next_id(),
        run_id: rig.h.ids.next_id(),
        how_stopped: "unexpectedly".into(),
        offline_period_ref: Some(period.period_id),
        state_reached: InstanceState::Running,
        state_reason: "recovered".into(),
        position_change: "none".into(),
        fills_found: vec![],
        protection: None,
        orders: vec![],
        approvals: SummaryApprovals {
            expired: vec![],
            cancelled: vec![],
        },
        skipped: SummarySkipped {
            total: 3,
            first: None,
            last: None,
            individually_recorded: 3,
        },
        settings: SummarySettings {
            resumed: true,
            not_applied: vec![],
        },
        reset_while_down: false,
        partial_records: vec![],
        unreconciled: vec![],
        pending: vec![],
        action_needed: None,
        part: 1,
    };
    let event = instance_recovered_event(&summary, Some(&period), 40);
    assert_eq!(event.summary_id, summary.summary_id.to_string());
    assert_eq!(event.offline_seconds, 206);
    let label = Some(json!({"name": "alpha", "mode": "paper", "pair": "BTC/USDT"}));
    let ids = rig.h.ids.clone();
    let raise = || {
        raise_instance_recovered(
            &rig.store,
            ids.as_ref(),
            rig.instance,
            "BTC/USDT",
            label.clone(),
            event.clone(),
        )
        .expect("raise")
    };
    assert!(raise(), "the first call appends the alert");
    assert!(!raise(), "a rerun finds it recorded and appends nothing");
    assert_eq!(rig.raised_entries(), 1);

    let state = rig.store.snapshot().expect("snapshot");
    let alerts: Vec<_> = state
        .alerts
        .values()
        .filter(|a| a.key.alert_type == AlertType::InstanceRecovered)
        .collect();
    assert_eq!(alerts.len(), 1);
    let alert = alerts[0];
    assert_eq!(alert.severity, Severity::Info);
    assert_eq!(alert.key.scope, Scope::Instance(rig.instance));
    assert_eq!(alert.key.subject, summary.summary_id.to_string());
    assert!(alert.cleared_at.is_some(), "a point event is born resolved");
    assert!(!state.active.contains_key(&alert.key));
    let fields: DescriptionFields =
        serde_json::from_value(alert.description.clone()).expect("typed description");
    assert_eq!(
        fields,
        DescriptionFields::InstanceRecovered {
            pair: "BTC/USDT".into(),
            offline_seconds: 206,
        }
    );
    assert!(describe(&fields).contains("206 seconds"));
    assert_eq!(alert.link, format!("/instances/{}#recovery", rig.instance));
}
