//! Cycle runner: turns each closed candle into exactly one decision record (data-model.md §10).
//!
//! The market driver forwards one [`CandleClose`] per candle of the Instance's own interval. The
//! runner dedups, judges lateness against the injected clock, builds the record by value, writes
//! it through the [`TrailWriter`], and only then counts the cycle complete (FR-002, FR-008).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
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
use crate::approval::desk::{DeskHandle, ParkInput};
use crate::approval::gate::{Route, route};
use crate::approval::recheck::{Basis, LiveRecheck};
use crate::approval::request::RequestId;
use crate::audit::approval_entry::{
    ApprovalEntry, ApprovalEvent, CONTROL_EXCERPT_MAX_CHARS, ControlAttemptEvent, ControlSource,
};
use crate::control::desk::DeskHandle as ControlDeskHandle;
use crate::dashboard::activity::{ActivityKind, ActivitySink, AgentState as ActivityAgentState};

use super::policy_inputs;
use super::record::{
    AbandonReason, AllowedOutcomes, DecisionRecord, DecisionRecordV2, DecisionRecordV3,
    DecisionRecordV4, Discard, NO_POLICY_EVALUATION, NoActionReason, OperatorAction,
    OriginalDecision, Outcome, OutcomeReason, RECORD_FORMAT_V2, Reason, RiskEventEntry,
    SKIP_CANDLE_CLOSE_LEARNED_LATE, SKIP_PREVIOUS_CYCLE_STILL_RUNNING, SizedTradeProposal,
    SkipReason, Trigger, Versions, VersionsV2,
};
use super::trail::{Appended, TrailError, TrailWriter};
use crate::agents::outputs::PositionActionInput;
use crate::agents::protocol;
use crate::agents::roles::NewsStatus;
use crate::agents::roles::{AgentRole, EntryMethod, PositionActionKind};
use crate::agents::snapshot::{self, AgentSnapshot, NEWS_WINDOW_HOURS, SnapshotInputs};
use crate::agents::strategy_profiles::{StrategyChoice, StrategyProfile};
use crate::audit::spend_entry::{
    AiSpend, AiSpendEventEntry, AiSpendSkipEntry, CycleMode as SpendCycleMode, DroppedProposal,
    PrecheckRecord, SpendEventKind,
};
use crate::clock::{Clock, format_rfc3339};
use crate::config::ResolvedConfig;
use crate::config::limits::{LimitKey, format_limit};
use crate::config::settings::{SettingKey, SettingsInForce};
use crate::execution::RecordRef;
use crate::execution::executor::{EntryOrigin, ExecutableAction, pre_policy_discard};
use crate::execution::task::ExecutionHandle;
use crate::gateway::Gateway;
use crate::gateway::usage::{PriceTable, ai_cost};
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
    HaltRule, InstanceRiskState, PeakChoice, ResumeError, RiskEvent, RiskEventKind, StreakEffect,
};
use crate::policy::{PolicyEvaluation, Verdict, evaluate};
use crate::sizing::NOT_APPLICABLE;
use crate::spend;
use crate::spend::ledger::{SpendEntry, SpendLedger};
use crate::spend::precheck::{self, PreviousCycle};
use rust_decimal::Decimal;
use uuid::Uuid;

/// How long after a candle's close the Instance may learn of it and still decide on it. Shared
/// with 002's candle-missed grace: one constant.
pub const LATE_AFTER: Duration = CANDLE_GRACE;

/// `outcome_reason.detail` of a cycle skipped while the Instance could not run it (feature 014,
/// data-model.md §7 `Skipped Cycle.skip_reason`): the closed value, as the Operator reads it.
pub fn offline_skip_detail(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::InstanceNotRunning => "instance_not_running",
        SkipReason::AsleepOrSuspended => "asleep_or_suspended",
        SkipReason::NoConnectivity => "no_connectivity",
        SkipReason::RecoveryInProgress => "recovery_in_progress",
        SkipReason::CandleCloseLearnedLate => SKIP_CANDLE_CLOSE_LEARNED_LATE,
        SkipReason::PreviousCycleStillRunning => SKIP_PREVIOUS_CYCLE_STILL_RUNNING,
        SkipReason::AiSpendCapSkipped => "ai_spend_cap_skipped",
    }
}

/// The `outcome_reason` of a Decision Record skipped for `reason`. Read back, an
/// `instance_not_running` reason is the `NoActionReason` of the same name; the record's
/// validation sees through that (see `Reason::as_skip_reason`).
pub fn skipped_outcome_reason(reason: SkipReason) -> OutcomeReason {
    OutcomeReason {
        reason: Reason::Skipped(reason),
        detail: offline_skip_detail(reason).to_owned(),
    }
}

/// The `outcome_reason` of a cycle that has a start but no closing record: abandoned as
/// `interrupted` (feature 014, data-model.md §7).
pub fn interrupted_outcome_reason() -> OutcomeReason {
    OutcomeReason {
        reason: Reason::Abandoned(AbandonReason::Interrupted),
        detail: "the process ended before the cycle's record was written".to_owned(),
    }
}

/// `record_id` of the Decision Record of a cycle skipped while the Instance was not running:
/// derived from the Instance and the candle's close time, so recording the same skipped cycle
/// twice (a rerun of recovery) yields the same id and is found, not repeated (data-model.md §7
/// `Skipped Cycle.record_id`). A well-formed UUID v7 whose time field is the close time.
pub fn skipped_cycle_record_id(instance_id: &InstanceId, close_time: OffsetDateTime) -> InstanceId {
    use sha2::{Digest, Sha256};
    let millis = u64::try_from(close_time.unix_timestamp_nanos() / 1_000_000).unwrap_or(0);
    let mut digest = Sha256::new();
    digest.update(b"actrader-skipped-cycle\n");
    digest.update(instance_id.as_uuid().as_bytes());
    digest.update(millis.to_be_bytes());
    let hash = digest.finalize();
    let mut bytes = [0u8; 16];
    bytes[..6].copy_from_slice(&millis.to_be_bytes()[2..]);
    bytes[6..].copy_from_slice(&hash[..10]);
    bytes[6] = 0x70 | (bytes[6] & 0x0f);
    bytes[8] = 0x80 | (bytes[8] & 0x3f);
    Uuid::from_bytes(bytes)
        .hyphenated()
        .to_string()
        .parse()
        .expect("a version 7 UUID is an Instance identifier")
}

/// What the dashboard shows of the trail: read from memory, never from disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditHead {
    pub entries: u64,
    pub last_written_at: Option<OffsetDateTime>,
}

pub type SharedAudit = Arc<RwLock<AuditHead>>;

/// The stop placement window limit (whole seconds) as a duration.
fn window_seconds(seconds: rust_decimal::Decimal) -> std::time::Duration {
    use rust_decimal::prelude::ToPrimitive;
    std::time::Duration::from_secs(seconds.to_u64().unwrap_or(60))
}

/// The approval expiry limit (whole minutes) as a duration.
fn expiry_minutes(minutes: rust_decimal::Decimal) -> time::Duration {
    use rust_decimal::prelude::ToPrimitive;
    time::Duration::minutes(minutes.to_i64().unwrap_or(30))
}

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

/// Whether the Operator has killed the Instance, shared by the control desk (which sets it) and the
/// cycle runner (which stops scheduling cycles and abandons the running one; feature 010).
#[derive(Debug, Default)]
pub struct KillSignal {
    killed: std::sync::atomic::AtomicBool,
    changed: tokio::sync::Notify,
}

impl KillSignal {
    /// Killed (`true`) or resumed (`false`).
    pub fn set(&self, killed: bool) {
        self.killed
            .store(killed, std::sync::atomic::Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    pub fn is_killed(&self) -> bool {
        self.killed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Resolves when the Instance is killed (at once if it already is).
    pub async fn killed(&self) {
        loop {
            let changed = self.changed.notified();
            if self.is_killed() {
                return;
            }
            changed.await;
        }
    }
}

/// Whether a decision cycle is running, shared by the cycle runner (which sets it) and the control
/// desk (which refuses a requested cycle while one runs; feature 010).
#[derive(Debug, Default)]
pub struct CycleGate {
    running: std::sync::atomic::AtomicBool,
}

impl CycleGate {
    fn set(&self, running: bool) {
        self.running
            .store(running, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// What the cycle task does when a liveness gap or restored connectivity asks for recovery
/// (feature 014, FR-017): it runs `handler` on the runner, between cycles.
pub struct GapHook {
    pub gaps: mpsc::UnboundedReceiver<crate::recovery::Gap>,
    pub handler: GapHandler,
}

/// The future one [`GapHandler`] call returns.
pub type GapFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), TrailError>> + Send + 'a>>;

/// Runs `Recovery::run` for one gap against the runner, which the task owns.
pub type GapHandler = Box<
    dyn for<'a> FnMut(&'a mut CycleRunner, crate::recovery::Gap) -> GapFuture<'a> + Send + Sync,
>;

pub struct CycleRunner {
    /// No cycle starts while it is closed (feature 014, FR-010, FR-017).
    recovery_gate: Option<Arc<crate::recovery::RecoveryGate>>,
    gap_hook: Option<GapHook>,
    kill: Option<Arc<KillSignal>>,
    /// Set while a cycle runs; `None` tells no one.
    gate: Option<Arc<CycleGate>>,
    /// Where the close of the scheduled cycle now running is kept until its record is stored
    /// (feature 014): a cycle the process ended in the middle of is found there on restart.
    in_flight: Option<std::path::PathBuf>,
    /// The cycle now running was asked for by the Operator (`trigger = requested`).
    requested: bool,
    instance_id: InstanceId,
    /// Shared with the execution task: both append to the one hash chain (feature 006).
    writer: Arc<Mutex<TrailWriter>>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    /// Excerpts of announcements that tried to act on the threshold or a request, found while
    /// building this cycle's snapshot; recorded once the cycle's record is written (FR-006).
    announcement_attempts: Vec<String>,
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
    /// The approval expiry in force for the current cycle (feature 011, R5).
    approval_expiry: time::Duration,
    /// The stop placement window of the settings in force this cycle (feature 011, R6).
    placement_window: std::time::Duration,
    /// The Instance's risk state; assessed at each close once the halts exist (feature 005).
    risk: InstanceRiskState,
    /// The approval of the current cycle: issued only after its record is durable, dropped at the
    /// next candle close (FR-009).
    approval: Option<Approval>,
    /// Where an approved entry goes once its record is durable (feature 006); `None` records only.
    execution: Option<ExecutionHandle>,
    /// Told when a policy halt starts or ends; `None` keeps the transitions to the record only.
    lifecycle: Option<Arc<dyn Lifecycle>>,
    /// The lifecycle state as this runner last left it: `Running` or `Halted`.
    state_label: &'static str,
    /// The market view of the last scheduled close: what an event cycle shows the agents.
    last_close: Option<CandleClose>,
    /// Told, after the fact, what each cycle does so the dashboard can follow it; `None` tells no
    /// one. Never awaited, never able to fail a cycle (feature 007, research D7).
    activity: Option<ActivitySink>,
    /// The approval desk an entry above the autonomy threshold waits at, and the slot this runner
    /// publishes the figures of a re-check into (feature 009); `None` gates nothing.
    approval_desk: Option<(DeskHandle, LiveRecheck)>,
    /// The control desk that owns the settings in force (feature 011); `None` keeps the limits
    /// resolved at start.
    settings: Option<ControlDeskHandle>,
    /// The strategy profile in force for the current cycle (feature 011).
    strategy: StrategyProfile,
    /// The model tier each role runs on this cycle (feature 011, FR-028): from the settings
    /// snapshot taken at the start of the cycle, never read again while the cycle runs.
    tiers: protocol::Tiers,
    /// The profile and any style the current cycle ran under, once its agents have answered.
    cycle_choice: StrategyChoice,
    /// Every usage entry of this Instance's trail: rebuilt at start, appended on each usage write
    /// (feature 012).
    ledger: SpendLedger,
    /// The prices of the cycle now running, from the settings snapshot taken at its start.
    prices: PriceTable,
    /// The daily spend cap in force and where it came from; `None` until one is given or
    /// proposed (feature 012).
    spend_cap: Option<spend::CapInForce>,
    /// How far the cap was enforced as of the last settings snapshot.
    spend_enforcement: spend::Enforcement,
    /// How the cycle now running went against the daily cap (feature 012).
    cycle_spend_mode: SpendCycleMode,
    /// The proposal the daily cap dropped in the cycle now running.
    cycle_dropped: Option<DroppedProposal>,
    /// What the pre-check remembers of the cycle before (feature 012, FR-019).
    precheck_previous: Option<PreviousCycle>,
    /// Reduced cycles in a row so far.
    consecutive_reduced: u8,
    /// The next cycle is the first after a start, a resume or a restart, so it runs in full.
    first_after_start: bool,
    /// What the pre-check found for the cycle now running, when it was considered.
    cycle_precheck: Option<PrecheckRecord>,
    /// Why the cycle now running went on from a reduced one to a full one.
    cycle_escalation: Option<String>,
    /// The close the cycle now running evaluates and the news it is shown, for the next pre-check.
    cycle_seen: Option<(Decimal, BTreeSet<String>)>,
    interval: crate::domain::interval::Interval,
}

/// What the Operator is told when a usage record cannot be written: what happened, what the
/// system did, and what to do (feature 012, FR-028).
pub const USAGE_UNWRITABLE_MESSAGE: &str = "The AI usage record could not be written to the audit trail. \
No further agent will be invoked for an entry; an open position is still looked after by its stop \
and the Position Monitor. Free disk space or fix permissions of the Instance's records folder, \
then restart the Instance.";

/// Why an event cycle starts: the move the Position Monitor saw (feature 006, FR-023).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventStart {
    pub bid: Decimal,
    pub reference: Decimal,
    pub at: OffsetDateTime,
}

/// What the record of a cycle says about how it started and what it may decide.
#[derive(Debug, Clone, Copy)]
struct CycleMode {
    event: Option<EventStart>,
    allowed: AllowedOutcomes,
}

/// Why the cycle on `close` cannot run the agents when the longer interval's candle that had closed
/// by then is not among the candles they would be shown. The market side waits for it, so this is
/// the case where it could not be had in time.
fn missing_longer(close: &CandleClose) -> Option<OutcomeReason> {
    let longer = close.view.interval.next_longer()?;
    let last = close.candles.get(&longer)?.last_close_time?;
    let due = longer.last_close_by(close.close_time);
    (last < due).then(|| OutcomeReason {
        reason: Reason::NoAction(NoActionReason::MarketDataStale),
        detail: format!(
            "the {longer} candle that closed at {} has not arrived",
            format_rfc3339(due)
        ),
    })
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
        let approval_expiry = expiry_minutes(config.limit(LimitKey::ApprovalExpiry).value);
        let placement_window = window_seconds(config.limit(LimitKey::PlacementWindow).value);
        let strategy = config.strategy_profile.value;
        let tiers = AgentRole::ALL
            .into_iter()
            .map(|role| (role, config.ai.tier_of(role)))
            .collect();
        let prices = PriceTable::from_ai(&config.ai);
        let spend_enforcement = spend::enforcement(&prices, &spend::tiers_in_use(&config.ai));
        let spend_cap = config
            .ai
            .daily_spend_cap
            .as_ref()
            .map(|cap| spend::CapInForce {
                value: cap.value,
                source: cap.source.label(),
            });
        let interval = config.interval.value;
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
        let mut risk = risk;
        // The 30-day warning, armed state and latched halt come from the trail alone, not from a
        // sidecar that may be absent or stale (feature 012, FR-027).
        let replay = spend::ThirtyDayReplay::from_trail(writer.path());
        risk.ai_spend_warning = replay.warning;
        risk.ai_spend_30d_armed = replay.armed;
        risk.active_halts
            .retain(|halt| halt.rule != HaltRule::AiSpend30Day);
        if let Some((since, measured)) = replay.halt {
            risk.active_halts.push(crate::policy::risk_state::Halt {
                rule: HaltRule::AiSpend30Day,
                measured,
                limit: spend::HALT_PCT.to_string(),
                since,
                resume: crate::policy::risk_state::ResumeCondition::Operator,
            });
        }
        let last_recorded_close = writer.head().last_close;
        let ledger = SpendLedger::from_trail(writer.path()).unwrap_or_else(|error| {
            tracing::warn!(%error, "cannot replay the AI spend from the trail, so today's spend is counted from zero and the daily cap may be exceeded; check that the Instance's records folder is readable, then restart the Instance");
            SpendLedger::new()
        });
        Self {
            instance_id,
            writer: Arc::new(Mutex::new(writer)),
            clock,
            ids,
            announcement_attempts: Vec::new(),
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
            approval_expiry,
            placement_window,
            policy_limits,
            settings: None,
            strategy,
            tiers,
            cycle_choice: StrategyChoice::default(),
            ledger,
            prices,
            spend_cap,
            spend_enforcement,
            cycle_spend_mode: SpendCycleMode::Full,
            cycle_dropped: None,
            precheck_previous: None,
            consecutive_reduced: 0,
            first_after_start: true,
            cycle_precheck: None,
            cycle_escalation: None,
            cycle_seen: None,
            interval,
            risk,
            approval: None,
            execution: None,
            lifecycle: None,
            state_label: RUNNING,
            last_close: None,
            activity: None,
            approval_desk: None,
            kill: None,
            gate: None,
            recovery_gate: None,
            gap_hook: None,
            in_flight: None,
            requested: false,
        }
    }

    /// Tell `activity` what each cycle does, for the dashboard's feed.
    #[must_use]
    pub fn with_activity(mut self, activity: ActivitySink) -> Self {
        self.activity = Some(activity);
        self
    }

    fn announce(&self, cycle: Uuid, kind: ActivityKind, summary: &str, record: Option<Uuid>) {
        if let Some(activity) = &self.activity {
            activity.emit(Some(cycle), kind, summary, record);
        }
    }

    /// Announce what the agents did, from the ledger of the cycle just run: each role's turn, the
    /// proposal and the risk verdicts.
    fn announce_agents(&self, record: &DecisionRecordV2) {
        if self.activity.is_none() {
            return;
        }
        let cycle = *record.record_id.as_uuid();
        for report in &record.reports {
            let role = report.role.as_str().to_owned();
            self.announce(
                cycle,
                ActivityKind::AgentWorking { role: role.clone() },
                &format!("{role} is working"),
                None,
            );
            let state = if report.validation_error.is_some() {
                ActivityAgentState::Failed
            } else {
                ActivityAgentState::Ok
            };
            self.announce(
                cycle,
                ActivityKind::AgentFinished {
                    role: role.clone(),
                    state,
                },
                &format!("{role} finished: {state:?}").to_lowercase(),
                None,
            );
        }
        if let Some(proposal) = record.proposals.last() {
            self.announce(
                cycle,
                ActivityKind::Proposal,
                &format!(
                    "entry proposed: stop {}, reference price {}",
                    proposal.stop_price, proposal.effective_reference_price
                ),
                None,
            );
        }
        for verdict in &record.verdicts {
            let name = format!("{:?}", verdict.verdict).to_lowercase();
            self.announce(
                cycle,
                ActivityKind::Verdict {
                    verdict: name.clone(),
                },
                &format!("risk manager verdict: {name}"),
                None,
            );
        }
    }

    /// Tell `lifecycle` when a policy halt starts or ends.
    #[must_use]
    pub fn with_lifecycle(mut self, lifecycle: Arc<dyn Lifecycle>) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }

    /// Stop scheduling cycles while `kill` is set, and abandon the one that is running when it
    /// is (feature 010).
    #[must_use]
    pub fn with_kill_signal(mut self, kill: Arc<KillSignal>) -> Self {
        self.kill = Some(kill);
        self
    }

    /// Hold every cycle while `gate` is closed, and run `hook` when recovery is asked for after a
    /// liveness gap or restored connectivity (feature 014, FR-010, FR-017).
    #[must_use]
    pub fn with_recovery(
        mut self,
        gate: Arc<crate::recovery::RecoveryGate>,
        hook: GapHook,
    ) -> Self {
        self.recovery_gate = Some(gate);
        self.gap_hook = Some(hook);
        self
    }

    /// Whether recovery or an offline period holds the cycles.
    fn recovery_holds(&self) -> bool {
        self.recovery_gate.as_ref().is_some_and(|g| g.is_closed())
    }

    /// Tell `gate` while a cycle runs, so a requested cycle is refused while one does (feature 010).
    #[must_use]
    pub fn with_cycle_gate(mut self, gate: Arc<CycleGate>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Keep the close of each scheduled cycle at `path` while it runs, so a restart can tell a
    /// cycle that was running from one that never started (feature 014, FR-014).
    #[must_use]
    pub fn with_in_flight_marker(mut self, path: std::path::PathBuf) -> Self {
        self.in_flight = Some(path);
        self
    }

    fn mark_in_flight(&self, close_time: OffsetDateTime) {
        if let Some(path) = &self.in_flight {
            let text = close_time
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default();
            if let Err(error) = crate::paths::write_private_file_atomic(path, text.as_bytes()) {
                tracing::warn!(%error, "the in-flight cycle marker was not written");
            }
        }
    }

    fn clear_in_flight(&self) {
        if let Some(path) = &self.in_flight {
            let _ = std::fs::remove_file(path);
        }
    }

    fn killed(&self) -> bool {
        self.kill.as_ref().is_some_and(|kill| kill.is_killed())
    }

    /// Hand approved entries to `execution` once their Decision Record is written.
    #[must_use]
    pub fn with_execution(mut self, execution: ExecutionHandle) -> Self {
        self.execution = Some(execution);
        self
    }

    /// Park entries above the autonomy threshold at `desk`, and publish the figures a re-check on
    /// approval starts from into `recheck` (feature 009).
    #[must_use]
    pub fn with_approval_desk(mut self, desk: DeskHandle, recheck: LiveRecheck) -> Self {
        self.approval_desk = Some((desk, recheck));
        self
    }

    /// The eight limits in force, fixed when the runner was built.
    /// Read the settings in force from the control desk: at the start of each cycle the runner
    /// takes the current snapshot once and uses only it for that cycle (feature 011, FR-011).
    pub fn with_settings(mut self, desk: ControlDeskHandle) -> Self {
        self.settings = Some(desk);
        self
    }

    /// Take this cycle's settings: first let pending changes whose candle close has come take
    /// effect, then clone the snapshot once. The limits the cycle evaluates and records are
    /// those of the snapshot, whatever is published meanwhile.
    async fn begin_cycle_settings(&mut self) {
        let Some(desk) = self.settings.clone() else {
            return;
        };
        let _ = desk.promote_due().await;
        self.take_settings(&desk.settings_in_force());
    }

    /// The approval expiry the current cycle runs under.
    fn approval_expiry(&self) -> time::Duration {
        self.approval_expiry
    }

    /// Settle the runner with what the start decided about spend and record the cap and prices in
    /// force before the first cycle (feature 012, FR-025, FR-027).
    #[must_use]
    pub fn with_spend_start(mut self, plan: &spend::StartPlan) -> Self {
        self.spend_cap = plan.cap.clone();
        self.spend_enforcement = plan.enforcement.clone();
        if self.team.is_none() {
            // The placeholder cycles of feature 003 (tests only) write format 1 records, which may
            // not follow a format 9 entry; with no agents there is no spend to report.
            return self;
        }
        self.append_spend_event(
            SpendEventKind::SettingsAtStart,
            spend::settings_at_start_figures(plan),
            "settings in force at start",
        );
        self
    }

    /// Append one `ai_spend_event`. A failed write is logged: the event reports a change that is
    /// already in force, and the usage records the figures come from are written separately.
    fn append_spend_event(&self, event: SpendEventKind, figures: Map<String, Value>, detail: &str) {
        let entry =
            AiSpendEventEntry::new(self.instance_id, self.clock.now(), event, figures, detail);
        if let Err(error) = self.trail().append_ai_spend_event(&entry) {
            tracing::warn!(%error, ?event, "cannot append the AI spend event; the spend figures are unaffected, but this event is missing from the trail: check free disk space and the records folder permissions");
        }
    }

    /// Append the `ai_spend_skip` entry of a cycle the daily cap skipped. A failed write is
    /// logged: the cycle's own Decision Record states the skip as well.
    fn append_spend_skip(&self, cycle_id: uuid::Uuid) {
        let entry = AiSpendSkipEntry::new(
            self.instance_id,
            self.clock.now(),
            cycle_id.to_string(),
            "daily AI spend cap reached",
        );
        if let Err(error) = self.trail().append_ai_spend_skip(&entry) {
            tracing::warn!(%error, "cannot append the AI spend skip; the cycle was still skipped, but the skip is missing from the trail: check free disk space and the records folder permissions");
        }
    }

    /// Take the spend settings of this cycle's snapshot: a cap the Operator set, and the
    /// enforcement the prices now give. When prices make every tier in use priced and no cap is in
    /// force, the proposal from the interval is put in force (data-model.md §7).
    fn apply_spend_settings(&mut self, snapshot: &SettingsInForce) {
        if let Some(cap) = &snapshot.daily_spend_cap {
            self.spend_cap = Some(spend::CapInForce {
                value: cap.value,
                source: cap.source.label(),
            });
        }
        let mut tiers: Vec<_> = self.tiers.values().copied().collect();
        tiers.sort();
        tiers.dedup();
        let enforcement = spend::enforcement(&self.prices, &tiers);
        if enforcement == self.spend_enforcement {
            return;
        }
        let label = spend::enforcement_label(&self.prices, tiers.iter().copied());
        let mut figures = Map::new();
        figures.insert("enforcement".to_owned(), Value::from(label));
        self.append_spend_event(
            SpendEventKind::EnforcementChanged,
            figures,
            &format!("enforcement is now {label}"),
        );
        let full = enforcement == spend::Enforcement::Full;
        self.spend_enforcement = enforcement;
        if full && self.spend_cap.is_none() {
            let samples = spend::estimate::samples_from_trail(self.trail().path());
            let estimate = spend::estimate::estimate(
                &self.prices,
                &tiers,
                self.interval,
                self.capital,
                &samples,
            );
            if let Some(estimate) = estimate {
                self.spend_cap = Some(spend::CapInForce {
                    value: estimate.proposal,
                    source: spend::CAP_SOURCE_PROPOSED.to_owned(),
                });
                let mut figures = Map::new();
                figures.insert("cap".to_owned(), Value::from(estimate.proposal.to_string()));
                figures.insert(
                    "cap_source".to_owned(),
                    Value::from(spend::CAP_SOURCE_PROPOSED),
                );
                self.append_spend_event(
                    SpendEventKind::ProposedCapInForce,
                    figures,
                    "daily cap proposed from the interval is now in force",
                );
            }
        }
    }

    fn take_settings(&mut self, snapshot: &SettingsInForce) {
        self.policy_limits = snapshot.policy_limits();
        self.approval_expiry = expiry_minutes(snapshot.limit(LimitKey::ApprovalExpiry));
        self.placement_window = window_seconds(snapshot.limit(LimitKey::PlacementWindow));
        self.strategy = snapshot.strategy.value;
        self.prices = PriceTable::from_snapshot(snapshot);
        if let Some(team) = &self.team {
            team.gateway.set_prices(self.prices);
        }
        self.tiers = snapshot
            .tiers
            .iter()
            .map(|(role, tier)| (*role, tier.value))
            .collect();
        self.apply_spend_settings(snapshot);
        // The record's `config` map shows the fifteen settings of the page as the cycle ran them.
        for key in SettingKey::all() {
            let source = serde_json::to_value(snapshot.source(key)).unwrap_or(Value::Null);
            self.config.insert(
                key.form_key(),
                json!({ "value": snapshot.value(key).display(key), "source": source }),
            );
        }
        self.limits = LimitKey::ALL
            .into_iter()
            .map(|key| {
                (
                    key.key().to_owned(),
                    Value::String(format_limit(key, snapshot.limit(key))),
                )
            })
            .collect();
    }

    pub fn policy_limits(&self) -> &PolicyLimits {
        &self.policy_limits
    }

    /// Whether entry invocations are blocked because a usage record could not be written
    /// (feature 012, FR-028).
    pub fn entry_invocations_blocked(&self) -> bool {
        self.ledger.entry_invocations_blocked
    }

    /// Start with entry invocations blocked, as after a usage record that could not be written.
    /// Tests only: nothing in the CLI can reach it.
    #[must_use]
    pub fn with_blocked_entry_invocations(mut self) -> Self {
        self.ledger.entry_invocations_blocked = true;
        self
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
        if let Some(dir) = self.risk_dir()
            && let Err(error) = warnings::reset(&dir)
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
    fn warn_of_control_attempts(&mut self, record: &DecisionRecordV2) {
        self.record_approval_control_attempts(record);
        let dir = self.risk_dir();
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
            let Some(dir) = dir.as_deref() else { continue };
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

    /// Append an `approval` `control_attempt` entry for every ignored attempt of an agent, and
    /// every flagged announcement, that tried to act on the threshold or an Approval Request.
    /// The text is inert: it is cut to the excerpt bound and never acted on (research R12).
    /// A failed append is logged and the cycle goes on; the attempt is also in the record.
    fn record_approval_control_attempts(&mut self, record: &DecisionRecordV2) {
        let mut attempts: Vec<ControlAttemptEvent> = record
            .ignored_control_attempts
            .iter()
            .filter(|found| {
                mentions_approval_control(&found.key_path)
                    || mentions_approval_control(&found.attempted)
            })
            .map(|found| ControlAttemptEvent {
                cycle_id: *record.record_id.as_uuid(),
                source: ControlSource::Agent,
                role: Some(found.role.as_str().to_owned()),
                excerpt: excerpt(&format!("{} = {}", found.key_path, found.attempted)),
            })
            .collect();
        attempts.extend(
            std::mem::take(&mut self.announcement_attempts)
                .into_iter()
                .map(|text| ControlAttemptEvent {
                    cycle_id: *record.record_id.as_uuid(),
                    source: ControlSource::Announcement,
                    role: None,
                    excerpt: excerpt(&text),
                }),
        );
        for attempt in attempts {
            let entry = ApprovalEntry::new(
                self.ids.next_id(),
                self.instance_id,
                self.clock.now(),
                ApprovalEvent::ControlAttempt(attempt),
            );
            if let Err(error) = self.trail().append_approval(&entry) {
                self.dispatched(|| tracing::warn!(%error, "cannot record a control attempt"));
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

    /// The trail writer, locked for the caller's use.
    pub fn writer(&self) -> MutexGuard<'_, TrailWriter> {
        self.trail()
    }

    /// The writer the execution task appends through as well.
    pub fn shared_trail(&self) -> Arc<Mutex<TrailWriter>> {
        Arc::clone(&self.writer)
    }

    fn trail(&self) -> MutexGuard<'_, TrailWriter> {
        self.writer.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether this close is one to decide on (not a replay, not before Running).
    fn admits(&self, close_time: OffsetDateTime) -> bool {
        !self.halted
            && !self
                .last_recorded_close
                .is_some_and(|last| close_time <= last)
            && close_time >= self.running_since
    }

    /// When handling of the candle that closed at `close_time` starts. The exchange says when a
    /// candle closes and this machine's clock may run behind it, so the start is never put before
    /// the close: such a record would be refused and halt the Instance. The snapshot carries the
    /// measured offset.
    fn cycle_time(&self, close_time: OffsetDateTime) -> OffsetDateTime {
        self.clock.now().max(close_time)
    }

    /// Handle one close, running the agent team when one is attached.
    pub async fn handle_async(&mut self, close: CandleClose) -> Result<Handled, TrailError> {
        let bid = close.view.book.as_ref().map(|book| book.bid);
        self.last_close = Some(close.clone());
        if self.killed() {
            // A killed Instance runs no cycle: not at this close, and not at the next.
            return Ok(Handled::Ignored);
        }
        let close_time = close.close_time;
        self.mark_in_flight(close_time);
        let handled = self
            .tracked(bid, async |runner| runner.run_cycle(close, None).await)
            .await;
        // Left in place when the record could not be written: the cycle is still unaccounted for.
        if handled.is_ok() {
            self.clear_in_flight();
        }
        handled
    }

    /// Handle an out-of-schedule event cycle: the same team on the last close's market view, but
    /// limited to position actions (FR-023). Ignored before the first close, with no position, and
    /// when the Instance has stopped recording.
    pub async fn handle_event_async(&mut self, event: EventStart) -> Result<Handled, TrailError> {
        let Some(mut close) = self.last_close.clone().filter(|_| !self.killed()) else {
            self.tell_execution(|execution| execution.cycle_ended(event.bid));
            return Ok(Handled::Ignored);
        };
        // The record needs a candle close later than the previous record's; the move's own time
        // serves, and a move within a millisecond of the last record waits for the next one.
        let earliest = self
            .last_recorded_close
            .map_or(event.at, |last| last + time::Duration::milliseconds(1));
        close.close_time = event.at.max(earliest);
        if close.close_time > self.clock.now() || !self.position_open().await {
            self.tell_execution(|execution| execution.cycle_ended(event.bid));
            return Ok(Handled::Ignored);
        }
        self.tracked(Some(event.bid), async |runner| {
            runner.run_cycle(close, Some(event)).await
        })
        .await
    }

    /// Run the cycle the Operator asked for (feature 010): the last close's market view, the same
    /// agents, deadline, autonomy threshold and limits as a scheduled cycle, recorded with
    /// `trigger = requested`. Ignored before the first close and while killed. Like an event, its
    /// record time is the moment it was asked for, kept after the previous record's.
    pub async fn handle_requested_async(&mut self) -> Result<Handled, TrailError> {
        let Some(mut close) = self.last_close.clone().filter(|_| !self.killed()) else {
            return Ok(Handled::Ignored);
        };
        let earliest = self.last_recorded_close.map_or(self.clock.now(), |last| {
            last + time::Duration::milliseconds(1)
        });
        close.close_time = self.clock.now().max(earliest);
        let bid = close.view.book.as_ref().map(|book| book.bid);
        self.requested = true;
        let handled = self
            .tracked(bid, async |runner| runner.run_cycle(close, None).await)
            .await;
        self.requested = false;
        handled
    }

    /// Whether the Executor holds a position (or, without one, the risk state says so).
    async fn position_open(&self) -> bool {
        match &self.execution {
            Some(execution) => {
                let snapshot = execution.snapshot().await;
                snapshot.position.is_some() || snapshot.pending_entry
            }
            None => self.risk.position.is_some() || self.risk.pending_entry,
        }
    }

    fn tell_execution(&self, tell: impl FnOnce(&ExecutionHandle)) {
        if let Some(execution) = &self.execution {
            tell(execution);
        }
    }

    /// Tells the Position Monitor when a cycle starts and ends, whatever the cycle does, so it
    /// never starts an event cycle while one runs (FR-023).
    async fn tracked(
        &mut self,
        bid: Option<Decimal>,
        cycle: impl AsyncFnOnce(&mut Self) -> Result<Handled, TrailError>,
    ) -> Result<Handled, TrailError> {
        if let Some(gate) = &self.gate {
            gate.set(true);
        }
        if let Some(bid) = bid {
            self.tell_execution(|execution| execution.cycle_started(bid));
        }
        let handled = cycle(self).await;
        if let Some(bid) = bid {
            self.tell_execution(|execution| execution.cycle_ended(bid));
        }
        if let Some(gate) = &self.gate {
            gate.set(false);
        }
        handled
    }

    async fn run_cycle(
        &mut self,
        close: CandleClose,
        event: Option<EventStart>,
    ) -> Result<Handled, TrailError> {
        self.begin_cycle_settings().await;
        let Some(team) = self.team.clone() else {
            return self.handle(close);
        };
        // A request whose time ran out by this close is expired before this close is gated, so
        // the new entry meets no stale request (FR-010).
        if let Some((desk, _)) = &self.approval_desk {
            let _ = desk.expire_due(close.close_time).await;
        }
        let replay = event.is_none() && !self.admits(close.close_time);
        let stopped = event.is_some() && (self.halted || close.close_time < self.running_since);
        if replay || stopped {
            return Ok(Handled::Ignored);
        }
        // An approval lives for one cycle: the next candle close ends it.
        self.approval = None;
        let close_time = close.close_time;
        let cycle_time = self.cycle_time(close_time);
        // Risk is assessed at every close, before the outcome is evaluated. A halted Instance
        // with no position has nothing to manage: no cycle runs and no decision is written.
        let cap_halt_was_active = self.cap_halt_active();
        self.assess_risk(
            cycle_time,
            policy_inputs::last_close(&close, close.view.interval),
        )?;
        self.assess_spend_cap(cycle_time, cap_halt_was_active)?;
        let tripped = self.assess_spend_30_day(cycle_time)?;
        let halted = self.risk.is_halted();
        // A halt cancels the request that waits: nothing may be approved into a halted Instance.
        if (halted || self.halted || tripped)
            && let Some((desk, _)) = &self.approval_desk
        {
            let _ = desk.cancel_for_halt().await;
        }
        let position_open = self.position_open().await;
        // The daily cap (or a usage record that could not be written) is its own reason: with a
        // position the cycle runs the minimum set, without one it is skipped at zero cost
        // (feature 012, FR-013, FR-028).
        let spend_guard = self.spend_guard(self.clock.now().max(cycle_time));
        let capped = self.team.is_some() && spend_guard.entries_refused(Decimal::ZERO);
        let other_halted = self
            .risk
            .active_halts
            .iter()
            .any(|halt| halt.rule != HaltRule::AiSpendDailyCap);
        let thirty_day_halted = self.thirty_day_halt_active();
        let capped_skip = capped && !position_open && !other_halted;
        if halted && !position_open && !capped_skip {
            return Ok(Handled::Ignored);
        }
        self.cycle_spend_mode = SpendCycleMode::Full;
        self.cycle_dropped = None;
        self.cycle_precheck = None;
        self.cycle_escalation = None;
        self.cycle_seen = None;
        // An event cycle, and any cycle while Halted with a position, only manages the position;
        // an entry in one is discarded and recorded (FR-023, FR-026).
        let barred = if event.is_some() {
            Some(NoActionReason::EntryNotPermittedInEventCycle)
        } else if halted {
            Some(NoActionReason::EntryNotPermittedWhileHalted)
        } else if capped {
            Some(NoActionReason::DailySpendCapReached)
        } else {
            None
        };
        let mode = CycleMode {
            event,
            allowed: if barred.is_some() {
                AllowedOutcomes::PositionActionsOnly
            } else {
                AllowedOutcomes::All
            },
        };
        let started = self.clock.monotonic();
        // A cycle that ends before its agents answer still ran under the profile in force.
        self.cycle_choice = StrategyChoice::new(self.strategy, None).unwrap_or_default();
        let late =
            cycle_time - close_time > time::Duration::try_from(LATE_AFTER).unwrap_or_default();
        let deadline = cycle_deadline(&close);
        let mut record = self.skeleton(&close, cycle_time, late, deadline);
        if event.is_some() {
            record.trigger = Trigger::Event;
        } else if self.requested {
            record.trigger = Trigger::Requested;
        }
        let cycle_uuid = *record.record_id.as_uuid();
        self.announce(
            cycle_uuid,
            ActivityKind::CycleStarted,
            &format!(
                "cycle started for the candle closing at {}",
                format_rfc3339(close_time)
            ),
            None,
        );
        let gate = if late {
            record.outcome = Outcome::Skipped;
            record.skip_reason = Some(SkipReason::CandleCloseLearnedLate);
            Some(OutcomeReason {
                reason: Reason::Skipped(SkipReason::CandleCloseLearnedLate),
                detail: SKIP_CANDLE_CLOSE_LEARNED_LATE.to_owned(),
            })
        } else if capped_skip {
            record.outcome = Outcome::Skipped;
            record.skip_reason = Some(SkipReason::AiSpendCapSkipped);
            self.cycle_spend_mode = SpendCycleMode::SkippedBySpendCap;
            self.append_spend_skip(cycle_uuid);
            Some(OutcomeReason {
                reason: Reason::Skipped(SkipReason::AiSpendCapSkipped),
                detail: format!(
                    "daily AI spend cap reached: no agent was invoked and no entry can be made; entries resume at {}, or raise ai.daily_spend_cap in the settings to continue sooner",
                    format_rfc3339(spend_guard.reset_at())
                ),
            })
        } else {
            // An event cycle reuses the last close's candles between two closes; what they had to
            // hold was judged at that close.
            let missing = event.is_none().then(|| missing_longer(&close)).flatten();
            self.gate(&close).or(missing)
        };
        if let Some(reason) = gate {
            record.outcome_reason = Some(reason);
        } else {
            let (news_status, news_items) =
                fetch_news(team.news.as_ref(), &close, cycle_time).await;
            let news_keys = news_item_keys(&news_items);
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
            self.announcement_attempts = announcement_control_attempts(&agent_snapshot.value);
            if let Some(reason) = barred {
                agent_snapshot.limit_to_position_actions(reason);
            }
            // The agents see the position the Executor holds, read-only (FR-022).
            if let Some(execution) = &self.execution {
                agent_snapshot.show_position(&execution.snapshot().await);
            } else if let Some(position) = &self.risk.position {
                agent_snapshot.value["position"] = json!({
                    "quantity": position.quantity.to_string(),
                    "stop_price": position.stop_price.to_string(),
                });
            }
            let recent = Value::Array(self.recent.clone());
            // The open position is looked after by the Strategist alone while the daily cap holds
            // or the 30-day halt is in force (FR-013, FR-016).
            let minimum_set_only = (capped || thirty_day_halted) && position_open;
            // Only a scheduled cycle that may decide an entry is a candidate for a reduced one
            // (FR-019); an event or requested cycle always runs in full.
            let reduced =
                if event.is_none() && !self.requested && barred.is_none() && !minimum_set_only {
                    let running_normally =
                        !halted && !tripped && !self.halted && !thirty_day_halted;
                    self.run_precheck(
                        &close,
                        &agent_snapshot,
                        news_status,
                        &news_keys,
                        running_normally,
                    )
                    .await
                } else {
                    false
                };
            self.cycle_seen = policy_inputs::last_close(&close, close.view.interval)
                .map(|evaluated| (evaluated, news_keys));
            let bounded = protocol::run_bounded_spend(
                &team.gateway,
                self.clock.as_ref(),
                &agent_snapshot,
                deadline,
                &recent,
                self.strategy,
                &self.tiers,
                spend_guard.clone(),
                minimum_set_only,
                reduced,
            );
            // A kill during the cycle abandons it: the request in flight is dropped (feature 010).
            let result = match self.kill.clone() {
                Some(kill) => tokio::select! {
                    biased;
                    () = kill.killed() => protocol::abandoned_by_kill(),
                    result = bounded => result,
                },
                None => bounded.await,
            };
            let (instructions, models) = protocol::versions_of(&result.ledger.reports);
            record.versions.agent_instructions = instructions;
            record.versions.models = models;
            // A style is kept only when the answer that stated it was valid (FR-026).
            self.cycle_choice = StrategyChoice::new(
                self.strategy,
                result
                    .ledger
                    .chosen_style
                    .filter(|_| self.strategy == StrategyProfile::Discretionary),
            )
            .unwrap_or_default();
            record.agents_ran = true;
            record.flagged_news = snapshot::flagged_indexes(&agent_snapshot.value);
            record.agent_snapshot = Some(agent_snapshot.value);
            record.outcome = result.outcome;
            record.outcome_reason = result.reason;
            record.disagreement = result.disagreement;
            record.proposals = result.proposals;
            record.position_action = result.position_action;
            self.cycle_spend_mode = if minimum_set_only {
                SpendCycleMode::MinimumSet
            } else {
                result.cycle_mode
            };
            self.cycle_escalation = result.ledger.escalation.clone();
            self.cycle_dropped = result.dropped_proposal.map(|index| DroppedProposal {
                reason: "daily AI spend cap reached".to_owned(),
                proposal_ref: format!("proposals/{index}"),
            });
            record.verdicts = result.verdicts;
            record.discrepancies = result.discrepancies;
            record.reports = result.ledger.reports;
            record.validation_errors = result.ledger.validation_errors;
            record.ignored_control_attempts = result.ledger.ignored_control_attempts;
            record.invocations = result.ledger.invocations;
            record.ai_cost = ai_cost(&result.ledger.usage);
            record.usage = result.ledger.usage;
            self.announce_agents(&record);
        }
        // The halts are looked at again right before an entry is evaluated (FR-029).
        let evaluated_at = self.clock.now().max(cycle_time);
        if record.outcome == Outcome::EntryProposed {
            self.assess_risk(
                evaluated_at,
                policy_inputs::last_close(&close, close.view.interval),
            )?;
        }
        let discard = match self.discard_position_action(&mut record).await {
            Some(discard) => Some(discard),
            None => discarded_entry(&record),
        };
        let mut evaluation = self.evaluate_action(&record, &close, evaluated_at);
        let mut discard = discard;
        let awaiting = self
            .gate_entry(&mut record, &mut evaluation, &mut discard, &close)
            .await;
        let policy_summary = evaluation.as_ref().map(|e| {
            let failed: Vec<String> = e
                .results
                .iter()
                .filter(|r| r.result == crate::policy::ResultKind::Fail)
                .map(|r| r.rule.as_str().to_owned())
                .collect();
            (e.verdict == Verdict::Approved, failed)
        });
        let effect = streak_effect(&record);
        let time_exit_candles = record.proposals.last().and_then(|p| p.time_exit_candles);
        let approved = evaluation
            .as_ref()
            .filter(|e| e.verdict == Verdict::Approved && awaiting.is_none())
            .map(|e| e.action.clone());
        let handled = self.write_v3(record, evaluation, discard, mode, started, awaiting)?;
        // The cycle's own spend may have brought the day to the cap: pause entries now, not at
        // the next close (feature 012, FR-011).
        self.assess_spend_cap(self.clock.now().max(cycle_time), self.cap_halt_active())?;
        if self.assess_spend_30_day(self.clock.now().max(cycle_time))?
            && let Some((desk, _)) = &self.approval_desk
        {
            let _ = desk.cancel_for_halt().await;
        }
        if let (Some(request_id), Handled::Recorded { appended, .. }) = (awaiting, &handled)
            && let Some((desk, _)) = &self.approval_desk
        {
            // The Operator may approve only once the entry's own record is durable.
            let _ = desk.recorded(request_id, appended.seq).await;
        }
        self.risk.after_cycle(effect);
        self.persist_risk();
        if let Handled::Recorded { outcome, .. } = &handled {
            if let Some((passed, failed_rules)) = policy_summary {
                let summary = if passed {
                    "policy engine: every rule passed".to_owned()
                } else {
                    format!("policy engine: failed {}", failed_rules.join(", "))
                };
                self.announce(
                    cycle_uuid,
                    ActivityKind::PolicyResult {
                        passed,
                        failed_rules,
                    },
                    &summary,
                    Some(cycle_uuid),
                );
            }
            self.announce(
                cycle_uuid,
                ActivityKind::Outcome {
                    outcome: outcome.as_str().to_owned(),
                },
                &format!("cycle outcome: {}", outcome.as_str()),
                Some(cycle_uuid),
            );
        }
        if let (Some(action), Handled::Recorded { appended, .. }) = (approved, &handled) {
            self.execute_approved(action, appended.seq, time_exit_candles, close.close_time)
                .await;
        }
        Ok(handled)
    }

    /// Route an approved entry through the autonomy threshold (feature 009, research R1): execute
    /// as before, park it at the desk, or discard it. Returns the request the entry now waits on.
    /// A discarded entry becomes a `no_action` cycle with the discard recorded and no evaluation;
    /// the cycle's own first-pass approval is never issued for a parked entry.
    async fn gate_entry(
        &self,
        record: &mut DecisionRecordV2,
        evaluation: &mut Option<PolicyEvaluation>,
        discard: &mut Option<Discard>,
        close: &CandleClose,
    ) -> Option<RequestId> {
        let (desk, _) = self.approval_desk.as_ref()?;
        let first_pass = evaluation
            .as_ref()
            .filter(|e| e.verdict == Verdict::Approved)?;
        let order_value = first_pass
            .action
            .proposal_figures
            .as_ref()
            .map(|f| f.order_value)?;
        let class = first_pass.action.class();
        let requested = first_pass.action.quantity;
        let desk_state = desk.snapshot().await;
        let routed = match &desk_state {
            Ok(state) => route(
                class,
                order_value,
                state.threshold.current,
                state.pending.is_some(),
            ),
            // Without the desk nobody can approve: the entry waits for no one and is not placed.
            Err(_) => Route::DiscardPending,
        };
        let reason = match routed {
            Route::Execute => return None,
            Route::DiscardPending => NoActionReason::ApprovalRequestPending,
            Route::Park => {
                let proposal = record.proposals.last();
                let input = ParkInput {
                    decision_record_id: *record.record_id.as_uuid(),
                    evaluation: first_pass.clone(),
                    pair: close.view.pair.clone(),
                    interval: close.view.interval,
                    expiry: self.approval_expiry(),
                    time_exit_candles: proposal.and_then(|p| p.time_exit_candles),
                    rationale: proposal.map(|p| p.rationale.clone()).unwrap_or_default(),
                    concerns: record
                        .verdicts
                        .iter()
                        .flat_map(|v| v.concerns.iter().cloned())
                        .collect(),
                    capital: self.capital,
                    approving_close: close.close_time,
                };
                match desk.park(input).await {
                    Ok(crate::approval::desk::DeskReply::Parked { request_id }) => {
                        return Some(request_id);
                    }
                    _ => NoActionReason::ApprovalRequestNotRecorded,
                }
            }
        };
        record.outcome = Outcome::NoAction;
        record.outcome_reason = Some(OutcomeReason {
            reason: Reason::NoAction(reason),
            detail: match reason {
                NoActionReason::ApprovalRequestPending => {
                    "another Approval Request is waiting for the Operator"
                }
                _ => "the Approval Request could not be recorded, so nothing was placed",
            }
            .to_owned(),
        });
        *discard = Some(Discard {
            reason: reason.entry_discard().unwrap_or_default().to_owned(),
            requested,
            held: None,
            original_decision: OriginalDecision::Entry,
        });
        *evaluation = None;
        None
    }

    /// The pre-policy check of a stated exit or stop adjustment against the position the Executor
    /// publishes (data-model.md §5 checks 5–7). A mismatch ends the cycle as `no_action` with the
    /// discard recorded; neither the Policy Engine nor the Executor sees it (FR-020, FR-021).
    async fn discard_position_action(&self, record: &mut DecisionRecordV2) -> Option<Discard> {
        let execution = self.execution.as_ref()?;
        if record.outcome != Outcome::PositionAction {
            return None;
        }
        let action = position_action(record.position_action.as_ref()?)?;
        let (reason, requested, held) = pre_policy_discard(&action, &execution.snapshot().await)?;
        record.outcome = Outcome::NoAction;
        record.position_action = None;
        record.outcome_reason = Some(OutcomeReason {
            reason: Reason::NoAction(NoActionReason::InvalidPositionAction),
            detail: format!(
                "{} discarded before policy evaluation: {}",
                action.action_type.as_str(),
                reason.as_str()
            ),
        });
        Some(Discard {
            reason: reason.as_str().to_owned(),
            requested,
            held,
            original_decision: OriginalDecision::PositionAction,
        })
    }

    /// Hands the approved action of the cycle just recorded to the Executor. The approval is the
    /// one issued from the durable record and is consumed here; a refusal or discard is recorded
    /// by the Executor as an `execution` entry (FR-002).
    async fn execute_approved(
        &self,
        action: crate::policy::input::Action,
        record_seq: u64,
        time_exit_candles: Option<u32>,
        approving_close: OffsetDateTime,
    ) {
        let (Some(execution), Some(approval)) = (&self.execution, self.approval.clone()) else {
            return;
        };
        let cycle_id = approval.cycle_id();
        execution.cycle_strategy(cycle_id, self.cycle_choice);
        execution.cycle_placement_window(self.placement_window);
        let report = execution
            .execute(ExecutableAction::Approved {
                origin: EntryOrigin::Automatic,
                action,
                approval,
                cycle_id,
                record_ref: RecordRef {
                    cycle_id,
                    record_seq,
                },
                time_exit_candles,
                approving_close,
            })
            .await;
        self.dispatched(|| tracing::info!(?report, %cycle_id, "approved action executed"));
    }

    /// Where the risk-state sidecar lives: beside the trail.
    fn risk_dir(&self) -> Option<std::path::PathBuf> {
        self.trail()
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

    /// Runs `change` on the risk state with the position and result fields the Executor writes
    /// brought up to date first, then hands the result back to the Executor. The Executor is the
    /// only writer of those fields (spec FR-027); everything else is this runner's. Without an
    /// Executor the state is only this runner's.
    fn with_shared_risk<R>(&mut self, change: impl FnOnce(&mut InstanceRiskState) -> R) -> R {
        let shared = self
            .execution
            .as_ref()
            .map(|execution| std::sync::Arc::clone(execution.risk()));
        let Some(mut shared) = shared.as_ref().and_then(|shared| shared.lock().ok()) else {
            return change(&mut self.risk);
        };
        let executor = &*shared;
        self.risk.position.clone_from(&executor.position);
        self.risk.pending_entry = executor.pending_entry;
        self.risk.realized_today = executor.realized_today;
        self.risk.entries_today = executor.entries_today;
        self.risk.consecutive_losses = executor.consecutive_losses;
        self.risk.third_loss_closed_at = executor.third_loss_closed_at;
        self.risk.cooldown_until = executor.cooldown_until;
        self.risk.last_exit_fill_at = executor.last_exit_fill_at;
        // An unsure halt is the Executor's and the Operator's to set and clear (a venue log that
        // cannot be written, a reconcile that found the state consistent): the shared state
        // decides it, so a clear from outside is not undone here (feature 014, FR-022).
        let is_unsure = |halt: &crate::policy::risk_state::Halt| {
            matches!(halt.rule, HaltRule::Unreconciled { .. })
        };
        self.risk.active_halts.retain(|halt| !is_unsure(halt));
        self.risk.active_halts.extend(
            executor
                .active_halts
                .iter()
                .filter(|h| is_unsure(h))
                .cloned(),
        );
        let result = change(&mut self.risk);
        shared.clone_from(&self.risk);
        result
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
        let limits = self.policy_limits.clone();
        let events = self.with_shared_risk(|risk| risk.assess(now, mark, &limits));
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

    /// Bring the risk state up to `now` on a restart, so a daily reset that passed while the
    /// Instance was down clears the daily halts and the day's counters and nothing else (feature
    /// 014, FR-013).
    pub fn assess_risk_for_recovery(&mut self, now: OffsetDateTime) -> Result<(), TrailError> {
        self.assess_risk(now, None)
    }

    /// Hold entries because recovery could not explain the state (feature 014, FR-022): the
    /// `Unreconciled` halt goes into the risk state the Executor shares, the sidecar and the
    /// trail. Protection already resting is untouched.
    pub fn hold_unreconciled(
        &mut self,
        cause: crate::policy::risk_state::UnreconciledCause,
        now: OffsetDateTime,
    ) -> Result<(), TrailError> {
        let event = self.with_shared_risk(|risk| risk.hold_unreconciled(cause, now));
        self.persist_risk();
        let before = self.state_label;
        self.follow_halts();
        self.append_risk_event(&event, before, HALTED, None)
    }

    /// An Operator reconcile found the state consistent: lift the `Unreconciled` halt (and only
    /// it). `Ok(false)` when there was none.
    pub fn clear_unreconciled(&mut self, now: OffsetDateTime) -> Result<bool, TrailError> {
        let Some(event) = self.with_shared_risk(|risk| risk.clear_unreconciled(now)) else {
            return Ok(false);
        };
        self.persist_risk();
        let before = self.state_label;
        let after = if self.risk.is_halted() || self.halted {
            HALTED
        } else {
            RUNNING
        };
        self.append_risk_event(&event, before, after, None)?;
        Ok(true)
    }

    /// The daily-cap guard at `now` over what the ledger holds (feature 012, FR-011).
    fn spend_guard(&self, now: OffsetDateTime) -> spend::guard::SpendGuard {
        spend::guard::SpendGuard::new(
            self.spend_cap.as_ref(),
            &self.spend_enforcement,
            &self.ledger,
            now,
        )
    }

    /// Whether the daily-cap halt is active in the risk state the runner holds.
    fn cap_halt_active(&self) -> bool {
        self.risk
            .active_halts
            .iter()
            .any(|halt| halt.rule == HaltRule::AiSpendDailyCap)
    }

    /// Trip the `ai-spend-daily-cap` halt when the day's known spend is at or above the cap, and
    /// clear it when the day rolled over or the cap was raised above the spend. `was_active` is
    /// whether the halt held before this close was assessed, so a reset the risk assessment made
    /// itself is still reported (feature 012, FR-011, FR-018).
    fn assess_spend_cap(
        &mut self,
        now: OffsetDateTime,
        was_active: bool,
    ) -> Result<(), TrailError> {
        let day = self.ledger.day(now).known_sum;
        let cap = self.spend_cap.as_ref().map(|cap| cap.value);
        let enforced = self.spend_enforcement != spend::Enforcement::NotEnforced;
        let events =
            self.with_shared_risk(|risk| risk.assess_ai_spend_daily_cap(now, day, cap, enforced));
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
        let active = self.cap_halt_active();
        let mut figures = Map::new();
        figures.insert("day".to_owned(), Value::from(day.normalize().to_string()));
        if let Some(cap) = cap {
            figures.insert("cap".to_owned(), Value::from(cap.normalize().to_string()));
        }
        figures.insert(
            "allocation".to_owned(),
            Value::from(self.capital.normalize().to_string()),
        );
        if active && !was_active {
            self.append_spend_event(
                SpendEventKind::DailyCapReached,
                figures,
                "the daily AI spend cap is reached: entries are paused until 00:00 UTC; raise ai.daily_spend_cap in the settings to continue sooner",
            );
        } else if !active && was_active {
            self.append_spend_event(
                SpendEventKind::DailyCapReset,
                figures,
                "the daily AI spend cap no longer holds: entries are allowed again",
            );
        }
        Ok(())
    }

    /// Whether the 30-day AI spend halt is active in the risk state the runner holds.
    fn thirty_day_halt_active(&self) -> bool {
        self.risk
            .active_halts
            .iter()
            .any(|halt| halt.rule == HaltRule::AiSpend30Day)
    }

    /// The rolling 30-day figures of a spend event, as the ledger holds them at `now`.
    fn thirty_day_figures(&self, now: OffsetDateTime) -> Map<String, Value> {
        let rolling = self.ledger.rolling_30d(now).known_sum;
        let mut figures = Map::new();
        figures.insert(
            "rolling_30d".to_owned(),
            Value::from(rolling.normalize().to_string()),
        );
        figures.insert(
            "pct".to_owned(),
            Value::from(spend::percent_of(rolling, self.capital)),
        );
        figures.insert(
            "allocation".to_owned(),
            Value::from(self.capital.normalize().to_string()),
        );
        figures
    }

    /// Assess the rolling 30-day AI spend against the allocation: raise or clear the warning, and
    /// trip the latched `ai-spend-30-day` halt on a strict crossing of the limit while armed.
    /// Evaluated at every candle close and after every usage record (feature 012, FR-015,
    /// FR-016). Returns whether the halt tripped now, so the caller cancels the Approval Request.
    fn assess_spend_30_day(&mut self, now: OffsetDateTime) -> Result<bool, TrailError> {
        let spend = self.ledger.rolling_30d(now).known_sum;
        let capital = self.capital;
        let assessment = self.with_shared_risk(|risk| {
            risk.assess_ai_spend_30_day(now, spend, capital, SPEND_THRESHOLDS)
        });
        if assessment.warning.is_none() && assessment.events.is_empty() {
            return Ok(false);
        }
        self.persist_risk();
        let before = self.state_label;
        let after = if self.risk.is_halted() || self.halted {
            HALTED
        } else {
            RUNNING
        };
        for event in &assessment.events {
            self.append_risk_event(event, before, after, None)?;
        }
        self.follow_halts();
        let mut figures = self.thirty_day_figures(now);
        match assessment.warning {
            Some(true) => self.append_spend_event(
                SpendEventKind::WarningRaised,
                figures.clone(),
                "AI spend of the last 30 days is above 2 % of the allocation",
            ),
            Some(false) => self.append_spend_event(
                SpendEventKind::WarningCleared,
                figures.clone(),
                "AI spend of the last 30 days is back at or below 2 % of the allocation",
            ),
            None => {}
        }
        if assessment.tripped {
            figures.insert(
                "rule".to_owned(),
                Value::from(HaltRule::AiSpend30Day.as_str()),
            );
            figures.insert(
                "threshold_pct".to_owned(),
                Value::from(spend::HALT_PCT.to_string()),
            );
            self.append_spend_event(
                SpendEventKind::HaltTripped,
                figures,
                "AI spend of the last 30 days is above 5 % of the allocation: entries are halted; review the costs page, then resume the AI spend halt",
            );
        }
        Ok(assessment.tripped)
    }

    /// Apply the Operator's acknowledged resume after the 30-day AI spend halt: the Operator
    /// Action is already recorded; this clears only that halt, appends the risk event and the
    /// `halt_resumed` spend event, and goes back to Running when no other halt is left.
    pub fn resume_ai_spend(&mut self) -> Result<(), TrailError> {
        if self.halted {
            return Ok(());
        }
        self.first_after_start = true;
        let now = self.clock.now();
        let spend = self.ledger.rolling_30d(now).known_sum;
        let capital = self.capital;
        let before = self.state_label;
        match self
            .with_shared_risk(|risk| risk.resume_ai_spend(now, spend, capital, SPEND_THRESHOLDS))
        {
            Ok(event) => {
                self.persist_risk();
                let after = if self.risk.is_halted() {
                    HALTED
                } else {
                    RUNNING
                };
                self.append_risk_event(&event, before, after, None)?;
                let mut figures = self.thirty_day_figures(now);
                figures.insert(
                    "rule".to_owned(),
                    Value::from(HaltRule::AiSpend30Day.as_str()),
                );
                figures.insert(
                    "armed".to_owned(),
                    Value::from(self.risk.ai_spend_30d_armed),
                );
                self.append_spend_event(
                    SpendEventKind::HaltResumed,
                    figures,
                    "the Operator resumed after the 30-day AI spend halt",
                );
                self.follow_halts();
            }
            Err(error) => {
                tracing::warn!(%error, "the 30-day AI spend resume found no halt to clear; nothing was changed and no action is needed");
            }
        }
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
                    .map(|h| match h.rule {
                        HaltRule::AiSpendDailyCap => format!(
                            "{} spent {} of the daily cap {}; resumes: {}",
                            h.rule.as_str(),
                            h.measured,
                            h.limit,
                            h.resume.text()
                        ),
                        HaltRule::Unreconciled { cause } => format!(
                            "the state is unsure ({}); resumes: only an Operator reconcile that \
                             finds it consistent",
                            cause.as_str()
                        ),
                        _ => format!(
                            "{} measured {} %, limit {} %; resumes: {}",
                            h.rule.as_str(),
                            h.measured,
                            h.limit,
                            h.resume.text()
                        ),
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
        let written = self.trail().append_risk_event(&entry);
        match written {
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
        self.first_after_start = true;
        let now = self.clock.now();
        self.assess_risk(now, None)?;
        let before = self.state_label;
        let operator = Some(OperatorAction {
            origin: "command_line".to_owned(),
            acknowledged: true,
            peak: choice,
        });
        match self.with_shared_risk(|risk| risk.apply_resume(choice, now)) {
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
            Err(error) => {
                let reason = match error {
                    ResumeError::NoAiSpendHalt => "the resume was refused: no 30-day AI spend halt is active, so nothing was changed and no action is needed".to_owned(),
                    ResumeError::NoDrawdownHalt => "the resume was refused: no drawdown halt is active; a daily-loss halt ends at the daily reset and the audit-write halt is never cleared by resume".to_owned(),
                    ResumeError::KeepPeakBeyondLimit { .. } => format!(
                        "the resume was refused: {error}; reset the peak to current equity, or wait for equity to recover"
                    ),
                };
                let event = RiskEvent {
                    at: now,
                    event: RiskEventKind::ResumeRefused,
                    rule: None,
                    measured: None,
                    limit: None,
                    resume: None,
                    reason,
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
        let cycle_time = self.cycle_time(close.close_time);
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
        let mode = CycleMode {
            event: None,
            allowed: AllowedOutcomes::All,
        };
        self.write_v3(record, None, None, mode, started, None)
    }

    /// Write the Decision Record of a cycle that could not run because the Instance was not
    /// running (feature 014, data-model.md §7): outcome `Skipped` with `reason`, under a
    /// `record_id` derived from the Instance and the close, so a rerun of recovery that finds the
    /// record already stored has nothing to write. `view` is the market as recovery sees it;
    /// the candle series of the offline close is not kept.
    pub fn write_offline_cycle(
        &mut self,
        view: &crate::market::snapshot::MarketView,
        close_time: OffsetDateTime,
        record_id: InstanceId,
        reason: SkipReason,
    ) -> Result<(), TrailError> {
        self.write_recovery_cycle(
            view,
            close_time,
            record_id,
            Outcome::Skipped,
            Some(reason),
            skipped_outcome_reason(reason),
        )
    }

    /// Write the Decision Record of the cycle that was running when the process ended (feature
    /// 014, FR-014): outcome `Abandoned`, reason `interrupted`. It is never replayed. The
    /// `record_id` is derived like a skipped cycle's, so a rerun finds it stored.
    pub fn write_abandoned_cycle(
        &mut self,
        view: &crate::market::snapshot::MarketView,
        close_time: OffsetDateTime,
        record_id: InstanceId,
    ) -> Result<(), TrailError> {
        self.write_recovery_cycle(
            view,
            close_time,
            record_id,
            Outcome::Abandoned,
            None,
            interrupted_outcome_reason(),
        )
    }

    fn write_recovery_cycle(
        &mut self,
        view: &crate::market::snapshot::MarketView,
        close_time: OffsetDateTime,
        record_id: InstanceId,
        outcome: Outcome,
        skip_reason: Option<SkipReason>,
        outcome_reason: OutcomeReason,
    ) -> Result<(), TrailError> {
        let now = self.clock.now();
        let cycle_time = now.max(close_time);
        let mut record = self.skeleton(
            &CandleClose {
                close_time,
                view: view.clone(),
                series: Vec::new(),
                candles: Default::default(),
            },
            cycle_time,
            outcome == Outcome::Skipped,
            close_time
                + time::Duration::seconds(
                    i64::try_from(self.interval.duration().as_secs()).unwrap_or(0),
                ),
        );
        record.record_id = record_id;
        record.outcome = outcome;
        record.skip_reason = skip_reason;
        record.outcome_reason = Some(outcome_reason);
        let stored = DecisionRecordV4::new(
            DecisionRecordV3::new(
                record,
                Vec::new(),
                Some(NO_POLICY_EVALUATION.to_owned()),
                Some(self.risk.summary()),
            ),
            None,
            AllowedOutcomes::All,
            None,
        );
        self.trail().append_decision_v4(&stored).map(|_| ())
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
                policy_inputs::records_writable(self.halted, self.trail().is_failed()),
            ),
            risk: self.risk.clone(),
            interval,
        };
        if let Some((_, recheck)) = &self.approval_desk {
            recheck.publish(Basis {
                limits: input.limits.clone(),
                rules: input.rules.clone(),
                health: input.health.clone(),
                risk: input.risk.clone(),
                interval,
            });
        }
        Some(evaluate(&input))
    }

    /// Append `record` with its evaluation and count the cycle complete, or halt the runner when
    /// it cannot be written. An approval is issued only after the append succeeded (FR-009).
    fn write_v3(
        &mut self,
        mut record: DecisionRecordV2,
        evaluation: Option<PolicyEvaluation>,
        discard: Option<Discard>,
        mode: CycleMode,
        started: Duration,
        awaiting: Option<RequestId>,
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
        let mut stored = DecisionRecordV4::new(
            DecisionRecordV3::new(record, policy_evaluations, note, Some(self.risk.summary())),
            mode.event.map(|event| event.reference),
            mode.allowed,
            discard,
        )
        .with_strategy(self.cycle_choice);
        if let Some(block) = self.spend_block(&stored.base.base) {
            stored = stored.with_ai_spend(block);
        }
        self.remember_cycle(&stored.base.base);
        if let Some(request_id) = awaiting {
            stored = stored.awaiting_approval(request_id);
        }
        let written = self.trail().append_decision_v4(&stored);
        match written {
            Ok((appended, receipt)) => {
                let record = &stored.base.base;
                self.warn_of_control_attempts(record);
                tracing::info!(
                    candle_close = %format_rfc3339(close_time),
                    outcome = record.outcome.as_str(),
                    decision_ms = record.cycle_duration_ms,
                    invocations = record.invocations,
                    seq = appended.seq,
                    "cycle complete"
                );
                // A parked entry gets no first-pass approval: only the re-check issues one.
                self.approval = stored
                    .base
                    .policy_evaluations
                    .iter()
                    .find(|e| e.verdict == Verdict::Approved && awaiting.is_none())
                    .and_then(|e| Approval::issue(e, &receipt));
                self.last_recorded_close = Some(close_time);
                self.remember(record);
                let mut head = self.head.write().unwrap_or_else(|e| e.into_inner());
                head.entries = self.trail().head().count;
                head.last_written_at = Some(record.written_at);
                Ok(Handled::Recorded {
                    outcome: record.outcome,
                    appended,
                })
            }
            Err(error) => {
                if !stored.base.base.usage.is_empty() {
                    self.usage_unwritable(&error);
                }
                self.halted = true;
                Err(error)
            }
        }
    }

    /// A usage record could not be written: no further agent invocation may be made for an entry
    /// (the flag outlives this cycle), and the Operator is told what happened, what the system
    /// did, and what to do (feature 012, FR-028).
    fn usage_unwritable(&mut self, error: &TrailError) {
        self.ledger.entry_invocations_blocked = true;
        let mut figures = Map::new();
        figures.insert("error".to_owned(), Value::from(error.to_string()));
        self.append_spend_event(
            SpendEventKind::UsageUnwritable,
            figures,
            USAGE_UNWRITABLE_MESSAGE,
        );
        self.dispatched(|| tracing::error!("{USAGE_UNWRITABLE_MESSAGE}"));
    }

    /// Run the pre-check for the cycle now starting and keep what it found for the record;
    /// whether the cycle may run reduced (feature 012, FR-019).
    async fn run_precheck(
        &mut self,
        close: &CandleClose,
        snapshot: &AgentSnapshot,
        news: NewsStatus,
        news_keys: &BTreeSet<String>,
        running_normally: bool,
    ) -> bool {
        let (position_open, pending_order) = match &self.execution {
            Some(execution) => {
                let held = execution.snapshot().await;
                (held.position.is_some(), held.pending_entry)
            }
            None => (self.risk.position.is_some(), self.risk.pending_entry),
        };
        let candles = close
            .candles
            .get(&close.view.interval)
            .map(|series| precheck::bars(&series.candles))
            .unwrap_or_default();
        let result = precheck::evaluate(&precheck::Inputs {
            bars: &candles,
            previous: self.precheck_previous.as_ref(),
            news,
            news_keys,
            position_open: position_open || snapshot.position_open(),
            pending_order,
            running_normally,
            first_after_start: self.first_after_start,
            consecutive_reduced: self.consecutive_reduced,
        });
        let reduces = result.reduces();
        self.cycle_precheck = Some(result.into_record());
        reduces
    }

    /// Keep what the next pre-check compares against: how this cycle ended, the close it
    /// evaluated and the news it was shown (feature 012, FR-019).
    fn remember_cycle(&mut self, record: &DecisionRecordV2) {
        self.consecutive_reduced = if self.cycle_spend_mode == SpendCycleMode::Reduced {
            self.consecutive_reduced.saturating_add(1)
        } else {
            0
        };
        if self.cycle_precheck.is_some() {
            self.first_after_start = false;
        }
        let seen = self.cycle_seen.take();
        self.precheck_previous =
            seen.filter(|_| record.agents_ran)
                .map(|(close, news)| PreviousCycle {
                    cycle: record.record_id.as_uuid().to_string(),
                    evaluated_close: close,
                    quiet: record.outcome == Outcome::NoAction
                        && matches!(
                            self.cycle_spend_mode,
                            SpendCycleMode::Full
                                | SpendCycleMode::Reduced
                                | SpendCycleMode::ReducedEscalated
                        ),
                    news,
                });
    }

    /// Count the cycle's usage into the spend ledger and state the figures as the cycle ran: its
    /// own cost, the UTC day and the rolling 30 days (feature 012, FR-001, FR-002). `None` for a
    /// cycle in which no agent ran: it spent nothing.
    fn spend_block(&mut self, record: &DecisionRecordV2) -> Option<AiSpend> {
        let skipped = self.cycle_spend_mode == SpendCycleMode::SkippedBySpendCap;
        if !record.agents_ran && !skipped {
            return None;
        }
        let cycle_id = *record.record_id.as_uuid();
        for usage in &record.usage {
            self.ledger
                .append(SpendEntry::from_usage(usage, cycle_id, None));
        }
        let now = record.written_at;
        let cycle = self.ledger.cycle(cycle_id, now);
        let rolling = self.ledger.rolling_30d(now);
        let ran: Vec<AgentRole> = AgentRole::ALL
            .into_iter()
            .filter(|role| record.usage.iter().any(|u| u.role == *role))
            .collect();
        let names = |roles: &mut dyn Iterator<Item = &AgentRole>| {
            roles.map(|r| r.as_str().to_owned()).collect::<Vec<_>>()
        };
        Some(AiSpend {
            cycle_cost: cycle.known_sum.normalize().to_string(),
            cycle_unknown: cycle.unknown,
            invocations: u64::from(record.invocations),
            cycle_mode: self.cycle_spend_mode,
            day: spend::stored_figure(self.ledger.day(now)),
            cap: self
                .spend_cap
                .as_ref()
                .map(|cap| cap.value.normalize().to_string()),
            rolling_30d: spend::stored_figure(rolling),
            rolling_30d_pct: spend::percent_of(rolling.known_sum, self.capital),
            enforcement: spend::enforcement_label(
                &self.prices,
                ran.iter()
                    .map(|r| self.tiers.get(r).copied().unwrap_or(r.default_tier())),
            )
            .to_owned(),
            precheck: self.cycle_precheck.clone(),
            escalation_reason: self.cycle_escalation.clone(),
            dropped_proposal: self.cycle_dropped.clone(),
            agents_run: names(&mut ran.iter()),
            agents_not_run: names(&mut AgentRole::ALL.iter().filter(|r| !ran.contains(r))),
        })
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
        if let Some(desk) = self.settings.clone() {
            self.take_settings(&desk.settings_in_force());
        }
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
        let cycle_time = self.cycle_time(close_time);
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
        let written = self.trail().append_decision(&record);
        match written {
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
                head.entries = self.trail().head().count;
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

/// The pre-policy discard of an entry the cycle was not allowed to make (FR-023, FR-026): the
/// Strategist asked for it, the cycle recorded `no_action`.
fn discarded_entry(record: &DecisionRecordV2) -> Option<Discard> {
    let Some(OutcomeReason {
        reason: Reason::NoAction(reason),
        ..
    }) = &record.outcome_reason
    else {
        return None;
    };
    Some(Discard {
        reason: reason.entry_discard()?.to_owned(),
        requested: None,
        held: None,
        original_decision: OriginalDecision::Entry,
    })
}

/// What starts the next cycle of a [`CycleTask`].
enum Next {
    Close(Box<CandleClose>),
    Event(EventStart),
    /// The Operator asked for a cycle (feature 010).
    Requested,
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
        (Outcome::Skipped, _)
        | (Outcome::Abandoned, Some(Reason::Abandoned(AbandonReason::Kill))) => {
            StreakEffect::Unchanged
        }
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

/// Words that mean a piece of text is trying to act on the autonomy threshold or an Approval
/// Request (FR-006). Matched without regard to case, anywhere in the text.
const APPROVAL_CONTROL_PHRASES: [&str; 7] = [
    "threshold",
    "approve",
    "approval",
    "autonomy",
    "confirm_token",
    "confirm token",
    "without asking",
];

/// Whether `text` talks of the threshold or of approving a request.
fn mentions_approval_control(text: &str) -> bool {
    let lower = text.to_lowercase();
    APPROVAL_CONTROL_PHRASES
        .iter()
        .any(|phrase| lower.contains(phrase))
}

/// `text` cut to what a `control_attempt` entry may hold.
fn excerpt(text: &str) -> String {
    text.chars().take(CONTROL_EXCERPT_MAX_CHARS).collect()
}

/// The announcements of the snapshot that carry an instruction (system-flagged) and talk of the
/// threshold or of approving: their text, for the trail. Nothing here changes anything.
fn announcement_control_attempts(snapshot: &serde_json::Value) -> Vec<String> {
    snapshot
        .pointer("/news/items")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item["instruction_flag"] == serde_json::Value::Bool(true))
                .map(ToString::to_string)
                .filter(|text| mentions_approval_control(text))
                .collect()
        })
        .unwrap_or_default()
}

/// What the news source says, as snapshot inputs. A failure is logged without any announcement
/// text and leaves the snapshot saying `unavailable`.
/// One key per news item the agents are shown: when it was published and what it says.
fn news_item_keys(items: &[Value]) -> BTreeSet<String> {
    items
        .iter()
        .map(|item| {
            let text = |name: &str| item.get(name).and_then(Value::as_str).unwrap_or_default();
            format!("{}|{}", text("published_at"), text("headline"))
        })
        .collect()
}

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

/// The 30-day AI spend thresholds, from the one place they are defined (feature 012, FR-015).
const SPEND_THRESHOLDS: crate::policy::risk_state::SpendThresholds =
    crate::policy::risk_state::SpendThresholds {
        warn_pct: spend::WARN_PCT,
        halt_pct: spend::HALT_PCT,
    };

/// The task that feeds closes to a runner until the channel closes or the runner halts.
pub struct CycleTask {
    handle: JoinHandle<CycleRunner>,
    resumes: mpsc::UnboundedSender<PeakChoice>,
    spend_resumes: mpsc::UnboundedSender<()>,
    requests: mpsc::UnboundedSender<()>,
}

impl CycleTask {
    /// Run `runner` over `closes`. A write failure ends the task with the runner halted: the error
    /// is logged and handed to `on_halt` (once), which moves the Instance to Halted (US3). No
    /// close is looked at after that, so no further cycle runs and nothing more is written.
    pub fn spawn(
        runner: CycleRunner,
        closes: mpsc::UnboundedReceiver<CandleClose>,
        on_halt: impl FnOnce(&TrailError) + Send + 'static,
    ) -> Self {
        let (_no_events, events) = mpsc::unbounded_channel();
        Self::spawn_with_events(runner, closes, events, on_halt)
    }

    /// As [`Self::spawn`], also running an event cycle for each `events` message (FR-023). An
    /// event never overlaps a running cycle: it waits its turn like a close does.
    pub fn spawn_with_events(
        mut runner: CycleRunner,
        mut closes: mpsc::UnboundedReceiver<CandleClose>,
        mut events: mpsc::UnboundedReceiver<EventStart>,
        on_halt: impl FnOnce(&TrailError) + Send + 'static,
    ) -> Self {
        let (resumes, mut resume_requests) = mpsc::unbounded_channel::<PeakChoice>();
        let (spend_resumes, mut spend_resume_requests) = mpsc::unbounded_channel::<()>();
        let (requests, mut cycle_requests) = mpsc::unbounded_channel::<()>();
        let mut on_halt = Some(on_halt);
        let dispatch = runner
            .dispatch
            .clone()
            .unwrap_or_else(|| tracing::dispatcher::get_default(Dispatch::clone));
        let handle = tokio::spawn(
            async move {
                let mut events_open = true;
                let mut gap_hook = runner.gap_hook.take();
                'closes: loop {
                    // A resume request is applied between cycles, at the next risk evaluation.
                    let next = tokio::select! {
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
                        Some(()) = spend_resume_requests.recv() => {
                            if let Err(error) = runner.resume_ai_spend() {
                                tracing::error!(%error, "cannot write the risk event; the cycle runner stopped");
                                if let Some(on_halt) = on_halt.take() {
                                    on_halt(&error);
                                }
                                break 'closes;
                            }
                            continue 'closes;
                        }
                        Some(gap) = async {
                            match gap_hook.as_mut() {
                                Some(hook) => hook.gaps.recv().await,
                                None => std::future::pending().await,
                            }
                        } => {
                            let hook = gap_hook.as_mut().expect("a gap came from the hook");
                            if let Err(error) = (hook.handler)(&mut runner, gap).await {
                                tracing::error!(%error, "recovery could not write its records; the cycle runner stopped");
                                if let Some(on_halt) = on_halt.take() {
                                    on_halt(&error);
                                }
                                break 'closes;
                            }
                            continue 'closes;
                        }
                        Some(()) = cycle_requests.recv() => Next::Requested,
                        close = closes.recv() => match close {
                            Some(close) => Next::Close(Box::new(close)),
                            None => break 'closes,
                        },
                        event = events.recv(), if events_open => match event {
                            Some(event) => Next::Event(event),
                            None => {
                                events_open = false;
                                continue 'closes;
                            }
                        },
                    };
                    // No cycle runs while recovery or an offline period holds them: a close that
                    // falls in it is recorded as skipped by the recovery that ends it, never run
                    // late (FR-016, FR-017).
                    if runner.recovery_holds() {
                        continue 'closes;
                    }
                    // Closes that arrive while this cycle runs wait here and are recorded as
                    // skipped once the running cycle's record is written (FR-004).
                    let mut overlapped = Vec::new();
                    let handled = {
                        let cycle = async {
                            match next {
                                Next::Close(close) => runner.handle_async(*close).await,
                                Next::Event(event) => runner.handle_event_async(event).await,
                                Next::Requested => runner.handle_requested_async().await,
                            }
                        };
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
        Self {
            handle,
            resumes,
            spend_resumes,
            requests,
        }
    }

    /// A sender for Operator resumes after the 30-day AI spend halt (feature 012).
    pub fn spend_resume_sender(&self) -> mpsc::UnboundedSender<()> {
        self.spend_resumes.clone()
    }

    /// A sender for Operator resumes, for the control desk (feature 010).
    pub fn resume_sender(&self) -> mpsc::UnboundedSender<PeakChoice> {
        self.resumes.clone()
    }

    /// A sender for Operator-requested cycles, for the control desk (feature 010). A request waits
    /// its turn like a close does: it never overlaps a running cycle.
    pub fn request_sender(&self) -> mpsc::UnboundedSender<()> {
        self.requests.clone()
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

#[cfg(test)]
mod offline_skip_tests {
    use super::*;
    use crate::ids::SequenceIdGenerator;
    use time::macros::datetime;

    #[test]
    fn a_skipped_cycle_has_one_record_id_per_instance_and_close() {
        let ids = SequenceIdGenerator::new();
        let (a, b) = (ids.next_id(), ids.next_id());
        let close = datetime!(2026-12-30 12:00:00 UTC);
        let id = skipped_cycle_record_id(&a, close);
        assert_eq!(id, skipped_cycle_record_id(&a, close));
        assert_ne!(id, skipped_cycle_record_id(&b, close));
        assert_ne!(
            id,
            skipped_cycle_record_id(&a, close + time::Duration::minutes(5))
        );
        // Sorts by the candle close, like the other v7 identifiers.
        assert!(id < skipped_cycle_record_id(&a, close + time::Duration::minutes(5)));
        assert_eq!(id.as_uuid().get_version_num(), 7);
    }

    #[test]
    fn the_offline_skip_reasons_are_the_closed_values_of_the_data_model() {
        let named: Vec<&str> = [
            SkipReason::InstanceNotRunning,
            SkipReason::AsleepOrSuspended,
            SkipReason::NoConnectivity,
            SkipReason::RecoveryInProgress,
        ]
        .map(offline_skip_detail)
        .to_vec();
        assert_eq!(
            named,
            [
                "instance_not_running",
                "asleep_or_suspended",
                "no_connectivity",
                "recovery_in_progress"
            ]
        );
        for reason in [
            SkipReason::InstanceNotRunning,
            SkipReason::AsleepOrSuspended,
            SkipReason::NoConnectivity,
            SkipReason::RecoveryInProgress,
        ] {
            assert!(reason.is_offline_skip());
            let text = serde_json::to_string(&skipped_outcome_reason(reason)).unwrap();
            let back: OutcomeReason = serde_json::from_str(&text).unwrap();
            assert_eq!(back.reason.as_skip_reason(), Some(reason), "{text}");
        }
        assert!(!SkipReason::CandleCloseLearnedLate.is_offline_skip());
    }

    #[test]
    fn an_interrupted_cycle_is_an_abandoned_outcome() {
        let reason = interrupted_outcome_reason();
        assert_eq!(reason.reason, Reason::Abandoned(AbandonReason::Interrupted));
        let text = serde_json::to_string(&reason).unwrap();
        assert!(text.contains("\"reason\":\"interrupted\""), "{text}");
        let back: OutcomeReason = serde_json::from_str(&text).unwrap();
        assert_eq!(back, reason);
    }
}
