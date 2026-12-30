//! `ExecutionTask`: the only file in this module that performs I/O (contracts/execution.md).
//!
//! One tokio task owns the account, the venue, and the position. It receives market ticks, candle
//! closes, commands from the cycle runner, and a 60 s supervision tick on ordered channels, so
//! "fills before window cancel" and "time exit before the cycle reads the position" are facts of
//! message order (research E3). Every order operation is recorded before it takes effect
//! (Constitution II): `order_request` → venue → `order_update`/`fill` → account and position →
//! sidecars. This file holds the shell and the generic effect application; the rules that decide
//! which orders to place or cancel arrive with the stories.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rust_decimal::Decimal;
use serde::Serialize;
use serde::de::DeserializeOwned;
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::account::PaperAccount;
use super::client_id::ClientOrderId;
use super::executor::{
    DiscardReason, Effect, EntryPlan, ExecContext, ExecutableAction, FreshIds, RefuseReason,
    Rejection, SystemRuleKind, decide,
};
use super::fill_model::{Observation, volume_cursor};
use super::monitor::{
    MonitorContext, MonitorEffect, MonitorState, ProtectionFound, on_close, on_supervise, on_tick,
};
use super::order::{Fill, FillDraft, Liquidity, Order, OrderPurpose, OrderStatus, Origin, Side};
use super::paper::{CancelOutcome, FaultPlan, PaperVenue, PlaceOutcome, RuleViolation, conforms};
use super::position::{ExitType, Position, PositionSnapshot, PositionView, RecordRef};
use super::{Costs, ExecutionConfig};
use crate::audit::execution_entry::{
    AccountOpened, ActionDiscarded, ActionRefused, DecisionOrigin, ExecOrigin, ExecutionEntry,
    ExecutionEvent, FillEvent, FillRecord, MonitoringStopped, OrderOperation, OrderRecord,
    OrderRequest, OrderUpdate, PositionChangeWhy, PositionChanged, PositionClosed, PositionOpened,
    PositionRecord, ProtectionCorrected, ProtectionRestored,
};
use crate::audit::paper_account_file::{self, PaperAccountFile, TRAIL_UNWRITABLE_UNPROTECTED};
use crate::audit::record::StrategyChoice;
use crate::audit::risk_state_file;
use crate::audit::trail::{TrailError, TrailWriter};
use crate::clock::Clock;
use crate::dashboard::activity::{ActivityKind, ActivitySink};
use crate::exchange::ExchangeAdapter;
use crate::exchange::types::{Candle, TradingRules};
use crate::ids::{IdGenerator, InstanceId};
use crate::market::MarketTick;
use crate::market::driver::CandleClose;
use crate::policy::input::Phase;
use crate::policy::risk_state::{InstanceRiskState, OpenPosition};

/// How often the task checks its own state without a market event (FR-018).
pub const SUPERVISION_INTERVAL: Duration = Duration::from_secs(60);

/// The placement window until a cycle's snapshot says otherwise: the RP-9 default (feature 011).
pub const DEFAULT_PLACEMENT_WINDOW: Duration = Duration::from_secs(60);

/// A protection-path append that failed is retried at most this many more times (spec FR-014).
pub const PROTECTION_APPEND_RETRIES: u32 = 2;

/// The Instance's trail writer, shared with the cycle runner: both append to one hash chain.
pub type SharedTrail = Arc<Mutex<TrailWriter>>;

/// The Instance Risk State. Execution becomes its writer for position and result fields with the
/// results story (spec FR-027); until then the task never writes it.
pub type RiskStateHandle = Arc<Mutex<InstanceRiskState>>;

/// Called once when a record cannot be written: moves the Instance to Halted (003).
pub type HaltFn = Arc<dyn Fn(&str) + Send + Sync>;

/// What the task tells the cycle runner to run.
#[derive(Debug, Clone)]
pub enum CycleTrigger {
    Scheduled(Box<CandleClose>),
    Event {
        bid: Decimal,
        reference: Decimal,
        at: OffsetDateTime,
    },
}

/// What happened to an action handed to [`ExecutionHandle::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionReport {
    /// The task has no rule for this action yet; nothing changed.
    Unsupported,
    /// The task has stopped.
    TaskStopped,
    /// The action was refused and the refusal recorded (FR-002); nothing changed.
    Refused(RefuseReason),
    /// The action was discarded and recorded without an order.
    Discarded {
        reason: DiscardReason,
        requested: Option<Decimal>,
        held: Option<Decimal>,
    },
    /// The entry order is on the books; `filled` when it filled at once.
    EntryPlaced { client_id: String, filled: bool },
    /// The venue rejected the entry; the rejection is recorded and the reservation released.
    EntryRejected(String),
    /// An order with this client id already exists; nothing changed.
    Duplicate(OrderStatus),
    /// The resting stop was replaced by a tighter one for the same quantity.
    StopTightened,
    /// An approved exit was sold at market; `closed` when it left no position.
    ExitFilled { client_id: String, closed: bool },
    /// The venue rejected the exit; the rejection is recorded and the position is as it was.
    ExitRejected(String),
    /// Every resting entry order was cancelled (feature 010); a filled part stays held.
    EntryCancelled { client_ids: Vec<String> },
    /// The stop and target are back in force for the quantity still held (feature 010).
    ProtectionRestored,
    /// A record could not be written or the rules are unknown; the Instance is halting or waiting.
    Failed(String),
}

enum Command {
    Execute(Box<ExecutableAction>, oneshot::Sender<ExecutionReport>),
    CycleStarted(Decimal),
    CycleEnded(Decimal),
    /// The strategy profile cycle `Uuid` ran under (feature 011, FR-026).
    CycleStrategy(Uuid, StrategyChoice),
    /// The placement window the running cycle's snapshot holds (feature 011, research R6).
    CyclePlacementWindow(Duration),
    Snapshot(oneshot::Sender<PositionSnapshot>),
    StopMonitoring(oneshot::Sender<()>),
    /// The Operator killed (`true`) or resumed (`false`) the Instance: while killed, no entry is
    /// placed (feature 010, research R1).
    SetKilled(bool, oneshot::Sender<()>),
    /// Append one flatten entry (`flatten_attempt`, `residual`) for the desk; `true` when written.
    RecordFlatten(Box<ExecutionEvent>, oneshot::Sender<bool>),
}

/// The cycle runner's and the instance loop's way in.
#[derive(Debug, Clone)]
pub struct ExecutionHandle {
    commands: mpsc::UnboundedSender<Command>,
    risk: RiskStateHandle,
}

impl ExecutionHandle {
    /// The Instance Risk State the Executor writes. The cycle runner reads its position and
    /// result fields from here (spec FR-027).
    pub fn risk(&self) -> &RiskStateHandle {
        &self.risk
    }

    pub async fn execute(&self, action: ExecutableAction) -> ExecutionReport {
        let (reply, answer) = oneshot::channel();
        if self
            .commands
            .send(Command::Execute(Box::new(action), reply))
            .is_err()
        {
            return ExecutionReport::TaskStopped;
        }
        answer.await.unwrap_or(ExecutionReport::TaskStopped)
    }

    /// A cycle started at best bid `bid`.
    pub fn cycle_started(&self, bid: Decimal) {
        let _ = self.commands.send(Command::CycleStarted(bid));
    }

    /// The cycle `cycle_id` ran under `choice`: the orders and trades it leads to carry it.
    /// Sent before the cycle's action, so the task has it when the action is executed.
    pub fn cycle_strategy(&self, cycle_id: Uuid, choice: StrategyChoice) {
        let _ = self.commands.send(Command::CycleStrategy(cycle_id, choice));
    }

    /// The placement window in force for the cycle now running, read from its settings snapshot
    /// (never from a pending change). Sent before the cycle's action: an entry placed from then on
    /// keeps this window, whatever is promoted while it is in flight (feature 011, research R6).
    pub fn cycle_placement_window(&self, window: Duration) {
        let _ = self.commands.send(Command::CyclePlacementWindow(window));
    }

    /// The cycle ended; `bid` is the best bid then.
    pub fn cycle_ended(&self, bid: Decimal) {
        let _ = self.commands.send(Command::CycleEnded(bid));
    }

    /// Flat when the task has stopped.
    pub async fn snapshot(&self) -> PositionSnapshot {
        let (reply, answer) = oneshot::channel();
        let flat = || PositionSnapshot {
            position: None,
            pending_entry: false,
            entry_orders: Vec::new(),
            cash_free: Decimal::ZERO,
        };
        if self.commands.send(Command::Snapshot(reply)).is_err() {
            return flat();
        }
        answer.await.unwrap_or_else(|_| flat())
    }

    /// Kill (`true`) or resume (`false`): while killed the Executor refuses every entry with
    /// [`RefuseReason::Killed`] before any order request is built. Returns once applied.
    pub async fn set_killed(&self, killed: bool) {
        let (reply, answer) = oneshot::channel();
        if self
            .commands
            .send(Command::SetKilled(killed, reply))
            .is_ok()
        {
            let _ = answer.await;
        }
    }

    /// Record a `flatten_attempt` or `residual` entry of the kill in force (feature 010). `false`
    /// when the entry could not be written or the task has stopped.
    pub async fn record_flatten(&self, event: ExecutionEvent) -> bool {
        let (reply, answer) = oneshot::channel();
        if self
            .commands
            .send(Command::RecordFlatten(Box::new(event), reply))
            .is_err()
        {
            return false;
        }
        answer.await.unwrap_or(false)
    }

    /// `actrader stop`: monitoring ends; a position stays with its stop and target (spec
    /// Clarification).
    pub async fn stop_monitoring(&self) {
        let (reply, answer) = oneshot::channel();
        if self.commands.send(Command::StopMonitoring(reply)).is_ok() {
            let _ = answer.await;
        }
    }
}

/// Starts the task. `faults` is [`FaultPlan::none`] in production.
#[allow(clippy::too_many_arguments)]
pub fn spawn<E: ExchangeAdapter>(
    cfg: ExecutionConfig,
    instance_id: InstanceId,
    trail: SharedTrail,
    risk: RiskStateHandle,
    adapter: Arc<E>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    faults: FaultPlan,
    halt: HaltFn,
    ticks: mpsc::Receiver<MarketTick>,
    closes_in: mpsc::UnboundedReceiver<CandleClose>,
    cycle_out: mpsc::UnboundedSender<CycleTrigger>,
) -> (ExecutionHandle, JoinHandle<()>) {
    spawn_observed(
        cfg,
        instance_id,
        trail,
        risk,
        adapter,
        clock,
        ids,
        faults,
        halt,
        ticks,
        closes_in,
        cycle_out,
        None,
    )
}

/// [`spawn`] with an observer told, after the fact, of fills and position changes for the
/// dashboard's feed. The observer never blocks, never fails and sends nothing to the task: an
/// order, its persistence and its protection are the same with or without it (feature 007, D7).
#[allow(clippy::too_many_arguments)]
pub fn spawn_observed<E: ExchangeAdapter>(
    cfg: ExecutionConfig,
    instance_id: InstanceId,
    trail: SharedTrail,
    risk: RiskStateHandle,
    adapter: Arc<E>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    faults: FaultPlan,
    halt: HaltFn,
    ticks: mpsc::Receiver<MarketTick>,
    closes_in: mpsc::UnboundedReceiver<CandleClose>,
    cycle_out: mpsc::UnboundedSender<CycleTrigger>,
    activity: Option<ActivitySink>,
) -> (ExecutionHandle, JoinHandle<()>) {
    let (commands, command_rx) = mpsc::unbounded_channel();
    let shared_risk = Arc::clone(&risk);
    let mut core = Core::new(cfg, instance_id, trail, risk, clock, ids, faults, halt);
    core.activity = activity;
    // The account is open (and `account_opened` on the trail) before `spawn` returns, so nothing
    // that reads the trail right after the Instance starts can see it without.
    core.start();
    let join = tokio::spawn(run(core, adapter, command_rx, ticks, closes_in, cycle_out));
    (
        ExecutionHandle {
            commands,
            risk: shared_risk,
        },
        join,
    )
}

async fn run<E: ExchangeAdapter>(
    mut core: Core,
    adapter: Arc<E>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut ticks: mpsc::Receiver<MarketTick>,
    mut closes_in: mpsc::UnboundedReceiver<CandleClose>,
    cycle_out: mpsc::UnboundedSender<CycleTrigger>,
) {
    core.refresh_rules(adapter.as_ref()).await;
    let mut supervise = tokio::time::interval(SUPERVISION_INTERVAL);
    supervise.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    supervise.tick().await;
    let (mut commands_open, mut ticks_open) = (true, true);
    loop {
        // Ticks come before closes: the driver queues a candle's `Closed` tick first, so the
        // close's fills are evaluated before the cycle runner sees the close.
        tokio::select! {
            biased;
            command = commands.recv(), if commands_open => match command {
                Some(command) => core.command(command, adapter.as_ref()).await,
                None => commands_open = false,
            },
            tick = ticks.recv(), if ticks_open => match tick {
                Some(tick) => core.on_tick(tick),
                None => ticks_open = false,
            },
            close = closes_in.recv() => match close {
                Some(close) => {
                    core.on_close(&close);
                    if cycle_out
                        .send(CycleTrigger::Scheduled(Box::new(close)))
                        .is_err()
                    {
                        break;
                    }
                }
                None => break,
            },
            _ = supervise.tick() => {
                core.refresh_rules_if_stale(adapter.as_ref()).await;
                core.check_trading(adapter.as_ref()).await;
                core.supervise();
            }
        }
        for trigger in core.triggers.drain(..) {
            let _ = cycle_out.send(trigger);
        }
    }
}

/// Why an effect did not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectError {
    /// The record could not be written; nothing was applied and the Instance is halting.
    Halted,
    /// Trading rules are not known yet.
    RulesUnavailable,
    /// The order is not one the venue holds, or the fill does not fit it.
    NotApplicable(String),
}

/// What `place_order` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceResult {
    Placed,
    Duplicate(OrderStatus),
    Rejected(RuleViolation),
}

/// How a first entry fill opens the position (data-model.md §4).
#[derive(Debug, Clone)]
pub struct OpenParams {
    pub position_id: Uuid,
    pub stop_price: Decimal,
    pub target_price: Option<Decimal>,
    pub time_exit_at: Option<OffsetDateTime>,
    pub decision_ref: Option<RecordRef>,
}

/// The state the task owns.
pub struct Core {
    cfg: ExecutionConfig,
    instance_id: InstanceId,
    trail: SharedTrail,
    risk: RiskStateHandle,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    halt: HaltFn,
    records_dir: Option<PathBuf>,
    rules: Option<TradingRules>,
    account: PaperAccount,
    venue: PaperVenue,
    position: Option<Position>,
    /// Orders whose outcome could not be recorded: looked up before anything else is done to them.
    unknown: BTreeSet<ClientOrderId>,
    interval: time::Duration,
    last_bid: Option<Decimal>,
    last_ask: Option<Decimal>,
    /// The forming Instance candle last seen: a new order's volume cursor starts from it.
    last_forming: Option<Candle>,
    monitor: MonitorState,
    /// What each resting entry opens when it first fills (data-model.md §4).
    plans: std::collections::BTreeMap<ClientOrderId, EntryPlan>,
    /// Event cycles the monitor asked for; the run loop hands them to the cycle runner.
    triggers: Vec<CycleTrigger>,
    last_event_cycle_at: Option<OffsetDateTime>,
    monitored: bool,
    unprotected_reason: Option<String>,
    trail_seq: u64,
    halted: bool,
    /// The Operator killed the Instance: entries are refused (feature 010).
    killed: bool,
    /// The profile of the latest cycle that reached the Executor (feature 011).
    cycle_strategy: Option<(Uuid, StrategyChoice)>,
    /// The profile of the latest entry placed; a position opened by it is stamped with it.
    entry_strategy: Option<StrategyChoice>,
    /// The profile each position was entered under, kept until the task stops.
    position_strategies: HashMap<Uuid, StrategyChoice>,
    /// The placement window of the latest cycle snapshot: what the next entry captures.
    placement_window: Duration,
    /// The window each resting entry captured when it was placed (research R6).
    entry_windows: std::collections::BTreeMap<ClientOrderId, Duration>,
    /// When the open position must have its protective stop confirmed, from the window its entry
    /// captured; cleared once the stop stands.
    protection_deadline: Option<(Uuid, OffsetDateTime)>,
    /// Operator and kill sales issued so far: each gets its own client order id.
    control_sequence: u32,
    /// Evaluations of the Operator or kill phases whose approval was used: one approval covers
    /// one order command (research R3).
    used_control_approvals: BTreeSet<String>,
    /// The pair stopped trading while a position was open; the Instance is halted for it.
    suspended: bool,
    /// `account_opened` is on the trail. It is written before the first execution entry, not at
    /// start, so an Instance that never trades leaves its trail exactly as it was (T025).
    account_recorded: bool,
    /// Told of fills and position changes after they are recorded; `None` tells no one.
    activity: Option<ActivitySink>,
}

impl Core {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: ExecutionConfig,
        instance_id: InstanceId,
        trail: SharedTrail,
        risk: RiskStateHandle,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        faults: FaultPlan,
        halt: HaltFn,
    ) -> Self {
        let records_dir = trail
            .lock()
            .ok()
            .and_then(|t| t.path().parent().map(PathBuf::from));
        let account = PaperAccount::new(cfg.pair.quote(), cfg.pair.base(), cfg.allocation);
        let event_move = cfg.event_move;
        let cfg_interval_secs =
            i64::try_from(cfg.interval.duration().as_secs()).unwrap_or(i64::MAX);
        Self {
            cfg,
            instance_id,
            trail,
            risk,
            clock,
            ids,
            halt,
            records_dir,
            rules: None,
            account,
            venue: PaperVenue::new(faults),
            position: None,
            unknown: BTreeSet::new(),
            interval: time::Duration::seconds(cfg_interval_secs),
            last_bid: None,
            last_ask: None,
            last_forming: None,
            monitor: MonitorState::new(event_move),
            plans: std::collections::BTreeMap::new(),
            triggers: Vec::new(),
            last_event_cycle_at: None,
            monitored: true,
            unprotected_reason: None,
            trail_seq: 0,
            halted: false,
            killed: false,
            cycle_strategy: None,
            entry_strategy: None,
            position_strategies: HashMap::new(),
            placement_window: DEFAULT_PLACEMENT_WINDOW,
            entry_windows: std::collections::BTreeMap::new(),
            protection_deadline: None,
            control_sequence: 0,
            used_control_approvals: BTreeSet::new(),
            suspended: false,
            account_recorded: false,
            activity: None,
        }
    }

    pub fn account(&self) -> &PaperAccount {
        &self.account
    }

    pub fn position(&self) -> Option<&Position> {
        self.position.as_ref()
    }

    pub fn venue(&self) -> &PaperVenue {
        &self.venue
    }

    pub fn is_halted(&self) -> bool {
        self.halted
    }

    pub fn unprotected_reason(&self) -> Option<&str> {
        self.unprotected_reason.as_deref()
    }

    pub fn set_rules(&mut self, rules: TradingRules) {
        self.rules = Some(rules);
    }

    pub fn costs(&self) -> Option<Costs> {
        self.rules.as_ref().map(|r| Costs {
            maker: r.fees.maker,
            taker: r.fees.taker,
            slippage: self.cfg.slippage,
        })
    }

    // -- start ------------------------------------------------------------------------------

    /// Resumes from the sidecar (rebuilt from the trail when missing) or opens a fresh account.
    /// Nothing is appended here: `account_opened` follows with the first execution entry.
    pub fn start(&mut self) {
        let (loaded, recorded) = match (&self.records_dir, self.trail.lock()) {
            (Some(dir), Ok(trail)) => {
                let trail_path = trail.path().to_path_buf();
                drop(trail);
                let recorded = paper_account_file::rebuild_from_trail(&trail_path)
                    .ok()
                    .flatten()
                    .is_some();
                let loaded = paper_account_file::load_or_rebuild(dir, &trail_path)
                    .ok()
                    .flatten();
                (loaded, recorded)
            }
            _ => (None, false),
        };
        self.account_recorded = recorded;
        if let Some(file) = loaded {
            let _ = self.restore(file);
        }
        self.write_sidecar();
    }

    /// Appends `account_opened` once, ahead of the first entry that needs an account on the trail.
    fn record_account_opened(&mut self, retries: u32) -> Result<(), EffectError> {
        let event = ExecutionEvent::AccountOpened(AccountOpened {
            quote_asset: self.account.quote_asset.clone(),
            base_asset: self.account.base_asset.clone(),
            allocation: self.cfg.allocation,
            slippage: self.cfg.slippage,
            event_move: self.cfg.event_move,
        });
        self.append(event, None, None, None, retries)
    }

    fn restore(&mut self, file: PaperAccountFile) -> bool {
        let Ok(account) = serde_json::from_value::<PaperAccount>(file.account) else {
            return false;
        };
        let position = match file.position {
            Some(value) => match serde_json::from_value::<Position>(value) {
                Ok(position) => Some(position),
                Err(_) => return false,
            },
            None => None,
        };
        let mut orders = Vec::new();
        for value in file.open_orders {
            match serde_json::from_value::<Order>(value) {
                Ok(order) => orders.push(order),
                Err(_) => return false,
            }
        }
        self.account = account;
        self.position = position;
        for order in orders {
            self.venue.restore(order);
        }
        self.last_event_cycle_at = file.last_event_cycle_at;
        self.monitored = file.monitored;
        self.unprotected_reason = file.unprotected_reason;
        self.trail_seq = file.trail_seq;
        true
    }

    pub async fn refresh_rules<E: ExchangeAdapter>(&mut self, adapter: &E) {
        match adapter.trading_rules(&self.cfg.pair).await {
            Ok(rules) => {
                let changed = self.rules.as_ref().is_some_and(|old| {
                    (
                        old.price_increment,
                        old.quantity_increment,
                        old.min_order_size,
                        old.max_order_size,
                        old.min_order_value,
                    ) != (
                        rules.price_increment,
                        rules.quantity_increment,
                        rules.min_order_size,
                        rules.max_order_size,
                        rules.min_order_value,
                    )
                });
                self.rules = Some(rules);
                if changed {
                    self.conform_after_rule_change();
                }
            }
            Err(error) => {
                tracing::warn!(%error, "cannot fetch the trading rules; keeping the last ones")
            }
        }
    }

    /// A pair that stopped trading with a position open halts the Instance with an
    /// action-required reason; stop and target stay resting and no exit is attempted until
    /// trading resumes (FR-025, EC-3.15).
    async fn check_trading<E: ExchangeAdapter>(&mut self, adapter: &E) {
        if !self.position.as_ref().is_some_and(Position::is_open) {
            self.suspended = false;
            return;
        }
        match adapter.pair_trading(&self.cfg.pair).await {
            Ok(false) if !self.suspended => {
                self.suspended = true;
                tracing::warn!(pair = %self.cfg.pair, "pair stopped trading with a position open; halting");
                (self.halt)(
                    "pair suspended while a position is open: the exchange reports the pair is \
                     no longer trading, so the simulated position cannot exit. Stop and target \
                     stay resting; action required: stop this Instance and review the open \
                     position once trading resumes",
                );
            }
            Ok(true) => self.suspended = false,
            _ => {}
        }
    }

    async fn refresh_rules_if_stale<E: ExchangeAdapter>(&mut self, adapter: &E) {
        let stale = self
            .rules
            .as_ref()
            .is_none_or(|rules| rules.stale(self.clock.now()));
        if stale {
            self.refresh_rules(adapter).await;
        }
    }

    // -- messages ---------------------------------------------------------------------------

    async fn command<E: ExchangeAdapter>(&mut self, command: Command, adapter: &E) {
        match command {
            Command::Execute(action, reply) => {
                let report = self.execute(*action, adapter).await;
                let _ = reply.send(report);
            }
            Command::CycleStarted(bid) => self.monitor.on_cycle_started(bid),
            Command::CycleStrategy(cycle_id, choice) => {
                self.cycle_strategy = Some((cycle_id, choice));
            }
            Command::CyclePlacementWindow(window) => self.placement_window = window,
            Command::CycleEnded(bid) => {
                self.last_bid.get_or_insert(bid);
                let open = self.position.as_ref().is_some_and(|p| p.is_open());
                if let Some(MonitorEffect::TriggerEventCycle { bid, reference }) =
                    self.monitor.on_cycle_ended(self.last_bid, open)
                {
                    self.trigger_event_cycle(bid, reference);
                }
            }
            Command::Snapshot(reply) => {
                let _ = reply.send(self.snapshot());
            }
            Command::StopMonitoring(reply) => {
                self.stop_monitoring();
                let _ = reply.send(());
            }
            Command::SetKilled(killed, reply) => {
                self.killed = killed;
                let _ = reply.send(());
            }
            Command::RecordFlatten(event, reply) => {
                let written = self.append(*event, None, None, None, 0).is_ok();
                let _ = reply.send(written);
            }
        }
    }

    fn on_tick(&mut self, tick: MarketTick) {
        self.enforce_placement_window();
        let observation = match tick {
            MarketTick::Book(book) => {
                self.last_bid = Some(book.bid);
                self.last_ask = Some(book.ask);
                Observation::Book {
                    bid: book.bid,
                    ask: book.ask,
                    at: book.received_at,
                }
            }
            MarketTick::Forming(candle) => {
                self.last_forming = Some(candle.clone());
                Observation::Forming { candle }
            }
            MarketTick::Closed(candle) => {
                self.last_forming = None;
                Observation::Closed { candle }
            }
            MarketTick::Stale { .. } => {
                self.monitor.stale = true;
                return;
            }
            MarketTick::Fresh => {
                self.monitor.stale = false;
                return;
            }
        };
        self.observe(&observation);
    }

    /// Runs the Position Monitor over one observation and applies what it decides, in order.
    fn observe(&mut self, observation: &Observation) {
        let Some(rules) = self.rules.clone() else {
            return;
        };
        let Some(costs) = self.costs() else { return };
        let position = self.position.clone();
        let context = MonitorContext {
            rules: &rules,
            costs,
            now: self.clock.now(),
            position: position.as_ref(),
            halted: self.loss_halt_active(),
        };
        let effects = match observation {
            Observation::Closed { candle } => {
                on_close(&mut self.monitor, &self.venue, candle, &context)
            }
            _ => on_tick(&mut self.monitor, &self.venue, observation, &context),
        };
        for effect in effects {
            match effect {
                MonitorEffect::ApplyFill { client_id, draft } => {
                    if let Err(error) = self.apply_entry_fill(&client_id, &draft) {
                        tracing::warn!(?error, "a resting entry fill was not applied");
                    }
                }
                MonitorEffect::SetVolumeCursor { client_id, cursor } => {
                    self.venue.set_last_seen_volume(&client_id, Some(cursor));
                }
                MonitorEffect::CloseEntryWindow { client_id } => {
                    self.close_entry_window(&client_id, "entry window closed");
                }
                MonitorEffect::CancelEntryForHalt { client_id } => {
                    tracing::warn!(%client_id, "a loss halt is in force; cancelling the entry remainder");
                    self.close_entry_window(&client_id, "loss halt");
                }
                MonitorEffect::CorrectProtection { found } => {
                    self.replace_protection(Some(found));
                }
                MonitorEffect::ApplyExit {
                    client_id,
                    draft,
                    exit_type,
                } => {
                    tracing::info!(%client_id, ?exit_type, "monitor filled a protective order");
                    self.apply_exit(&client_id, &draft, exit_type);
                }
                MonitorEffect::CancelOrder { client_id, reason } => {
                    tracing::info!(%client_id, reason, "monitor cancelled an order");
                    let _ = self.cancel_order(&client_id, reason, true);
                }
                MonitorEffect::TimeExit => self.time_exit(),
                MonitorEffect::TriggerEventCycle { bid, reference } => {
                    self.trigger_event_cycle(bid, reference);
                }
            }
        }
    }

    /// Queues one event cycle for the cycle runner and remembers when it was asked for (FR-023).
    /// Nothing is asked for once monitoring has stopped.
    fn trigger_event_cycle(&mut self, bid: Decimal, reference: Decimal) {
        if !self.monitored {
            self.monitor.cycle_running = false;
            return;
        }
        let at = self.clock.now();
        self.last_event_cycle_at = Some(at);
        self.write_sidecar();
        self.triggers
            .push(CycleTrigger::Event { bid, reference, at });
    }

    /// A candle close passes through the task before the cycle runner sees it, so a time exit due
    /// at this close is applied before the cycle reads the position (FR-018, research E3).
    fn on_close(&mut self, close: &CandleClose) {
        let due = self
            .position
            .as_ref()
            .filter(|position| position.is_open())
            .and_then(|position| position.time_exit_at)
            .is_some_and(|at| close.close_time >= at);
        if due {
            self.time_exit();
        }
    }

    /// Applies a stop or target fill; whatever it leaves is protected again, and a position that
    /// is gone cancels the one-cancels-other partner (FR-019, FR-024).
    fn apply_exit(&mut self, client_id: &ClientOrderId, draft: &FillDraft, exit_type: ExitType) {
        match self.apply_fill(client_id, draft, None) {
            Ok(_) => self.settle_after_exit(exit_type),
            Err(error) => tracing::warn!(?error, "a stop or target fill was not applied"),
        }
    }

    /// `Position.time_exit_at` has arrived: sells the whole position at the bid less slippage as
    /// taker and closes it with exit type `time`. Needs a bid; without one it waits for the next
    /// step (FR-018).
    fn time_exit(&mut self) {
        let Some(position) = self.position.clone().filter(Position::is_open) else {
            return;
        };
        tracing::info!(quantity = %position.quantity, "time exit is due; selling at the bid");
        let Ok(effects) = self.decide_system(SystemRuleKind::TimeExit, &position) else {
            return;
        };
        for effect in effects {
            let Effect::TimeExit { order, fill } = effect else {
                continue;
            };
            let client_id = order.client_id.clone();
            match self.place_order(*order, true) {
                Ok(PlaceResult::Placed) => {}
                Ok(PlaceResult::Rejected(_) | PlaceResult::Duplicate(_)) => {
                    // The next attempt gets a fresh client id.
                    if let Some(position) = self.position.as_mut() {
                        position.protection_generation += 1;
                    }
                    return;
                }
                Err(error) => {
                    tracing::error!(?error, "the time exit was not placed");
                    return;
                }
            }
            if self.apply_fill(&client_id, &fill, None).is_ok() {
                self.settle_after_exit(ExitType::Time);
            }
        }
    }

    /// At least every 60 s: the stop and target exist and cover exactly the position (FR-018).
    fn supervise(&mut self) {
        if self.halted {
            return;
        }
        if self.monitored
            && let (Some(rules), Some(costs)) = (self.rules.clone(), self.costs())
        {
            let position = self.position.clone();
            let context = MonitorContext {
                rules: &rules,
                costs,
                now: self.clock.now(),
                position: position.as_ref(),
                halted: self.loss_halt_active(),
            };
            let effects = on_supervise(&mut self.monitor, &self.venue, position.as_ref(), &context);
            for effect in effects {
                match effect {
                    MonitorEffect::CorrectProtection { found } => {
                        self.replace_protection(Some(found));
                    }
                    MonitorEffect::TimeExit => self.time_exit(),
                    _ => {}
                }
            }
        }
        self.enforce_placement_window();
        self.write_sidecar();
    }

    fn stop_monitoring(&mut self) {
        if !self.monitored {
            return;
        }
        self.monitored = false;
        if let Some(position) = self.position.clone().filter(Position::is_open) {
            let event = ExecutionEvent::MonitoringStopped(MonitoringStopped {
                quantity: position.quantity,
                stop_price: position.stop_price,
            });
            let _ = self.append(event, Some(position.position_id), None, None, 0);
        }
        self.write_sidecar();
    }

    pub fn snapshot(&self) -> PositionSnapshot {
        let position = self
            .position
            .as_ref()
            .filter(|p| p.is_open())
            .map(|p| PositionView {
                quantity: p.quantity,
                average_entry: p.average_entry,
                stop_price: p.stop_price,
                target_price: p.target_price,
                unrealized: self
                    .last_bid
                    .map_or(Decimal::ZERO, |bid| p.quantity * (bid - p.average_entry)),
            });
        PositionSnapshot {
            position,
            pending_entry: self.venue.open_orders().any(|o| o.side == Side::Buy),
            entry_orders: self
                .venue
                .open_orders()
                .filter(|o| o.purpose == OrderPurpose::Entry)
                .map(|o| o.order_id)
                .collect(),
            cash_free: self.account.cash_free,
        }
    }

    // -- recording --------------------------------------------------------------------------

    /// The profile an order or trade entry carries: the one its position was entered under, else
    /// the one of its own cycle, else the one of the latest entry; `trend_following@1` when none
    /// was told (FR-026).
    fn strategy_of(&mut self, entry: &ExecutionEntry) -> StrategyChoice {
        let own = entry.cycle_id.and_then(|cycle| {
            self.cycle_strategy
                .filter(|(id, _)| *id == cycle)
                .map(|(_, choice)| choice)
        });
        let placing = matches!(
            &entry.event,
            ExecutionEvent::OrderRequest(OrderRequest {
                operation: OrderOperation::Place,
                ..
            })
        );
        if placing && own.is_some() {
            self.entry_strategy = own;
        }
        let known = entry
            .position_id
            .and_then(|id| self.position_strategies.get(&id).copied());
        let choice = known.or(own).or(self.entry_strategy).unwrap_or_default();
        if let Some(id) = entry.position_id {
            self.position_strategies.entry(id).or_insert(choice);
        }
        choice
    }

    fn next_id(&self) -> InstanceId {
        self.ids.next_id()
    }

    /// Appends one `execution` entry, retrying a failed append `retries` more times. A failure
    /// halts the Instance (003) and nothing may be applied for it.
    fn append(
        &mut self,
        event: ExecutionEvent,
        position_id: Option<Uuid>,
        cycle_id: Option<Uuid>,
        origin: Option<ExecOrigin>,
        retries: u32,
    ) -> Result<(), EffectError> {
        if self.halted {
            return Err(EffectError::Halted);
        }
        let opens_account = matches!(event, ExecutionEvent::AccountOpened(_));
        if !self.account_recorded && !opens_account {
            self.record_account_opened(retries)?;
        }
        let mut entry =
            ExecutionEntry::new(self.next_id(), self.instance_id, self.clock.now(), event);
        entry.position_id = position_id;
        entry.cycle_id = cycle_id;
        entry.origin = origin;
        if matches!(
            &entry.event,
            ExecutionEvent::OrderRequest(OrderRequest {
                operation: OrderOperation::Place,
                ..
            }) | ExecutionEvent::PositionClosed(_)
        ) {
            entry.strategy = Some(self.strategy_of(&entry));
        }
        let mut attempts_left = retries;
        loop {
            let result = match self.trail.lock() {
                Ok(mut trail) => trail.append_execution(&entry),
                Err(_) => Err(TrailError::Rejected(
                    crate::audit::record::RecordError::new("trail", "the trail writer is poisoned"),
                )),
            };
            match result {
                Ok(appended) => {
                    self.trail_seq = appended.seq;
                    self.account_recorded |= opens_account;
                    return Ok(());
                }
                Err(_) if attempts_left > 0 => attempts_left -= 1,
                Err(error) => {
                    self.on_append_failed(&error, retries > 0);
                    return Err(EffectError::Halted);
                }
            }
        }
    }

    fn on_append_failed(&mut self, error: &TrailError, protection: bool) {
        self.halted = true;
        let reason = if protection {
            self.unprotected_reason = Some(TRAIL_UNWRITABLE_UNPROTECTED.to_owned());
            TRAIL_UNWRITABLE_UNPROTECTED.to_owned()
        } else {
            error.halt_reason()
        };
        tracing::error!(%reason, "cannot record an execution entry; halting");
        (self.halt)(&reason);
        self.write_sidecar();
    }

    /// Writes `paper_account.json`; a failure is logged, the trail stays the source of truth.
    pub fn write_sidecar(&self) {
        self.sync_risk(|_| {});
        let Some(dir) = &self.records_dir else { return };
        let Ok(account) = serde_json::to_value(&self.account) else {
            return;
        };
        let position = self
            .position
            .as_ref()
            .and_then(|p| serde_json::to_value(p).ok());
        let open_orders = self
            .venue
            .open_orders()
            .filter_map(|o| serde_json::to_value(o).ok())
            .collect();
        let content = PaperAccountFile {
            format: paper_account_file::FORMAT,
            account,
            position,
            open_orders,
            last_event_cycle_at: self.last_event_cycle_at,
            monitored: self.monitored,
            unprotected_reason: self.unprotected_reason.clone(),
            trail_seq: self.trail_seq,
        };
        if let Err(error) = paper_account_file::write(dir, &content) {
            tracing::warn!(%error, "cannot write the paper account sidecar");
        }
    }

    /// The Executor is the only writer of the Instance Risk State's position and result fields
    /// (spec FR-027, data-model.md §8): `position`, `pending_entry`, the day's results, the entry
    /// count, and the loss streak. `change` applies what just happened; the position fields are
    /// then brought level with the account and the sidecar is replaced.
    fn sync_risk(&self, change: impl FnOnce(&mut InstanceRiskState)) {
        let Ok(mut risk) = self.risk.lock() else {
            return;
        };
        change(&mut risk);
        risk.position = self
            .position
            .as_ref()
            .filter(|position| position.is_open())
            .map(|position| OpenPosition {
                quantity: position.quantity,
                cost_basis: position.cost_basis,
                stop_price: position.stop_price,
                average_entry: position.average_entry,
                target_price: position.target_price,
                opened_at: Some(position.opened_at),
            });
        risk.pending_entry = self
            .venue
            .open_orders()
            .any(|order| order.side == Side::Buy);
        // An Instance that never traded leaves its risk state file as it was (it has none until
        // the first cycle), so `risk` still says "no risk evaluation yet".
        if self.account_recorded
            && let Some(dir) = &self.records_dir
            && let Err(error) = risk_state_file::write(dir, &risk)
        {
            tracing::warn!(%error, "cannot write the risk state sidecar");
        }
    }

    // -- generic effect application ---------------------------------------------------------

    fn record_origin(origin: &Origin) -> ExecOrigin {
        match origin {
            Origin::Decision {
                cycle_id,
                record_seq,
                record_hash,
                evaluation_id,
            } => ExecOrigin::Decision(DecisionOrigin {
                cycle_id: *cycle_id,
                record_seq: *record_seq,
                record_hash: record_hash.clone(),
                evaluation_id: evaluation_id.as_deref().and_then(|e| e.parse().ok()),
            }),
            Origin::SystemRule { rule, .. } => ExecOrigin::SystemRule(rule.clone()),
        }
    }

    fn origin_cycle(origin: &Origin) -> Option<Uuid> {
        match origin {
            Origin::Decision { cycle_id, .. } => Some(*cycle_id),
            Origin::SystemRule { .. } => None,
        }
    }

    /// The first thing done to an order whose outcome was not recorded: ask the venue what it is.
    fn resolve_unknown(&mut self, client_id: &ClientOrderId) -> Result<(), EffectError> {
        if !self.unknown.contains(client_id) {
            return Ok(());
        }
        let Some(order) = self.venue.lookup(client_id).cloned() else {
            // The venue never saw it: the order did not happen.
            self.unknown.remove(client_id);
            return Ok(());
        };
        let event = ExecutionEvent::OrderUpdate(OrderUpdate {
            client_id: order.client_id.to_string(),
            status: convert(&order.status)?,
            reason: Some("resolved by lookup after an unrecorded outcome".to_owned()),
            at: self.clock.now(),
        });
        self.append(
            event,
            self.position.as_ref().map(|p| p.position_id),
            Self::origin_cycle(&order.origin),
            Some(Self::record_origin(&order.origin)),
            0,
        )?;
        self.unknown.remove(client_id);
        Ok(())
    }

    /// Records, places, and records the outcome of one order. `protection` marks the protection
    /// path, where a failed append is retried before the halt (spec FR-014).
    pub fn place_order(
        &mut self,
        order: Order,
        protection: bool,
    ) -> Result<PlaceResult, EffectError> {
        let rules = self.rules.clone().ok_or(EffectError::RulesUnavailable)?;
        let retries = if protection {
            PROTECTION_APPEND_RETRIES
        } else {
            0
        };
        let origin = Self::record_origin(&order.origin);
        let cycle = Self::origin_cycle(&order.origin);
        let position_id = self.position.as_ref().map(|p| p.position_id);
        self.resolve_unknown(&order.client_id)?;

        let request = ExecutionEvent::OrderRequest(OrderRequest {
            order: order_record(&order)?,
            operation: OrderOperation::Place,
        });
        self.append(request, position_id, cycle, Some(origin.clone()), retries)?;

        let reserved = order.side == Side::Buy && order.reservation > Decimal::ZERO;
        let mut order = order;
        if reserved && let Err(error) = self.account.reserve(&order) {
            // Never reached for a checked entry; recorded as a rejection so the trail explains it.
            let _ = self.record_update(&order, OrderStatus::Rejected, Some(error.to_string()));
            return Ok(PlaceResult::Rejected(RuleViolation::Fault(
                error.to_string(),
            )));
        }
        let now = self.clock.now();
        let outcome = self.venue.place(order.clone(), &rules, now);
        let (status, reason, result) = match &outcome {
            PlaceOutcome::Accepted => (OrderStatus::Open, None, PlaceResult::Placed),
            PlaceOutcome::Duplicate(existing) => (
                *existing,
                Some("duplicate client id; nothing changed".to_owned()),
                PlaceResult::Duplicate(*existing),
            ),
            PlaceOutcome::Rejected(violation) => (
                OrderStatus::Rejected,
                Some(violation.describe()),
                PlaceResult::Rejected(violation.clone()),
            ),
        };
        if reserved && !matches!(outcome, PlaceOutcome::Accepted) {
            self.account.release(&mut order);
        }
        if let Err(error) = self.record_update(&order, status, reason) {
            self.unknown.insert(order.client_id.clone());
            return Err(error);
        }
        if let Some(stored) = self.venue.order_mut(&order.client_id)
            && matches!(outcome, PlaceOutcome::Accepted)
        {
            stored.reservation = order.reservation;
        }
        // The entry keeps the window of the snapshot it was decided under (research R6).
        if order.purpose == OrderPurpose::Entry && matches!(outcome, PlaceOutcome::Accepted) {
            self.entry_windows
                .insert(order.client_id.clone(), self.placement_window);
        }
        self.write_sidecar();
        Ok(result)
    }

    fn record_update(
        &mut self,
        order: &Order,
        status: OrderStatus,
        reason: Option<String>,
    ) -> Result<(), EffectError> {
        let event = ExecutionEvent::OrderUpdate(OrderUpdate {
            client_id: order.client_id.to_string(),
            status: convert(&status)?,
            reason,
            at: self.clock.now(),
        });
        self.append(
            event,
            self.position.as_ref().map(|p| p.position_id),
            Self::origin_cycle(&order.origin),
            Some(Self::record_origin(&order.origin)),
            0,
        )
    }

    /// Records, cancels, and records the outcome; releases an entry's reservation.
    pub fn cancel_order(
        &mut self,
        client_id: &ClientOrderId,
        reason: &str,
        protection: bool,
    ) -> Result<CancelOutcome, EffectError> {
        let retries = if protection {
            PROTECTION_APPEND_RETRIES
        } else {
            0
        };
        self.resolve_unknown(client_id)?;
        let Some(order) = self.venue.lookup(client_id).cloned() else {
            return Ok(CancelOutcome::NotFound);
        };
        if !order.status.is_live() {
            return Ok(CancelOutcome::AlreadyTerminal(order.status));
        }
        let mut request_order = order.clone();
        request_order.status = OrderStatus::PendingSubmission;
        let request = ExecutionEvent::OrderRequest(OrderRequest {
            order: order_record(&request_order)?,
            operation: OrderOperation::Cancel,
        });
        self.append(
            request,
            self.position.as_ref().map(|p| p.position_id),
            Self::origin_cycle(&order.origin),
            Some(Self::record_origin(&order.origin)),
            retries,
        )?;
        let outcome = self.venue.cancel(client_id, self.clock.now());
        if let Err(error) =
            self.record_update(&order, OrderStatus::Cancelled, Some(reason.to_owned()))
        {
            self.unknown.insert(client_id.clone());
            return Err(error);
        }
        if let Some(stored) = self.venue.order_mut(client_id) {
            let mut released = stored.clone();
            self.account.release(&mut released);
            if let Some(stored) = self.venue.order_mut(client_id) {
                stored.reservation = Decimal::ZERO;
            }
            if order.purpose == super::order::OrderPurpose::Exit {
                self.account.uncommit(order.remaining());
            }
        }
        self.write_sidecar();
        Ok(outcome)
    }

    /// Applies a fill the fill model decided: `fill` entry first, then the venue, the account,
    /// and the position, then the order's own status change. A first entry fill opens the
    /// position from `opening`.
    pub fn apply_fill(
        &mut self,
        client_id: &ClientOrderId,
        draft: &FillDraft,
        opening: Option<OpenParams>,
    ) -> Result<Fill, EffectError> {
        let rates = self
            .rules
            .as_ref()
            .ok_or(EffectError::RulesUnavailable)?
            .fees
            .clone();
        self.resolve_unknown(client_id)?;
        let order = self
            .venue
            .lookup(client_id)
            .cloned()
            .ok_or_else(|| EffectError::NotApplicable("no such order".to_owned()))?;
        if !order.status.is_live()
            || draft.quantity <= Decimal::ZERO
            || draft.quantity > order.remaining()
        {
            return Err(EffectError::NotApplicable(
                "the fill does not fit the order".to_owned(),
            ));
        }
        let rate = match draft.liquidity {
            Liquidity::Maker => rates.maker,
            Liquidity::Taker => rates.taker,
        };
        let fee = draft.quantity * draft.price * rate;
        let now = self.clock.now();
        let fill_id = *self.next_id().as_uuid();
        let fill = Fill::from_draft(fill_id, &order, draft, fee, &self.account.quote_asset, now);

        let position_id = self
            .position
            .as_ref()
            .map(|p| p.position_id)
            .or_else(|| opening.as_ref().map(|o| o.position_id));
        let event = ExecutionEvent::Fill(FillEvent {
            fill: convert::<_, FillRecord>(&fill)?,
        });
        self.append(
            event,
            position_id,
            Self::origin_cycle(&order.origin),
            Some(Self::record_origin(&order.origin)),
            0,
        )?;

        let before = order.status;
        let after = self
            .venue
            .apply_fill(client_id, fill.quantity, now)
            .map_err(|e| EffectError::NotApplicable(e.to_string()))?
            .status;
        let account_result = match order.side {
            Side::Buy => {
                let mut stored = self
                    .venue
                    .order_mut(client_id)
                    .map(|o| o.clone())
                    .unwrap_or_else(|| order.clone());
                let result = self.account.apply_buy_fill(&mut stored, &fill);
                if after == OrderStatus::Filled {
                    self.account.release(&mut stored);
                }
                if let Some(slot) = self.venue.order_mut(client_id) {
                    slot.reservation = stored.reservation;
                }
                result
            }
            Side::Sell => {
                if order.purpose == super::order::OrderPurpose::Exit {
                    self.account.uncommit(fill.quantity);
                }
                self.account.apply_sell_fill(&fill)
            }
        };
        if let Err(error) = account_result {
            tracing::error!(%error, "a recorded fill could not be applied to the account");
        }
        let had_position = self.position.is_some();
        self.apply_to_position(&order, &fill, opening);
        self.announce_fill(&order, &fill, had_position);
        if after != before
            && let Err(error) = self.record_update(&order, after, None)
        {
            self.unknown.insert(client_id.clone());
            return Err(error);
        }
        self.write_sidecar();
        Ok(fill)
    }

    /// Tell the observer, if any, of a recorded fill and of what it did to the position. Fire and
    /// forget: nothing here can fail or wait.
    fn announce_fill(&self, order: &Order, fill: &Fill, had_position: bool) {
        let Some(activity) = &self.activity else {
            return;
        };
        let side = match order.side {
            Side::Buy => "bought",
            Side::Sell => "sold",
        };
        let cycle = Self::origin_cycle(&order.origin);
        activity.emit(
            cycle,
            ActivityKind::Fill,
            &format!(
                "{side} {} at {} (fee {})",
                fill.quantity.normalize(),
                fill.price.normalize(),
                fill.fee.normalize()
            ),
            cycle,
        );
        let what = match (had_position, self.position.is_some()) {
            (false, true) => Some("position opened"),
            (true, false) => Some("position closed"),
            (true, true) => Some("position changed"),
            (false, false) => None,
        };
        if let Some(what) = what {
            activity.emit(cycle, ActivityKind::PositionChanged, what, cycle);
        }
    }

    // -- executing approved actions ---------------------------------------------------------

    fn fresh_ids(&self) -> FreshIds {
        FreshIds {
            order: *self.next_id().as_uuid(),
            second: *self.next_id().as_uuid(),
            group: *self.next_id().as_uuid(),
        }
    }

    /// A policy halt (daily loss or drawdown) is in force; the audit-path halt is not one, since
    /// it cannot record what it would do (feature 010, FR-020).
    fn loss_halt_active(&self) -> bool {
        self.risk.lock().is_ok_and(|risk| risk.is_halted())
    }

    fn halts_active(&self) -> bool {
        self.halted || self.risk.lock().is_ok_and(|risk| risk.is_halted())
    }

    /// Asks the pure executor what `action` does against the state as it is now.
    fn decide_now(&self, action: &ExecutableAction) -> Result<Vec<Effect>, Rejection> {
        let (Some(rules), Some(costs)) = (self.rules.as_ref(), self.costs()) else {
            return Err(Rejection::Unsupported);
        };
        let instance = self.instance_id.to_string();
        let context = ExecContext {
            instance: &instance,
            account: &self.account,
            position: self.position.as_ref(),
            pending_entry: self.venue.open_orders().any(|o| o.side == Side::Buy),
            halted: self.halts_active(),
            book: self.last_bid.zip(self.last_ask),
            rules,
            costs,
            interval: self.interval,
            now: self.clock.now(),
            ids: self.fresh_ids(),
            killed: self.killed,
            sequence: self.control_sequence,
        };
        decide(action, &context)
    }

    /// Runs one action from the cycle runner or a system rule. A nonconforming order refreshes the
    /// trading rules and is conformed once more before it is abandoned (FR-025).
    pub async fn execute<E: ExchangeAdapter>(
        &mut self,
        action: ExecutableAction,
        adapter: &E,
    ) -> ExecutionReport {
        if self.halted {
            return ExecutionReport::Failed("the execution task is halted".to_owned());
        }
        if self.rules.is_none() {
            self.refresh_rules(adapter).await;
        }
        if self.rules.is_none() {
            return ExecutionReport::Failed("the trading rules are not known".to_owned());
        }
        // An Operator or kill approval covers one order command: a second use is not bound.
        let control_evaluation = Self::control_evaluation(&action);
        if let Some(evaluation) = &control_evaluation
            && self.used_control_approvals.contains(evaluation)
        {
            let rejection = Rejection::Refused(RefuseReason::NotBound);
            self.record_rejection(&action, &rejection);
            return ExecutionReport::Refused(RefuseReason::NotBound);
        }
        let mut outcome = self.decide_now(&action);
        if matches!(
            outcome,
            Err(Rejection::Discarded {
                reason: DiscardReason::Nonconforming,
                ..
            })
        ) {
            self.refresh_rules(adapter).await;
            outcome = self.decide_now(&action);
        }
        match outcome {
            Ok(effects) => {
                if let Some(evaluation) = control_evaluation {
                    self.used_control_approvals.insert(evaluation);
                    self.control_sequence += 1;
                }
                self.apply_effects(effects)
            }
            Err(Rejection::Unsupported) => {
                tracing::debug!(?action, "no execution rule for this action yet");
                ExecutionReport::Unsupported
            }
            Err(Rejection::Refused(reason)) => {
                self.record_rejection(&action, &Rejection::Refused(reason));
                ExecutionReport::Refused(reason)
            }
            Err(rejection @ Rejection::Discarded { .. }) => {
                self.record_rejection(&action, &rejection);
                let Rejection::Discarded {
                    reason,
                    requested,
                    held,
                } = rejection
                else {
                    unreachable!()
                };
                ExecutionReport::Discarded {
                    reason,
                    requested,
                    held,
                }
            }
        }
    }

    /// The evaluation id of an approved action of the Operator or kill-switch phases.
    fn control_evaluation(action: &ExecutableAction) -> Option<String> {
        let ExecutableAction::Approved { approval, .. } = action else {
            return None;
        };
        matches!(approval.phase(), Phase::OperatorAction | Phase::KillSwitch)
            .then(|| approval.evaluation_id().to_owned())
    }

    /// Appends the `action_refused` or `action_discarded` entry of an action that changed nothing.
    fn record_rejection(&mut self, action: &ExecutableAction, rejection: &Rejection) {
        let ExecutableAction::Approved {
            action, cycle_id, ..
        } = action
        else {
            return;
        };
        let canonical = serde_json::to_value(action).unwrap_or_default();
        let event = match rejection {
            Rejection::Refused(reason) => ExecutionEvent::ActionRefused(ActionRefused {
                action: canonical,
                reason: reason.as_str().to_owned(),
            }),
            Rejection::Discarded {
                reason,
                requested,
                held,
            } => ExecutionEvent::ActionDiscarded(ActionDiscarded {
                action: canonical,
                reason: reason.as_str().to_owned(),
                requested: *requested,
                held: *held,
            }),
            Rejection::Unsupported => return,
        };
        let _ = self.append(event, None, Some(*cycle_id), None, 0);
    }

    fn apply_effects(&mut self, effects: Vec<Effect>) -> ExecutionReport {
        let mut report = ExecutionReport::Unsupported;
        for effect in effects {
            match effect {
                Effect::PlaceEntry {
                    order,
                    immediate_fill,
                    plan,
                } => {
                    let client_id = order.client_id.clone();
                    match self.place_order(*order, false) {
                        Ok(PlaceResult::Placed) => {}
                        Ok(PlaceResult::Duplicate(status)) => {
                            return ExecutionReport::Duplicate(status);
                        }
                        Ok(PlaceResult::Rejected(violation)) => {
                            return ExecutionReport::EntryRejected(violation.describe());
                        }
                        Err(error) => return ExecutionReport::Failed(format!("{error:?}")),
                    }
                    // Volume traded before the order existed is not its to take.
                    let cursor = self.last_forming.as_ref().map(volume_cursor);
                    self.venue.set_last_seen_volume(&client_id, cursor);
                    self.plans.insert(client_id.clone(), plan);
                    let filled = match immediate_fill {
                        Some(draft) => self.apply_entry_fill(&client_id, &draft).is_ok(),
                        None => false,
                    };
                    report = ExecutionReport::EntryPlaced {
                        client_id: client_id.to_string(),
                        filled,
                    };
                }
                Effect::TightenStop {
                    stop_price,
                    decision_ref,
                } => report = self.tighten_stop(stop_price, decision_ref),
                Effect::AgentExit {
                    order,
                    fill,
                    decision_ref,
                }
                | Effect::ManualExit {
                    order,
                    fill,
                    decision_ref,
                }
                | Effect::KillSell {
                    order,
                    fill,
                    decision_ref,
                } => report = self.agent_exit(*order, &fill, decision_ref),
                Effect::CancelEntryRemainder { decision_ref } => {
                    report = self.cancel_entries(decision_ref);
                }
                Effect::ReplaceProtection {
                    stop_price,
                    target_price,
                    decision_ref,
                } => report = self.restore_protection(stop_price, target_price, decision_ref),
                Effect::PlaceProtection { .. }
                | Effect::ForcedExit { .. }
                | Effect::TimeExit { .. } => {
                    // Placed by `place_protection` / `forced_exit` on the protection path.
                }
            }
        }
        report
    }

    /// Cancels every resting entry order. A part that already filled stays held, with the stop and
    /// target sized to it (feature 010, FR-024).
    fn cancel_entries(&mut self, decision_ref: RecordRef) -> ExecutionReport {
        let entries: Vec<ClientOrderId> = self
            .venue
            .open_orders()
            .filter(|order| order.purpose == OrderPurpose::Entry)
            .map(|order| order.client_id.clone())
            .collect();
        let mut cancelled = Vec::new();
        for client_id in entries {
            match self.cancel_order(&client_id, "entry cancelled", false) {
                Ok(_) => cancelled.push(client_id.to_string()),
                Err(error) => return ExecutionReport::Failed(format!("{error:?}")),
            }
        }
        if let Some(position) = self.position.as_mut() {
            position.add_decision_ref(decision_ref);
        }
        self.write_sidecar();
        ExecutionReport::EntryCancelled {
            client_ids: cancelled,
        }
    }

    /// Puts the stop and target back in force at the prices they had, for what is still held.
    fn restore_protection(
        &mut self,
        stop_price: Decimal,
        target_price: Option<Decimal>,
        decision_ref: RecordRef,
    ) -> ExecutionReport {
        let Some(position) = self.position.as_mut().filter(|p| p.is_open()) else {
            return ExecutionReport::Failed("no open position".to_owned());
        };
        position.stop_price = stop_price;
        position.target_price = target_price;
        position.add_decision_ref(decision_ref);
        self.replace_protection(None);
        if let Some(position) = self.position.clone().filter(Position::is_open)
            && let Some(stop_order) = position.stop_order_id
        {
            let restored = ExecutionEvent::ProtectionRestored(ProtectionRestored {
                stop_order,
                target_order: position.target_order_id,
                quantity: position.quantity,
            });
            if self.append(restored, None, None, None, 0).is_err() {
                return ExecutionReport::Failed("protection_restored not recorded".to_owned());
            }
        }
        self.write_sidecar();
        ExecutionReport::ProtectionRestored
    }

    /// An approved tighter stop: the position records it, then the resting stop and target are
    /// replaced, the stop at the new price, for the quantity held (FR-020, FR-016).
    fn tighten_stop(&mut self, stop_price: Decimal, decision_ref: RecordRef) -> ExecutionReport {
        let Some(position) = self.position.as_mut().filter(|p| p.is_open()) else {
            return ExecutionReport::Failed("no open position".to_owned());
        };
        position.stop_price = stop_price;
        position.add_decision_ref(decision_ref);
        self.record_position_changed(PositionChangeWhy::StopTightened);
        self.replace_protection(None);
        self.write_sidecar();
        ExecutionReport::StopTightened
    }

    /// An approved exit, all or part of the position, sold at market at once; whatever is left is
    /// protected again and a full exit closes the position with `agent_exit` (FR-020).
    fn agent_exit(
        &mut self,
        order: Order,
        fill: &FillDraft,
        decision_ref: RecordRef,
    ) -> ExecutionReport {
        let client_id = order.client_id.clone();
        match self.place_order(order, true) {
            Ok(PlaceResult::Placed) => {}
            Ok(PlaceResult::Duplicate(status)) => return ExecutionReport::Duplicate(status),
            Ok(PlaceResult::Rejected(violation)) => {
                return ExecutionReport::ExitRejected(violation.describe());
            }
            Err(error) => return ExecutionReport::Failed(format!("{error:?}")),
        }
        if let Some(position) = self.position.as_mut() {
            position.add_decision_ref(decision_ref);
        }
        if let Err(error) = self.apply_fill(&client_id, fill, None) {
            return ExecutionReport::Failed(format!("{error:?}"));
        }
        self.settle_after_exit(ExitType::AgentExit);
        let closed = !self.position.as_ref().is_some_and(Position::is_open);
        ExecutionReport::ExitFilled {
            client_id: client_id.to_string(),
            closed,
        }
    }

    /// Applies one entry fill; the first one opens the position from the entry's plan, and the
    /// stop and target follow before anything else is processed (FR-016). A later fill resizes
    /// the stop and target to the new total in the same step.
    fn apply_entry_fill(
        &mut self,
        client_id: &ClientOrderId,
        draft: &FillDraft,
    ) -> Result<Fill, EffectError> {
        let protected = self
            .position
            .as_ref()
            .is_some_and(|p| p.is_open() && p.stop_order_id.is_some());
        let opening = if self.position.as_ref().is_some_and(Position::is_open) {
            None
        } else {
            self.plans.get(client_id).map(|plan| OpenParams {
                position_id: plan.position_id,
                stop_price: plan.stop_price,
                target_price: plan.target_price,
                time_exit_at: plan.time_exit_at,
                decision_ref: Some(plan.decision_ref.clone()),
            })
        };
        let opens = opening.is_some();
        let fill = self.apply_fill(client_id, draft, opening)?;
        if protected {
            self.record_position_changed(PositionChangeWhy::EntryFill);
            self.replace_protection(None);
        } else {
            self.place_protection();
        }
        if opens {
            self.arm_protection_deadline(client_id);
        }
        Ok(fill)
    }

    /// The window a first entry fill starts: the one its entry captured when it was placed, never
    /// the current snapshot's. A stop confirmed in the same step leaves no deadline (research R6).
    fn arm_protection_deadline(&mut self, client_id: &ClientOrderId) {
        let window = self
            .entry_windows
            .remove(client_id)
            .unwrap_or(self.placement_window);
        self.protection_deadline = self
            .position
            .as_ref()
            .filter(|p| p.is_open() && p.stop_order_id.is_none())
            .and_then(|p| {
                let window = time::Duration::try_from(window).ok()?;
                Some((p.position_id, self.clock.now() + window))
            });
    }

    #[cfg(test)]
    fn command_placement_window(&mut self, window: Duration) {
        self.placement_window = window;
    }

    /// An open position whose protective stop is still not confirmed when its window ends is
    /// sold at market and the Instance halts, as when the stop is rejected twice (FR-017,
    /// Constitution II). Skipped when halted: the forced exit needs its record first (FR-014).
    fn enforce_placement_window(&mut self) {
        let Some((position_id, deadline)) = self.protection_deadline else {
            return;
        };
        let unconfirmed = self.position.as_ref().is_some_and(|p| {
            p.is_open() && p.position_id == position_id && p.stop_order_id.is_none()
        });
        if !unconfirmed {
            self.protection_deadline = None;
            return;
        }
        if self.halted || self.clock.now() < deadline {
            return;
        }
        self.protection_deadline = None;
        self.forced_exit("the protective stop was not confirmed within the placement window");
    }

    /// Decides a system rule against the state as it is now.
    fn decide_system(
        &self,
        rule: SystemRuleKind,
        position: &Position,
    ) -> Result<Vec<Effect>, Rejection> {
        let rule = ExecutableAction::SystemRule {
            rule,
            position_id: position.position_id,
        };
        let (Some(rules), Some(costs)) = (self.rules.as_ref(), self.costs()) else {
            return Err(Rejection::Unsupported);
        };
        let instance = self.instance_id.to_string();
        let context = ExecContext {
            instance: &instance,
            account: &self.account,
            position: Some(position),
            pending_entry: false,
            halted: self.halts_active(),
            book: self.last_bid.zip(self.last_ask),
            rules,
            costs,
            interval: self.interval,
            now: self.clock.now(),
            ids: self.fresh_ids(),
            killed: self.killed,
            sequence: self.control_sequence,
        };
        decide(&rule, &context)
    }

    /// The stop for the whole position quantity and the target beside it, as one OCO pair, placed
    /// by the system rule on the protection path (FR-016, FR-019). A rejected stop is retried once
    /// with corrected parameters under the next generation's ids; a second rejection sells the
    /// position at market and halts (FR-017). A position that already has its stop is left alone.
    fn place_protection(&mut self) {
        for attempt in 0..2 {
            let Some(position) = self.position.clone().filter(Position::is_open) else {
                return;
            };
            if position.stop_order_id.is_some() {
                return;
            }
            let Ok(effects) = self.decide_system(SystemRuleKind::PlaceProtection, &position) else {
                return;
            };
            for effect in effects {
                let Effect::PlaceProtection { stop, target } = effect else {
                    continue;
                };
                let stop_id = stop.order_id;
                match self.place_order(*stop, true) {
                    Ok(PlaceResult::Placed) => {
                        if let Some(position) = self.position.as_mut() {
                            position.stop_order_id = Some(stop_id);
                        }
                    }
                    Ok(PlaceResult::Rejected(_) | PlaceResult::Duplicate(_)) => {
                        if attempt == 0 {
                            self.next_protection_generation();
                        } else {
                            self.forced_exit("the protective stop was rejected twice");
                            return;
                        }
                        break;
                    }
                    Err(error) => {
                        // A halt (the trail is unwritable) leaves the recorded stop in force and
                        // sells nothing (FR-014); rules still unknown are retried by supervision.
                        tracing::error!(?error, "the protective stop was not placed");
                        return;
                    }
                }
                if let Some(target) = target {
                    let target_id = target.order_id;
                    let target_client_id = target.client_id.clone();
                    match self.place_order(*target, true) {
                        Ok(PlaceResult::Placed) => {
                            if let Some(position) = self.position.as_mut() {
                                position.target_order_id = Some(target_id);
                            }
                            // Volume traded before the target existed is not its to take.
                            let cursor = self.last_forming.as_ref().map(volume_cursor);
                            self.venue.set_last_seen_volume(&target_client_id, cursor);
                        }
                        other => tracing::error!(?other, "the target was not placed"),
                    }
                }
                self.write_sidecar();
                return;
            }
        }
    }

    fn next_protection_generation(&mut self) {
        if let Some(position) = self.position.as_mut() {
            position.protection_generation += 1;
            position.stop_order_id = None;
            position.target_order_id = None;
        }
    }

    /// The resting protective orders, stop first.
    fn protective_orders(&self) -> Vec<ClientOrderId> {
        [OrderPurpose::ProtectiveStop, OrderPurpose::ProfitTarget]
            .into_iter()
            .flat_map(|purpose| {
                self.venue
                    .open_orders()
                    .filter(move |order| order.purpose == purpose)
                    .map(|order| order.client_id.clone())
            })
            .collect()
    }

    /// Replaces the stop and target so they cover exactly the position, stop first (FR-016,
    /// FR-018). `found` is recorded as `protection_corrected` when a check caused the replacement.
    fn replace_protection(&mut self, found: Option<ProtectionFound>) {
        let Some(position) = self.position.clone().filter(Position::is_open) else {
            return;
        };
        tracing::info!(?found, quantity = %position.quantity, "replacing the protective orders");
        let old_quantity = self
            .venue
            .open_orders()
            .find(|order| order.purpose == OrderPurpose::ProtectiveStop)
            .map(Order::remaining);
        for client_id in self.protective_orders() {
            if self
                .cancel_order(&client_id, "protection replaced", true)
                .is_err()
            {
                return;
            }
        }
        self.next_protection_generation();
        self.place_protection();
        if let Some(found) = found
            && let Ok(found) = convert(&found)
        {
            let event = ExecutionEvent::ProtectionCorrected(ProtectionCorrected {
                found,
                old_quantity,
                new_quantity: position.quantity,
            });
            let _ = self.append(event, Some(position.position_id), None, None, 0);
        }
    }

    /// A trading-rules change: resting stop and target that no longer conform are cancelled and
    /// replaced with conforming parameters, the stop first; conforming ones stay (FR-025, E13).
    fn conform_after_rule_change(&mut self) {
        let Some(rules) = self.rules.clone() else {
            return;
        };
        let nonconforming = self
            .protective_orders()
            .iter()
            .filter_map(|id| self.venue.lookup(id))
            .any(|order| !conforms(order, &rules));
        if nonconforming {
            self.replace_protection(Some(ProtectionFound::Nonconforming));
        }
    }

    /// `position_changed` for the position as it stands.
    fn record_position_changed(&mut self, why: PositionChangeWhy) {
        let Some(position) = self.position.clone() else {
            return;
        };
        let event = ExecutionEvent::PositionChanged(PositionChanged {
            quantity: position.quantity,
            stop_price: position.stop_price,
            target_price: position.target_price,
            why,
        });
        let _ = self.append(event, Some(position.position_id), None, None, 0);
    }

    /// The entry window ended: fills in the closing candle are already applied, so what is left of
    /// the order is cancelled and its cash released; the position keeps what filled (FR-015). A
    /// loss halt ends it the same way, with `reason` saying so (feature 010, FR-020).
    fn close_entry_window(&mut self, client_id: &ClientOrderId, reason: &str) {
        let Some(order) = self.venue.lookup(client_id).cloned() else {
            return;
        };
        if !order.status.is_live() {
            self.plans.remove(client_id);
            self.entry_windows.remove(client_id);
            return;
        }
        if self.cancel_order(client_id, reason, false).is_err() {
            return;
        }
        let plan = self.plans.remove(client_id);
        self.entry_windows.remove(client_id);
        let held = self
            .position
            .clone()
            .filter(|position| position.is_open() && order.filled_quantity > Decimal::ZERO);
        let (position_id, quantity, stop_price, target_price, why) = match (held, plan) {
            (Some(position), _) => (
                Some(position.position_id),
                position.quantity,
                position.stop_price,
                position.target_price,
                PositionChangeWhy::EntryWindowClosed,
            ),
            (None, Some(plan)) => (
                Some(plan.position_id),
                Decimal::ZERO,
                plan.stop_price,
                plan.target_price,
                PositionChangeWhy::EntryNotFilled,
            ),
            (None, None) => return,
        };
        let event = ExecutionEvent::PositionChanged(PositionChanged {
            quantity,
            stop_price,
            target_price,
            why,
        });
        let _ = self.append(
            event,
            position_id,
            Self::origin_cycle(&order.origin),
            Some(Self::record_origin(&order.origin)),
            0,
        );
        self.write_sidecar();
    }

    /// Protection could not be established: sell the filled quantity at market, close the
    /// position, and halt the Instance with the reason recorded (FR-017, FR-026).
    fn forced_exit(&mut self, why: &str) {
        let Some(position) = self.position.clone().filter(Position::is_open) else {
            return;
        };
        tracing::error!(
            why,
            "forced exit: selling the position at market and halting"
        );
        let resting: Vec<ClientOrderId> = self
            .venue
            .open_orders()
            .filter(|order| {
                matches!(
                    order.purpose,
                    OrderPurpose::Entry | OrderPurpose::ProtectiveStop | OrderPurpose::ProfitTarget
                )
            })
            .map(|order| order.client_id.clone())
            .collect();
        for client_id in resting {
            if self.cancel_order(&client_id, "forced exit", true).is_err() {
                return;
            }
        }
        self.next_protection_generation();
        let rule = SystemRuleKind::ForcedExit {
            reason: why.to_owned(),
        };
        if let Ok(effects) = self.decide_system(rule, &position) {
            for effect in effects {
                let Effect::ForcedExit { order, fill } = effect else {
                    continue;
                };
                let client_id = order.client_id.clone();
                if !matches!(self.place_order(*order, true), Ok(PlaceResult::Placed)) {
                    tracing::error!("the forced exit was not placed");
                    break;
                }
                if self.apply_fill(&client_id, &fill, None).is_ok() {
                    self.settle_after_exit(ExitType::Forced);
                }
            }
        }
        (self.halt)(&format!(
            "protection could not be established ({why}), so the position was sold at market \
             and closed. No further orders were placed; action required: stop this Instance, \
             review the Decision Records, and start a new Instance"
        ));
    }

    /// After an exit fill: a remainder below the pair minimum becomes dust and the position
    /// closes; any other remainder keeps its protection, resized to what is held (FR-016,
    /// FR-024).
    fn settle_after_exit(&mut self, exit_type: ExitType) {
        let Some(position) = self.position.clone().filter(Position::is_open) else {
            return;
        };
        let minimum = self
            .rules
            .as_ref()
            .map_or(Decimal::ZERO, |rules| rules.min_order_size);
        if position.quantity > Decimal::ZERO && !position.is_dust(minimum) {
            self.record_position_changed(PositionChangeWhy::PartialExit);
            self.replace_protection(None);
            return;
        }
        let resting: Vec<ClientOrderId> = self
            .venue
            .open_orders()
            .filter(|order| order.side == Side::Sell)
            .map(|order| order.client_id.clone())
            .collect();
        for client_id in resting {
            let _ = self.cancel_order(&client_id, "position closed", true);
        }
        if position.quantity > Decimal::ZERO
            && let Err(error) = self.account.move_to_dust(position.quantity)
        {
            tracing::error!(%error, "the remainder could not move to dust");
        }
        let now = self.clock.now();
        let Some(closed) = self.position.as_mut() else {
            return;
        };
        closed.close(exit_type, now);
        let closed = closed.clone();
        let event = convert(&exit_type).map(|exit_type| {
            ExecutionEvent::PositionClosed(PositionClosed {
                exit_type,
                gross_result: closed.gross_result,
                fees_quote: closed.fees_quote,
                net_result: closed.net_result,
                gap_risk_quote: closed.gap_risk_quote,
                dust_quantity: closed.dust_quantity,
                closed_at: now,
            })
        });
        if let Ok(event) = event {
            let _ = self.append(event, Some(closed.position_id), None, None, 0);
        }
        let interval = self.cfg.interval;
        self.sync_risk(|risk| risk.record_closed_trade(closed.net_result, now, interval));
        self.write_sidecar();
    }

    fn apply_to_position(&mut self, order: &Order, fill: &Fill, opening: Option<OpenParams>) {
        match (
            order.side,
            self.position.as_mut().filter(|position| position.is_open()),
        ) {
            (Side::Buy, Some(position)) => position.record_entry_fill(fill),
            (Side::Sell, Some(position)) => position.record_exit_fill(fill),
            (Side::Buy, None) => {
                let Some(params) = opening else { return };
                let mut position = Position::open(
                    params.position_id,
                    order.order_id,
                    fill,
                    params.stop_price,
                    params.target_price,
                    params.time_exit_at,
                );
                if let Some(reference) = params.decision_ref {
                    position.add_decision_ref(reference);
                }
                let snapshot = position_record(&position);
                let position_id = position.position_id;
                self.position = Some(position);
                // The first entry fill counts once: a position opens once.
                self.sync_risk(|risk| risk.entries_today = risk.entries_today.saturating_add(1));
                if let Ok(record) = snapshot {
                    let event = ExecutionEvent::PositionOpened(PositionOpened { position: record });
                    let _ = self.append(
                        event,
                        Some(position_id),
                        Self::origin_cycle(&order.origin),
                        Some(Self::record_origin(&order.origin)),
                        0,
                    );
                }
            }
            (Side::Sell, None) => {}
        }
    }
}

/// Converts between two types with the same JSON shape (the audit layer's mirror of ours).
fn convert<T: Serialize, U: DeserializeOwned>(value: &T) -> Result<U, EffectError> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|e| EffectError::NotApplicable(format!("cannot convert for the trail: {e}")))
}

fn order_record(order: &Order) -> Result<OrderRecord, EffectError> {
    let mut value = serde_json::to_value(order)
        .map_err(|e| EffectError::NotApplicable(format!("cannot convert for the trail: {e}")))?;
    if let Some(object) = value.as_object_mut() {
        let origin = serde_json::to_value(Core::record_origin(&order.origin))
            .map_err(|e| EffectError::NotApplicable(e.to_string()))?;
        object.insert("origin".to_owned(), origin);
    }
    serde_json::from_value(value)
        .map_err(|e| EffectError::NotApplicable(format!("cannot convert for the trail: {e}")))
}

fn position_record(position: &Position) -> Result<PositionRecord, EffectError> {
    let mut value = serde_json::to_value(position)
        .map_err(|e| EffectError::NotApplicable(format!("cannot convert for the trail: {e}")))?;
    if let Some(object) = value.as_object_mut() {
        for field in [
            "bought_value",
            "bought_quantity",
            "sold_value",
            "sold_quantity",
        ] {
            object.remove(field);
        }
    }
    serde_json::from_value(value)
        .map_err(|e| EffectError::NotApplicable(format!("cannot convert for the trail: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::exchange::fake::FakeExchange;
    use crate::exchange::types::{FeeSchedule, FeeSource};
    use crate::execution::client_id::CycleKey;
    use crate::execution::order::{FillTrigger, NewOrder, OrderKind, OrderPurpose};
    use crate::ids::SequenceIdGenerator;
    use crate::policy::input::OrderMethod;
    use std::sync::atomic::{AtomicBool, Ordering};
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn rules() -> TradingRules {
        TradingRules {
            pair: "BTC/USDT".parse().unwrap(),
            price_increment: dec("0.01"),
            quantity_increment: dec("0.001"),
            min_order_size: dec("0.001"),
            max_order_size: dec("100"),
            min_order_value: dec("10"),
            fees: FeeSchedule {
                maker: dec("0.001"),
                taker: dec("0.001"),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: T0,
        }
    }

    struct Rig {
        _dir: tempfile::TempDir,
        records: PathBuf,
        clock: Arc<ManualClock>,
        trail: SharedTrail,
        ids: Arc<SequenceIdGenerator>,
        halts: Arc<Mutex<Vec<String>>>,
        failing: Arc<AtomicBool>,
    }

    impl Rig {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(ManualClock::new(T0));
            let failing = Arc::new(AtomicBool::new(false));
            let records = dir.path().to_path_buf();
            let writer = TrailWriter::open(
                &records.join("trail.jsonl"),
                &records.join("checkpoint.json"),
                clock.clone(),
            )
            .unwrap()
            .with_failing_sink(Arc::clone(&failing), std::io::ErrorKind::StorageFull);
            Self {
                _dir: dir,
                records,
                clock,
                trail: Arc::new(Mutex::new(writer)),
                ids: Arc::new(SequenceIdGenerator::new()),
                halts: Arc::default(),
                failing,
            }
        }

        fn core(&self) -> Core {
            let halts = Arc::clone(&self.halts);
            let halt: HaltFn = Arc::new(move |reason: &str| {
                halts.lock().unwrap().push(reason.to_owned());
            });
            let mut core = Core::new(
                ExecutionConfig {
                    pair: "BTC/USDT".parse().unwrap(),
                    interval: crate::domain::interval::Interval::M5,
                    allocation: dec("1000"),
                    slippage: dec("0.001"),
                    event_move: dec("0.03"),
                },
                self.ids.next_id(),
                Arc::clone(&self.trail),
                Arc::new(Mutex::new(InstanceRiskState::fresh(Some(dec("1000")), T0))),
                self.clock.clone(),
                self.ids.clone(),
                FaultPlan::none(),
                halt,
            );
            core.set_rules(rules());
            core
        }

        fn events(&self) -> Vec<String> {
            let text = std::fs::read_to_string(self.records.join("trail.jsonl")).unwrap();
            text.lines()
                .filter(|line| line.contains("\"kind\":\"execution\""))
                .map(|line| {
                    let at = line
                        .find("event")
                        .expect("an execution entry names its event");
                    let rest = &line[at..];
                    let name: String = rest
                        .trim_start_matches("event")
                        .trim_start_matches(['"', ':', '\\'])
                        .chars()
                        .take_while(|c| c.is_ascii_lowercase() || *c == '_')
                        .collect();
                    name
                })
                .collect()
        }
    }

    fn entry_order(
        core: &Core,
        seed: u32,
        price: &str,
        quantity: &str,
        reservation: &str,
    ) -> Order {
        let client_id = ClientOrderId::derive(
            "test",
            CycleKey::Cycle(Uuid::from_u128(1)),
            "digest",
            OrderPurpose::Entry,
            seed,
        );
        let _ = core;
        Order::new(
            NewOrder {
                order_id: Uuid::from_u128(1000 + u128::from(seed)),
                client_id,
                purpose: OrderPurpose::Entry,
                kind: OrderKind::Limit,
                entry_method: Some(OrderMethod::Limit),
                limit_price: Some(dec(price)),
                bound_price: Some(dec("101")),
                stop_price: None,
                reference_price: dec("100"),
                quantity: dec(quantity),
                origin: Origin::Decision {
                    cycle_id: Uuid::from_u128(1),
                    record_seq: 3,
                    record_hash: None,
                    evaluation_id: None,
                },
                oco_group: None,
                window_ends_at: None,
                reservation: dec(reservation),
            },
            T0,
        )
    }

    fn maker_fill(price: &str, quantity: &str) -> FillDraft {
        FillDraft {
            price: dec(price),
            quantity: dec(quantity),
            liquidity: Liquidity::Maker,
            trigger: FillTrigger::Book,
            gap_risk_quote: None,
        }
    }

    fn opening() -> OpenParams {
        OpenParams {
            position_id: Uuid::from_u128(77),
            stop_price: dec("95"),
            target_price: Some(dec("110")),
            time_exit_at: None,
            decision_ref: Some(RecordRef {
                cycle_id: Uuid::from_u128(1),
                record_seq: 3,
            }),
        }
    }

    #[test]
    fn start_writes_the_sidecar_and_leaves_the_trail_alone_until_the_first_entry() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        assert_eq!(
            rig.events(),
            Vec::<String>::new(),
            "a non-trading Instance adds nothing"
        );
        let file = paper_account_file::read(&rig.records).unwrap().unwrap();
        assert!(file.monitored);
        assert_eq!(file.unprotected_reason, None);
        assert!(file.position.is_none());
    }

    #[test]
    fn a_restart_resumes_from_the_sidecar_without_a_second_account_opened() {
        let rig = Rig::new();
        let mut first = rig.core();
        first.start();
        let order = entry_order(&first, 0, "100", "1", "101");
        first.place_order(order, false).unwrap();
        let reserved = first.account().cash_reserved;
        drop(first);

        let mut second = rig.core();
        second.start();
        assert_eq!(second.account().cash_reserved, reserved);
        assert_eq!(second.venue().open_orders().count(), 1);
        let opened = rig
            .events()
            .iter()
            .filter(|e| *e == "account_opened")
            .count();
        assert_eq!(opened, 1);
    }

    #[test]
    fn the_request_is_recorded_before_the_outcome() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        let order = entry_order(&core, 0, "100", "1", "101");
        assert_eq!(core.place_order(order, false), Ok(PlaceResult::Placed));
        assert_eq!(
            rig.events(),
            vec!["account_opened", "order_request", "order_update"]
        );
        assert_eq!(core.account().cash_reserved, dec("101"));
        assert_eq!(core.account().cash_free, dec("899"));
        assert!(core.snapshot().pending_entry);
    }

    #[test]
    fn placing_the_same_client_id_twice_changes_nothing_the_second_time() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        let order = entry_order(&core, 0, "100", "1", "101");
        core.place_order(order.clone(), false).unwrap();
        let cash = core.account().clone();
        let again = core.place_order(order, false).unwrap();
        assert_eq!(again, PlaceResult::Duplicate(OrderStatus::Open));
        assert_eq!(core.account(), &cash);
        assert_eq!(core.venue().open_orders().count(), 1);
    }

    #[test]
    fn a_rejected_entry_releases_its_reservation() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        let order = entry_order(&core, 0, "100.005", "1", "101");
        let result = core.place_order(order, false).unwrap();
        assert!(matches!(
            result,
            PlaceResult::Rejected(RuleViolation::PriceIncrement)
        ));
        assert_eq!(core.account().cash_reserved, Decimal::ZERO);
        assert_eq!(core.account().cash_free, dec("1000"));
    }

    #[test]
    fn a_failed_append_before_the_venue_call_places_nothing_and_halts() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        rig.failing.store(true, Ordering::SeqCst);
        let order = entry_order(&core, 0, "100", "1", "101");
        assert_eq!(core.place_order(order, false), Err(EffectError::Halted));
        assert_eq!(core.venue().orders().count(), 0, "nothing was applied");
        assert_eq!(core.account().cash_reserved, Decimal::ZERO);
        assert!(core.is_halted());
        assert_eq!(rig.halts.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_failed_protection_append_halts_as_unprotected_and_keeps_what_was_recorded() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        rig.failing.store(true, Ordering::SeqCst);
        let order = entry_order(&core, 0, "100", "1", "0");
        assert_eq!(core.place_order(order, true), Err(EffectError::Halted));
        assert_eq!(
            rig.halts.lock().unwrap().as_slice(),
            [TRAIL_UNWRITABLE_UNPROTECTED]
        );
        assert_eq!(
            core.unprotected_reason(),
            Some(TRAIL_UNWRITABLE_UNPROTECTED)
        );
        let file = paper_account_file::read(&rig.records).unwrap().unwrap();
        assert_eq!(
            file.unprotected_reason.as_deref(),
            Some(TRAIL_UNWRITABLE_UNPROTECTED)
        );
    }

    #[test]
    fn an_entry_fill_is_recorded_first_then_applied_and_opens_the_position() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        let order = entry_order(&core, 0, "100", "1", "101");
        let client_id = order.client_id.clone();
        core.place_order(order, false).unwrap();
        let fill = core
            .apply_fill(&client_id, &maker_fill("100", "1"), Some(opening()))
            .unwrap();
        assert_eq!(fill.fee, dec("0.1"));
        assert_eq!(
            rig.events(),
            vec![
                "account_opened",
                "order_request",
                "order_update",
                "fill",
                "position_opened",
                "order_update"
            ]
        );
        let position = core.position().unwrap();
        assert_eq!(position.quantity, dec("1"));
        assert_eq!(position.stop_price, dec("95"));
        assert_eq!(core.account().base_held, dec("1"));
        assert_eq!(core.account().cash_reserved, Decimal::ZERO);
        assert_eq!(core.account().cash_free, dec("1000") - dec("100.1"));
        assert!(core.account().invariants_hold());
        let view = core.snapshot().position.unwrap();
        assert_eq!(view.average_entry, dec("100"));
        assert_eq!(core.venue().open_orders().count(), 0);
    }

    #[test]
    fn a_fill_larger_than_the_order_is_refused_without_a_record() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        let order = entry_order(&core, 0, "100", "1", "101");
        let client_id = order.client_id.clone();
        core.place_order(order, false).unwrap();
        let before = rig.events().len();
        let result = core.apply_fill(&client_id, &maker_fill("100", "1.5"), Some(opening()));
        assert!(matches!(result, Err(EffectError::NotApplicable(_))));
        assert_eq!(rig.events().len(), before);
        assert!(core.position().is_none());
    }

    #[test]
    fn cancelling_a_resting_entry_releases_its_cash_and_is_recorded() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        let order = entry_order(&core, 0, "100", "1", "101");
        let client_id = order.client_id.clone();
        core.place_order(order, false).unwrap();
        assert_eq!(
            core.cancel_order(&client_id, "window closed", false),
            Ok(CancelOutcome::Cancelled)
        );
        assert_eq!(core.account().cash_free, dec("1000"));
        assert_eq!(core.account().cash_reserved, Decimal::ZERO);
        assert_eq!(rig.events()[3..], ["order_request", "order_update"]);
        assert_eq!(
            core.cancel_order(&client_id, "again", false),
            Ok(CancelOutcome::AlreadyTerminal(OrderStatus::Cancelled))
        );
    }

    #[test]
    fn an_unrecorded_outcome_is_resolved_by_lookup_before_anything_else() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        let order = entry_order(&core, 0, "100", "1", "101");
        let client_id = order.client_id.clone();
        // The venue took the order but its outcome never reached the trail.
        core.unknown.insert(client_id.clone());
        core.venue.place(order, &rules(), T0);
        core.cancel_order(&client_id, "resolve", false).unwrap();
        let events = rig.events();
        assert_eq!(
            events[1..],
            ["order_update", "order_request", "order_update"],
            "the lookup result is recorded first"
        );
        assert!(!core.unknown.contains(&client_id));
    }

    #[tokio::test(start_paused = true)]
    async fn the_handle_answers_snapshot_execute_and_stop_monitoring() {
        let rig = Rig::new();
        let clock = rig.clock.clone();
        let exchange = Arc::new(FakeExchange::new(clock.clone()));
        let pair: crate::domain::pair::Pair = "BTC/USDT".parse().unwrap();
        exchange.add_pair(&pair, true);
        exchange.set_rules(rules());
        let (_ticks, ticks_in) = mpsc::channel(8);
        let (_closes, closes_in) = mpsc::unbounded_channel();
        let (cycle_out, _cycle_in) = mpsc::unbounded_channel();
        let halts = Arc::clone(&rig.halts);
        let (handle, task) = spawn(
            ExecutionConfig {
                pair,
                interval: crate::domain::interval::Interval::M5,
                allocation: dec("1000"),
                slippage: dec("0.001"),
                event_move: dec("0.03"),
            },
            rig.ids.next_id(),
            Arc::clone(&rig.trail),
            Arc::new(Mutex::new(InstanceRiskState::fresh(Some(dec("1000")), T0))),
            exchange,
            clock,
            rig.ids.clone(),
            FaultPlan::none(),
            Arc::new(move |reason: &str| halts.lock().unwrap().push(reason.to_owned())),
            ticks_in,
            closes_in,
            cycle_out,
        );
        let snapshot = handle.snapshot().await;
        assert_eq!(snapshot.position, None);
        assert_eq!(snapshot.cash_free, dec("1000"));
        handle.cycle_started(dec("100"));
        handle.cycle_ended(dec("100"));
        handle.stop_monitoring().await;
        let file = paper_account_file::read(&rig.records).unwrap().unwrap();
        assert!(!file.monitored);
        assert!(rig.events().is_empty());
        drop((_ticks, _closes));
        task.await.unwrap();
        assert_eq!(
            handle.snapshot().await.cash_free,
            Decimal::ZERO,
            "stopped task reads flat"
        );
    }

    /// A protected position of 2 at 100 (stop 95, target 110) and the exit order that sells it.
    fn protected_position(rig: &Rig) -> (Core, ClientOrderId) {
        let mut core = rig.core();
        core.start();
        let order = entry_order(&core, 0, "100", "2", "202");
        let client_id = order.client_id.clone();
        core.place_order(order, false).unwrap();
        core.apply_fill(&client_id, &maker_fill("100", "2"), Some(opening()))
            .unwrap();
        core.place_protection();
        assert_eq!(core.protective_orders().len(), 2);
        let exit = Order::new(
            NewOrder {
                order_id: Uuid::from_u128(2000),
                client_id: ClientOrderId::derive(
                    "test",
                    CycleKey::System,
                    "digest",
                    OrderPurpose::Exit,
                    0,
                ),
                purpose: OrderPurpose::Exit,
                kind: OrderKind::Limit,
                entry_method: None,
                limit_price: Some(dec("105")),
                bound_price: None,
                stop_price: None,
                reference_price: dec("105"),
                quantity: dec("2"),
                origin: Origin::SystemRule {
                    rule: "test".to_owned(),
                    entry_order_id: Uuid::from_u128(1000),
                },
                oco_group: None,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            T0,
        );
        let exit_id = exit.client_id.clone();
        assert_eq!(core.place_order(exit, false), Ok(PlaceResult::Placed));
        (core, exit_id)
    }

    fn sell(price: &str, quantity: &str) -> FillDraft {
        FillDraft {
            liquidity: Liquidity::Maker,
            ..maker_fill(price, quantity)
        }
    }

    #[test]
    fn a_partial_exit_resizes_the_stop_and_the_target_to_what_is_left() {
        let rig = Rig::new();
        let (mut core, exit_id) = protected_position(&rig);
        core.apply_fill(&exit_id, &sell("105", "1.5"), None)
            .unwrap();
        core.settle_after_exit(ExitType::AgentExit);
        let position = core.position().unwrap();
        assert!(position.is_open());
        assert_eq!(position.quantity, dec("0.5"));
        let covering: Vec<Decimal> = core
            .protective_orders()
            .iter()
            .map(|id| core.venue().lookup(id).unwrap().remaining())
            .collect();
        assert_eq!(covering, vec![dec("0.5"), dec("0.5")]);
        assert!(rig.events().contains(&"position_changed".to_owned()));
        assert!(core.account().invariants_hold());
    }

    #[test]
    fn a_remainder_below_the_minimum_becomes_dust_and_the_position_closes() {
        let rig = Rig::new();
        let (mut core, exit_id) = protected_position(&rig);
        core.apply_fill(&exit_id, &sell("105", "1.9996"), None)
            .unwrap();
        core.settle_after_exit(ExitType::Target);
        let position = core.position().unwrap();
        assert!(!position.is_open());
        assert_eq!(position.dust_quantity, dec("0.0004"));
        assert_eq!(core.account().dust, dec("0.0004"));
        assert_eq!(core.account().base_held, Decimal::ZERO);
        assert_eq!(
            core.venue().open_orders().count(),
            0,
            "stop, target, and the rest of the exit"
        );
        assert_eq!(core.snapshot().position, None);
        assert!(rig.events().contains(&"position_closed".to_owned()));
        assert!(core.account().invariants_hold());
    }

    #[test]
    fn supervision_replaces_a_missing_stop_and_resizes_a_wrong_one() {
        let rig = Rig::new();
        let (mut core, _) = protected_position(&rig);
        let stop = core.protective_orders()[0].clone();
        assert_eq!(core.venue.cancel(&stop, T0), CancelOutcome::Cancelled);
        core.supervise();
        let orders = core.protective_orders();
        assert_eq!(orders.len(), 2, "a stop and a target again");
        assert!(
            core.venue()
                .open_orders()
                .any(|o| o.purpose == OrderPurpose::ProtectiveStop && o.remaining() == dec("2"))
        );

        let stop = core.protective_orders()[0].clone();
        core.venue.order_mut(&stop).unwrap().quantity = dec("1");
        core.supervise();
        assert!(
            core.venue()
                .open_orders()
                .filter(|o| o.purpose == OrderPurpose::ProtectiveStop)
                .all(|o| o.remaining() == dec("2"))
        );
        let corrected = rig
            .events()
            .iter()
            .filter(|e| *e == "protection_corrected")
            .count();
        assert_eq!(corrected, 2);
        // A sound pair is left alone.
        let before = rig.events().len();
        core.supervise();
        assert_eq!(rig.events().len(), before);
    }

    // -- placement window per entry (feature 011, research R6) ---------------------------------

    /// An open position of 2 at 100 with its stop not yet confirmed, opened by the entry placed
    /// under `window`; the window is then changed to 10 s.
    fn unconfirmed_position(rig: &Rig, window: Duration) -> (Core, ClientOrderId) {
        let mut core = rig.core();
        core.start();
        core.last_bid = Some(dec("100"));
        core.last_ask = Some(dec("100.1"));
        core.command_placement_window(window);
        let order = entry_order(&core, 0, "100", "2", "202");
        let client_id = order.client_id.clone();
        core.place_order(order, false).unwrap();
        core.command_placement_window(Duration::from_secs(10));
        core.apply_fill(&client_id, &maker_fill("100", "2"), Some(opening()))
            .unwrap();
        core.arm_protection_deadline(&client_id);
        (core, client_id)
    }

    #[test]
    fn an_entry_keeps_the_window_it_was_placed_under_and_the_next_one_takes_the_new_value() {
        let rig = Rig::new();
        let mut core = rig.core();
        core.start();
        core.command_placement_window(Duration::from_secs(30));
        let first = entry_order(&core, 0, "100", "1", "101");
        let first_id = first.client_id.clone();
        core.place_order(first, false).unwrap();
        core.command_placement_window(Duration::from_secs(10));
        let second = entry_order(&core, 1, "99", "1", "100");
        let second_id = second.client_id.clone();
        core.place_order(second, false).unwrap();
        assert_eq!(core.entry_windows[&first_id], Duration::from_secs(30));
        assert_eq!(core.entry_windows[&second_id], Duration::from_secs(10));
    }

    #[test]
    fn a_stop_not_confirmed_waits_the_captured_window_not_the_promoted_one() {
        let rig = Rig::new();
        let (mut core, _) = unconfirmed_position(&rig, Duration::from_secs(30));
        assert_eq!(
            core.protection_deadline.map(|(_, at)| at),
            Some(T0 + time::Duration::seconds(30)),
            "30 s from the fill, though 10 s is in force now"
        );
        rig.clock.advance(Duration::from_secs(29));
        core.enforce_placement_window();
        assert!(
            core.position().unwrap().is_open(),
            "still inside the window"
        );
        assert!(rig.halts.lock().unwrap().is_empty());

        rig.clock.advance(Duration::from_secs(1));
        core.enforce_placement_window();
        assert!(!core.position().unwrap().is_open(), "sold at market");
        assert!(rig.events().contains(&"position_closed".to_owned()));
        let halts = rig.halts.lock().unwrap().clone();
        assert_eq!(halts.len(), 1);
        assert!(
            halts[0].contains("placement window"),
            "reason: {}",
            halts[0]
        );
        assert!(core.account().invariants_hold());
    }

    #[test]
    fn a_confirmed_stop_leaves_no_deadline() {
        let rig = Rig::new();
        let (mut core, _) = unconfirmed_position(&rig, Duration::from_secs(30));
        core.place_protection();
        assert_eq!(core.protective_orders().len(), 2);
        rig.clock.advance(Duration::from_secs(300));
        core.enforce_placement_window();
        assert!(core.protection_deadline.is_none());
        assert!(core.position().unwrap().is_open());
        assert!(rig.halts.lock().unwrap().is_empty());
    }

    #[test]
    fn a_halted_task_does_not_sell_on_the_deadline() {
        let rig = Rig::new();
        let (mut core, _) = unconfirmed_position(&rig, Duration::from_secs(30));
        core.halted = true;
        rig.clock.advance(Duration::from_secs(60));
        core.enforce_placement_window();
        assert!(core.position().unwrap().is_open(), "no unrecorded order");
    }
}
