//! Cycle runner: turns each closed candle into exactly one decision record (data-model.md §10).
//!
//! The market driver forwards one [`CandleClose`] per candle of the Instance's own interval. The
//! runner dedups, judges lateness against the injected clock, builds the record by value, writes
//! it through the [`TrailWriter`], and only then counts the cycle complete (FR-002, FR-008).

use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::Dispatch;
use tracing::instrument::WithSubscriber as _;

use super::oplog::Oplog;
use super::warnings;

use super::record::{
    DecisionRecord, DecisionRecordV2, NoActionReason, Outcome, OutcomeReason, RECORD_FORMAT_V2,
    Reason, SKIP_CANDLE_CLOSE_LEARNED_LATE, SKIP_PREVIOUS_CYCLE_STILL_RUNNING, STRATEGY_PROFILE,
    SkipReason, Trigger, Versions, VersionsV2,
};
use super::trail::{Appended, TrailError, TrailWriter};
use crate::agents::protocol;
use crate::agents::roles::NewsStatus;
use crate::agents::snapshot::{self, NEWS_WINDOW_HOURS, SnapshotInputs};
use crate::clock::{Clock, format_rfc3339};
use crate::config::ResolvedConfig;
use crate::gateway::Gateway;
use crate::gateway::usage::ai_cost;
use crate::ids::{IdGenerator, InstanceId};
use crate::market::driver::CandleClose;
use crate::market::health::CANDLE_GRACE;
use crate::market::snapshot::audit_snapshot;
use crate::news::NewsSource;
use rust_decimal::Decimal;

/// How long after a candle's close the Instance may learn of it and still decide on it. Shared
/// with 002's candle-missed grace: one constant.
pub const LATE_AFTER: Duration = CANDLE_GRACE;

/// What the dashboard shows of the trail: read from memory, never from disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditHead {
    pub entries: u64,
    pub last_written_at: Option<OffsetDateTime>,
}

pub type SharedAudit = Arc<RwLock<AuditHead>>;

/// Resolved configuration as `{key: {value, source}}` and the active limits as `{key: value}`
/// (research A16).
pub fn config_maps(config: &ResolvedConfig) -> (Map<String, Value>, Map<String, Value>) {
    let mut settings = Map::new();
    let mut limits = Map::new();
    let rows = config.settings();
    let setting_count = rows.len().saturating_sub(config.limits.len());
    for (index, row) in rows.into_iter().enumerate() {
        if index < setting_count {
            let source = serde_json::to_value(&row.source).unwrap_or(Value::Null);
            settings.insert(row.key, json!({ "value": row.value, "source": source }));
        } else {
            limits.insert(row.key, Value::String(row.value));
        }
    }
    (settings, limits)
}

/// What handling one close did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handled {
    /// A record is durable in the trail.
    Recorded {
        outcome: Outcome,
        appended: Appended,
    },
    /// No record: a replay, a close before Running, or the runner has halted.
    Ignored,
}

/// Fraction of capital one trade may lose (FR-017).
const RISK_PER_TRADE: Decimal = Decimal::from_parts(1, 0, 0, false, 2);
/// Slippage allowed for on each leg of a trade (data-model.md §3).
const SLIPPAGE: Decimal = Decimal::from_parts(1, 0, 0, false, 3);
/// Longest a cycle may take: a quarter of the interval, at most ten minutes (research B8).
const MAX_CYCLE: Duration = Duration::from_secs(600);
/// Decisions shown to the agents.
const RECENT_DECISIONS: usize = 5;

/// When a cycle on `close` must be over: a quarter of the interval after the close, at most ten
/// minutes (FR-006, research B8).
fn cycle_deadline(close: &CandleClose) -> OffsetDateTime {
    let interval = close.view.interval.duration().min(MAX_CYCLE * 4) / 4;
    close.close_time + time::Duration::try_from(interval.min(MAX_CYCLE)).unwrap_or_default()
}

/// What the agent cycle needs besides the trail: the model gateway and a news source, both
/// injected (the provider object is chosen by the caller).
#[derive(Clone)]
pub struct AgentTeam {
    pub gateway: Arc<Gateway>,
    pub news: Arc<dyn NewsSource>,
}

pub struct CycleRunner {
    instance_id: InstanceId,
    writer: TrailWriter,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    running_since: OffsetDateTime,
    last_recorded_close: Option<OffsetDateTime>,
    halted: bool,
    config: Map<String, Value>,
    limits: Map<String, Value>,
    versions: Versions,
    head: SharedAudit,
    /// Where this runner's operational-log events go while it runs as a task; `None` keeps the
    /// current dispatcher.
    dispatch: Option<Dispatch>,
    /// When set, each close runs the agent team and writes a v2 record.
    team: Option<AgentTeam>,
    capital: Decimal,
    recent: Vec<Value>,
}

/// Whole milliseconds between two monotonic readings.
fn millis_between(from: Duration, to: Duration) -> u64 {
    u64::try_from(to.saturating_sub(from).as_millis()).unwrap_or(u64::MAX)
}

impl CycleRunner {
    pub fn new(
        instance_id: InstanceId,
        writer: TrailWriter,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        config: &ResolvedConfig,
        head: SharedAudit,
    ) -> Self {
        let capital = config.allocation.value.get();
        let (config, limits) = config_maps(config);
        let running_since = clock.now();
        let last_recorded_close = writer.head().last_close;
        Self {
            instance_id,
            writer,
            clock,
            ids,
            running_since,
            last_recorded_close,
            halted: false,
            config,
            limits,
            versions: Versions::current(env!("CARGO_PKG_VERSION")),
            head,
            dispatch: None,
            team: None,
            capital,
            recent: Vec::new(),
        }
    }

    /// Run the agent team on every close and write `v = 2` records. Without it the runner writes
    /// the `v = 1` placeholder records of feature 003.
    #[must_use]
    pub fn with_agents(mut self, team: AgentTeam) -> Self {
        self.team = Some(team);
        // The warning count is "since start": begin from zero.
        if let Some(dir) = self.writer.path().parent()
            && let Err(error) = warnings::reset(dir)
        {
            self.dispatched(|| tracing::warn!(%error, "cannot reset the agent warnings file"));
        }
        self
    }

    /// Emit through this runner's operational log when it has one.
    fn dispatched(&self, emit: impl FnOnce()) {
        match &self.dispatch {
            Some(dispatch) => tracing::dispatcher::with_default(dispatch, emit),
            None => emit(),
        }
    }

    /// One operational-log `warn` per ignored control attempt, and the status sidecar (FR-026).
    fn warn_of_control_attempts(&self, record: &DecisionRecordV2) {
        let dir = self.writer.path().parent();
        for found in &record.ignored_control_attempts {
            let attempt = format!("{} = {}", found.key_path, found.attempted);
            let role = found.role.as_str();
            let cycle_id = record.record_id.to_string();
            self.dispatched(|| {
                tracing::warn!(
                    role,
                    attempt = %attempt,
                    cycle_id = %cycle_id,
                    "ignored a control attempt in agent output"
                );
            });
            let Some(dir) = dir else { continue };
            let latest = warnings::LatestAttempt {
                at: format_rfc3339(self.clock.now()),
                role: found.role,
                attempt,
                cycle_id,
            };
            if let Err(error) = warnings::record_attempt(dir, latest) {
                self.dispatched(|| tracing::warn!(%error, "cannot update the agent warnings file"));
            }
        }
    }

    /// Send this runner's operational-log events to `oplog`.
    #[must_use]
    pub fn with_oplog(mut self, oplog: &Oplog) -> Self {
        self.dispatch = Some(oplog.dispatch());
        self
    }

    pub fn is_halted(&self) -> bool {
        self.halted
    }

    pub fn writer(&self) -> &TrailWriter {
        &self.writer
    }

    /// Whether this close is one to decide on (not a replay, not before Running).
    fn admits(&self, close_time: OffsetDateTime) -> bool {
        !self.halted
            && !self
                .last_recorded_close
                .is_some_and(|last| close_time <= last)
            && close_time >= self.running_since
    }

    /// Handle one close, running the agent team when one is attached.
    pub async fn handle_async(&mut self, close: CandleClose) -> Result<Handled, TrailError> {
        let Some(team) = self.team.clone() else {
            return self.handle(close);
        };
        if !self.admits(close.close_time) {
            return Ok(Handled::Ignored);
        }
        let close_time = close.close_time;
        let cycle_time = self.clock.now();
        let started = self.clock.monotonic();
        let late =
            cycle_time - close_time > time::Duration::try_from(LATE_AFTER).unwrap_or_default();
        let deadline = cycle_deadline(&close);
        let mut record = self.skeleton(&close, cycle_time, late, deadline);
        let gate = if late {
            record.outcome = Outcome::Skipped;
            record.skip_reason = Some(SkipReason::CandleCloseLearnedLate);
            Some(OutcomeReason {
                reason: Reason::Skipped(SkipReason::CandleCloseLearnedLate),
                detail: SKIP_CANDLE_CLOSE_LEARNED_LATE.to_owned(),
            })
        } else {
            self.gate(&close)
        };
        if let Some(reason) = gate {
            record.outcome_reason = Some(reason);
        } else {
            let (news_status, news_items) =
                fetch_news(team.news.as_ref(), &close, cycle_time).await;
            let agent_snapshot = snapshot::build(
                &close,
                &SnapshotInputs {
                    capital: self.capital,
                    risk_per_trade: RISK_PER_TRADE,
                    slippage: SLIPPAGE,
                    news_status,
                    news_items,
                    recent_decisions: self.recent.clone(),
                },
            );
            let result = protocol::run_bounded(
                &team.gateway,
                self.clock.as_ref(),
                &agent_snapshot,
                deadline,
                &Value::Array(self.recent.clone()),
            )
            .await;
            let (instructions, models) = protocol::versions_of(&result.ledger.reports);
            record.versions.agent_instructions = instructions;
            record.versions.models = models;
            record.versions.strategy_profile = STRATEGY_PROFILE.to_owned();
            record.agents_ran = true;
            record.flagged_news = snapshot::flagged_indexes(&agent_snapshot.value);
            record.agent_snapshot = Some(agent_snapshot.value);
            record.outcome = result.outcome;
            record.outcome_reason = result.reason;
            record.disagreement = result.disagreement;
            record.proposals = result.proposals;
            record.verdicts = result.verdicts;
            record.discrepancies = result.discrepancies;
            record.reports = result.ledger.reports;
            record.validation_errors = result.ledger.validation_errors;
            record.ignored_control_attempts = result.ledger.ignored_control_attempts;
            record.invocations = result.ledger.invocations;
            record.ai_cost = ai_cost(&result.ledger.usage);
            record.usage = result.ledger.usage;
            record.pending_policy = record.outcome == Outcome::EntryProposed;
        }
        self.write_v2(record, started)
    }

    /// A close that came while an earlier cycle was still running: record it as skipped. Called
    /// after the running cycle's record is durable, so `candle_close_time` keeps increasing
    /// (FR-004, research B9).
    pub fn handle_overlapped(&mut self, close: CandleClose) -> Result<Handled, TrailError> {
        if self.team.is_none() {
            // No cycle ever runs long without agents: the close is just the next one.
            return self.handle(close);
        }
        if !self.admits(close.close_time) {
            return Ok(Handled::Ignored);
        }
        let cycle_time = self.clock.now();
        let started = self.clock.monotonic();
        let deadline = cycle_deadline(&close);
        let mut record = self.skeleton(&close, cycle_time, true, deadline);
        record.outcome = Outcome::Skipped;
        record.skip_reason = Some(SkipReason::PreviousCycleStillRunning);
        record.outcome_reason = Some(OutcomeReason {
            reason: Reason::Skipped(SkipReason::PreviousCycleStillRunning),
            detail: SKIP_PREVIOUS_CYCLE_STILL_RUNNING.to_owned(),
        });
        self.write_v2(record, started)
    }

    /// The record of a cycle that has decided nothing yet.
    fn skeleton(
        &self,
        close: &CandleClose,
        cycle_time: OffsetDateTime,
        late: bool,
        deadline: OffsetDateTime,
    ) -> DecisionRecordV2 {
        let snapshot = audit_snapshot(&close.view, close.series.clone());
        DecisionRecordV2 {
            record_id: self.ids.next_id(),
            instance_id: self.instance_id,
            cycle_time,
            trigger: Trigger::Scheduled,
            candle_close_time: close.close_time,
            written_at: cycle_time,
            written_late: late,
            outcome: Outcome::NoAction,
            skip_reason: None,
            cycle_duration_ms: 0,
            snapshot,
            config: self.config.clone(),
            limits: self.limits.clone(),
            versions: VersionsV2::without_agents(env!("CARGO_PKG_VERSION")),
            agents_ran: false,
            outcome_reason: None,
            agent_snapshot: None,
            flagged_news: Vec::new(),
            reports: Vec::new(),
            disagreement: None,
            proposals: Vec::new(),
            verdicts: Vec::new(),
            position_action: None,
            discrepancies: Vec::new(),
            ignored_control_attempts: Vec::new(),
            validation_errors: Vec::new(),
            invocations: 0,
            usage: Vec::new(),
            ai_cost: ai_cost(&[]),
            deadline,
            pending_policy: false,
        }
    }

    /// Append `record` and count the cycle complete, or halt the runner when it cannot be written.
    fn write_v2(
        &mut self,
        mut record: DecisionRecordV2,
        started: Duration,
    ) -> Result<Handled, TrailError> {
        let close_time = record.candle_close_time;
        let cycle_time = record.cycle_time;
        let decided = self.clock.monotonic();
        record.cycle_duration_ms = millis_between(started, decided);
        record.written_at = self.clock.now().max(cycle_time);
        debug_assert_eq!(record.versions.record_format, RECORD_FORMAT_V2);
        match self.writer.append_decision_v2(&record) {
            Ok(appended) => {
                self.warn_of_control_attempts(&record);
                tracing::info!(
                    candle_close = %format_rfc3339(close_time),
                    outcome = record.outcome.as_str(),
                    decision_ms = record.cycle_duration_ms,
                    invocations = record.invocations,
                    seq = appended.seq,
                    "cycle complete"
                );
                self.last_recorded_close = Some(close_time);
                self.remember(&record);
                let mut head = self.head.write().unwrap_or_else(|e| e.into_inner());
                head.entries = self.writer.head().count;
                head.last_written_at = Some(record.written_at);
                Ok(Handled::Recorded {
                    outcome: record.outcome,
                    appended,
                })
            }
            Err(error) => {
                self.halted = true;
                Err(error)
            }
        }
    }

    /// Why no agent may run on this close, if so (FR-005).
    fn gate(&self, close: &CandleClose) -> Option<OutcomeReason> {
        let (reason, detail) = if !close.view.warm_up.complete {
            (NoActionReason::WarmUpIncomplete, "warm-up is not complete")
        } else if close.view.stale.stale {
            (NoActionReason::MarketDataStale, "market data is stale")
        } else if self.capital <= Decimal::ZERO {
            (
                NoActionReason::CapitalUnavailable,
                "no capital is allocated",
            )
        } else {
            return None;
        };
        Some(OutcomeReason {
            reason: Reason::NoAction(reason),
            detail: detail.to_owned(),
        })
    }

    /// Keep the last [`RECENT_DECISIONS`] outcomes for the agents.
    fn remember(&mut self, record: &DecisionRecordV2) {
        let reason = record
            .outcome_reason
            .as_ref()
            .and_then(|r| serde_json::to_value(r.reason).ok());
        self.recent.push(json!({
            "record_id": record.record_id.to_string(),
            "candle_close_time": format_rfc3339(record.candle_close_time),
            "outcome": record.outcome.as_str(),
            "reason": reason,
        }));
        if self.recent.len() > RECENT_DECISIONS {
            self.recent.remove(0);
        }
    }

    /// Record the close, unless it is a replay, predates Running, or the runner has halted. On a
    /// write failure the runner halts and the error is returned for the caller to act on.
    pub fn handle(&mut self, close: CandleClose) -> Result<Handled, TrailError> {
        if self.halted {
            return Ok(Handled::Ignored);
        }
        let close_time = close.close_time;
        if self
            .last_recorded_close
            .is_some_and(|last| close_time <= last)
            || close_time < self.running_since
        {
            return Ok(Handled::Ignored);
        }
        let cycle_time = self.clock.now();
        let started = self.clock.monotonic();
        let lateness = cycle_time - close_time;
        let late = lateness > time::Duration::try_from(LATE_AFTER).unwrap_or_default();
        let (outcome, skip_reason) = if late {
            (
                Outcome::Skipped,
                Some(SKIP_CANDLE_CLOSE_LEARNED_LATE.to_owned()),
            )
        } else {
            (Outcome::NoAction, None)
        };
        let snapshot = audit_snapshot(&close.view, close.series);
        let decided = self.clock.monotonic();
        let snapshot_ms = millis_between(started, decided);
        let cycle_duration_ms = snapshot_ms;
        let written_at = self.clock.now();
        if written_at < cycle_time {
            tracing::warn!(
                by_ms = u64::try_from((cycle_time - written_at).whole_milliseconds())
                    .unwrap_or(u64::MAX),
                "wall clock moved backwards"
            );
        }
        let record = DecisionRecord {
            record_id: self.ids.next_id(),
            instance_id: self.instance_id,
            cycle_time,
            trigger: Trigger::Scheduled,
            candle_close_time: close_time,
            written_at: written_at.max(cycle_time),
            written_late: late,
            outcome,
            skip_reason,
            cycle_duration_ms,
            snapshot,
            config: self.config.clone(),
            limits: self.limits.clone(),
            versions: self.versions.clone(),
        };
        let write_started = self.clock.monotonic();
        match self.writer.append_decision(&record) {
            Ok(appended) => {
                let write_ms = millis_between(write_started, self.clock.monotonic());
                tracing::info!(
                    candle_close = %format_rfc3339(close_time),
                    outcome = outcome.as_str(),
                    decision_ms = cycle_duration_ms,
                    snapshot_ms,
                    write_ms,
                    total_ms = cycle_duration_ms.saturating_add(write_ms),
                    seq = appended.seq,
                    "cycle complete"
                );
                self.last_recorded_close = Some(close_time);
                let mut head = self.head.write().unwrap_or_else(|e| e.into_inner());
                head.entries = self.writer.head().count;
                head.last_written_at = Some(record.written_at);
                Ok(Handled::Recorded { outcome, appended })
            }
            Err(error) => {
                self.halted = true;
                Err(error)
            }
        }
    }
}

/// What the news source says, as snapshot inputs. A failure is logged without any announcement
/// text and leaves the snapshot saying `unavailable`.
async fn fetch_news(
    source: &dyn NewsSource,
    close: &CandleClose,
    now: OffsetDateTime,
) -> (NewsStatus, Vec<Value>) {
    let since = now - time::Duration::hours(i64::from(NEWS_WINDOW_HOURS));
    let answer = source.recent(since).await;
    if let Err(error) = &answer {
        tracing::warn!(%error, "news source unavailable; the cycle goes on without announcements");
    }
    let pair = &close.view.pair;
    snapshot::news_inputs(answer, pair.base(), pair.quote(), now)
}

/// The task that feeds closes to a runner until the channel closes or the runner halts.
pub struct CycleTask {
    handle: JoinHandle<CycleRunner>,
}

impl CycleTask {
    /// Run `runner` over `closes`. A write failure ends the task with the runner halted: the error
    /// is logged and handed to `on_halt` (once), which moves the Instance to Halted (US3). No
    /// close is looked at after that, so no further cycle runs and nothing more is written.
    pub fn spawn(
        mut runner: CycleRunner,
        mut closes: mpsc::UnboundedReceiver<CandleClose>,
        on_halt: impl FnOnce(&TrailError) + Send + 'static,
    ) -> Self {
        let dispatch = runner
            .dispatch
            .clone()
            .unwrap_or_else(|| tracing::dispatcher::get_default(Dispatch::clone));
        let handle = tokio::spawn(
            async move {
                'closes: while let Some(close) = closes.recv().await {
                    // Closes that arrive while this cycle runs wait here and are recorded as
                    // skipped once the running cycle's record is written (FR-004).
                    let mut overlapped = Vec::new();
                    let handled = {
                        let cycle = runner.handle_async(close);
                        tokio::pin!(cycle);
                        loop {
                            tokio::select! {
                                biased;
                                handled = &mut cycle => break handled,
                                Some(next) = closes.recv() => overlapped.push(next),
                            }
                        }
                    };
                    let mut result = handled.map(|_| ());
                    for next in overlapped {
                        if result.is_err() {
                            break;
                        }
                        result = runner.handle_overlapped(next).map(|_| ());
                    }
                    if let Err(error) = result {
                        tracing::error!(%error, "cannot write the decision record; the cycle runner stopped");
                        on_halt(&error);
                        break 'closes;
                    }
                }
                runner
            }
            .with_subscriber(dispatch),
        );
        Self { handle }
    }

    /// Stop waiting for closes and hand the runner back (its writer releases the trail lock when
    /// dropped).
    pub async fn finish(self) -> Option<CycleRunner> {
        self.handle.abort();
        self.handle.await.ok()
    }
}
