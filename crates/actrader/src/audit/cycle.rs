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
use super::risk_state_file;
use super::warnings;

use super::policy_inputs;
use super::record::{
    AbandonReason, DecisionRecord, DecisionRecordV2, DecisionRecordV3, NO_POLICY_EVALUATION,
    NoActionReason, OperatorAction, Outcome, OutcomeReason, RECORD_FORMAT_V2, Reason,
    RiskEventEntry, SKIP_CANDLE_CLOSE_LEARNED_LATE, SKIP_PREVIOUS_CYCLE_STILL_RUNNING,
    STRATEGY_PROFILE, SizedTradeProposal, SkipReason, Trigger, Versions, VersionsV2,
};
use super::trail::{Appended, TrailError, TrailWriter};
use crate::agents::outputs::PositionActionInput;
use crate::agents::protocol;
use crate::agents::roles::NewsStatus;
use crate::agents::roles::{EntryMethod, PositionActionKind};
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
use crate::policy::approval::Approval;
use crate::policy::input::{
    Action, ActionType, EvaluationInput, OrderMethod, Phase, PolicyLimits, ProposalFigures,
};
use crate::policy::risk_state::{
    InstanceRiskState, PeakChoice, ResumeError, RiskEvent, RiskEventKind, StreakEffect,
};
use crate::policy::{PolicyEvaluation, Verdict, evaluate};
use crate::sizing::NOT_APPLICABLE;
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

/// What the runner tells the Instance's lifecycle when a policy halt starts or ends. The Instance
/// moves `Running → Halted` on the first halt and `Halted → Running` only once every policy halt
/// is clear (005 FR-038).
pub trait Lifecycle: Send + Sync {
    /// A policy halt is active: move to Halted, recording `reason`.
    fn policy_halted(&self, reason: &str);
    /// No policy halt is active any more: move back to Running, recording `reason`.
    fn policy_resumed(&self, reason: &str);
}

const RUNNING: &str = "Running";
const HALTED: &str = "Halted";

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
    /// The eight limits in force, read once from the resolved configuration.
    policy_limits: PolicyLimits,
    /// The Instance's risk state; assessed at each close once the halts exist (feature 005).
    risk: InstanceRiskState,
    /// The approval of the current cycle: issued only after its record is durable, dropped at the
    /// next candle close (FR-009).
    approval: Option<Approval>,
    /// Told when a policy halt starts or ends; `None` keeps the transitions to the record only.
    lifecycle: Option<Arc<dyn Lifecycle>>,
    /// The lifecycle state as this runner last left it: `Running` or `Halted`.
    state_label: &'static str,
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
        let policy_limits = PolicyLimits::from_resolved(config);
        let (config, limits) = config_maps(config);
        let running_since = clock.now();
        let capital_known = (capital > Decimal::ZERO).then_some(capital);
        let risk = match writer.path().parent() {
            Some(dir) => risk_state_file::load_or_fresh(dir, capital_known, running_since)
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "cannot read the risk state sidecar; starting from a fresh risk state");
                    InstanceRiskState::fresh(capital_known, running_since)
                }),
            None => InstanceRiskState::fresh(capital_known, running_since),
        };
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
            policy_limits,
            risk,
            approval: None,
            lifecycle: None,
            state_label: RUNNING,
        }
    }

    /// Tell `lifecycle` when a policy halt starts or ends.
    #[must_use]
    pub fn with_lifecycle(mut self, lifecycle: Arc<dyn Lifecycle>) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }

    /// The eight limits in force, fixed when the runner was built.
    pub fn policy_limits(&self) -> &PolicyLimits {
        &self.policy_limits
    }

    /// The Instance's risk state as the runner holds it.
    pub fn risk_state(&self) -> &InstanceRiskState {
        &self.risk
    }

    /// Start from `risk` instead of a fresh risk state: the position the Instance holds, its stop
    /// and any active halt. Until execution exists this is how a held position enters a cycle.
    #[must_use]
    pub fn with_risk_state(mut self, risk: InstanceRiskState) -> Self {
        self.risk = risk;
        self
    }

    /// The approval of the latest cycle, if its action was approved and its record is durable.
    pub fn approval(&self) -> Option<&Approval> {
        self.approval.as_ref()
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
        // An approval lives for one cycle: the next candle close ends it.
        self.approval = None;
        let close_time = close.close_time;
        let cycle_time = self.clock.now();
        // Risk is assessed at every close, before the outcome is evaluated. A halted Instance
        // with no position has nothing to manage: no cycle runs and no decision is written.
        self.assess_risk(
            cycle_time,
            policy_inputs::last_close(&close, close.view.interval),
        )?;
        if self.risk.is_halted() && self.risk.position.is_none() && !self.risk.pending_entry {
            return Ok(Handled::Ignored);
        }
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
            let mut agent_snapshot = snapshot::build(
                &close,
                &SnapshotInputs {
                    capital: self.capital,
                    risk_per_trade: self.policy_limits.risk_per_trade / Decimal::ONE_HUNDRED,
                    slippage: SLIPPAGE,
                    news_status,
                    news_items,
                    recent_decisions: self.recent.clone(),
                },
            );
            if let Some(position) = &self.risk.position {
                agent_snapshot.value["position"] = json!({
                    "quantity": position.quantity.to_string(),
                    "stop_price": position.stop_price.to_string(),
                });
            }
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
            record.position_action = result.position_action;
            record.verdicts = result.verdicts;
            record.discrepancies = result.discrepancies;
            record.reports = result.ledger.reports;
            record.validation_errors = result.ledger.validation_errors;
            record.ignored_control_attempts = result.ledger.ignored_control_attempts;
            record.invocations = result.ledger.invocations;
            record.ai_cost = ai_cost(&result.ledger.usage);
            record.usage = result.ledger.usage;
        }
        // The halts are looked at again right before an entry is evaluated (FR-029).
        let evaluated_at = self.clock.now().max(cycle_time);
        if record.outcome == Outcome::EntryProposed {
            self.assess_risk(
                evaluated_at,
                policy_inputs::last_close(&close, close.view.interval),
            )?;
        }
        let evaluation = self.evaluate_action(&record, &close, evaluated_at);
        let effect = streak_effect(&record);
        let handled = self.write_v3(record, evaluation, started)?;
        self.risk.after_cycle(effect);
        self.persist_risk();
        Ok(handled)
    }

    /// Where the risk-state sidecar lives: beside the trail.
    fn risk_dir(&self) -> Option<std::path::PathBuf> {
        self.writer
            .path()
            .parent()
            .map(std::path::Path::to_path_buf)
    }

    /// Write the risk-state sidecar. A failure is logged: the state stays in memory.
    fn persist_risk(&self) {
        let Some(dir) = self.risk_dir() else { return };
        if let Err(error) = risk_state_file::write(&dir, &self.risk) {
            self.dispatched(|| tracing::warn!(%error, "cannot write the risk state sidecar"));
        }
    }

    /// Bring the risk state up to `now`, persist it, append a `risk_event` for each change and
    /// move the Instance between Running and Halted. When a halt trips but the trail cannot record
    /// it, the halt stays effective in memory and the failure is returned so the Instance halts
    /// on the audit path and tells the Operator (EC-0).
    fn assess_risk(
        &mut self,
        now: OffsetDateTime,
        mark: Option<Decimal>,
    ) -> Result<(), TrailError> {
        let events = self.risk.assess(now, mark, &self.policy_limits);
        self.persist_risk();
        let before = self.state_label;
        let after = if self.risk.is_halted() || self.halted {
            HALTED
        } else {
            RUNNING
        };
        for event in &events {
            self.append_risk_event(event, before, after, None)?;
        }
        self.follow_halts();
        Ok(())
    }

    /// Move the Instance to Halted on the first policy halt and back to Running when none is left
    /// (never while the audit trail itself is halted).
    fn follow_halts(&mut self) {
        let halted = self.risk.is_halted();
        if halted && self.state_label == RUNNING {
            self.state_label = HALTED;
            if let Some(lifecycle) = &self.lifecycle {
                let why = self
                    .risk
                    .active_halts
                    .iter()
                    .map(|h| {
                        format!(
                            "{} measured {} %, limit {} %; resumes: {}",
                            h.rule.as_str(),
                            h.measured,
                            h.limit,
                            h.resume.text()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                lifecycle.policy_halted(&format!("entries halted: {why}"));
            }
        } else if !halted && self.state_label == HALTED && !self.halted {
            self.state_label = RUNNING;
            if let Some(lifecycle) = &self.lifecycle {
                lifecycle.policy_resumed("every policy halt is clear; entries are allowed again");
            }
        }
    }

    fn append_risk_event(
        &mut self,
        event: &RiskEvent,
        before: &str,
        after: &str,
        operator_action: Option<OperatorAction>,
    ) -> Result<(), TrailError> {
        let entry = RiskEventEntry {
            event_id: self.ids.next_id(),
            instance_id: self.instance_id,
            at: event.at,
            event: event.event,
            rule: event.rule,
            measured: event.measured.clone(),
            limit: event.limit.clone(),
            resume: event.resume,
            reason: event.reason.clone(),
            operator_action,
            state_before: before.to_owned(),
            state_after: after.to_owned(),
        };
        match self.writer.append_risk_event(&entry) {
            Ok(_) => {
                self.log_risk_event(event);
                Ok(())
            }
            Err(error) => {
                // The halt stays effective in memory even though it could not be recorded; the
                // Instance moves to Halted on the audit path, which also tells the Operator.
                self.halted = true;
                self.log_unrecorded(event, &error);
                Err(error)
            }
        }
    }

    /// One operational-log `warn` for each halt, halt clear and Operator resume.
    fn log_risk_event(&self, event: &RiskEvent) {
        let message = match event.event {
            RiskEventKind::HaltTripped => "entries halted by a policy limit",
            RiskEventKind::HaltCleared => "a policy halt cleared",
            RiskEventKind::OperatorResume => "the Operator resumed after a policy halt",
            _ => return,
        };
        let rule = event.rule.map_or("", |rule| rule.as_str());
        let measured = event.measured.as_deref().unwrap_or("");
        let limit = event.limit.as_deref().unwrap_or("");
        let resume = event.resume.map_or("", |resume| resume.text());
        self.dispatched(|| {
            tracing::warn!(rule, measured, limit, resume, reason = %event.reason, "{message}");
        });
    }

    /// The `error`, `done` and `fix` of a risk event the trail could not take: the halt still
    /// holds, and the Operator learns what to do (Constitution VIII).
    fn log_unrecorded(&self, event: &RiskEvent, error: &TrailError) {
        let (cause, path) = error.cause_and_path();
        let kind = format!("{:?}", event.event);
        self.dispatched(|| {
            tracing::error!(
                error = %format!("the {kind} risk event could not be written to {path}: {cause}"),
                done = "the halt stays in force in memory and the Instance moved to Halted; no entry is approved",
                fix = "restore write access and free space for the records directory, then restart the Instance",
                "policy risk event not recorded"
            );
        });
    }

    /// Apply the Operator's resume request: assess first, then lift the drawdown halt, or refuse
    /// and record why when none is active. The Instance goes back to Running only when no policy
    /// halt is left and the audit trail is writable.
    pub fn resume(&mut self, choice: PeakChoice) -> Result<(), TrailError> {
        if self.halted {
            return Ok(());
        }
        let now = self.clock.now();
        self.assess_risk(now, None)?;
        let before = self.state_label;
        let operator = Some(OperatorAction {
            origin: "command_line".to_owned(),
            acknowledged: true,
            peak: choice,
        });
        match self.risk.apply_resume(choice, now) {
            Ok(event) => {
                self.persist_risk();
                let after = if self.risk.is_halted() {
                    HALTED
                } else {
                    RUNNING
                };
                self.append_risk_event(&event, before, after, operator)?;
                self.follow_halts();
            }
            Err(ResumeError::NoDrawdownHalt) => {
                let event = RiskEvent {
                    at: now,
                    event: RiskEventKind::ResumeRefused,
                    rule: None,
                    measured: None,
                    limit: None,
                    resume: None,
                    reason: "the resume was refused: no drawdown halt is active; a daily-loss halt ends at the daily reset and the audit-write halt is never cleared by resume".to_owned(),
                };
                self.append_risk_event(&event, before, before, operator)?;
            }
        }
        Ok(())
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
        self.approval = None;
        self.write_v3(record, None, started)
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

    /// The policy evaluation of what the cycle would act on: an entry proposal, on the system's own
    /// figures, or an exit or stop adjustment on the held position. `None` for any outcome with
    /// nothing to act on.
    fn evaluate_action(
        &self,
        record: &DecisionRecordV2,
        close: &CandleClose,
        evaluated_at: OffsetDateTime,
    ) -> Option<PolicyEvaluation> {
        let action = match record.outcome {
            Outcome::EntryProposed => entry_action(record.proposals.last()?)?,
            Outcome::PositionAction => position_action(record.position_action.as_ref()?)?,
            _ => return None,
        };
        let interval = close.view.interval;
        let input = EvaluationInput {
            cycle_id: *record.record_id.as_uuid(),
            phase: Phase::Initial,
            evaluated_at,
            action,
            limits: self.policy_limits.clone(),
            rules: policy_inputs::exchange_rules(close),
            health: policy_inputs::collect(
                close,
                interval,
                evaluated_at,
                policy_inputs::records_writable(self.halted, self.writer.is_failed()),
            ),
            risk: self.risk.clone(),
            interval,
        };
        Some(evaluate(&input))
    }

    /// Append `record` with its evaluation and count the cycle complete, or halt the runner when
    /// it cannot be written. An approval is issued only after the append succeeded (FR-009).
    fn write_v3(
        &mut self,
        mut record: DecisionRecordV2,
        evaluation: Option<PolicyEvaluation>,
        started: Duration,
    ) -> Result<Handled, TrailError> {
        let close_time = record.candle_close_time;
        let cycle_time = record.cycle_time;
        let decided = self.clock.monotonic();
        record.cycle_duration_ms = millis_between(started, decided);
        record.written_at = self.clock.now().max(cycle_time);
        debug_assert_eq!(record.versions.record_format, RECORD_FORMAT_V2);
        let note = evaluation
            .is_none()
            .then(|| NO_POLICY_EVALUATION.to_owned());
        let policy_evaluations: Vec<PolicyEvaluation> = evaluation.into_iter().collect();
        let stored =
            DecisionRecordV3::new(record, policy_evaluations, note, Some(self.risk.summary()));
        match self.writer.append_decision_v3(&stored) {
            Ok((appended, receipt)) => {
                let record = &stored.base;
                self.warn_of_control_attempts(record);
                tracing::info!(
                    candle_close = %format_rfc3339(close_time),
                    outcome = record.outcome.as_str(),
                    decision_ms = record.cycle_duration_ms,
                    invocations = record.invocations,
                    seq = appended.seq,
                    "cycle complete"
                );
                self.approval = stored
                    .policy_evaluations
                    .iter()
                    .find(|e| e.verdict == Verdict::Approved)
                    .and_then(|e| Approval::issue(e, &receipt));
                self.last_recorded_close = Some(close_time);
                self.remember(record);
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

/// How the cycle just recorded moves the AI failure streak (research P12): a provider failure or a
/// missed deadline counts, a skipped cycle changes nothing, anything else clears it.
fn streak_effect(record: &DecisionRecordV2) -> StreakEffect {
    match (
        record.outcome,
        record.outcome_reason.as_ref().map(|r| r.reason),
    ) {
        (
            Outcome::Abandoned,
            Some(Reason::Abandoned(
                AbandonReason::ProviderFailure | AbandonReason::CycleDeadlineReached,
            )),
        ) => StreakEffect::Failed,
        (Outcome::Skipped, _) => StreakEffect::Unchanged,
        _ => StreakEffect::Cleared,
    }
}

/// The entry action under evaluation, built from the system-derived proposal: the figures come
/// from the sizing the system did, never from the agents (`reward_to_risk` of `not_applicable` is
/// `None`). `None` when a figure is not a decimal.
fn entry_action(proposal: &SizedTradeProposal) -> Option<Action> {
    let decimal = |text: &str| text.parse::<Decimal>().ok();
    let reward_to_risk = match proposal.reward_to_risk.as_str() {
        NOT_APPLICABLE => None,
        text => Some(decimal(text)?),
    };
    let quantity = decimal(&proposal.quantity)?;
    Some(Action {
        action_type: ActionType::Entry,
        method: Some(match proposal.entry_method {
            EntryMethod::Limit => OrderMethod::Limit,
            EntryMethod::Market => OrderMethod::Market,
        }),
        reference_price: Some(decimal(&proposal.effective_reference_price)?),
        stop_price: Some(decimal(&proposal.stop_price)?),
        target_price: proposal
            .target_price
            .as_deref()
            .map(decimal)
            .unwrap_or(None),
        tolerance: Some(decimal(&proposal.tolerance)?),
        quantity: Some(quantity),
        proposal_figures: Some(ProposalFigures {
            per_unit_risk: decimal(&proposal.per_unit_risk)?,
            max_loss: decimal(&proposal.max_loss)?,
            order_value: decimal(&proposal.order_value)?,
            reward_to_risk,
            quantity,
        }),
    })
}

/// The exit or stop adjustment the Strategist stated, as an action. The held position and its
/// current stop are not part of it: the evaluation reads them from the risk state. A full exit
/// names no quantity (the engine sells the whole holding); `None` for a hold, which has nothing to
/// evaluate, or for a figure that is not a decimal.
fn position_action(stated: &Value) -> Option<Action> {
    let stated: PositionActionInput = serde_json::from_value(stated.clone()).ok()?;
    let decimal = |text: &Option<String>| -> Option<Option<Decimal>> {
        match text {
            Some(text) => text.parse().ok().map(Some),
            None => Some(None),
        }
    };
    let action_type = match stated.kind {
        PositionActionKind::Hold => return None,
        PositionActionKind::AdjustStop => ActionType::StopAdjust,
        PositionActionKind::PartialExit => ActionType::PartialExit,
        PositionActionKind::FullExit => ActionType::FullExit,
    };
    Some(Action {
        action_type,
        method: None,
        reference_price: None,
        stop_price: decimal(&stated.new_stop)?,
        target_price: None,
        tolerance: None,
        quantity: decimal(&stated.quantity)?,
        proposal_figures: None,
    })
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
    resumes: mpsc::UnboundedSender<PeakChoice>,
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
        let (resumes, mut resume_requests) = mpsc::unbounded_channel::<PeakChoice>();
        let mut on_halt = Some(on_halt);
        let dispatch = runner
            .dispatch
            .clone()
            .unwrap_or_else(|| tracing::dispatcher::get_default(Dispatch::clone));
        let handle = tokio::spawn(
            async move {
                'closes: loop {
                    // A resume request is applied between cycles, at the next risk evaluation.
                    let close = tokio::select! {
                        biased;
                        Some(choice) = resume_requests.recv() => {
                            if let Err(error) = runner.resume(choice) {
                                tracing::error!(%error, "cannot write the risk event; the cycle runner stopped");
                                if let Some(on_halt) = on_halt.take() {
                                    on_halt(&error);
                                }
                                break 'closes;
                            }
                            continue 'closes;
                        }
                        close = closes.recv() => match close {
                            Some(close) => close,
                            None => break 'closes,
                        },
                    };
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
                        if let Some(on_halt) = on_halt.take() {
                            on_halt(&error);
                        }
                        break 'closes;
                    }
                }
                runner
            }
            .with_subscriber(dispatch),
        );
        Self { handle, resumes }
    }

    /// Ask the runner to apply an Operator resume at its next risk evaluation.
    pub fn resume(&self, choice: PeakChoice) {
        let _ = self.resumes.send(choice);
    }

    /// Stop waiting for closes and hand the runner back (its writer releases the trail lock when
    /// dropped).
    pub async fn finish(self) -> Option<CycleRunner> {
        self.handle.abort();
        self.handle.await.ok()
    }
}
