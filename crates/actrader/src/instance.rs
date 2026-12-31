//! Foreground Instance run (research R13, data-model.md §5): check the exchange, pair, and
//! interval first (contracts/cli.md steps 1–4), then bind the listener, record the Instance as
//! Starting, serve the dashboard, load the trading rules, move to Running, and wait for a stop
//! request (the stop file, Ctrl-C, or SIGTERM; research R14).

use std::net::{SocketAddr, TcpListener as StdListener};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::alerts::evaluator::{AlertEvaluator, SnapshotProvider};
use crate::alerts::sources::SourceSnapshot;
use crate::alerts::store::AccountStore;
use crate::approval::desk::{ApprovalDesk, DeskConfig, DeskHandle};
use crate::approval::recheck::LiveRecheck;
use crate::approval::threshold::RandomTokenSource;
use crate::audit;
use crate::audit::cycle::{AuditHead, CycleRunner, CycleTask, EventStart, SharedAudit};
use crate::audit::oplog::Oplog;
use crate::audit::trail::TrailError;
use crate::clock::Clock;
use crate::config::ResolvedConfig;
use crate::config::settings::{SettingsInForce, SettingsSnapshot};
use crate::control::desk::{
    ControlDesk, ControlEnv, DeskConfig as ControlDeskConfig, DeskHandle as ControlDeskHandle,
};
use crate::control::fold::ControlFold;
use crate::control::request::ControlStatus;
use crate::control::validate::{ControlFacts, DailyHaltFacts};
use crate::dashboard;
use crate::dashboard::activity::{ActivityKind, ActivityLog, ActivitySink};
use crate::dashboard::alerts_page::AlertsHandle;
use crate::dashboard::guard::{Guard, OsSecretSource, SessionSecret};
use crate::domain::pair::Pair;
use crate::domain::state::InstanceState;
use crate::error::AppError;
use crate::exchange::ExchangeAdapter;
use crate::execution::task::{CycleTrigger, ExecutionHandle, HaltFn};
use crate::execution::{ExecutionConfig, FaultPlan};
use crate::health::collect::HealthCollector;
use crate::ids::IdGenerator;
use crate::market::driver::{DriverConfig, MarketDriver, SharedMarket, Stage, StartError};
use crate::market::matching::close_matches;
use crate::market::snapshot::MarketView;
use crate::paths::Paths;
use crate::recovery::liveness::{LivenessKind, LivenessLog};
use crate::store::{LivenessSink, OwnedInstance, Record};

/// Everything the run loop needs from the outside world.
pub struct Deps {
    pub paths: Paths,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGenerator>,
    /// Hold the Instance in Starting for this long before it goes live (tests only).
    pub startup_pause: Option<Duration>,
    /// How long loading the market may take before the start fails ([`MARKET_LOAD_TIMEOUT`]).
    pub market_load_timeout: Duration,
    /// The model gateway and news source the cycle runner uses; `None` runs the placeholder
    /// cycles of feature 003 (tests only: the binary always builds the production team).
    pub agents: Option<crate::audit::cycle::AgentTeam>,
}

/// What the selected provider needs to be reached (feature 008, data-model.md §1).
#[derive(Debug)]
pub enum AiAccess {
    /// `ai.provider = "anthropic"`: the API key.
    ApiKey(crate::secrets::AiCredential),
    /// `ai.provider = "claude_code"`: the checked program.
    ClaudeCode(crate::gateway::claude_code::ClaudeProgram),
}

/// The production agent team: the selected provider behind the gateway, the tier→model mapping
/// and prices from the resolved `ai.*` settings. `url` is the `ACTRADER_ANTHROPIC_URL` override,
/// used by the Anthropic provider only.
pub fn production_agents(
    access: AiAccess,
    ai: &crate::config::ai::AiConfig,
    url: Option<String>,
    clock: Arc<dyn Clock>,
) -> Result<crate::audit::cycle::AgentTeam, AppError> {
    let provider: Arc<dyn crate::gateway::provider::ModelProvider> = match access {
        AiAccess::ApiKey(credential) => Arc::new(
            crate::gateway::anthropic::AnthropicProvider::from_env(credential.into_secret(), url)?,
        ),
        AiAccess::ClaudeCode(program) => Arc::new(
            crate::gateway::claude_code::ClaudeCodeProvider::new(program),
        ),
    };
    let gateway =
        crate::gateway::Gateway::new(provider, clock, crate::gateway::GatewayConfig::from_ai(ai));
    Ok(crate::audit::cycle::AgentTeam {
        gateway: Arc::new(gateway),
        news: production_news(),
    })
}

/// Binance announcements, at `ACTRADER_ANNOUNCEMENTS_URL` when that is set. An override that is
/// neither `https://` nor loopback is not used: the snapshot then says news is unavailable. The
/// log line names the cause only, never an announcement.
fn production_news() -> Arc<dyn crate::news::NewsSource> {
    let url = std::env::var(crate::news::binance::URL_VAR).ok();
    match crate::news::binance::BinanceAnnouncements::from_env(url) {
        Ok(source) => Arc::new(source),
        Err(error) => {
            tracing::warn!(%error, "announcements source not used");
            Arc::new(crate::news::NoNews)
        }
    }
}

/// Loading the trading rules and the warm-up history may take this long, rate-limit pauses
/// included, before the start is abandoned (FR-014).
pub const MARKET_LOAD_TIMEOUT: Duration = Duration::from_secs(60);

/// How often the running Instance writes a liveness line (research R3). Fixed.
pub const LIVENESS_TICK: Duration = Duration::from_secs(15);

/// How often the run loop looks for the stop file (research R14).
const STOP_POLL: Duration = Duration::from_millis(100);

/// Why the Instance is being stopped; selects the reason texts of the two transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopCause {
    Operator,
    Signal,
}

impl StopCause {
    fn stopping_reason(self) -> &'static str {
        match self {
            Self::Operator => "stop requested by operator",
            Self::Signal => "signal received",
        }
    }

    fn stopped_reason(self) -> &'static str {
        match self {
            Self::Operator => "stopped by operator",
            Self::Signal => "stopped by signal",
        }
    }
}

/// How long a stopping dashboard may take to finish its open responses: more than the 1 s
/// heartbeat that ends an event stream.
const DRAIN_LIMIT: Duration = Duration::from_secs(3);

/// Wait for the dashboard server to finish, dropping it if a client holds it past [`DRAIN_LIMIT`].
async fn drain(mut server: JoinHandle<std::io::Result<()>>) {
    if tokio::time::timeout(DRAIN_LIMIT, &mut server)
        .await
        .is_err()
    {
        server.abort();
    }
}

/// The desk's task. Dropping it ends the task, so an Instance that is dropped without a stop
/// does not keep the trail locked through the desk.
struct DeskTask(JoinHandle<()>);

impl DeskTask {
    async fn finish(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for DeskTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A Running Instance: owns the record, the lock, and the serving task.
pub struct Started {
    owned: Arc<OwnedInstance>,
    address: SocketAddr,
    shutdown: oneshot::Sender<()>,
    server: JoinHandle<std::io::Result<()>>,
    market: MarketDriver,
    /// Writes one Decision Record per closed candle; aborted on stop, which releases the trail.
    cycle: Option<CycleTask>,
    /// Owns the paper account and the position; sits between the market and the cycle runner.
    execution: Option<(ExecutionHandle, JoinHandle<()>)>,
    /// The approval desk: holds the pending Approval Request and the autonomy threshold, and takes
    /// the Operator's commands. Ended on stop, which releases the trail it shares.
    desk: Option<(DeskHandle, DeskTask)>,
    /// The control desk: serialises every Operator control (kill, close, cancel, tighten). Ended
    /// on stop, like the approval desk, which releases the trail it shares.
    control: Option<(ControlDeskHandle, DeskTask)>,
    /// Requests from the CLI inbox the desk is working on, so a poll does not queue them twice.
    control_in_flight: Arc<std::sync::Mutex<std::collections::HashSet<uuid::Uuid>>>,
    /// What the dashboard says about the trail.
    audit: SharedAudit,
    /// What recovery did, when this start resumed an Instance (feature 014).
    recovery: Option<crate::recovery::RecoveryOutcome>,
    /// What a fresh start left behind of the Instance it superseded (feature 014).
    left_behind: Option<crate::recovery::fresh::LeftBehind>,
    /// Compacts old bid/ask observations at start and every 24 hours; aborted on stop.
    retention: JoinHandle<()>,
    /// Writes the AI availability sidecar on each change; ended with the Instance.
    availability: Option<AvailabilityWriter>,
    /// The Instance's operational log (`oplog.jsonl`).
    oplog: Oplog,
    /// Appends a liveness line every [`LIVENESS_TICK`]; ended with the Instance.
    liveness: Option<LivenessTicker>,
    /// SIGINT and SIGTERM, registered before the Instance reports Running so no signal is missed.
    signals: Option<(Signal, Signal)>,
    /// The alert evaluator (feature 013): reads views of the Instance, writes only the account
    /// store. Ended on stop.
    alerts: Option<(tokio::sync::watch::Sender<bool>, JoinHandle<()>)>,
    /// The notification sender candidate (feature 013): sends only while it holds the sender
    /// lock; ended on stop, which releases the lock.
    sender: Option<(tokio::sync::watch::Sender<bool>, JoinHandle<()>)>,
}

impl Started {
    /// What recovery did when this start resumed an Instance; `None` for a new one.
    pub fn recovery(&self) -> Option<&crate::recovery::RecoveryOutcome> {
        self.recovery.as_ref()
    }

    /// What a fresh start left behind of the Instance it replaced; `None` otherwise.
    pub fn left_behind(&self) -> Option<&crate::recovery::fresh::LeftBehind> {
        self.left_behind.as_ref()
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn snapshot(&self) -> Record {
        self.owned.snapshot()
    }

    /// The handle on this Instance's approval desk.
    pub fn desk(&self) -> Option<&DeskHandle> {
        self.desk.as_ref().map(|(handle, _)| handle)
    }

    /// The handle on this Instance's control desk (dashboard routes and the CLI inbox use it).
    pub fn control(&self) -> Option<&ControlDeskHandle> {
        self.control.as_ref().map(|(handle, _)| handle)
    }

    /// The Instance's record store directory (shown in the startup summary).
    pub fn records_dir(&self, paths: &Paths) -> std::path::PathBuf {
        paths.records_dir(&self.owned.snapshot().id)
    }

    /// Entries in the trail and when the last one was written, from memory.
    pub fn audit_head(&self) -> AuditHead {
        self.audit.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Operational-log lines that could not be written so far (FR-025).
    pub fn oplog_write_failures(&self) -> u64 {
        self.oplog.write_failures()
    }

    /// The market as the Operator sees it right now (rules, fees, and what is still missing).
    pub fn market_view(&self) -> MarketView {
        self.market.view()
    }

    /// Resolve when the Operator asks for a stop: the stop file (`Operator`) or Ctrl-C/SIGTERM
    /// (`Signal`).
    pub async fn wait_for_stop(&mut self) -> StopCause {
        let mut tick = tokio::time::interval(STOP_POLL);
        let (mut int, mut term) = match self.signals.take() {
            Some(pair) => pair,
            None => {
                tracing::warn!(
                    "cannot listen for signals; only `actrader stop` will stop this Instance"
                );
                return self.poll_stop_file(&mut tick).await;
            }
        };
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if self.owned.stop_requested() {
                        return StopCause::Operator;
                    }
                    self.forward_resume_request();
                    self.forward_control_requests();
                }
                _ = int.recv() => return StopCause::Signal,
                _ = term.recv() => return StopCause::Signal,
            }
        }
    }

    /// Hand the Operator's resume request, if one is on file, to the cycle runner, which applies
    /// it at its next risk evaluation, and remove the file (FR-030).
    fn forward_resume_request(&self) {
        let Some(request) = self.owned.resume_request() else {
            return;
        };
        self.owned.clear_resume_request();
        if let Some(cycle) = &self.cycle {
            cycle.resume(request.peak);
        }
    }

    async fn poll_stop_file(&self, tick: &mut tokio::time::Interval) -> StopCause {
        loop {
            tick.tick().await;
            if self.owned.stop_requested() {
                return StopCause::Operator;
            }
            self.forward_resume_request();
            self.forward_control_requests();
        }
    }

    /// Hand every request waiting in the CLI inbox to the control desk, once each. The answer is
    /// written, and only then is the request removed, so a crash between the two leaves both and
    /// the desk answers the repeat from its remembered outcome (research R12).
    fn forward_control_requests(&self) {
        use crate::control::inbox::{self, Pending};
        let Some((desk, _)) = &self.control else {
            return;
        };
        for pending in self.owned.pending_control_requests() {
            let Pending::Request(request) = pending else {
                // A file the desk cannot read as a control is not an Operator Action: drop it.
                if let Pending::Rejected { file, .. } = pending {
                    let _ = inbox::discard(&file);
                }
                continue;
            };
            let id = request.request_id;
            if !self
                .control_in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id)
            {
                continue;
            }
            let desk = desk.clone();
            let owned = Arc::clone(&self.owned);
            let in_flight = Arc::clone(&self.control_in_flight);
            tokio::spawn(async move {
                if let Some(answer) = desk.submit(request).await {
                    let dir = owned.control_dir();
                    if inbox::write_answer(dir, &answer).is_ok() {
                        let _ = inbox::remove_request(dir, id);
                    }
                }
                in_flight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
            });
        }
    }

    /// Stopping → release the port → Stopped → remove the stop marker; returns the final record.
    /// The lock is released only after the terminal state is on disk (the record is dropped last).
    pub async fn stop(self, cause: StopCause) -> Result<Record, AppError> {
        // Ticks end with the run; the state changes below still write their own lines.
        drop(self.liveness);
        transition(
            &self.owned,
            &self.oplog,
            InstanceState::Stopping,
            cause.stopping_reason(),
        )?;
        // A request nobody decided is cancelled before the Stopped record, so the trail says why
        // nothing was placed (FR-022).
        if let Some((desk, _)) = &self.desk {
            let _ = desk.cancel_for_stop().await;
        }
        // A position stays open as recorded, with its stop and target; it is no longer watched.
        if let Some((execution, _)) = &self.execution {
            execution.stop_monitoring().await;
        }
        if let Some((end, task)) = self.alerts {
            let _ = end.send(true);
            let _ = task.await;
        }
        if let Some((end, task)) = self.sender {
            let _ = end.send(true);
            let _ = task.await;
        }
        self.market.stop().await;
        self.retention.abort();
        // The task ends once the driver's close channel is gone; it holds the trail until then.
        if let Some((_, task)) = self.execution {
            let _ = task.await;
        }
        if let Some(cycle) = self.cycle {
            cycle.finish().await;
        }
        // The desk shares the trail writer with the cycle runner: end it before the trail is released.
        if let Some((_, task)) = self.desk {
            task.finish().await;
        }
        if let Some((_, task)) = self.control {
            task.finish().await;
        }
        // After the cycle, so that what its last request learnt is written.
        if let Some((end, task)) = self.availability {
            let _ = end.send(());
            let _ = task.await;
        }
        // The listener closes now, but an open `/events` stream ends only once it reads a terminal
        // state: record it before waiting for the server, or the two wait for each other.
        let _ = self.shutdown.send(());
        transition(
            &self.owned,
            &self.oplog,
            InstanceState::Stopped,
            cause.stopped_reason(),
        )?;
        drain(self.server).await;
        self.owned.clear_stop_request();
        Ok(self.owned.snapshot())
    }
}

/// Switches that make the audit writes fail on demand (research A10). Tests only: nothing in the
/// CLI builds one.
#[derive(Debug, Clone)]
pub struct AuditFaults {
    /// While on, every trail append fails with `kind`.
    pub trail: Arc<AtomicBool>,
    pub kind: std::io::ErrorKind,
    /// While on, replacing the checkpoint fails.
    pub checkpoint: Arc<AtomicBool>,
    /// While on, every operational-log line fails to write.
    pub oplog: Arc<AtomicBool>,
}

impl AuditFaults {
    /// Both switches off; trail failures report a full disk.
    pub fn new() -> Self {
        Self {
            trail: Arc::default(),
            kind: std::io::ErrorKind::StorageFull,
            checkpoint: Arc::default(),
            oplog: Arc::default(),
        }
    }
}

impl Default for AuditFaults {
    fn default() -> Self {
        Self::new()
    }
}

/// The Instance's liveness log, written by the state changes and by the ticker.
struct InstanceLiveness {
    log: std::sync::Mutex<LivenessLog>,
    clock: Arc<dyn Clock>,
}

impl InstanceLiveness {
    fn append(&self, kind: LivenessKind, state: InstanceState) -> Option<String> {
        let mono_ms = u64::try_from(self.clock.monotonic().as_millis()).unwrap_or(u64::MAX);
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        match log.append(kind, state, self.clock.now(), mono_ms) {
            Ok(line) => Some(line.at),
            Err(error) => {
                tracing::warn!(%error, "a liveness line could not be written");
                None
            }
        }
    }
}

impl LivenessSink for InstanceLiveness {
    fn state_changed(&self, state: InstanceState) -> Option<String> {
        self.append(LivenessKind::StateChange, state)
    }
}

/// What the liveness ticker watches and tells (feature 014, FR-017): the gate it closes, the
/// channel recovery requests go to, and the market view whose freshness says whether the exchange
/// can be reached.
#[derive(Clone)]
struct GapWatch {
    gate: Arc<crate::recovery::RecoveryGate>,
    gaps: tokio::sync::mpsc::UnboundedSender<crate::recovery::Gap>,
    market: SharedMarket,
}

/// Write the open offline period for the dashboard and `status` (best effort: they only show it).
fn write_open_offline(
    path: &std::path::Path,
    since: time::OffsetDateTime,
    reason: audit::record::OfflineReason,
) {
    let text = serde_json::json!({
        "since": crate::clock::format_rfc3339(since),
        "reason": reason,
    });
    if let Err(error) = crate::paths::write_private_file_atomic(path, text.to_string().as_bytes()) {
        tracing::warn!(%error, "the open offline period could not be written");
    }
}

/// The ticker's task; it ends when dropped.
struct LivenessTicker(JoinHandle<()>);

impl Drop for LivenessTicker {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Open the Instance's liveness log, write the line for its first state and start the ticker
/// (feature 014, FR-017): one line every [`LIVENESS_TICK`] on `tokio::time::interval`, and one at
/// every state change (the record store calls the sink). A tick the task was too late for is
/// skipped, never made up. An Instance whose liveness log cannot be opened runs without one and
/// says so: its offline time is then read from the record's mirror.
fn spawn_liveness(
    owned: &Arc<OwnedInstance>,
    deps: &Deps,
    oplog: &Oplog,
    siblings: crate::recovery::siblings::StoppedSiblings,
    watch: GapWatch,
) -> Option<LivenessTicker> {
    use tracing::instrument::WithSubscriber as _;
    let owned_id = owned.snapshot().id;
    let dir = deps.paths.liveness_dir(&owned.snapshot().id);
    let log = match LivenessLog::open(&dir, uuid::Uuid::now_v7()) {
        Ok(log) => log,
        Err(error) => {
            tracing::warn!(path = %dir.display(), %error, "the liveness log cannot be opened");
            return None;
        }
    };
    let liveness = Arc::new(InstanceLiveness {
        log: std::sync::Mutex::new(log),
        clock: Arc::clone(&deps.clock),
    });
    if let Err(error) = owned.attach_liveness(Arc::clone(&liveness) as Arc<dyn LivenessSink>) {
        eprint!("{}", error.render());
    }
    // A weak handle: the ticker must not keep the lifecycle lock alive past the Instance.
    let owned = Arc::downgrade(owned);
    // Armed here rather than in the task, so the first tick is a period after the start whenever
    // the task is first polled.
    let mut every =
        tokio::time::interval_at(tokio::time::Instant::now() + LIVENESS_TICK, LIVENESS_TICK);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let clock = Arc::clone(&deps.clock);
    let offline_file = deps.paths.offline_open_file(&owned_id);
    let paths = deps.paths.clone();
    let others = crate::store::Store::new(deps.paths.clone(), Arc::clone(&deps.clock));
    let mono_now =
        |clock: &Arc<dyn Clock>| u64::try_from(clock.monotonic().as_millis()).unwrap_or(u64::MAX);
    let mut monitor =
        crate::recovery::liveness::LivenessMonitor::new(clock.now(), mono_now(&clock));
    let mut lost_since: Option<time::OffsetDateTime> = None;
    let task = async move {
        use crate::audit::record::{DetectedBy, OfflineReason};
        use crate::recovery::liveness::Observation;
        loop {
            every.tick().await;
            let Some(owned) = owned.upgrade() else { break };
            liveness.append(LivenessKind::Tick, owned.snapshot().state);
            let now = clock.now();
            // Look at the other Instances without touching them (FR-020, R12); read-only, so a
            // sibling's cycles never wait for it.
            let stopped = crate::recovery::siblings::scan(&paths, &others, owned_id, now);
            *siblings.lock().unwrap_or_else(|e| e.into_inner()) = Some(stopped);
            let observed = monitor.tick(now, mono_now(&clock));
            match observed {
                Observation::Gap { since, until } => {
                    // A sleep: the gate closes at once, so no close that arrives on waking runs
                    // a late cycle (FR-017); recovery runs between cycles.
                    watch
                        .gate
                        .open_offline(since, OfflineReason::AsleepOrSuspended);
                    write_open_offline(&offline_file, since, OfflineReason::AsleepOrSuspended);
                    lost_since = None;
                    let _ = watch.gaps.send(crate::recovery::Gap {
                        since,
                        until,
                        detected_by: DetectedBy::LivenessGap,
                        part: 1,
                        woke_at: Some(until),
                    });
                    continue;
                }
                Observation::ClockBackwards { last, now } => {
                    // Unsure, not an offline period: the handler holds the state.
                    let _ = watch.gaps.send(crate::recovery::Gap {
                        since: last,
                        until: now,
                        detected_by: DetectedBy::LivenessGap,
                        part: 1,
                        woke_at: None,
                    });
                    continue;
                }
                Observation::Steady => {}
            }
            // A reconciliation the start left pending is tried again on every tick (FR-010).
            if let Some(pending) = watch.gate.pending() {
                let _ = watch.gaps.send(crate::recovery::Gap {
                    until: now,
                    part: 2,
                    ..pending
                });
                continue;
            }
            // Quotes silent past the tolerance with no gap: the exchange cannot be reached.
            let lost = watch
                .market
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|view| crate::market::health::connectivity_lost_in(&view.stale));
            match (lost, lost_since) {
                (true, None) if !watch.gate.is_closed() => {
                    lost_since = Some(now);
                    watch.gate.open_offline(now, OfflineReason::NoConnectivity);
                    write_open_offline(&offline_file, now, OfflineReason::NoConnectivity);
                }
                (false, Some(since)) => {
                    lost_since = None;
                    let _ = watch.gaps.send(crate::recovery::Gap {
                        since,
                        until: now,
                        detected_by: DetectedBy::Freshness,
                        part: 1,
                        woke_at: None,
                    });
                }
                _ => {}
            }
        }
    };
    Some(LivenessTicker(tokio::spawn(
        task.with_subscriber(oplog.dispatch()),
    )))
}

/// Move to `to` on disk and say so in the operational log (error level for Halted and Failed).
fn transition(
    owned: &OwnedInstance,
    oplog: &Oplog,
    to: InstanceState,
    reason: &str,
) -> Result<(), AppError> {
    let from = owned.snapshot().state;
    owned.persist_transition(to, reason)?;
    log_transition(oplog, from, to, reason);
    Ok(())
}

fn log_transition(oplog: &Oplog, from: InstanceState, to: InstanceState, reason: &str) {
    let (from, to) = (from.as_str(), to.as_str());
    oplog.scope(|| {
        if matches!(to, "Halted" | "Failed") {
            tracing::error!(from, to, reason, "instance state changed");
        } else {
            tracing::info!(from, to, reason, "instance state changed");
        }
    });
}

/// The runner's view of the lifecycle: a policy halt moves the Instance `Running → Halted`, and the
/// end of the last one moves it back (FR-038). The reason is recorded with the transition.
struct PolicyLifecycle {
    owned: Arc<OwnedInstance>,
    oplog: Oplog,
    activity: ActivitySink,
}

impl PolicyLifecycle {
    fn move_to(&self, to: InstanceState, reason: &str) {
        let from = self.owned.snapshot().state;
        let moved = self
            .owned
            .persist_transition(to, reason)
            .or_else(|persist| {
                eprint!("{}", persist.render());
                self.owned.publish_transition(to, reason)
            });
        match moved {
            Ok(()) => log_transition(&self.oplog, from, to, reason),
            Err(error) => {
                // Stopping or gone: the stop in progress is the outcome.
                tracing::warn!(error = %error.render(), "the Instance could not change state");
            }
        }
    }
}

impl crate::audit::cycle::Lifecycle for PolicyLifecycle {
    fn policy_halted(&self, reason: &str) {
        self.move_to(InstanceState::Halted, reason);
        self.activity
            .emit(None, ActivityKind::Halt, &format!("halted: {reason}"), None);
    }

    fn policy_resumed(&self, reason: &str) {
        self.move_to(InstanceState::Running, reason);
    }
}

/// The trail could not be written: move to Halted (research A9). The reason goes to the lifecycle
/// record; if that cannot be written it still goes to the shared record the dashboard reads
/// (FR-024). Either way the Operator sees it on stderr, and the process keeps serving.
fn halt(owned: &OwnedInstance, oplog: &Oplog, error: &TrailError) {
    let reason = error.halt_reason();
    let (cause, path) = error.cause_and_path();
    oplog.scope(|| {
        tracing::error!(%cause, %path, "instance halted: audit trail could not be written");
    });
    halt_with_reason(owned, oplog, &reason);
}

/// [`halt`] for a reason already worded, such as the execution task's.
fn halt_with_reason(owned: &OwnedInstance, oplog: &Oplog, reason: &str) {
    eprint!(
        "{}",
        AppError::instance_halted(&reason_what(reason)).render()
    );
    let from = owned.snapshot().state;
    let moved = match owned.persist_transition(InstanceState::Halted, reason) {
        Ok(()) => true,
        Err(persist) => {
            eprint!("{}", persist.render());
            match owned.publish_transition(InstanceState::Halted, reason) {
                Ok(()) => true,
                Err(illegal) => {
                    // Already stopping or gone: the stop in progress is the outcome.
                    tracing::warn!(error = %illegal.render(), "the Instance could not be marked Halted");
                    false
                }
            }
        }
    };
    if moved {
        log_transition(oplog, from, InstanceState::Halted, reason);
    }
}

/// The cause alone, without the "no further cycles" sentences that follow it in the reason.
fn reason_what(reason: &str) -> String {
    reason
        .split_once(". No further cycles")
        .map_or(reason, |(what, _)| what)
        .to_owned()
}

/// What a resumed Instance was doing when it stopped, read before anything of this run is
/// written (feature 014, data-model.md §1): the last time it is known to have been alive, and
/// whether it ended with a normal stop.
struct PriorRun {
    since: time::OffsetDateTime,
    stopped_normally: bool,
    /// The Instance was Halted when it stopped (the last of Running/Halted it reached): a halt
    /// that has no entry in the risk state, such as an audit-write halt, still holds (FR-013).
    halted_with: Option<String>,
}

impl PriorRun {
    fn read(owned: &OwnedInstance, deps: &Deps) -> Self {
        let record = owned.snapshot();
        let stopped_normally = record
            .transitions
            .last()
            .and_then(|last| last.from)
            .is_some_and(|from| from == InstanceState::Stopped);
        let trail = deps.paths.trail_file(&record.id);
        let since = crate::recovery::liveness::last_liveness(
            &deps.paths.liveness_dir(&record.id),
            record.last_liveness_at.as_deref(),
            || crate::recovery::reconcile::scan_trail(&trail).last_entry_time,
        )
        .ok()
        .flatten()
        .map(|last| last.at)
        .unwrap_or_else(|| deps.clock.now());
        let halted_with = record
            .transitions
            .iter()
            .rev()
            .find(|t| matches!(t.to, InstanceState::Running | InstanceState::Halted))
            .filter(|t| t.to == InstanceState::Halted)
            .map(|t| t.reason.clone());
        Self {
            since,
            stopped_normally,
            halted_with,
        }
    }
}

/// The world recovery acts on during a start: the cycle runner (which writes Decision Records),
/// the trail, and the executor (which replays the offline candles).
struct StartRecovery<'a> {
    runner: &'a mut CycleRunner,
    trail: crate::execution::task::SharedTrail,
    execution: ExecutionHandle,
    market: SharedMarket,
    instance_id: crate::ids::InstanceId,
    mode: crate::domain::mode::Mode,
    ids: Arc<dyn IdGenerator>,
    clock: Arc<dyn Clock>,
    stored: std::collections::HashSet<String>,
    base_asset: String,
    after: String,
    /// The marker of a scheduled cycle that was running (FR-014).
    in_flight: std::path::PathBuf,
}

/// A stored chain that fails verification at start, or a record of a kind this version does not
/// know (FR-022). An interrupted final write is the quarantine's business, a missing checkpoint
/// is a legacy Instance's; neither is unsure.
fn verify_trail_failure(
    id: &crate::ids::InstanceId,
    trail: &std::path::Path,
    paths: &crate::paths::Paths,
) -> Option<crate::recovery::unsure::Unsure> {
    verify_chain(id, trail, &paths.checkpoint_file(id))
}

/// [`verify_trail_failure`] with the checkpoint named.
fn verify_chain(
    id: &crate::ids::InstanceId,
    trail: &std::path::Path,
    checkpoint: &std::path::Path,
) -> Option<crate::recovery::unsure::Unsure> {
    use crate::audit::verify::FailureKind;
    use crate::policy::risk_state::UnreconciledCause;
    if !trail.exists() {
        return None;
    }
    let report = crate::audit::verify::verify(id, trail, checkpoint, None);
    let failure = report.failure?;
    let cause = match failure.kind {
        FailureKind::InterruptedFinalWrite
        | FailureKind::CheckpointMissing
        | FailureKind::TrailNotFound => return None,
        FailureKind::UnsupportedFormatVersion => UnreconciledCause::UnknownRecordKind,
        FailureKind::UnreadableEntry => UnreconciledCause::StateUnreadable,
        _ => UnreconciledCause::IntegrityFailed,
    };
    let location = failure.position.map_or_else(
        || "the audit trail".to_owned(),
        |n| format!("audit trail entry {n}"),
    );
    Some(crate::recovery::unsure::Unsure::new(
        cause,
        "verifying the audit trail's chain",
        location,
        failure.message,
    ))
}

fn describe_position(
    base: &str,
    position: &Option<crate::execution::position::PositionView>,
) -> String {
    match position {
        Some(p) => format!("{} {base} open (stop {})", p.quantity, p.stop_price),
        None => "flat".to_owned(),
    }
}

impl crate::recovery::RecoveryEnv for StartRecovery<'_> {
    fn stored(&self, record_id: &crate::ids::InstanceId) -> bool {
        self.stored.contains(&record_id.to_string())
    }

    fn write_skipped(
        &mut self,
        close_time: time::OffsetDateTime,
        record_id: crate::ids::InstanceId,
        reason: audit::record::SkipReason,
    ) -> Result<(), TrailError> {
        let view = self
            .market
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| {
                TrailError::Rejected(audit::record::RecordError::new(
                    "snapshot",
                    "the market is not loaded",
                ))
            })?;
        self.runner
            .write_offline_cycle(&view, close_time, record_id, reason)
    }

    fn write_abandoned(
        &mut self,
        close_time: time::OffsetDateTime,
        record_id: crate::ids::InstanceId,
    ) -> Result<(), TrailError> {
        let view = self
            .market
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| {
                TrailError::Rejected(audit::record::RecordError::new(
                    "snapshot",
                    "the market is not loaded",
                ))
            })?;
        self.runner
            .write_abandoned_cycle(&view, close_time, record_id)
    }

    fn clear_in_flight(&mut self) {
        let _ = std::fs::remove_file(&self.in_flight);
    }

    fn append(
        &mut self,
        record_id: crate::ids::InstanceId,
        event: audit::record::RecoveryEvent,
    ) -> Result<(), TrailError> {
        let entry =
            audit::record::RecoveryEntry::new(record_id, self.instance_id, self.clock.now(), event);
        self.trail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .append_recovery(&entry)
            .map(|_| ())
    }

    async fn resolve_intents(&mut self) -> crate::execution::task::IntentResolution {
        self.execution.resolve_open_intents().await
    }

    async fn replay(
        &mut self,
        candles: Vec<crate::exchange::types::Candle>,
    ) -> crate::execution::task::ReplayOutcome {
        let outcome = self.execution.replay_offline_outcome(candles).await;
        self.after = describe_position(&self.base_asset, &self.execution.snapshot().await.position);
        outcome
    }

    fn settle_approvals(&mut self, now: time::OffsetDateTime) -> audit::record::SummaryApprovals {
        let path = self
            .trail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .path()
            .to_path_buf();
        let settled = crate::approval::desk::settle_pending_at_restart(
            &path,
            &self.trail,
            self.mode,
            self.instance_id,
            self.ids.as_ref(),
            now,
        )
        .unwrap_or_default();
        audit::record::SummaryApprovals {
            expired: settled.expired,
            cancelled: settled.cancelled,
        }
    }

    fn position_after(&self) -> String {
        self.after.clone()
    }

    async fn differences(&mut self) -> Vec<audit::record::ReconciliationDifference> {
        let path = self
            .trail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .path()
            .to_path_buf();
        // The trail fold is the records' side; without a readable fold there is nothing to
        // compare against.
        let Ok(Some(records)) = audit::paper_account_file::rebuild_from_trail(&path) else {
            return Vec::new();
        };
        let held = self
            .execution
            .snapshot()
            .await
            .position
            .map(|position| (position.quantity, position.stop_price));
        let increment = self
            .market
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or_else(Default::default, |view| view.rules.quantity_increment);
        crate::recovery::reconcile::position_differences(
            crate::recovery::reconcile::recorded_position(records.position.as_ref()),
            held,
            increment,
        )
    }
}

/// How long a reconciliation waits for the exchange before it goes on with the Instance Running
/// and entries held (FR-010).
const RECONCILE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// What a recovery pass in a living process needs (FR-017): the world the start path gave
/// `StartRecovery`, kept for the Instance's lifetime.
struct GapCtx<E: ExchangeAdapter> {
    exchange: Arc<E>,
    pair: Pair,
    interval: crate::domain::interval::Interval,
    execution: ExecutionHandle,
    market: SharedMarket,
    id: crate::ids::InstanceId,
    mode: crate::domain::mode::Mode,
    ids: Arc<dyn IdGenerator>,
    clock: Arc<dyn Clock>,
    paths: crate::paths::Paths,
    gate: Arc<crate::recovery::RecoveryGate>,
    base_asset: String,
    /// Weak: the hook lives in the cycle task and must not keep the lifecycle lock alive.
    owned: std::sync::Weak<OwnedInstance>,
    oplog: Oplog,
}

/// Recovery in a living process after a liveness gap or restored connectivity (FR-017): the same
/// steps as a start, between cycles, ending in a closed offline period and a summary. When the
/// exchange cannot be reached the pass is pending and tried again every tick (FR-010).
async fn run_gap<E: ExchangeAdapter>(
    ctx: &GapCtx<E>,
    runner: &mut CycleRunner,
    gap: crate::recovery::Gap,
) -> Result<(), TrailError> {
    use crate::recovery::{Recovery, RunMode};
    let now = ctx.clock.now();
    if gap.until < gap.since {
        // The wall clock is behind the last check: an offline period cannot be measured, so the
        // state is unsure, not offline (FR-022).
        if let Some(unsure) = crate::recovery::unsure::clock_backwards(gap.since, gap.until) {
            runner.hold_unreconciled(unsure.cause, now)?;
            if let Some(owned) = ctx.owned.upgrade()
                && owned.snapshot().state == InstanceState::Running
            {
                let _ = transition(
                    &owned,
                    &ctx.oplog,
                    InstanceState::Halted,
                    &unsure.message(&ctx.id.to_string()),
                );
            }
        }
        return Ok(());
    }
    let trail_path = ctx.paths.trail_file(&ctx.id);
    let stored = crate::recovery::reconcile::scan_trail(&trail_path);
    let fetched = tokio::time::timeout(
        RECONCILE_DEADLINE,
        crate::recovery::reconcile::offline_candles(
            ctx.exchange.as_ref(),
            &ctx.pair,
            ctx.interval,
            gap.since,
            now,
        ),
    )
    .await
    .ok()
    .flatten();
    if fetched.is_none() && gap.part == 2 {
        return Ok(());
    }
    let killed = crate::control::fold::fold_trail(&trail_path)
        .map(|fold| fold.kill.is_some())
        .unwrap_or(false);
    let halts = runner.risk_state().active_halts.clone();
    let last_cycle_close = runner
        .shared_trail()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .head()
        .last_close;
    let inputs = crate::recovery::RecoveryInputs {
        settings_not_applied: Vec::new(),
        instance_id: ctx.id,
        run_id: ctx.ids.next_id(),
        interval: ctx.interval,
        since: gap.since,
        now,
        stopped_normally: false,
        detected_by: gap.detected_by,
        last_cycle_close,
        interrupted_close: None,
        candles: fetched.clone().unwrap_or_default(),
        reset_while_down: false,
        killed,
        halted: !halts.is_empty(),
        halt_reason: halts.first().map(|halt| format!("{:?}", halt.rule)),
        position_before: describe_position(
            &ctx.base_asset,
            &ctx.execution.snapshot().await.position,
        ),
        attempt: stored.reconciliations + 1,
        unsure: Vec::new(),
    };
    let mut env = StartRecovery {
        trail: runner.shared_trail(),
        execution: ctx.execution.clone(),
        market: ctx.market.clone(),
        instance_id: ctx.id,
        mode: ctx.mode,
        ids: Arc::clone(&ctx.ids),
        clock: Arc::clone(&ctx.clock),
        stored: stored.record_ids,
        base_asset: ctx.base_asset.clone(),
        after: inputs.position_before.clone(),
        in_flight: ctx.paths.cycle_in_flight_file(&ctx.id),
        runner,
    };
    let mode = RunMode {
        part: gap.part,
        pending: fetched.is_none(),
        woke_at: gap.woke_at,
    };
    let outcome = Recovery::run_with(&inputs, &mut env, ctx.ids.as_ref(), mode).await?;
    if fetched.is_none() {
        // Entries stay held; the ticker asks again every 15 s.
        ctx.gate.set_pending(gap);
    }
    let owned = ctx.owned.upgrade();
    if let Some(owned) = &owned
        && let Err(error) = owned.persist_recovery(crate::store::RecoveryPointer {
            summary_record_id: outcome.summary.summary_id.to_string(),
            dismissed: false,
            unresolved: outcome.summary.action_needed.is_some(),
        })
    {
        eprint!("{}", error.render());
    }
    if fetched.is_some() {
        if let Some(unsure) = &outcome.unsure {
            runner.hold_unreconciled(unsure.cause, ctx.clock.now())?;
            if let Some(owned) = &owned
                && owned.snapshot().state == InstanceState::Running
            {
                let _ = transition(
                    owned,
                    &ctx.oplog,
                    InstanceState::Halted,
                    &outcome.summary.state_reason,
                );
            }
        }
        let _ = std::fs::remove_file(ctx.paths.offline_open_file(&ctx.id));
        ctx.gate.finish();
    }
    Ok(())
}

/// Contracts/cli.md steps 2–4: the exchange answers, offers the interval, and lists the pair as
/// tradable. Nothing is created yet, so every rejection leaves no trace.
async fn validate_market<E: ExchangeAdapter>(
    exchange: &E,
    pair: &Pair,
    interval: crate::domain::interval::Interval,
) -> Result<(), AppError> {
    let capabilities = exchange.capabilities();
    let listings = exchange
        .list_pairs()
        .await
        .map_err(|e| AppError::exchange_unreachable(capabilities.exchange, &e.message))?;
    if !capabilities.intervals.contains(&interval) {
        let offered: Vec<_> = capabilities.intervals.iter().copied().collect();
        return Err(AppError::interval_not_offered(interval, &offered));
    }
    let tradable: Vec<Pair> = listings
        .iter()
        .filter(|l| l.tradable_spot)
        .map(|l| l.pair.clone())
        .collect();
    match listings.iter().find(|l| &l.pair == pair) {
        None => Err(AppError::pair_not_listed(
            pair,
            &close_matches(pair, &tradable),
        )),
        Some(l) if !l.tradable_spot => Err(AppError::pair_not_tradable(
            pair,
            &close_matches(pair, &tradable),
        )),
        Some(_) => Ok(()),
    }
}

/// Start an Instance on `exchange`. `fault` injects a failure after the record exists (tests only).
pub async fn start<E: ExchangeAdapter>(
    deps: &Deps,
    exchange: Arc<E>,
    config: &ResolvedConfig,
    fault: Option<&str>,
) -> Result<Started, AppError> {
    start_with_audit_faults(deps, exchange, config, fault, None).await
}

/// [`start`] with `audit_faults` wired into the trail writer so a test can make the audit writes
/// fail while the Instance runs (research A10).
pub async fn start_with_audit_faults<E: ExchangeAdapter>(
    deps: &Deps,
    exchange: Arc<E>,
    config: &ResolvedConfig,
    fault: Option<&str>,
    audit_faults: Option<AuditFaults>,
) -> Result<Started, AppError> {
    start_with_options(
        deps,
        exchange,
        config,
        fault,
        audit_faults,
        StartOptions::default(),
    )
    .await
}

/// What asks a start about the Instance it matched (feature 014, US5).
pub type Decide<'a> =
    dyn FnMut(&Record) -> Result<crate::recovery::choice::Plan, AppError> + Send + 'a;

/// How a start treats the Instance of its resume key (feature 014, US5).
#[derive(Default)]
pub struct StartOptions<'a> {
    /// `--fresh`: a new Instance whether or not one matches.
    pub fresh: bool,
    /// Asked about the matched Instance (not running) before it is claimed: resume it, or start
    /// fresh and supersede it. Nothing is written before it answers.
    pub decide: Option<&'a mut Decide<'a>>,
}

/// [`start_with_audit_faults`] with the start's `--fresh` and difference handling.
pub async fn start_with_options<E: ExchangeAdapter>(
    deps: &Deps,
    exchange: Arc<E>,
    config: &ResolvedConfig,
    fault: Option<&str>,
    audit_faults: Option<AuditFaults>,
    options: StartOptions<'_>,
) -> Result<Started, AppError> {
    validate_market(exchange.as_ref(), &config.pair.value, config.interval.value).await?;

    let port = config.port.as_ref().map_or(0, |p| p.value.get());
    let (listener, address) = bind(port)?;
    let url = format!("http://{address}/");
    // The same (exchange, pair, interval, mode) resumes the most recent Instance that is not
    // running; one that is running refuses the start (feature 014, research R1, FR-001, FR-002).
    use crate::recovery::choice::Plan;
    let fresh = options.fresh;
    let mut plan: Option<Plan> = None;
    let matched = {
        let StartOptions { decide, .. } = options;
        let mut asked = decide.map(|decide| {
            let plan = &mut plan;
            move |record: &Record| {
                let decided = decide(record)?;
                let verdict = match decided {
                    Plan::Resume { .. } => crate::recovery::matcher::Verdict::Resume,
                    Plan::Fresh { .. } => crate::recovery::matcher::Verdict::Fresh,
                };
                *plan = Some(decided);
                Ok(verdict)
            }
        });
        let mode = if fresh {
            crate::recovery::matcher::StartMode::Fresh
        } else if let Some(asked) = asked.as_mut() {
            crate::recovery::matcher::StartMode::Decide(asked)
        } else {
            crate::recovery::matcher::StartMode::Resume
        };
        crate::recovery::matcher::find_with(&deps.paths, &deps.clock, config, mode)?
    };
    if let crate::recovery::matcher::Match::Running { id, address } = &matched {
        let place = address
            .as_deref()
            .map_or_else(String::new, |a| format!(" at {a}"));
        return Err(AppError::runtime(
            format!("Instance {id} already runs this exchange, pair, interval and mode{place}"),
            "nothing was started and nothing was changed",
            "stop it first, or open its dashboard; `--fresh` starts a separate Instance \
             (a new simulated account) alongside it",
        ));
    }
    // What a settled difference decided: the settings to run under, the values left out, and the
    // `start_choice` action to record.
    let (effective, settings_not_applied, start_choice) = match plan.take() {
        Some(Plan::Resume {
            config,
            not_applied,
            choice,
        }) => (Some(*config), not_applied, choice),
        Some(Plan::Fresh { choice }) => (None, Vec::new(), choice),
        None => (None, Vec::new(), None),
    };
    let config = effective.as_ref().unwrap_or(config);
    let mut writer = None;
    let mut left_behind = None;
    let (owned, resumed) = match matched {
        crate::recovery::matcher::Match::Resume(owned) => {
            let id = owned.snapshot().id;
            owned.persist_dashboard_address(Some(url))?;
            let trail = audit::trail::TrailWriter::open_with_ids(
                &deps.paths.trail_file(&id),
                &deps.paths.checkpoint_file(&id),
                Arc::clone(&deps.clock),
                deps.ids.as_ref(),
                Some(id),
            )
            .map_err(TrailError::into_app_error)?;
            writer = Some(trail);
            (owned, true)
        }
        matched @ (crate::recovery::matcher::Match::None(_)
        | crate::recovery::matcher::Match::Fresh(..)) => {
            let (key_lock, prior) = match matched {
                crate::recovery::matcher::Match::None(key_lock) => (key_lock, None),
                crate::recovery::matcher::Match::Fresh(key_lock, prior) => (key_lock, Some(prior)),
                _ => unreachable!("matched above"),
            };
            let owned = OwnedInstance::create_with(
                &deps.paths,
                Arc::clone(&deps.clock),
                deps.ids.as_ref(),
                config,
                Some(url),
                |id| {
                    writer = Some(audit::create_record_store(
                        &deps.paths,
                        id,
                        Arc::clone(&deps.clock),
                    )?);
                    Ok(())
                },
            )?;
            if fresh || prior.is_some() {
                let new_id = owned.snapshot().id;
                // The earlier Instance is replaced while the key lock is still held, so a start
                // at the same moment cannot match it.
                let superseded = match &prior {
                    Some(prior) => crate::recovery::fresh::supersede(
                        &deps.paths,
                        &deps.clock,
                        deps.ids.as_ref(),
                        &prior.record,
                        new_id,
                        config.pair.value.base(),
                    )
                    .map(Some),
                    None => Ok(None),
                };
                let recorded = superseded.and_then(|left| {
                    let trail = writer.as_mut().expect("the record store was just opened");
                    crate::recovery::fresh::record_action(
                        trail,
                        deps.ids.as_ref(),
                        deps.clock.now(),
                        new_id,
                        crate::audit::operator_action::RecoveryAction::StartFresh {
                            prior_instance: prior.as_ref().map(|p| p.record.id),
                        },
                    )
                    .map(|()| left)
                });
                match recorded {
                    Ok(left) => left_behind = left,
                    Err(error) => {
                        let _ = owned.persist_transition(
                            InstanceState::Failed,
                            "the earlier Instance could not be superseded",
                        );
                        return Err(error);
                    }
                }
            }
            drop(key_lock);
            drop(prior);
            (owned, false)
        }
        crate::recovery::matcher::Match::Running { .. } => unreachable!("returned above"),
    };
    // The settled difference, on the trail of the Instance that runs (before anything acts on it).
    if let Some(action) = start_choice {
        let trail = writer.as_mut().expect("the record store is opened above");
        crate::recovery::fresh::record_action(
            trail,
            deps.ids.as_ref(),
            deps.clock.now(),
            owned.snapshot().id,
            action,
        )?;
    }
    let writer = writer.expect("the record store is opened before the Starting record");
    let writer = match audit_faults.clone() {
        Some(faults) => writer
            .with_failing_sink(faults.trail, faults.kind)
            .with_checkpoint_fault(faults.checkpoint),
        None => writer,
    };
    // What a resumed Instance was doing when it stopped, read before the liveness log gets its
    // first line of this run.
    let prior = resumed.then(|| PriorRun::read(&owned, deps));
    let owned = Arc::new(owned);
    let oplog = Oplog::open(
        &deps.paths.oplog_file(&owned.snapshot().id),
        Arc::clone(&deps.clock),
        owned.snapshot().id,
        audit_faults
            .as_ref()
            .map(|faults| Arc::clone(&faults.oplog)),
    );

    let sink = SharedMarket::default();
    let recovery_gate = Arc::new(crate::recovery::RecoveryGate::default());
    let (gap_tx, gap_rx) = tokio::sync::mpsc::unbounded_channel::<crate::recovery::Gap>();
    // What the liveness task finds about sibling Instances, for the alert evaluator (FR-020).
    let siblings = crate::recovery::siblings::new_handle();
    let liveness = spawn_liveness(
        &owned,
        deps,
        &oplog,
        Arc::clone(&siblings),
        GapWatch {
            gate: Arc::clone(&recovery_gate),
            gaps: gap_tx,
            market: Arc::clone(&sink),
        },
    );
    let audit_head = SharedAudit::default();
    // What the Instance does, for the dashboard's feed: the dashboard reads it, the cycle runner
    // and the execution task tell it after the fact (feature 007, D7).
    let activity = ActivityLog::new();
    let activity_sink = activity.sink(Arc::clone(&deps.clock));
    // The dashboard holds the desk's handle from the start; the desk itself needs the trail the
    // cycle runner owns, so it starts below and takes what was queued meanwhile.
    let (desk_handle, desk_inbox) = DeskHandle::channel();
    // The same for the control desk: the routes hold its handle, the desk starts below.
    // `SettingsInForce₀`: the desk publishes every later snapshot; cycles read it from the handle.
    let settings_in_force = Arc::new(SettingsInForce::from_resolved(config, deps.clock.now()));
    let (control_handle, control_inbox) = ControlDesk::channel(Arc::clone(&settings_in_force));
    let control_routes = dashboard::control::ControlRoutes::new(
        control_handle.clone(),
        Arc::new(RandomTokenSource),
        Arc::clone(&deps.ids),
        Arc::clone(&deps.clock),
    );
    let live_text_routes = control_routes.clone();
    // The account alert store is shared by every Instance of the data directory; an Instance
    // that cannot open it runs without alerts and says so (FR-034 covers a later write failure).
    let account_store = match AccountStore::open(&deps.paths, Arc::clone(&deps.clock)) {
        Ok(store) => Some(Arc::new(store)),
        Err(error) => {
            tracing::warn!(%error, "the account alert store cannot be opened; alerts are off");
            None
        }
    };
    // The health panel reads what the Instance already measures (feature 013, US6): request
    // outcomes of the exchange and the model gateway, the market snapshot, and the account fold.
    let channel_source: Arc<dyn crate::notify::channel::ChannelSource> = Arc::new(
        crate::notify::destination::SecretChannelSource::new(deps.paths.clone()),
    );
    let health = {
        let adapter = Arc::clone(&exchange);
        let mut collector = HealthCollector::new(
            Arc::clone(&deps.clock),
            deps.paths.market_file(&owned.snapshot().id),
            config.mode.value == crate::domain::mode::Mode::Paper,
        )
        .with_exchange(exchange.outcomes(), Arc::new(move || adapter.health()));
        if let Some(team) = &deps.agents {
            collector = collector.with_ai(team.gateway.request_outcomes());
        }
        if let Some(store) = &account_store {
            collector =
                collector.with_account(Arc::clone(store), Some(Arc::clone(&channel_source)));
        }
        Arc::new(collector)
    };
    let alerts_handle = account_store.as_ref().map(|store| {
        AlertsHandle::new(
            Arc::clone(store),
            Arc::clone(&deps.ids),
            owned.snapshot().id.to_string(),
        )
        .with_channel(Arc::clone(&channel_source), &deps.paths)
        .with_health(Arc::clone(&health))
    });
    match serve(
        &owned,
        listener,
        fault,
        Arc::clone(&sink),
        Arc::clone(&audit_head),
        deps.paths.records_dir(&owned.snapshot().id),
        Arc::clone(&deps.clock),
        activity,
        desk_handle.clone(),
        control_routes,
        alerts_handle,
    ) {
        Ok((shutdown, server)) => {
            let mut driver_config = DriverConfig::new(
                config.exchange.value,
                config.pair.value.clone(),
                config.interval.value,
                deps.paths.market_file(&owned.snapshot().id),
            );
            driver_config.load_timeout = deps.market_load_timeout;
            let recheck = LiveRecheck::new().with_market(Arc::clone(&sink));
            let market_view = Arc::clone(&sink);
            driver_config.sink = Some(sink);
            driver_config.dispatch = Some(oplog.dispatch());
            // Closes and ticks go to the execution task, which forwards closes to the cycle runner.
            let (closes, closes_in) = tokio::sync::mpsc::unbounded_channel();
            driver_config.closes = Some(closes);
            let (ticks, ticks_in) = tokio::sync::mpsc::channel(TICK_BUFFER);
            driver_config.ticks = Some(ticks);
            let market_dir = deps.paths.market_store_dir(&owned.snapshot().id);
            driver_config.market_store =
                Some(audit::market_store::MarketStore::open(&market_dir).shared());
            let interval = config.interval.value;
            let market = match MarketDriver::start(
                Arc::clone(&exchange),
                Arc::clone(&deps.clock),
                driver_config,
            )
            .await
            {
                Ok(market) => market,
                Err(failure) => {
                    let reason = load_failure_reason(&failure);
                    let _ = shutdown.send(());
                    transition(&owned, &oplog, InstanceState::Failed, &reason)?;
                    drain(server).await;
                    return Err(AppError::runtime(
                        reason,
                        "the Instance was recorded as Failed; nothing is running",
                        "wait a minute and start again",
                    ));
                }
            };
            let signals = register_signals();
            if let Some(pause) = deps.startup_pause {
                tokio::time::sleep(pause).await;
            }
            // A stop requested while Starting skips Running: the run loop stops it right away.
            if !owned.stop_requested() && !resumed {
                transition(&owned, &oplog, InstanceState::Running, "startup complete")?;
            }
            // A risk state file that cannot be read is replaced by a fresh state by the runner;
            // what it held (halts) is unknown, so the state is unsure (FR-022).
            let risk_unreadable = prior.as_ref().and_then(|_| {
                crate::audit::risk_state_file::read(&deps.paths.records_dir(&owned.snapshot().id))
                    .err()
                    .map(|error| error.to_string())
            });
            // Closes before this moment get no record (FR-005).
            let runner = CycleRunner::new(
                owned.snapshot().id,
                writer,
                Arc::clone(&deps.clock),
                Arc::clone(&deps.ids),
                config,
                Arc::clone(&audit_head),
            )
            .with_oplog(&oplog)
            .with_in_flight_marker(deps.paths.cycle_in_flight_file(&owned.snapshot().id))
            .with_settings(control_handle.clone())
            .with_lifecycle(Arc::new(PolicyLifecycle {
                owned: Arc::clone(&owned),
                oplog: oplog.clone(),
                activity: activity_sink.clone(),
            }))
            .with_activity(activity_sink.clone());
            let availability = deps.agents.as_ref().map(|team| {
                spawn_availability_writer(
                    team.gateway.subscribe_availability(),
                    deps.paths.records_dir(&owned.snapshot().id),
                    &oplog,
                )
            });
            let runner = match &deps.agents {
                Some(team) => runner.with_agents(team.clone()),
                None => runner,
            };
            // The cap and prices in force are recorded before the first cycle (012 FR-025).
            let runner = runner.with_spend_start(&crate::spend::StartPlan::build(config, &[]));
            let halting = Arc::clone(&owned);
            let halting_log = oplog.clone();
            let (cycle_out, mut cycle_in) = tokio::sync::mpsc::unbounded_channel::<CycleTrigger>();
            let (closed_out, closed) = tokio::sync::mpsc::unbounded_channel();
            let (events_out, events_in) = tokio::sync::mpsc::unbounded_channel();
            // The cycle runner takes scheduled closes and event moves from the task, one cycle at
            // a time (feature 006, FR-023).
            tokio::spawn(async move {
                while let Some(trigger) = cycle_in.recv().await {
                    let sent = match trigger {
                        CycleTrigger::Scheduled(close) => closed_out.send(*close).is_ok(),
                        CycleTrigger::Event { bid, reference, at } => {
                            events_out.send(EventStart { bid, reference, at }).is_ok()
                        }
                    };
                    if !sent {
                        break;
                    }
                }
            });
            let execution_config = ExecutionConfig {
                pair: config.pair.value.clone(),
                interval: config.interval.value,
                allocation: config.allocation.value.get(),
                slippage: config.slippage.value,
                event_move: config.event_move.value,
            };
            let halt_for_execution = Arc::clone(&owned);
            let halt_log_for_execution = oplog.clone();
            let halt_activity = activity_sink.clone();
            let on_execution_halt: HaltFn = Arc::new(move |reason: &str| {
                halt_with_reason(&halt_for_execution, &halt_log_for_execution, reason);
                halt_activity.emit(None, ActivityKind::Halt, &format!("halted: {reason}"), None);
            });
            let execution = crate::execution::task::spawn_observed(
                execution_config,
                owned.snapshot().id,
                runner.shared_trail(),
                Arc::new(std::sync::Mutex::new(runner.risk_state().clone())),
                Arc::clone(&exchange),
                Arc::clone(&deps.clock),
                Arc::clone(&deps.ids),
                FaultPlan::none(),
                on_execution_halt,
                ticks_in,
                closes_in,
                cycle_out,
                Some(activity_sink),
            );
            // Approved entries go from the cycle runner to the Executor (feature 006, US1).
            let kill_signal = Arc::new(crate::audit::cycle::KillSignal::default());
            let cycle_gate = Arc::new(crate::audit::cycle::CycleGate::default());
            let runner = runner
                .with_execution(execution.0.clone())
                .with_kill_signal(Arc::clone(&kill_signal))
                .with_cycle_gate(Arc::clone(&cycle_gate));
            let recheck = recheck.with_executor_risk(Arc::clone(execution.0.risk()));
            let runner = runner.with_approval_desk(desk_handle.clone(), recheck.clone());
            let execution = Some(execution);
            // Recovery in the living process: a liveness gap or restored connectivity closes the
            // gate, and this hook runs recovery between cycles (FR-017).
            let gap_ctx = Arc::new(GapCtx {
                exchange: Arc::clone(&exchange),
                pair: config.pair.value.clone(),
                interval,
                execution: execution.as_ref().expect("just set").0.clone(),
                market: Arc::clone(&market_view),
                id: owned.snapshot().id,
                mode: config.mode.value,
                ids: Arc::clone(&deps.ids),
                clock: Arc::clone(&deps.clock),
                paths: deps.paths.clone(),
                gate: Arc::clone(&recovery_gate),
                base_asset: config.pair.value.base().to_owned(),
                owned: Arc::downgrade(&owned),
                oplog: oplog.clone(),
            });
            let runner = runner.with_recovery(
                Arc::clone(&recovery_gate),
                crate::audit::cycle::GapHook {
                    gaps: gap_rx,
                    handler: Box::new(move |runner, gap| {
                        let ctx = Arc::clone(&gap_ctx);
                        Box::pin(async move { run_gap(&ctx, runner, gap).await })
                    }),
                },
            );
            // A resumed Instance recovers before any cycle, proposal or Operator action
            // (FR-010): replay the offline candles, settle approvals, record the skipped cycles
            // and the summary. Deterministic; no model call (FR-024).
            let mut runner = runner;
            live_text_routes.set_recovery_trail(runner.shared_trail());
            let recovered = match (&prior, &execution) {
                (Some(prior), Some((handle, _))) => {
                    let id = owned.snapshot().id;
                    let trail_path = deps.paths.trail_file(&id);
                    let stored = crate::recovery::reconcile::scan_trail(&trail_path);
                    let now = deps.clock.now();
                    // The exchange gets 20 s; past it, or unreachable, the Instance goes on Running
                    // with entries held and the reconciliation pending (FR-010).
                    let fetched = tokio::time::timeout(
                        RECONCILE_DEADLINE,
                        crate::recovery::reconcile::offline_candles(
                            exchange.as_ref(),
                            &config.pair.value,
                            interval,
                            prior.since,
                            now,
                        ),
                    )
                    .await
                    .ok()
                    .flatten();
                    let pending_start = fetched.is_none() && now > prior.since;
                    let mut unsure_found: Vec<crate::recovery::unsure::Unsure> = Vec::new();
                    if let Some(error) = &risk_unreadable {
                        unsure_found.push(crate::recovery::unsure::Unsure::new(
                            crate::policy::risk_state::UnreconciledCause::StateUnreadable,
                            "reading the risk state",
                            "risk_state.json",
                            error.clone(),
                        ));
                    }
                    if let Some(cause) = handle
                        .risk()
                        .lock()
                        .ok()
                        .and_then(|risk| risk.unreconciled_cause())
                    {
                        // The executor found its own record unusable when it opened it.
                        unsure_found.push(crate::recovery::unsure::Unsure::new(
                            cause,
                            "opening the simulated venue's record",
                            "the venue log",
                            "it could not be read or its chain does not verify",
                        ));
                    }
                    if let Some(failure) = verify_trail_failure(&id, &trail_path, &deps.paths) {
                        unsure_found.push(failure);
                    }
                    let candles = fetched.unwrap_or_default();
                    let last_cycle_close = runner
                        .shared_trail()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .head()
                        .last_close;
                    let killed = crate::control::fold::fold_trail(&trail_path)
                        .map(|fold| fold.kill.is_some())
                        .unwrap_or(false);
                    // The daily reset runs as if the Instance had been up across midnight: it
                    // clears the daily halts and counters and nothing else (FR-013).
                    // A halt the risk state does not hold (an audit-write halt) survives as it is.
                    let audit_halt = runner
                        .risk_state()
                        .active_halts
                        .is_empty()
                        .then(|| prior.halted_with.clone())
                        .flatten();
                    let reset_failed = if prior.since.date() != now.date() {
                        runner.assess_risk_for_recovery(now).err()
                    } else {
                        None
                    };
                    let halts = runner.risk_state().active_halts.clone();
                    let inputs = crate::recovery::RecoveryInputs {
                        settings_not_applied: settings_not_applied.clone(),
                        instance_id: id,
                        run_id: deps.ids.next_id(),
                        interval,
                        since: prior.since,
                        now,
                        stopped_normally: prior.stopped_normally,
                        detected_by: audit::record::DetectedBy::Start,
                        last_cycle_close,
                        interrupted_close: std::fs::read_to_string(
                            deps.paths.cycle_in_flight_file(&id),
                        )
                        .ok()
                        .and_then(|text| {
                            time::OffsetDateTime::parse(
                                text.trim(),
                                &time::format_description::well_known::Rfc3339,
                            )
                            .ok()
                        }),
                        candles,
                        reset_while_down: prior.since.date() != now.date(),
                        killed,
                        halted: !halts.is_empty() || audit_halt.is_some(),
                        halt_reason: halts
                            .first()
                            .map(|halt| format!("{:?}", halt.rule))
                            .or_else(|| audit_halt.clone()),
                        position_before: describe_position(
                            config.pair.value.base(),
                            &handle.snapshot().await.position,
                        ),
                        attempt: stored.reconciliations + 1,
                        unsure: unsure_found,
                    };
                    let mut env = StartRecovery {
                        trail: runner.shared_trail(),
                        runner: &mut runner,
                        execution: handle.clone(),
                        market: market_view.clone(),
                        instance_id: id,
                        mode: config.mode.value,
                        ids: Arc::clone(&deps.ids),
                        clock: Arc::clone(&deps.clock),
                        stored: stored.record_ids,
                        base_asset: config.pair.value.base().to_owned(),
                        after: inputs.position_before.clone(),
                        in_flight: deps.paths.cycle_in_flight_file(&id),
                    };
                    match reset_failed {
                        Some(error) => Err(error),
                        None => {
                            let mode = crate::recovery::RunMode {
                                part: 1,
                                pending: pending_start,
                                woke_at: None,
                            };
                            if pending_start {
                                // Closed until one reconciliation has succeeded; the liveness
                                // ticker asks again every 15 s.
                                let gap = crate::recovery::Gap {
                                    since: prior.since,
                                    until: now,
                                    detected_by: audit::record::DetectedBy::Start,
                                    part: 2,
                                    woke_at: None,
                                };
                                recovery_gate.open_offline(
                                    prior.since,
                                    audit::record::OfflineReason::NoConnectivity,
                                );
                                write_open_offline(
                                    &deps.paths.offline_open_file(&id),
                                    prior.since,
                                    audit::record::OfflineReason::NoConnectivity,
                                );
                                recovery_gate.set_pending(gap);
                            }
                            crate::recovery::Recovery::run_with(
                                &inputs,
                                &mut env,
                                deps.ids.as_ref(),
                                mode,
                            )
                            .await
                            .map(Some)
                        }
                    }
                }
                _ => Ok(None),
            };
            // The Instance is Running, Halted or Killed only once recovery has finished (FR-010).
            let recovered = if resumed {
                if !owned.stop_requested() {
                    transition(&owned, &oplog, InstanceState::Running, "recovery complete")?;
                }
                match recovered {
                    Ok(Some(outcome)) => {
                        // What recovery could not explain holds entries until the Operator
                        // reconciles; the stop kept or restored stays in force (FR-022).
                        if let Some(unsure) = &outcome.unsure {
                            if let Err(error) =
                                runner.hold_unreconciled(unsure.cause, deps.clock.now())
                            {
                                halt(&owned, &oplog, &error);
                            }
                            if let Some(store) = &account_store
                                && let Err(error) = crate::alerts::sources::raise_unreconciled_state(
                                    store,
                                    deps.ids.as_ref(),
                                    owned.snapshot().id,
                                    &config.pair.value.to_string(),
                                    None,
                                    unsure.cause,
                                )
                            {
                                tracing::warn!(%error, "the unreconciled-state alert was not written");
                            }
                        }
                        if outcome.reached == crate::recovery::Reached::Halted
                            && owned.snapshot().state == InstanceState::Running
                        {
                            transition(
                                &owned,
                                &oplog,
                                InstanceState::Halted,
                                &outcome.summary.state_reason,
                            )?;
                        }
                        if let Err(error) = owned.persist_recovery(crate::store::RecoveryPointer {
                            summary_record_id: outcome.summary.summary_id.to_string(),
                            dismissed: false,
                            unresolved: outcome.summary.action_needed.is_some(),
                        }) {
                            eprint!("{}", error.render());
                        }
                        if let Some(store) = &account_store {
                            let seq = runner
                                .shared_trail()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .head()
                                .count;
                            let event = crate::alerts::sources::instance_recovered_event(
                                &outcome.summary,
                                Some(&outcome.offline),
                                seq,
                            );
                            if let Err(error) = crate::alerts::sources::raise_instance_recovered(
                                store,
                                deps.ids.as_ref(),
                                owned.snapshot().id,
                                &config.pair.value.to_string(),
                                None,
                                event,
                            ) {
                                tracing::warn!(%error, "the recovery alert was not written");
                            }
                        }
                        Some(outcome)
                    }
                    Ok(None) => None,
                    Err(error) => {
                        halt(&owned, &oplog, &error);
                        None
                    }
                }
            } else {
                None
            };
            let desk_task = ApprovalDesk::spawn(
                desk_inbox,
                DeskConfig {
                    instance_id: owned.snapshot().id,
                    mode: config.mode.value,
                    clock: Arc::clone(&deps.clock),
                    ids: Arc::clone(&deps.ids),
                    tokens: Arc::new(RandomTokenSource),
                    trail: runner.shared_trail(),
                    recheck: Some(Arc::new(recheck)),
                    execution: execution.as_ref().map(|(handle, _)| handle.clone()),
                },
            );
            let control_env = InstanceControlEnv {
                owned: Arc::clone(&owned),
                oplog: oplog.clone(),
                clock: Arc::clone(&deps.clock),
                market: market_view,
                risk: execution
                    .as_ref()
                    .map(|(handle, _)| Arc::clone(handle.risk()))
                    .unwrap_or_else(|| {
                        Arc::new(std::sync::Mutex::new(runner.risk_state().clone()))
                    }),
                settings: control_handle.settings(),
                interval,
                base_asset: config.pair.value.base().to_owned(),
                quote_asset: config.pair.value.quote().to_owned(),
                resumes: std::sync::OnceLock::new(),
                ai_spend_resumes: std::sync::OnceLock::new(),
                trail_path: deps.paths.trail_file(&owned.snapshot().id),
                cycle_gate,
                recovery_gate: Arc::clone(&recovery_gate),
                cycle_requests: std::sync::OnceLock::new(),
                profiles_dir: deps.paths.profiles_dir(),
                checkpoint: deps.paths.checkpoint_file(&owned.snapshot().id),
            };
            let control_env = Arc::new(control_env);
            let control_fold = execution.as_ref().map(|_| {
                crate::control::fold::fold_trail(&deps.paths.trail_file(&owned.snapshot().id))
                    .unwrap_or_default()
            });
            // A kill is in force until the Operator resumes: a restart does not lift it (FR-011).
            if let (Some((handle, _)), Some(fold)) = (&execution, &control_fold)
                && fold.kill.is_some()
            {
                handle.set_killed(true).await;
                if let Err(error) = transition(
                    &owned,
                    &oplog,
                    InstanceState::Killed,
                    "the kill is still in force: resume it to trade again",
                ) {
                    eprint!("{}", error.render());
                }
            }
            let control = execution
                .as_ref()
                .zip(control_fold)
                .map(|((handle, _), fold)| {
                    kill_signal.set(fold.kill.is_some());
                    let control_task = ControlDesk::spawn_on(
                        ControlDeskConfig {
                            instance_id: owned.snapshot().id,
                            clock: Arc::clone(&deps.clock),
                            ids: Arc::clone(&deps.ids),
                            trail: runner.shared_trail(),
                            execution: handle.clone(),
                            env: control_env.clone(),
                            approvals: Some(desk_handle.clone()),
                            kill: Some(Arc::clone(&kill_signal)),
                            fold,
                            settings: Arc::clone(&settings_in_force),
                            interval,
                            allocation: config.allocation.value.get(),
                        },
                        control_inbox,
                    );
                    let (env, handle, approvals) = (
                        Arc::clone(&control_env),
                        handle.clone(),
                        desk_handle.clone(),
                    );
                    let view_env = Arc::clone(&control_env);
                    live_text_routes.set_ai_spend_resume(Arc::new(move || {
                        view_env.ai_spend_halt_facts().map(|facts| {
                            dashboard::control::AiSpendResumeView {
                                text: crate::control::consequence::resume_ai_spend_text(
                                    &facts,
                                    &view_env.quote_asset,
                                ),
                                rolling_30d: facts.rolling_30d,
                                pct: facts.pct,
                                allocation: facts.allocation,
                                above: facts.above,
                            }
                        })
                    }));
                    live_text_routes.set_live_text(Arc::new(move |action| {
                        let (env, handle, approvals) =
                            (Arc::clone(&env), handle.clone(), approvals.clone());
                        Box::pin(async move {
                            use crate::control::confirm;
                            use crate::control::request::ControlAction;
                            if matches!(action, ControlAction::Kill { .. }) {
                                return dashboard::control::describe(&action);
                            }
                            let threshold = {
                                use crate::approval::threshold::AutonomyThreshold;
                                match approvals.snapshot().await {
                                    Ok(snapshot) => match snapshot.threshold.current {
                                        AutonomyThreshold::Limit(value) => Some(value),
                                        AutonomyThreshold::Unlimited => None,
                                    },
                                    Err(_) => None,
                                }
                            };
                            let position = handle.snapshot().await;
                            let figures = env.confirm_figures(&position, threshold);
                            match action {
                                ControlAction::ResumeKilled { .. } => {
                                    confirm::resume_killed_text(&figures)
                                }
                                ControlAction::ClosePosition => confirm::close_text(&figures),
                                ControlAction::CancelEntry { order_id } => {
                                    confirm::cancel_entry_text(&figures, order_id)
                                }
                                ControlAction::TightenStop { new_stop } => {
                                    confirm::tighten_stop_text(&figures, new_stop)
                                }
                                ControlAction::RequestCycle => {
                                    confirm::request_cycle_text(&figures)
                                }
                                ControlAction::ResumeAiSpend { .. } => {
                                    match env.ai_spend_halt_facts() {
                                        Some(facts) => {
                                            crate::control::consequence::resume_ai_spend_text(
                                                &facts,
                                                &env.quote_asset,
                                            )
                                        }
                                        None => dashboard::control::describe(&action),
                                    }
                                }
                                other => dashboard::control::describe(&other),
                            }
                        })
                    }));
                    (control_handle, DeskTask(control_task))
                });
            let cycle = Some(CycleTask::spawn_with_events(
                runner,
                closed,
                events_in,
                move |error| halt(&halting, &halting_log, error),
            ));
            if let Some(cycle) = &cycle {
                let _ = control_env.resumes.set(cycle.resume_sender());
                let _ = control_env
                    .ai_spend_resumes
                    .set(cycle.spend_resume_sender());
                let _ = control_env.cycle_requests.set(cycle.request_sender());
            }
            let retention = spawn_retention(market_dir, interval, Arc::clone(&deps.clock), &oplog);
            let desk = Some((desk_handle, DeskTask(desk_task)));
            let sender_store = account_store.clone();
            let alerts = account_store.map(|store| {
                spawn_alert_evaluator(
                    store,
                    deps,
                    config,
                    owned.snapshot().id,
                    execution
                        .as_ref()
                        .map(|(handle, _)| Arc::clone(handle.risk())),
                    Arc::clone(&health),
                    siblings,
                )
            });
            let sender = sender_store.map(|store| {
                spawn_notification_sender(store, deps, owned.snapshot().id, address, health)
            });
            Ok(Started {
                owned,
                address,
                shutdown,
                server,
                market,
                cycle,
                execution,
                desk,
                control,
                control_in_flight: Arc::default(),
                audit: audit_head,
                recovery: recovered,
                left_behind,
                retention,
                availability,
                oplog,
                liveness,
                signals,
                alerts,
                sender,
            })
        }
        Err(cause) => {
            let reason = format!("cannot start: {cause}");
            transition(&owned, &oplog, InstanceState::Failed, &reason)?;
            Err(AppError::runtime(
                reason,
                "the Instance was recorded as Failed; nothing is running",
                "fix the cause above and start again",
            ))
        }
    }
}

/// What the control desk reads of the Instance: lifecycle state, the book and rules, the risk
/// state with its halts, the limits (feature 010).
struct InstanceControlEnv {
    owned: Arc<OwnedInstance>,
    oplog: Oplog,
    clock: Arc<dyn Clock>,
    market: SharedMarket,
    risk: crate::execution::task::RiskStateHandle,
    /// The settings in force, published by the control desk (feature 011, R1).
    settings: tokio::sync::watch::Receiver<Arc<SettingsInForce>>,
    interval: crate::domain::interval::Interval,
    base_asset: String,
    quote_asset: String,
    /// Where an Operator resume goes: the cycle runner owns the risk state's halts and applies it
    /// at its next risk evaluation. Set once the runner's task exists.
    resumes: std::sync::OnceLock<
        tokio::sync::mpsc::UnboundedSender<crate::policy::risk_state::PeakChoice>,
    >,
    /// Where a resume after the 30-day AI spend halt goes (feature 012): the cycle runner.
    ai_spend_resumes: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<()>>,
    /// The Instance's trail, from which the 30-day AI spend is worked out (feature 012).
    trail_path: std::path::PathBuf,
    /// Whether a decision cycle runs now (a requested cycle is refused while one does).
    cycle_gate: Arc<crate::audit::cycle::CycleGate>,
    /// Closed while recovery runs or the Instance is offline: a requested cycle waits (FR-017).
    recovery_gate: Arc<crate::recovery::RecoveryGate>,
    /// Where a requested cycle goes: the cycle runner's task. Set once it exists.
    cycle_requests: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<()>>,
    /// The account's `profiles` directory (feature 011, user story 6).
    profiles_dir: std::path::PathBuf,
    /// The trail's checkpoint, for the chain check a reconcile repeats (feature 014).
    checkpoint: std::path::PathBuf,
}

impl InstanceControlEnv {
    /// The figures a confirmation restates, read from the Instance's own records now.
    fn confirm_figures(
        &self,
        position: &crate::execution::position::PositionSnapshot,
        threshold: Option<rust_decimal::Decimal>,
    ) -> crate::control::confirm::ConfirmFigures {
        use crate::control::confirm::{ConfirmFigures, LimitFigures, OpenOrderFigure, OrderRole};
        let view = self.view();
        let held = position.position.as_ref();
        let peak = self
            .risk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .peak_equity;
        let mut open_orders: Vec<OpenOrderFigure> = position
            .entry_orders
            .iter()
            .map(|id| OpenOrderFigure {
                id: *id,
                role: OrderRole::Entry,
                quantity: rust_decimal::Decimal::ZERO,
                filled: rust_decimal::Decimal::ZERO,
                price: None,
            })
            .collect();
        if let Some(p) = held {
            for (role, price) in [
                (OrderRole::Stop, Some(p.stop_price)),
                (OrderRole::Target, p.target_price),
            ] {
                if price.is_some() {
                    open_orders.push(OpenOrderFigure {
                        id: uuid::Uuid::nil(),
                        role,
                        quantity: p.quantity,
                        filled: rust_decimal::Decimal::ZERO,
                        price,
                    });
                }
            }
        }
        let limits = self.limits();
        ConfirmFigures {
            position_qty: held.map_or_default(|p| p.quantity),
            base_asset: self.base_asset.clone(),
            quote_asset: self.quote_asset.clone(),
            avg_entry: held.map(|p| p.average_entry),
            stop: held.map(|p| p.stop_price),
            target: held.and_then(|p| p.target_price),
            best_bid: view.as_ref().and_then(|v| v.book.as_ref().map(|b| b.bid)),
            taker_fee_rate: view.as_ref().map_or_default(|v| v.rules.fees.taker),
            open_orders,
            pending_approval: None,
            limits: LimitFigures {
                per_trade_risk: limits.risk_per_trade,
                daily_loss: limits.instance_daily_loss,
                drawdown: limits.instance_drawdown,
                entries_per_day: limits.entries_per_day,
            },
            autonomy_threshold: threshold,
            daily_loss_measured: rust_decimal::Decimal::ZERO,
            drawdown_measured: rust_decimal::Decimal::ZERO,
            peak,
            equity: peak,
            page_stale: !view.is_some_and(|v| v.current),
        }
    }

    fn view(&self) -> Option<MarketView> {
        self.market
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn halts(&self) -> Vec<crate::policy::risk_state::Halt> {
        self.risk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_halts
            .clone()
    }
}

impl InstanceControlEnv {
    /// The 30-day AI spend halt and the figures a resume is shown and recorded with, from the
    /// trail's own ledger; `None` while no `ai-spend-30-day` halt is active.
    fn ai_spend_halt_facts(&self) -> Option<crate::control::validate::AiSpendHaltFacts> {
        use rust_decimal::Decimal;
        let (active, allocation) = {
            let risk = self.risk.lock().unwrap_or_else(|e| e.into_inner());
            (
                risk.active_halts
                    .iter()
                    .any(|h| h.rule == crate::policy::risk_state::HaltRule::AiSpend30Day),
                risk.capital.unwrap_or_default(),
            )
        };
        if !active {
            return None;
        }
        let rolling = crate::spend::ledger::SpendLedger::from_trail(&self.trail_path)
            .map(|ledger| ledger.rolling_30d(self.clock.now()).known_sum)
            .unwrap_or_default();
        let pct = if allocation > Decimal::ZERO {
            (rolling * Decimal::ONE_HUNDRED / allocation).round_dp(4)
        } else {
            Decimal::ZERO
        };
        Some(crate::control::validate::AiSpendHaltFacts {
            rolling_30d: rolling,
            pct,
            allocation,
            threshold_pct: crate::spend::HALT_PCT,
            above: allocation > Decimal::ZERO
                && crate::policy::risk_state::thirty_day_position(
                    rolling,
                    allocation,
                    crate::policy::risk_state::SpendThresholds {
                        warn_pct: crate::spend::WARN_PCT,
                        halt_pct: crate::spend::HALT_PCT,
                    },
                )
                .1,
        })
    }

    /// The limits in force now: the settings the control desk last published.
    fn limits(&self) -> crate::policy::input::PolicyLimits {
        self.settings.borrow().policy_limits()
    }
}

impl ControlEnv for InstanceControlEnv {
    fn consequence_figures(
        &self,
        _position: &crate::execution::position::PositionSnapshot,
    ) -> crate::control::consequence::ConsequenceFigures {
        use rust_decimal::Decimal;
        let summary = self
            .risk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .summary();
        let view = self.view();
        let limits = self.limits();
        let capital = summary.capital.unwrap_or(summary.capital_day_start);
        let last_price = view.as_ref().and_then(|v| v.book.as_ref().map(|b| b.bid));
        // The 24 h traded value, spread evenly over the candles of a day.
        let candles_per_day = Decimal::from(24 * 60 * 60 / self.interval.duration().as_secs());
        let avg_traded_value_per_interval = view
            .as_ref()
            .and_then(|v| v.volume.last_24h)
            .zip(last_price)
            .map(|(volume, price)| volume * price / candles_per_day);
        crate::control::consequence::ConsequenceFigures {
            quote_asset: self.quote_asset.clone(),
            allocation: capital,
            capital,
            capital_day_start: summary.capital_day_start,
            peak_equity: summary.peak_equity,
            loss_today: (-summary.result_today).max(Decimal::ZERO),
            drawdown_now: (summary.peak_equity - summary.equity).max(Decimal::ZERO),
            entries_today: summary.entries_today,
            last_price,
            avg_traded_value_per_interval,
            interval: self.interval,
            risk_per_trade_pct: limits.risk_per_trade,
            position_value_cap_pct: limits.position_value_cap,
            daily_loss_pct: limits.instance_daily_loss,
            drawdown_pct: limits.instance_drawdown,
        }
    }

    fn profiles_dir(&self) -> Option<std::path::PathBuf> {
        Some(self.profiles_dir.clone())
    }

    fn settings_changed(&self, snapshot: &SettingsSnapshot) {
        if let Err(error) = self.owned.persist_settings(snapshot.clone()) {
            // The record file could not be written: readers still see the snapshot (in memory).
            tracing::warn!(%error, "cannot persist the settings snapshot");
        }
    }

    fn facts(
        &self,
        position: &crate::execution::position::PositionSnapshot,
        fold: &ControlFold,
    ) -> ControlFacts {
        use crate::policy::risk_state::HaltRule;
        let view = self.view();
        let halts = self.halts();
        let state = self.owned.snapshot().state;
        let drawdown = halts.iter().find(|h| h.rule == HaltRule::InstanceDrawdown);
        let daily = halts.iter().find(|h| h.rule == HaltRule::InstanceDailyLoss);
        let percent = |text: &str| text.parse().unwrap_or_default();
        ControlFacts {
            state,
            position_qty: position.position.as_ref().map_or_default(|p| p.quantity),
            min_quantity: view.as_ref().map_or_default(|v| v.rules.min_order_size),
            position_closed_at: None,
            flatten_in_progress: fold.kill.as_ref().is_some_and(|k| k.flatten_in_progress()),
            close_in_progress: false,
            resting_entry_orders: position.entry_orders.clone(),
            best_bid: view.as_ref().and_then(|v| v.book.as_ref().map(|b| b.bid)),
            current_stop: position.position.as_ref().map(|p| p.stop_price),
            price_increment: view.as_ref().map_or_default(|v| v.rules.price_increment),
            cycle_running: self.cycle_gate.is_running() || self.recovery_gate.is_closed(),
            // Halted with no policy halt: the trail could not be written.
            audit_halt_active: state == InstanceState::Halted && halts.is_empty(),
            daily_halt_active: daily.is_some(),
            daily_halt: daily.map(|h| DailyHaltFacts {
                measured: h.measured.clone(),
                limit: h.limit.clone(),
                resets: "automatic at the next daily reset (00:00 universal time)".to_owned(),
            }),
            drawdown_halt_active: drawdown.is_some(),
            drawdown_measured: drawdown.map_or_default(|h| percent(&h.measured)),
            drawdown_limit: drawdown.map_or_default(|h| percent(&h.limit)),
            ai_spend_halt: self.ai_spend_halt_facts(),
            unreconciled_halt: halts
                .iter()
                .any(|h| matches!(h.rule, HaltRule::Unreconciled { .. })),
        }
    }

    fn values(
        &self,
        position: &crate::execution::position::PositionSnapshot,
    ) -> crate::audit::record::ActionValues {
        crate::audit::record::ActionValues {
            state: self.owned.snapshot().state,
            position_qty: Some(position.position.as_ref().map_or_default(|p| p.quantity)),
            stop: position.position.as_ref().map(|p| p.stop_price),
            peak: Some(
                self.risk
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .peak_equity,
            ),
            threshold: "not recorded here".to_owned(),
        }
    }

    fn status(
        &self,
        position: &crate::execution::position::PositionSnapshot,
        fold: &ControlFold,
    ) -> ControlStatus {
        use crate::control::fold::FlattenState;
        ControlStatus {
            state: self.owned.snapshot().state,
            kill: fold
                .kill
                .as_ref()
                .map(|k| crate::control::request::KillStatus {
                    choice: k.choice,
                    origin: k.origin.clone(),
                    at: k.at,
                    flatten: match &k.flatten {
                        None => "none: the positions were kept".to_owned(),
                        Some(FlattenState::Confirmed { .. }) => "confirmed".to_owned(),
                        Some(other) => format!("unconfirmed: {other:?}"),
                    },
                    residual: match &k.flatten {
                        Some(FlattenState::Confirmed { residual }) => *residual,
                        _ => None,
                    },
                }),
            position_qty: position.position.as_ref().map(|p| p.quantity),
            open_orders: position.entry_orders.clone(),
            halts: self
                .halts()
                .into_iter()
                .map(|h| crate::control::request::HaltStatus {
                    rule: format!("{:?}", h.rule),
                    measured: Some(h.measured),
                    limit: Some(h.limit),
                })
                .collect(),
        }
    }

    fn resumed_values(
        &self,
        position: &crate::execution::position::PositionSnapshot,
        _fold: &ControlFold,
        peak: crate::control::request::PeakFlag,
    ) -> crate::audit::record::ActionValues {
        use crate::policy::risk_state::HaltRule;
        let mut values = self.values(position);
        let daily = self
            .halts()
            .iter()
            .any(|h| h.rule == HaltRule::InstanceDailyLoss);
        values.state = if daily {
            InstanceState::Halted
        } else {
            InstanceState::Running
        };
        if peak == crate::control::request::PeakFlag::ResetPeak {
            values.peak = Some(
                self.risk
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .summary()
                    .equity,
            );
        }
        values
    }

    fn resume_ai_spend(&self) {
        if let Some(resumes) = self.ai_spend_resumes.get() {
            let _ = resumes.send(());
        }
    }

    fn position_differences(
        &self,
        held: Option<(rust_decimal::Decimal, rust_decimal::Decimal)>,
    ) -> Vec<String> {
        let Ok(Some(records)) = audit::paper_account_file::rebuild_from_trail(&self.trail_path)
        else {
            return Vec::new();
        };
        let increment = self
            .view()
            .map_or_else(Default::default, |view| view.rules.quantity_increment);
        crate::recovery::reconcile::position_differences(
            crate::recovery::reconcile::recorded_position(records.position.as_ref()),
            held,
            increment,
        )
        .into_iter()
        .map(|d| format!("{}: records {}, venue {}", d.field, d.records, d.venue))
        .collect()
    }

    fn reconcile_problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if let Some(dir) = self.trail_path.parent()
            && let Err(error) = crate::audit::risk_state_file::read(dir)
        {
            problems.push(format!(
                "reading the risk state failed on risk_state.json: {error}"
            ));
        }
        let id = self.owned.snapshot().id;
        if let Some(found) = verify_chain(&id, &self.trail_path, &self.checkpoint) {
            problems.push(found.what_happened());
        }
        problems
    }

    fn clear_unreconciled(&self) -> bool {
        let now = self.clock.now();
        let (cleared, rest, state) = {
            let mut risk = self.risk.lock().unwrap_or_else(|e| e.into_inner());
            let cleared = risk.clear_unreconciled(now).is_some();
            if cleared && let Some(dir) = self.trail_path.parent() {
                let _ = crate::audit::risk_state_file::write(dir, &risk);
            }
            (cleared, risk.is_halted(), risk.clone())
        };
        drop(state);
        if cleared && !rest && self.owned.snapshot().state == InstanceState::Halted {
            self.transition(
                InstanceState::Running,
                "reconciled: the Operator's reconciliation found the state consistent",
            );
        }
        cleared
    }

    fn resume_drawdown(&self, peak: crate::control::request::PeakFlag) {
        use crate::control::request::PeakFlag;
        use crate::policy::risk_state::PeakChoice;
        let choice = match peak {
            PeakFlag::ResetPeak => PeakChoice::Reset,
            PeakFlag::KeepPeak => PeakChoice::Keep,
        };
        if let Some(resumes) = self.resumes.get() {
            let _ = resumes.send(choice);
        }
    }

    fn evaluation_input(
        &self,
        action: crate::policy::input::Action,
        phase: crate::policy::input::Phase,
        cycle_id: uuid::Uuid,
    ) -> crate::policy::input::EvaluationInput {
        let view = self.view();
        crate::policy::input::EvaluationInput {
            cycle_id,
            phase,
            evaluated_at: self.clock.now(),
            action,
            limits: self.limits(),
            rules: view
                .as_ref()
                .map(audit::policy_inputs::exchange_rules_of)
                .unwrap_or_else(|| crate::policy::input::ExchangeRules {
                    min_quantity: rust_decimal::Decimal::ZERO,
                    quantity_increment: rust_decimal::Decimal::ZERO,
                    min_order_value: rust_decimal::Decimal::ZERO,
                    taker_fee: rust_decimal::Decimal::ZERO,
                }),
            health: crate::policy::input::HealthInputs {
                best_bid: view.and_then(|v| v.book.map(|b| b.bid)),
                ..Default::default()
            },
            risk: self.risk.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            interval: self.interval,
        }
    }

    fn transition(&self, to: InstanceState, reason: &str) {
        if let Err(error) = transition(&self.owned, &self.oplog, to, reason) {
            eprint!("{}", error.render());
        }
    }

    fn request_cycle(&self) -> bool {
        self.cycle_requests
            .get()
            .is_some_and(|requests| requests.send(()).is_ok())
    }

    fn trail_unwritable(&self, error: &TrailError) {
        halt(&self.owned, &self.oplog, error);
    }
}

/// How to end the sidecar writer, and its task.
type AvailabilityWriter = (oneshot::Sender<()>, JoinHandle<()>);

/// Write the sidecar at every change the gateway publishes. A write that fails is logged and
/// nothing else: it never touches a cycle.
fn spawn_availability_writer(
    mut changes: tokio::sync::watch::Receiver<Option<crate::gateway::availability::AiAvailability>>,
    records_dir: std::path::PathBuf,
    oplog: &Oplog,
) -> AvailabilityWriter {
    use tracing::instrument::WithSubscriber as _;
    let (end, mut ended) = oneshot::channel();
    let task = async move {
        let write = |state: Option<crate::gateway::availability::AiAvailability>| {
            if let Some(state) = state
                && let Err(error) = audit::ai_availability_file::write(&records_dir, &state)
            {
                tracing::warn!(cause = %error, "the AI availability notice could not be written");
            }
        };
        loop {
            tokio::select! {
                biased;
                changed = changes.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let state = changes.borrow_and_update().clone();
                    write(state);
                }
                _ = &mut ended => break,
            }
        }
    };
    (end, tokio::spawn(task.with_subscriber(oplog.dispatch())))
}

/// Ticks the market driver may queue for the execution task before it waits.
const TICK_BUFFER: usize = 1024;

/// How often old bid/ask observations are compacted while the Instance runs (FR-032).
pub const COMPACTION_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Compact at once and then every [`COMPACTION_EVERY`], on the injected clock's time. Compaction
/// reads and writes the market store only; it never opens the trail (FR-032). A failure is
/// logged and tried again at the next run.
fn spawn_retention(
    market_dir: std::path::PathBuf,
    interval: crate::domain::interval::Interval,
    clock: Arc<dyn Clock>,
    oplog: &Oplog,
) -> JoinHandle<()> {
    use tracing::instrument::WithSubscriber as _;
    let task = async move {
        let mut every = tokio::time::interval(COMPACTION_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            let (dir, now) = (market_dir.clone(), clock.now());
            let done =
                tokio::task::spawn_blocking(move || audit::retention::compact(&dir, now, interval))
                    .await;
            match done {
                Ok(Ok(done)) => tracing::info!(
                    days_compacted = done.days_compacted,
                    cutoff = %crate::clock::format_rfc3339(done.cutoff),
                    "compaction complete"
                ),
                Ok(Err(error)) => tracing::warn!(
                    path = %market_dir.display(),
                    cause = %error,
                    "storage warning: old bid/ask observations could not be compacted; \
                     they stay as they are and compaction is tried again in 24 hours"
                ),
                Err(_) => {}
            }
        }
    };
    tokio::spawn(task.with_subscriber(oplog.dispatch()))
}

/// Why the market could not be loaded, in the words recorded as the Failed reason.
fn load_failure_reason(failure: &StartError) -> String {
    match failure.stage {
        Stage::Rules => format!("cannot load trading rules: {}", failure.error.message),
        Stage::History if failure.error.message.starts_with("market history") => {
            failure.error.message.clone()
        }
        Stage::History => format!(
            "market history could not be loaded: {}",
            failure.error.message
        ),
    }
}

fn bind(port: u16) -> Result<(StdListener, SocketAddr), AppError> {
    let failed = |e: std::io::Error| {
        AppError::runtime(
            format!("cannot listen on 127.0.0.1:{port}: {e}"),
            "no Instance was started",
            "choose another --port, or omit it to use a free port",
        )
    };
    let listener = StdListener::bind(("127.0.0.1", port)).map_err(failed)?;
    listener.set_nonblocking(true).map_err(failed)?;
    let address = listener.local_addr().map_err(failed)?;
    Ok((listener, address))
}

type Serving = (oneshot::Sender<()>, JoinHandle<std::io::Result<()>>);

#[allow(clippy::too_many_arguments)]
fn serve(
    owned: &OwnedInstance,
    listener: StdListener,
    fault: Option<&str>,
    market: SharedMarket,
    audit: SharedAudit,
    records_dir: std::path::PathBuf,
    clock: Arc<dyn Clock>,
    activity: ActivityLog,
    desk: DeskHandle,
    control: dashboard::control::ControlRoutes,
    alerts: Option<AlertsHandle>,
) -> Result<Serving, String> {
    if let Some(cause) = fault {
        return Err(cause.to_owned());
    }
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let listener = tokio::net::TcpListener::from_std(listener).map_err(|e| e.to_string())?;
    let (source, _refresher) = dashboard::source::live_with_desk(
        owned.shared(),
        market,
        audit,
        records_dir,
        clock,
        activity,
        Some(desk),
    );
    let guard = Guard::new(port, SessionSecret::generate(&OsSecretSource));
    let app = dashboard::router_with_alerts(source, guard, Some(control), alerts);
    let (tx, rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await
    });
    Ok((tx, server))
}

/// Start the alert evaluator of this Instance (feature 013, FR-004: it is handed read-only
/// views and nothing that can place an order, stop, halt or decide an approval).
fn spawn_alert_evaluator(
    store: Arc<AccountStore>,
    deps: &Deps,
    config: &ResolvedConfig,
    instance_id: crate::ids::InstanceId,
    risk: Option<crate::execution::task::RiskStateHandle>,
    health: Arc<HealthCollector>,
    siblings: crate::recovery::siblings::StoppedSiblings,
) -> (tokio::sync::watch::Sender<bool>, JoinHandle<()>) {
    let trail = deps.paths.trail_file(&instance_id);
    let mode = config.mode.value;
    let pair = config.pair.value.to_string();
    let label = serde_json::json!({
        "name": instance_id.to_string(),
        "mode": mode.to_string(),
        "pair": pair,
    });
    let market_file = deps.paths.market_file(&instance_id);
    let clock = Arc::clone(&deps.clock);
    // The monotonic reading at which the market data was first seen stale, while it stays stale.
    let stale_since: std::sync::Mutex<Option<Duration>> = std::sync::Mutex::new(None);
    let provider: SnapshotProvider = Arc::new(move || {
        let mut snapshot = SourceSnapshot::new(instance_id, pair.clone(), Some(label.clone()));
        let now = clock.monotonic();
        let stale = crate::market::snapshot::read(&market_file)
            .ok()
            .flatten()
            .is_some_and(|view| {
                clock.now() - view.written_at > crate::store::MARKET_CURRENT_WITHIN
            });
        let mut since = stale_since.lock().unwrap_or_else(|e| e.into_inner());
        *since = stale.then(|| since.unwrap_or(now));
        if let Some(since) = *since {
            snapshot
                .stale_data
                .push(crate::alerts::sources::StaleReading {
                    kind: "market".to_owned(),
                    stale_for: now.saturating_sub(since),
                });
        }
        drop(since);
        snapshot.set_health(&health.report());
        match siblings.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(stopped) => snapshot.stopped_unexpectedly.clone_from(stopped),
            None => snapshot.siblings_scanned = false,
        }
        if let Ok(fold) = crate::approval::fold::fold_trail(&trail, mode) {
            snapshot = snapshot.with_approvals(&fold);
        }
        if let Ok(fold) = crate::control::fold::fold_trail(&trail) {
            snapshot = snapshot.with_control(&fold);
        }
        if let Some(risk) = &risk {
            let state = risk.lock().unwrap_or_else(|e| e.into_inner());
            snapshot = snapshot.with_risk_state(&state);
        }
        snapshot
    });
    let others = crate::store::Store::new(deps.paths.clone(), Arc::clone(&deps.clock));
    let others_running: crate::alerts::evaluator::OthersRunning = Arc::new(move || {
        others.list().is_ok_and(|listing| {
            listing.records.iter().any(|r| {
                r.id != instance_id
                    && matches!(
                        r.state,
                        InstanceState::Starting | InstanceState::Running | InstanceState::Halted
                    )
            })
        })
    });
    let evaluator = AlertEvaluator::new(
        store,
        Arc::clone(&deps.clock),
        Arc::clone(&deps.ids),
        instance_id,
        provider,
    )
    .with_others_running(others_running);
    let (end, shutdown) = tokio::sync::watch::channel(false);
    (end, tokio::spawn(evaluator.run(shutdown)))
}

/// Start the notification sender candidate of this Instance (feature 013, FR-037): one process of
/// the data directory holds the sender lock and delivers; the others retry the lock. It reads the
/// destination again at every tick and holds no handle on the decision path (FR-017).
fn spawn_notification_sender(
    store: Arc<AccountStore>,
    deps: &Deps,
    instance_id: crate::ids::InstanceId,
    address: SocketAddr,
    health: Arc<HealthCollector>,
) -> (tokio::sync::watch::Sender<bool>, JoinHandle<()>) {
    let sender = crate::notify::sender::Sender::new(
        store,
        Arc::clone(&deps.clock),
        Arc::clone(&deps.ids),
        instance_id,
        Arc::new(crate::notify::destination::SecretChannelSource::new(
            deps.paths.clone(),
        )),
        deps.paths.clone(),
        format!("http://{address}"),
    )
    .with_health_source(Arc::new(move || health.measure()));
    let (end, shutdown) = tokio::sync::watch::channel(false);
    (end, tokio::spawn(sender.run(shutdown)))
}

fn register_signals() -> Option<(Signal, Signal)> {
    let int = signal(SignalKind::interrupt()).ok()?;
    let term = signal(SignalKind::terminate()).ok()?;
    Some((int, term))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FixedClock;
    use crate::domain::interval::Interval;
    use crate::exchange::fake::{Call, FakeExchange};
    use crate::exchange::{ExchangeError, FeeSchedule, FeeSource, TradingRules};
    use crate::ids::SequenceIdGenerator;
    use crate::store::read_record;
    use rust_decimal::Decimal;
    use time::macros::datetime;

    fn deps(home: &std::path::Path) -> Deps {
        Deps {
            paths: Paths::from_home(home),
            clock: Arc::new(FixedClock::new(datetime!(2026-12-20 12:00:00 UTC))),
            ids: Arc::new(SequenceIdGenerator::new()),
            startup_pause: None,
            market_load_timeout: MARKET_LOAD_TIMEOUT,
            agents: None,
        }
    }

    fn config() -> ResolvedConfig {
        ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1)
    }

    fn exchange(deps: &Deps) -> Arc<FakeExchange> {
        let pair: Pair = "BTC/USDT".parse().unwrap();
        let fake = FakeExchange::new(Arc::clone(&deps.clock));
        fake.add_pair(&pair, true);
        fake.add_pair(&"BTC/USDC".parse().unwrap(), true);
        fake.add_pair(&"XYZ/USDT".parse().unwrap(), false);
        fake.set_rules(TradingRules {
            pair,
            price_increment: Decimal::new(1, 2),
            quantity_increment: Decimal::new(1, 5),
            min_order_size: Decimal::new(1, 5),
            max_order_size: Decimal::from(9000),
            min_order_value: Decimal::from(5),
            fees: FeeSchedule {
                maker: Decimal::new(1, 3),
                taker: Decimal::new(1, 3),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: deps.clock.now(),
        });
        Arc::new(fake)
    }

    fn only_record(deps: &Deps) -> (std::path::PathBuf, Record) {
        let mut files: Vec<_> = std::fs::read_dir(deps.paths.instances_dir())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter(|p| !p.to_string_lossy().ends_with(".market.json"))
            .filter(|p| !p.to_string_lossy().ends_with(".checkpoint.json"))
            .collect();
        assert_eq!(files.len(), 1);
        let path = files.remove(0);
        let record = read_record(&path).unwrap();
        (path, record)
    }

    #[tokio::test]
    async fn fault_after_record_exists_ends_failed_and_releases_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let err = start(
            &deps,
            exchange(&deps),
            &config(),
            Some("serve setup failed"),
        )
        .await
        .err()
        .expect("start must fail");
        assert_eq!(err.exit_code(), 1);
        assert!(err.render().contains("cannot start: serve setup failed"));

        let (_, record) = only_record(&deps);
        assert_eq!(record.state, InstanceState::Failed);
        assert_eq!(record.state_reason, "cannot start: serve setup failed");
        let states: Vec<_> = record.transitions.iter().map(|t| (t.from, t.to)).collect();
        assert_eq!(
            states,
            vec![
                (None, InstanceState::Starting),
                (Some(InstanceState::Starting), InstanceState::Failed),
            ]
        );
        assert!(record.stopped_at.is_some());
        assert!(record.dashboard_address.is_none());

        let lock = std::fs::File::open(deps.paths.lock_file(&record.id)).unwrap();
        assert!(lock.try_lock().is_ok(), "lock must be released");
    }

    #[tokio::test]
    async fn bind_failure_creates_no_record() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let taken = StdListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let mut config = config();
        config.port = Some(crate::config::Sourced::new(
            crate::config::DashboardPort::from_integer(i64::from(port.max(1024))).unwrap(),
            crate::config::Source::CommandLine,
        ));
        if port >= 1024 {
            let err = start(&deps, exchange(&deps), &config, None)
                .await
                .err()
                .expect("must fail");
            assert_eq!(err.exit_code(), 1);
            assert!(!deps.paths.instances_dir().exists());
        }
    }

    #[tokio::test]
    async fn start_runs_then_stop_releases_port_and_records_stopped() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let started = start(&deps, exchange(&deps), &config(), None)
            .await
            .unwrap();
        let addr = started.address();
        assert!(addr.ip().is_loopback());
        assert_eq!(started.snapshot().state, InstanceState::Running);
        let (_, on_disk) = only_record(&deps);
        assert_eq!(on_disk.state, InstanceState::Running);
        assert_eq!(on_disk.state_reason, "startup complete");

        let final_record = started.stop(StopCause::Signal).await.unwrap();
        assert_eq!(final_record.state, InstanceState::Stopped);
        assert_eq!(final_record.state_reason, "stopped by signal");
        assert!(std::net::TcpStream::connect(addr).is_err(), "port released");
    }

    fn no_record(deps: &Deps) -> bool {
        !deps.paths.instances_dir().exists()
            || std::fs::read_dir(deps.paths.instances_dir())
                .unwrap()
                .next()
                .is_none()
    }

    #[test]
    fn the_market_snapshot_is_not_listed_as_a_record() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        crate::paths::create_private_dir_all(&deps.paths.instances_dir()).unwrap();
        std::fs::write(
            deps.paths
                .instances_dir()
                .join("0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.market.json"),
            "{}",
        )
        .unwrap();
        let store = crate::store::Store::new(deps.paths.clone(), Arc::clone(&deps.clock));
        let listing = store.list().unwrap();
        assert!(listing.records.is_empty() && listing.errors.is_empty());
    }

    #[tokio::test]
    async fn rejections_before_the_record_leave_nothing_behind() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());

        let mut unlisted = config();
        unlisted.pair.value = "BTC/USDX".parse().unwrap();
        let err = start(&deps, exchange(&deps), &unlisted, None)
            .await
            .err()
            .unwrap();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.render()
                .contains("pair BTC/USDX is not listed on the exchange")
        );
        assert!(
            err.render()
                .contains("did you mean one of: BTC/USDC, BTC/USDT")
        );

        let mut halted = config();
        halted.pair.value = "XYZ/USDT".parse().unwrap();
        let err = start(&deps, exchange(&deps), &halted, None)
            .await
            .err()
            .unwrap();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.render()
                .contains("pair XYZ/USDT is listed but not tradable on spot")
        );

        let fake = FakeExchange::new(Arc::clone(&deps.clock)).with_intervals([Interval::M5]);
        let err = start(&deps, Arc::new(fake), &config(), None)
            .await
            .err()
            .unwrap();
        assert_eq!(err.exit_code(), 2);
        assert!(err.render().contains("fix: use one of 5m"));

        let down = exchange(&deps);
        down.inject_error(
            Call::ListPairs,
            ExchangeError::unreachable("connection timed out"),
            1,
        );
        let err = start(&deps, down, &config(), None).await.err().unwrap();
        assert_eq!(err.exit_code(), 1);
        assert!(
            err.render()
                .contains("cannot reach the exchange (binance): connection timed out")
        );

        assert!(no_record(&deps));
    }

    #[tokio::test]
    async fn rules_that_cannot_be_loaded_end_the_record_failed() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let fake = exchange(&deps);
        fake.inject_error(
            Call::TradingRules,
            ExchangeError::unreachable("timed out"),
            1,
        );
        let err = start(&deps, fake, &config(), None).await.err().unwrap();
        assert_eq!(err.exit_code(), 1);
        let (_, record) = only_record(&deps);
        assert_eq!(record.state, InstanceState::Failed);
        assert_eq!(record.state_reason, "cannot load trading rules: timed out");
        assert!(record.dashboard_address.is_none());
    }

    #[tokio::test]
    async fn a_started_instance_writes_its_market_snapshot_and_stop_ends_the_driver() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let started = start(&deps, exchange(&deps), &config(), None)
            .await
            .unwrap();
        let id = started.snapshot().id;
        let view = crate::market::snapshot::read(&deps.paths.market_file(&id))
            .unwrap()
            .expect("snapshot written before Running");
        assert_eq!(view.pair.to_string(), "BTC/USDT");
        assert_eq!(
            started.market_view().rules.min_order_value,
            Decimal::from(5)
        );
        started.stop(StopCause::Signal).await.unwrap();
    }

    fn deps_with_pause(home: &std::path::Path, pause: std::time::Duration) -> Deps {
        Deps {
            startup_pause: Some(pause),
            ..deps(home)
        }
    }

    #[tokio::test]
    async fn stop_requested_while_starting_ends_stopped_and_cleans_up() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps_with_pause(home.path(), std::time::Duration::from_millis(600));
        let paths = deps.paths.clone();
        let (config, deps) = (config(), Arc::new(deps));
        let run = {
            let deps = Arc::clone(&deps);
            tokio::spawn(async move { start(&deps, exchange(&deps), &config, None).await })
        };
        // The record appears as soon as the Instance is Starting; ask it to stop right then.
        let id = loop {
            if let Ok(dir) = std::fs::read_dir(paths.instances_dir()) {
                let found = dir.filter_map(Result::ok).find_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    name.strip_suffix(".json").and_then(|s| s.parse().ok())
                });
                if let Some(id) = found {
                    break id;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        crate::paths::create_new_private_file(&paths.stop_file(&id)).unwrap();

        let mut started = run.await.unwrap().unwrap();
        assert_eq!(started.snapshot().state, InstanceState::Starting);
        let addr = started.address();
        assert_eq!(started.wait_for_stop().await, StopCause::Operator);
        let record = started.stop(StopCause::Operator).await.unwrap();
        assert_eq!(record.state, InstanceState::Stopped);
        assert_eq!(record.state_reason, "stopped by operator");
        assert!(record.stopped_at.is_some());
        let path: Vec<_> = record.transitions.iter().map(|t| t.to).collect();
        assert_eq!(
            path,
            [
                InstanceState::Starting,
                InstanceState::Stopping,
                InstanceState::Stopped
            ]
        );
        assert!(std::net::TcpStream::connect(addr).is_err(), "port released");
        assert!(!paths.stop_file(&id).exists(), "stop marker removed");
        let lock = std::fs::File::open(paths.lock_file(&id)).unwrap();
        assert!(lock.try_lock().is_ok(), "lock released");
        let on_disk = only_record(&deps).1;
        assert_eq!(on_disk.state, InstanceState::Stopped);
    }

    #[tokio::test]
    async fn stop_marker_while_running_is_noticed_and_removed() {
        let home = tempfile::tempdir().unwrap();
        let deps = deps(home.path());
        let mut started = start(&deps, exchange(&deps), &config(), None)
            .await
            .unwrap();
        let id = started.snapshot().id;
        crate::paths::create_new_private_file(&deps.paths.stop_file(&id)).unwrap();
        let cause =
            tokio::time::timeout(std::time::Duration::from_secs(3), started.wait_for_stop())
                .await
                .expect("marker noticed within a few polls");
        assert_eq!(cause, StopCause::Operator);
        let record = started.stop(cause).await.unwrap();
        assert_eq!(record.state_reason, "stopped by operator");
        let path: Vec<_> = record.transitions.iter().map(|t| t.to).collect();
        assert_eq!(
            path,
            [
                InstanceState::Starting,
                InstanceState::Running,
                InstanceState::Stopping,
                InstanceState::Stopped
            ]
        );
        assert!(!deps.paths.stop_file(&id).exists());
    }
}
