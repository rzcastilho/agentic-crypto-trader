//! What the running Instance's existing read-only views say right now, as alert observations
//! (research R6).
//!
//! [`SourceSnapshot`] is a plain value the evaluator is handed each tick: it is built from the
//! Instance's own snapshots and stored records (approval fold, control fold, risk state, spend
//! figures, agent warnings, trades) through the `from_*` helpers below, or directly by a test.
//! Nothing here holds a handle to orders, stops, halts or approvals, and nothing here writes
//! anywhere (FR-004, FR-005): [`extract`] is a pure function of the snapshot.
//!
//! Stale data is read from the per-kind staleness the snapshot carries. Exchange-degraded comes
//! from the health report; the account-scoped clock and request-limit conditions are raised by
//! the sender only (FR-038) and are not produced here.

use std::time::Duration;

use rust_decimal::Decimal;
use serde_json::{Value, json};

use super::describe::{DescriptionFields, SpendPhase};
use super::episode::{Decision, decide};
use super::fold::AccountState;
use super::store::{AccountStore, EntryKind, NewEntry, StoreError};
use super::{AlertId, AlertType, ConditionKey, Scope, thresholds};
use crate::approval::fold::ApprovalFold;
use crate::audit::record::{OfflinePeriod, RecoverySummary};
use crate::audit::warnings::IgnoredControlAttempts;
use crate::control::fold::ControlFold;
use crate::health::{HealthItem, HealthReport, HealthStatus};
use crate::ids::{IdGenerator, InstanceId};
use crate::policy::risk_state::{HaltRule, InstanceRiskState};

/// One condition that holds now, or one point event found in a stored record.
#[derive(Debug, Clone, PartialEq)]
pub struct Observation {
    pub key: ConditionKey,
    pub description: DescriptionFields,
    pub instance_label: Option<Value>,
    /// Path-only link to where the Operator can look at it.
    pub link: String,
    /// The stored record a point event comes from.
    pub source_record: Option<String>,
    /// Point events only: the trail sequence of the source record, for the `source_cursor`.
    pub trail_seq: Option<u64>,
}

impl Observation {
    pub fn is_point_event(&self) -> bool {
        self.key.alert_type.is_point_event()
    }
}

/// A limit's used share (daily loss, drawdown), in percent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitShare {
    /// `daily_loss` or `drawdown`.
    pub limit: String,
    pub share_percent: u32,
}

/// The day's known AI spend against the daily cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendReading {
    pub day_spend: Decimal,
    /// `None` when no cap is enforced.
    pub cap: Option<Decimal>,
}

impl SpendReading {
    /// The phase the day is in: `Reached` at or above the cap, `Near` from 80 % of it.
    pub fn phase(&self) -> Option<SpendPhase> {
        let cap = self.cap.filter(|c| *c > Decimal::ZERO)?;
        if self.day_spend >= cap {
            Some(SpendPhase::Reached)
        } else if self.day_spend * Decimal::from(100)
            >= cap * Decimal::from(thresholds::LIMIT_SHARE_PERCENT)
        {
            Some(SpendPhase::Near)
        } else {
            None
        }
    }
}

/// One kind of data (market, news, ...) and how long it has been continuously stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleReading {
    pub kind: String,
    /// Measured on the monotonic clock, so a wall-clock jump cannot change it (research M10).
    pub stale_for: Duration,
}

/// An agent limit-change attempt the Instance ignored (one per attempt record).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredAttempt {
    /// The attempt record id; the alert's subject.
    pub record_id: String,
    /// What the agent tried to change (external text; escaped on output).
    pub limit: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeEventKind {
    Entry,
    Exit,
}

/// A position opened or closed, from the trades fold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeEvent {
    pub kind: TradeEventKind,
    pub trade_id: String,
    pub pair: String,
    pub trail_seq: u64,
}

/// A backtest that finished, from its stored record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacktestEvent {
    pub backtest_id: String,
    pub trail_seq: u64,
}

/// A recovery summary the Instance finished (feature 014), from its trail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryEvent {
    /// The summary record id; the alert's subject.
    pub summary_id: String,
    /// How long the Instance was offline, in whole seconds.
    pub offline_seconds: u64,
    pub trail_seq: u64,
}

/// The `instance_recovered` point event of a finished `summary` (feature 014, FR-019): the
/// summary id is the alert's subject, the offline time comes from the offline period it refers to
/// (zero when it has none), and `trail_seq` is the trail sequence of the `recovery/summary` entry.
pub fn instance_recovered_event(
    summary: &RecoverySummary,
    offline: Option<&OfflinePeriod>,
    trail_seq: u64,
) -> RecoveryEvent {
    RecoveryEvent {
        summary_id: summary.summary_id.to_string(),
        offline_seconds: offline.map_or(0, |period| period.duration_s),
        trail_seq,
    }
}

/// Raise the Info alert `instance_recovered` for `event` in the account store: a point event,
/// born resolved, scoped to the Instance, raised once per summary id (a rerun finds it recorded
/// and writes nothing). Returns whether an alert was appended.
///
/// Called by the recovery core once the summary is on the trail. Nothing waits for delivery: the
/// sender picks the alert up from the log. When the log cannot be written the entry is held in
/// memory and appended with the next successful write, as the evaluator does (FR-034), so this
/// fails only when the log cannot be read. The Instance's source cursor is left alone: the cursor
/// is shared with the trade events of the same trail and must not move past them.
pub fn raise_instance_recovered(
    store: &AccountStore,
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    pair: &str,
    instance_label: Option<Value>,
    event: RecoveryEvent,
) -> Result<bool, StoreError> {
    let mut snapshot = SourceSnapshot::new(instance_id, pair, instance_label);
    snapshot.recoveries = vec![event];
    raise_from(store, ids, instance_id, &snapshot)
}

/// Raise the Action-required `unreconciled_state` alert for an unsure halt (feature 014, FR-022,
/// T058). The subject is the cause, so the same halt seen again by the evaluator is the same
/// condition. Nothing waits for delivery.
pub fn raise_unreconciled_state(
    store: &AccountStore,
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    pair: &str,
    instance_label: Option<Value>,
    cause: crate::policy::risk_state::UnreconciledCause,
) -> Result<bool, StoreError> {
    let mut snapshot = SourceSnapshot::new(instance_id, pair, instance_label);
    snapshot.unreconciled_run = Some(cause.as_str().to_owned());
    raise_from(store, ids, instance_id, &snapshot)
}

fn raise_from(
    store: &AccountStore,
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    snapshot: &SourceSnapshot,
) -> Result<bool, StoreError> {
    let mut observations = extract(snapshot);
    for observation in &mut observations {
        observation.trail_seq = None;
    }
    let entries_for = |state: &AccountState| -> Vec<NewEntry> {
        // This call owns no condition, so nothing is ever cleared by it.
        decide(state, &observations, &|_| false)
            .into_iter()
            .filter_map(|decision| match decision {
                Decision::Raise(o) => Some(raised_entry(ids, &o)),
                _ => None,
            })
            .collect()
    };
    match store.transact(&instance_id, entries_for) {
        Ok((_, written)) => Ok(!written.is_empty()),
        Err(error @ StoreError::Io { .. }) => {
            let entries = entries_for(&store.fallback_state());
            let raised = !entries.is_empty();
            store.hold(&instance_id, entries);
            tracing::warn!(%error, "the account alert log cannot be written; the alert is kept in memory");
            Ok(raised)
        }
        Err(error) => Err(error),
    }
}

/// The `alert_raised` entry of one observation (the body the evaluator writes).
fn raised_entry(ids: &dyn IdGenerator, o: &Observation) -> NewEntry {
    let alert_type = o.key.alert_type;
    NewEntry::new(
        EntryKind::AlertRaised,
        json!({
            "alert_id": AlertId::generate(ids),
            "alert_type": alert_type,
            "severity": alert_type.severity(),
            "scope": o.key.scope,
            "subject": o.key.subject,
            "description": o.description,
            "instance_label": o.instance_label,
            "link": o.link,
            "source_record": o.source_record,
        }),
    )
}

/// Everything one evaluation tick needs from one Instance.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceSnapshot {
    pub instance_id: InstanceId,
    /// `{name, mode, pair}` of the Instance.
    pub instance_label: Option<Value>,
    pub pair: String,
    /// The approval request still pending (009), by request id.
    pub pending_approval: Option<String>,
    /// Position ids with no full stop resting on the exchange (006).
    pub unprotected_positions: Vec<String>,
    /// The reconciliation run that did not match (002/005).
    pub unreconciled_run: Option<String>,
    /// The kill request whose flatten confirmation is not recorded (010).
    pub kill_unconfirmed: Option<String>,
    /// Halts for an entry below the minimum order (balance), by halt id (006/010).
    pub insufficient_balance_halts: Vec<String>,
    /// Pairs whose trading is suspended while a position is open (006).
    pub suspended_with_position: Vec<String>,
    /// Active halts, by rule name (`daily-loss`, `drawdown`, `spend-daily`, `spend-30-day`).
    pub halts: Vec<String>,
    pub limit_shares: Vec<LimitShare>,
    pub spend: Option<SpendReading>,
    /// The 012 rolling 30-day warning is in force.
    pub spend_30_day_warning: bool,
    /// Data kinds that are stale now, with the age of the staleness (FR-008).
    pub stale_data: Vec<StaleReading>,
    pub ignored_attempts: Vec<IgnoredAttempt>,
    pub trade_events: Vec<TradeEvent>,
    pub backtests_finished: Vec<BacktestEvent>,
    /// The exchange failure share (whole percent) while the health panel shows the exchange as
    /// degraded (FR-031); `None` otherwise. The account-scoped health conditions (clock offset,
    /// request limit) are not here: only the sender raises them (FR-038).
    pub exchange_degraded: Option<u32>,
    /// Recovery summaries found in the trail (feature 014); filled in by the recovery source.
    pub recoveries: Vec<RecoveryEvent>,
    /// Instances found stopped without a normal stop, by Instance id (feature 014); filled in by
    /// the sibling check. Account scope: raised once however many Instances notice.
    pub stopped_unexpectedly: Vec<crate::recovery::siblings::Stopped>,
    /// The sibling check has run, so an absent failed Instance really is absent (and its alert
    /// may be cleared); false until the liveness task's first scan.
    pub siblings_scanned: bool,
}

impl SourceSnapshot {
    /// A snapshot in which nothing is wrong.
    pub fn new(
        instance_id: InstanceId,
        pair: impl Into<String>,
        instance_label: Option<Value>,
    ) -> Self {
        Self {
            instance_id,
            instance_label,
            pair: pair.into(),
            pending_approval: None,
            unprotected_positions: Vec::new(),
            unreconciled_run: None,
            kill_unconfirmed: None,
            insufficient_balance_halts: Vec::new(),
            suspended_with_position: Vec::new(),
            halts: Vec::new(),
            limit_shares: Vec::new(),
            spend: None,
            spend_30_day_warning: false,
            stale_data: Vec::new(),
            ignored_attempts: Vec::new(),
            trade_events: Vec::new(),
            backtests_finished: Vec::new(),
            exchange_degraded: None,
            recoveries: Vec::new(),
            stopped_unexpectedly: Vec::new(),
            siblings_scanned: true,
        }
    }

    /// Take the exchange condition from a health report (research R16).
    pub fn set_health(&mut self, report: &HealthReport) {
        let exchange = report.item(HealthItem::Exchange);
        self.exchange_degraded = (exchange.status == HealthStatus::Degraded)
            .then_some(report.exchange_fail_share_percent.unwrap_or(0));
    }

    /// The pending approval request of the Instance's approval fold.
    pub fn with_approvals(mut self, fold: &ApprovalFold) -> Self {
        self.pending_approval = fold.pending().map(|o| o.request.request_id.to_string());
        self
    }

    /// A kill whose flatten is not confirmed; the subject is the kill's time (one kill in force).
    pub fn with_control(mut self, fold: &ControlFold) -> Self {
        self.kill_unconfirmed = fold
            .kill
            .as_ref()
            .filter(|k| k.flatten_in_progress())
            .map(|k| k.at.unix_timestamp().to_string());
        self
    }

    /// The active halts of the Instance's risk state.
    pub fn with_risk_state(mut self, state: &InstanceRiskState) -> Self {
        self.halts = state
            .active_halts
            .iter()
            .map(|h| halt_rule_name(h.rule).to_owned())
            .collect();
        // An unsure halt is also the Action-required `unreconciled_state` condition (FR-022).
        self.unreconciled_run = state
            .unreconciled_cause()
            .map(|cause| cause.as_str().to_owned());
        self
    }

    /// The ignored agent limit-change attempts of the Instance (one alert per counted attempt that
    /// is still known; the sidecar keeps only the latest).
    pub fn with_ignored_attempts(mut self, attempts: &IgnoredControlAttempts) -> Self {
        self.ignored_attempts = attempts
            .latest
            .iter()
            .map(|latest| IgnoredAttempt {
                record_id: format!("{}:{}", latest.cycle_id, attempts.count),
                limit: latest.attempt.clone(),
            })
            .collect();
        self
    }
}

/// The stored name of a halt rule in an alert subject (data-model.md §2 `halt`).
pub fn halt_rule_name(rule: HaltRule) -> &'static str {
    match rule {
        HaltRule::InstanceDailyLoss => "daily-loss",
        HaltRule::InstanceDrawdown => "drawdown",
        HaltRule::AiSpendDailyCap => "spend-daily",
        HaltRule::AiSpend30Day => "spend-30-day",
        HaltRule::Unreconciled { .. } => "unreconciled",
    }
}

/// Every condition that holds in `snapshot` and every point event it carries.
pub fn extract(snapshot: &SourceSnapshot) -> Vec<Observation> {
    let scope = Scope::Instance(snapshot.instance_id);
    let mut out = Vec::new();
    let pair = snapshot.pair.clone();
    let mut push = |alert_type: AlertType,
                    subject: String,
                    description: DescriptionFields,
                    link: String,
                    source: Option<(String, Option<u64>)>| {
        out.push(Observation {
            key: ConditionKey {
                alert_type,
                scope: scope.clone(),
                subject,
            },
            description,
            instance_label: snapshot.instance_label.clone(),
            link,
            source_record: source.as_ref().map(|s| s.0.clone()),
            trail_seq: source.and_then(|s| s.1),
        });
    };
    let instance_page = format!("/instances/{}", snapshot.instance_id);
    let record = |kind: &str, id: &str| format!("/records/{kind}/{id}");

    if let Some(id) = &snapshot.pending_approval {
        push(
            AlertType::ApprovalPending,
            id.clone(),
            DescriptionFields::ApprovalPending { pair: pair.clone() },
            format!("/approval/{id}"),
            None,
        );
    }
    for id in &snapshot.unprotected_positions {
        push(
            AlertType::UnprotectedPosition,
            id.clone(),
            DescriptionFields::UnprotectedPosition { pair: pair.clone() },
            format!("/positions/{id}"),
            None,
        );
    }
    if let Some(run) = &snapshot.unreconciled_run {
        push(
            AlertType::UnreconciledState,
            run.clone(),
            DescriptionFields::UnreconciledState,
            record("reconciliation", run),
            None,
        );
    }
    if let Some(kill) = &snapshot.kill_unconfirmed {
        push(
            AlertType::KillNotConfirmed,
            kill.clone(),
            DescriptionFields::KillNotConfirmed,
            record("control", kill),
            None,
        );
    }
    for id in &snapshot.insufficient_balance_halts {
        push(
            AlertType::EntryHaltedInsufficientBalance,
            id.clone(),
            DescriptionFields::EntryHaltedInsufficientBalance { pair: pair.clone() },
            "/risk".to_owned(),
            None,
        );
    }
    for suspended in &snapshot.suspended_with_position {
        push(
            AlertType::PairSuspendedWithPosition,
            suspended.clone(),
            DescriptionFields::PairSuspendedWithPosition {
                pair: suspended.clone(),
            },
            instance_page.clone(),
            None,
        );
    }
    for rule in &snapshot.halts {
        push(
            AlertType::Halt,
            rule.clone(),
            DescriptionFields::Halt { rule: rule.clone() },
            "/risk".to_owned(),
            None,
        );
    }
    for share in &snapshot.limit_shares {
        if share.share_percent >= thresholds::LIMIT_SHARE_PERCENT {
            push(
                AlertType::LimitAbove80,
                share.limit.clone(),
                DescriptionFields::LimitAbove80 {
                    limit: share.limit.clone(),
                    share_percent: share.share_percent,
                },
                "/risk".to_owned(),
                None,
            );
        }
    }
    if let Some(phase) = snapshot.spend.as_ref().and_then(SpendReading::phase) {
        push(
            AlertType::SpendCap,
            "daily_cap".to_owned(),
            DescriptionFields::SpendCap { phase },
            "/costs".to_owned(),
            None,
        );
    }
    if snapshot.spend_30_day_warning {
        push(
            AlertType::Spend30DayWarning,
            "30-day".to_owned(),
            DescriptionFields::Spend30DayWarning,
            "/costs".to_owned(),
            None,
        );
    }

    // Stale data: one alert for the set of kinds stale for the full ten minutes, none before.
    let mut stale: Vec<&StaleReading> = snapshot
        .stale_data
        .iter()
        .filter(|s| s.stale_for >= thresholds::STALE_AFTER)
        .collect();
    stale.sort_by(|a, b| a.kind.cmp(&b.kind));
    stale.dedup_by(|a, b| a.kind == b.kind);
    if !stale.is_empty() {
        let kinds: Vec<String> = stale.iter().map(|s| s.kind.clone()).collect();
        let longest = stale.iter().map(|s| s.stale_for).max().unwrap_or_default();
        push(
            AlertType::StaleData,
            kinds.join(","),
            DescriptionFields::StaleData {
                kinds,
                minutes: u32::try_from(longest.as_secs() / 60).unwrap_or(u32::MAX),
            },
            instance_page.clone(),
            None,
        );
    }

    if let Some(fail_share_percent) = snapshot.exchange_degraded {
        push(
            AlertType::ExchangeDegraded,
            "exchange".to_owned(),
            DescriptionFields::ExchangeDegraded { fail_share_percent },
            format!("{instance_page}#health-exchange"),
            None,
        );
    }

    // Point events: one per source record.
    for attempt in &snapshot.ignored_attempts {
        push(
            AlertType::AgentLimitChangeAttempt,
            attempt.record_id.clone(),
            DescriptionFields::AgentLimitChangeAttempt {
                limit: attempt.limit.clone(),
            },
            record("attempts", &attempt.record_id),
            Some((attempt.record_id.clone(), None)),
        );
    }
    for event in &snapshot.trade_events {
        let (alert_type, description) = match event.kind {
            TradeEventKind::Entry => (
                AlertType::Entry,
                DescriptionFields::Entry {
                    pair: event.pair.clone(),
                },
            ),
            TradeEventKind::Exit => (
                AlertType::Exit,
                DescriptionFields::Exit {
                    pair: event.pair.clone(),
                },
            ),
        };
        push(
            alert_type,
            event.trade_id.clone(),
            description,
            record("trades", &event.trade_id),
            Some((event.trade_id.clone(), Some(event.trail_seq))),
        );
    }
    for event in &snapshot.recoveries {
        push(
            AlertType::InstanceRecovered,
            event.summary_id.clone(),
            DescriptionFields::InstanceRecovered {
                pair: pair.clone(),
                offline_seconds: event.offline_seconds,
            },
            format!("{instance_page}#recovery"),
            Some((event.summary_id.clone(), Some(event.trail_seq))),
        );
    }
    for event in &snapshot.backtests_finished {
        push(
            AlertType::BacktestFinished,
            event.backtest_id.clone(),
            DescriptionFields::BacktestFinished,
            record("backtests", &event.backtest_id),
            Some((event.backtest_id.clone(), Some(event.trail_seq))),
        );
    }
    // Account scope: one episode per failed Instance, however many Instances report it.
    for failed in &snapshot.stopped_unexpectedly {
        out.push(Observation {
            key: ConditionKey {
                alert_type: AlertType::InstanceStoppedUnexpectedly,
                scope: Scope::Account,
                subject: failed.id.to_string(),
            },
            description: DescriptionFields::InstanceStoppedUnexpectedly {
                pair: failed.pair.clone(),
                instance: failed.id.to_string(),
                offline_since: crate::clock::format_rfc3339(failed.offline_since),
            },
            instance_label: snapshot.instance_label.clone(),
            link: format!("/instances/{}", failed.id),
            source_record: None,
            trail_seq: None,
        });
    }
    out
}
