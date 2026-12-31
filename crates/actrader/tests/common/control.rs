//! Shared helpers for operator-control tests (feature 010): position and partial-fill setup on
//! the paper `ExecRig`, a fake-clock candle advance, and a driver for the CLI request inbox
//! (`<id>.control/`). Hermetic: manual clock, paused tokio time, `FakeExchange`, no network.
//!
//! The in-process desk client is added with the `ControlDesk` it talks to (Phase 2); everything
//! here works on types that exist before it.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::Duration as StdDuration;

use actrader::market::MarketTick;
use serde_json::Value;
use time::{Duration, OffsetDateTime};

use super::execution::{ExecRig, book, closed_candle, entry_action, forming_candle, px};
use super::policy::T0;

/// The closed-candle length of the Instance interval the rig runs on (5 m).
pub const CANDLE: StdDuration = StdDuration::from_secs(300);

/// Places the default limit entry (4.173 BTC at 100.20) and fills it through the limit: a flat
/// book first, then a forming candle that trades below the limit with plenty of volume. The rig
/// ends with an open, protected position and no resting entry.
pub async fn open_position(rig: &ExecRig) {
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry_action()).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.19", "100.4"],
        "200",
    ))])
    .await;
}

/// Places the default limit entry and lets a forming candle trade 16.7 through the limit: 1.67 of
/// the 4.173 fill (about 40 %) and the remainder keeps resting, so the rig holds a partially
/// filled entry with its protective stop sized to the filled part.
pub async fn open_partial_fill(rig: &ExecRig) {
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry_action()).await;
    rig.feed([MarketTick::Forming(forming_candle(
        T0,
        ["100.5", "101", "100.10", "100.4"],
        "16.7",
    ))])
    .await;
}

/// Places the default limit entry and leaves it resting, unfilled (the book never trades through).
pub async fn place_resting_entry(rig: &ExecRig) {
    rig.feed([MarketTick::Book(book("100.1", "100.2", T0))])
        .await;
    rig.handle.execute(entry_action()).await;
}

/// Moves the manual and the paused tokio clock forward by one candle and feeds the closed candle
/// that opened at `open_time` with the given OHLC; returns the next candle's open time.
pub async fn advance_candle(
    rig: &ExecRig,
    open_time: OffsetDateTime,
    ohlc: [&str; 4],
    volume: &str,
) -> OffsetDateTime {
    rig.harness.advance_all(CANDLE).await;
    rig.feed([MarketTick::Closed(closed_candle(open_time, ohlc, volume))])
        .await;
    open_time + Duration::minutes(5)
}

/// The books a position test reads its quantities from, as decimals.
pub fn quantity(text: &str) -> rust_decimal::Decimal {
    px(text)
}

/// Drives the CLI side of the request inbox the way `actrader` does: write a request with a temp
/// name then rename, list pending requests in name order, and read and remove an answer.
pub struct InboxDriver {
    dir: PathBuf,
}

impl InboxDriver {
    /// The inbox directory `dir` (created on first write, mode 0700).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn request_path(&self, request_id: &str) -> PathBuf {
        self.dir.join(format!("{request_id}.json"))
    }

    pub fn answer_path(&self, request_id: &str) -> PathBuf {
        self.dir.join(format!("{request_id}.answer.json"))
    }

    /// Writes `body` as `<request_id>.json` through a temp name and a rename, mode 0600.
    pub fn submit(&self, request_id: &str, body: &Value) -> PathBuf {
        actrader::paths::create_private_dir_all(&self.dir).expect("the inbox directory");
        let path = self.request_path(request_id);
        let bytes = serde_json::to_vec(body).expect("serialisable request");
        actrader::paths::write_private_file_atomic(&path, &bytes).expect("the request file");
        path
    }

    /// Pending request files (not answers, not temp names), in name order.
    pub fn pending(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut names: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.ends_with(".json") && !n.ends_with(".answer.json") && !n.starts_with('.')
                })
            })
            .collect();
        names.sort();
        names
    }

    /// The answer for `request_id`, if the Instance has written it.
    pub fn answer(&self, request_id: &str) -> Option<Value> {
        let text = std::fs::read_to_string(self.answer_path(request_id)).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Reads the answer and removes it, as the CLI does.
    pub fn take_answer(&self, request_id: &str) -> Option<Value> {
        let answer = self.answer(request_id)?;
        std::fs::remove_file(self.answer_path(request_id)).expect("remove the answer");
        Some(answer)
    }
}

// ---------------------------------------------------------------------------------------------
// The control desk rig (feature 010, Phase 2)
// ---------------------------------------------------------------------------------------------

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use actrader::audit::record::{ActionValues, OperatorActionEntry};
use actrader::audit::trail::TrailError;
use actrader::config::ResolvedConfig;
use actrader::config::settings::SettingsInForce;
use actrader::control::desk::{ControlDesk, ControlEnv, ControlTrail, DeskConfig, DeskHandle};
use actrader::control::fold::ControlFold;
use actrader::control::request::{
    ControlAction, ControlAnswer, ControlRequest, ControlStatus, KillStatus, Origin, PeakFlag,
};
use actrader::control::validate::{ControlFacts, DailyHaltFacts};
use actrader::domain::interval::Interval;
use actrader::domain::state::InstanceState;
use actrader::execution::position::PositionSnapshot;
use actrader::ids::{IdGenerator, InstanceId};
use actrader::policy::approval::AppendReceipt;
use actrader::policy::input::{Action, EvaluationInput, Phase};
use actrader::policy::risk_state::OpenPosition;
use rust_decimal::Decimal;
use uuid::Uuid;

use super::policy::{PolicyInput, dec};

/// An id generator that remembers what it handed out.
pub struct RecordingIds {
    inner: Arc<dyn IdGenerator>,
    pub drawn: Mutex<Vec<InstanceId>>,
}

impl RecordingIds {
    pub fn new(inner: Arc<dyn IdGenerator>) -> Self {
        Self {
            inner,
            drawn: Mutex::new(Vec::new()),
        }
    }
}

impl IdGenerator for RecordingIds {
    fn next_id(&self) -> InstanceId {
        let id = self.inner.next_id();
        self.drawn.lock().unwrap().push(id);
        id
    }
}

/// A trail for the desk that fails the first `fail_first` attempts (all of them with
/// `u32::MAX`), counts attempts, and otherwise writes to the rig's real shared trail.
pub struct ScriptedTrail {
    real: Arc<Mutex<actrader::audit::trail::TrailWriter>>,
    pub attempts: AtomicU32,
    pub fail_first: AtomicU32,
}

impl ScriptedTrail {
    pub fn new(real: Arc<Mutex<actrader::audit::trail::TrailWriter>>, fail_first: u32) -> Self {
        Self {
            real,
            attempts: AtomicU32::new(0),
            fail_first: AtomicU32::new(fail_first),
        }
    }

    pub fn attempts(&self) -> u32 {
        self.attempts.load(Ordering::SeqCst)
    }
}

impl ControlTrail for ScriptedTrail {
    fn append_operator_action(
        &self,
        entry: &OperatorActionEntry,
    ) -> Result<AppendReceipt, TrailError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        if attempt < self.fail_first.load(Ordering::SeqCst) {
            return Err(TrailError::Rejected(actrader::audit::record::RecordError {
                field: "trail",
                message: "injected write failure".into(),
            }));
        }
        self.real.append_operator_action(entry)
    }
}

/// The Instance as the desk sees it, held by the test.
pub struct FakeEnv {
    pub state: Mutex<InstanceState>,
    pub transitions: Mutex<Vec<(InstanceState, String)>>,
    pub unwritable: AtomicU32,
    /// Entry orders the test says rest on the exchange.
    pub resting: Mutex<Vec<Uuid>>,
    pub best_bid: Mutex<Option<Decimal>>,
    pub kill: Mutex<Option<KillStatus>>,
    /// A drawdown halt stays active (a resume from Killed lands in Halted).
    pub drawdown_halt: AtomicBool,
    /// A flatten from the kill is not yet confirmed.
    pub flatten_unconfirmed: AtomicBool,
    /// A daily-loss halt is active, and the audit trail is unwritable.
    pub daily_halt: AtomicBool,
    pub audit_halt: AtomicBool,
    /// Drawdown now (percent) and the limit; the peak and current equity the resume works from.
    pub drawdown_measured: Mutex<Decimal>,
    pub drawdown_limit: Mutex<Decimal>,
    pub peak: Mutex<Decimal>,
    pub equity: Mutex<Decimal>,
    /// Today's loss in quote currency, for the consequence figures.
    pub loss_today: Mutex<Decimal>,
    /// The 30-day AI spend halt, while the test says it is active, and how many resumes the desk
    /// applied to it (feature 012).
    pub ai_spend_halt: Mutex<Option<actrader::control::validate::AiSpendHaltFacts>>,
    pub ai_spend_resumed: AtomicU32,
    /// The peak choices the desk applied, in order.
    pub resumed: Mutex<Vec<PeakFlag>>,
    /// A decision cycle is running now, and how many the desk asked the runner for.
    pub cycle_running: AtomicBool,
    pub cycle_requests: AtomicU32,
    /// The Instance has no cycle runner to hand a requested cycle to.
    pub no_cycle_runner: AtomicBool,
    /// Every settings snapshot the desk asked the lifecycle record to hold, in order.
    pub snapshots: Mutex<Vec<actrader::config::settings::SettingsSnapshot>>,
    /// Where the desk saves and deletes Configuration Profiles; none until a test sets it.
    pub profiles_dir: Mutex<Option<PathBuf>>,
}

impl FakeEnv {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(InstanceState::Running),
            transitions: Mutex::new(Vec::new()),
            unwritable: AtomicU32::new(0),
            resting: Mutex::new(Vec::new()),
            best_bid: Mutex::new(Some(dec("100.1"))),
            kill: Mutex::new(None),
            drawdown_halt: AtomicBool::new(false),
            flatten_unconfirmed: AtomicBool::new(false),
            daily_halt: AtomicBool::new(false),
            audit_halt: AtomicBool::new(false),
            drawdown_measured: Mutex::new(dec("0")),
            drawdown_limit: Mutex::new(dec("8")),
            peak: Mutex::new(dec("1000")),
            equity: Mutex::new(dec("1000")),
            loss_today: Mutex::new(dec("0")),
            ai_spend_halt: Mutex::new(None),
            ai_spend_resumed: AtomicU32::new(0),
            resumed: Mutex::new(Vec::new()),
            cycle_running: AtomicBool::new(false),
            cycle_requests: AtomicU32::new(0),
            snapshots: Mutex::new(Vec::new()),
            no_cycle_runner: AtomicBool::new(false),
            profiles_dir: Mutex::new(None),
        }
    }

    fn position_qty(position: &PositionSnapshot) -> Decimal {
        position
            .position
            .as_ref()
            .map_or(Decimal::ZERO, |p| p.quantity)
    }
}

impl Default for FakeEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlEnv for FakeEnv {
    fn profiles_dir(&self) -> Option<PathBuf> {
        self.profiles_dir.lock().unwrap().clone()
    }

    fn consequence_figures(
        &self,
        _position: &PositionSnapshot,
    ) -> actrader::control::consequence::ConsequenceFigures {
        actrader::control::consequence::ConsequenceFigures {
            quote_asset: "USDT".to_owned(),
            allocation: dec("500"),
            capital: dec("500"),
            capital_day_start: dec("500"),
            peak_equity: dec("500"),
            loss_today: *self.loss_today.lock().unwrap(),
            drawdown_now: dec("0"),
            entries_today: 0,
            last_price: Some(dec("100")),
            avg_traded_value_per_interval: Some(dec("20000")),
            interval: actrader::domain::interval::Interval::M15,
            risk_per_trade_pct: dec("1"),
            position_value_cap_pct: dec("100"),
            daily_loss_pct: dec("3"),
            drawdown_pct: dec("8"),
        }
    }

    fn settings_changed(&self, snapshot: &actrader::config::settings::SettingsSnapshot) {
        self.snapshots.lock().unwrap().push(snapshot.clone());
    }

    fn facts(&self, position: &PositionSnapshot, _fold: &ControlFold) -> ControlFacts {
        ControlFacts {
            state: *self.state.lock().unwrap(),
            position_qty: Self::position_qty(position),
            min_quantity: dec("0.001"),
            position_closed_at: None,
            flatten_in_progress: self.flatten_unconfirmed.load(Ordering::SeqCst),
            close_in_progress: false,
            resting_entry_orders: self.resting.lock().unwrap().clone(),
            best_bid: *self.best_bid.lock().unwrap(),
            current_stop: position.position.as_ref().map(|p| p.stop_price),
            price_increment: dec("0.01"),
            cycle_running: self.cycle_running.load(Ordering::SeqCst),
            audit_halt_active: self.audit_halt.load(Ordering::SeqCst),
            daily_halt_active: self.daily_halt.load(Ordering::SeqCst),
            daily_halt: self
                .daily_halt
                .load(Ordering::SeqCst)
                .then(|| DailyHaltFacts {
                    measured: "3.4 %".to_owned(),
                    limit: "3 %".to_owned(),
                    resets: "automatic at the next daily reset (00:00 universal time)".to_owned(),
                }),
            drawdown_halt_active: self.drawdown_halt.load(Ordering::SeqCst),
            drawdown_measured: *self.drawdown_measured.lock().unwrap(),
            drawdown_limit: *self.drawdown_limit.lock().unwrap(),
            ai_spend_halt: self.ai_spend_halt.lock().unwrap().clone(),
            unreconciled_halt: false,
        }
    }

    fn values(&self, position: &PositionSnapshot) -> ActionValues {
        ActionValues {
            state: *self.state.lock().unwrap(),
            position_qty: Some(Self::position_qty(position)),
            stop: position.position.as_ref().map(|p| p.stop_price),
            peak: Some(*self.peak.lock().unwrap()),
            threshold: "unlimited".to_owned(),
        }
    }

    fn resumed_values(
        &self,
        position: &PositionSnapshot,
        _fold: &ControlFold,
        peak: PeakFlag,
    ) -> ActionValues {
        let mut values = self.values(position);
        values.state = if self.daily_halt.load(Ordering::SeqCst) {
            InstanceState::Halted
        } else {
            InstanceState::Running
        };
        if peak == PeakFlag::ResetPeak {
            values.peak = Some(*self.equity.lock().unwrap());
        }
        values
    }

    fn resume_ai_spend(&self) {
        self.ai_spend_resumed.fetch_add(1, Ordering::SeqCst);
        *self.ai_spend_halt.lock().unwrap() = None;
    }

    fn resume_drawdown(&self, peak: PeakFlag) {
        self.resumed.lock().unwrap().push(peak);
        self.drawdown_halt.store(false, Ordering::SeqCst);
        if peak == PeakFlag::ResetPeak {
            *self.peak.lock().unwrap() = *self.equity.lock().unwrap();
            *self.drawdown_measured.lock().unwrap() = dec("0");
        }
        if !self.daily_halt.load(Ordering::SeqCst) {
            self.transition(
                InstanceState::Running,
                "drawdown halt resumed by the Operator",
            );
        }
    }

    fn status(&self, position: &PositionSnapshot, _fold: &ControlFold) -> ControlStatus {
        ControlStatus {
            state: *self.state.lock().unwrap(),
            kill: self.kill.lock().unwrap().clone(),
            position_qty: Some(Self::position_qty(position)),
            open_orders: self.resting.lock().unwrap().clone(),
            halts: Vec::new(),
        }
    }

    fn evaluation_input(&self, action: Action, phase: Phase, cycle_id: Uuid) -> EvaluationInput {
        let held = OpenPosition {
            quantity: dec("4.173"),
            cost_basis: dec("418.1"),
            stop_price: dec("98"),
            ..OpenPosition::default()
        };
        let mut input = PolicyInput::new()
            .action_type(action.action_type.clone())
            .risk(|risk| risk.position = Some(held))
            .build();
        input.action = action;
        input.phase = phase;
        input.cycle_id = cycle_id;
        input
    }

    fn transition(&self, to: InstanceState, reason: &str) {
        *self.state.lock().unwrap() = to;
        self.transitions
            .lock()
            .unwrap()
            .push((to, reason.to_owned()));
    }

    fn trail_unwritable(&self, _error: &TrailError) {
        self.unwritable.fetch_add(1, Ordering::SeqCst);
    }

    fn request_cycle(&self) -> bool {
        self.cycle_requests.fetch_add(1, Ordering::SeqCst);
        !self.no_cycle_runner.load(Ordering::SeqCst)
    }
}

/// A desk over an execution rig: `desk.submit(request)` is the dashboard's way in.
pub struct DeskRig {
    pub rig: ExecRig,
    pub env: Arc<FakeEnv>,
    pub ids: Arc<RecordingIds>,
    pub trail: Arc<ScriptedTrail>,
    pub desk: DeskHandle,
    pub task: tokio::task::JoinHandle<()>,
}

impl DeskRig {
    /// A desk whose trail fails the first `fail_first` append attempts.
    pub fn start(rig: ExecRig, fail_first: u32) -> Self {
        Self::start_with_config(
            rig,
            fail_first,
            &ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1),
        )
    }

    /// [`DeskRig::start`] with the settings in force taken from `config`.
    pub fn start_with_config(rig: ExecRig, fail_first: u32, config: &ResolvedConfig) -> Self {
        let env = Arc::new(FakeEnv::new());
        let ids = Arc::new(RecordingIds::new(rig.harness.ids.clone()));
        let trail = Arc::new(ScriptedTrail::new(rig.trail.clone(), fail_first));
        let (desk, task) = ControlDesk::spawn(DeskConfig {
            instance_id: ids.next_id(),
            clock: rig.harness.clock.clone(),
            ids: ids.clone(),
            trail: trail.clone(),
            execution: rig.handle.clone(),
            env: env.clone(),
            approvals: None,
            kill: None,
            fold: ControlFold::new(),
            settings: Arc::new(SettingsInForce::from_resolved(config, T0)),
            interval: Interval::H1,
            allocation: Decimal::from(1000),
        });
        Self {
            rig,
            env,
            ids,
            trail,
            desk,
            task,
        }
    }

    /// A confirmed dashboard request for `action`, with a fresh UUID v7 id.
    pub fn request(&self, action: ControlAction) -> ControlRequest {
        ControlRequest {
            format: 1,
            request_id: *self.rig.harness.ids.next_id().as_uuid(),
            origin: Origin::dashboard("3f9a1c2b4d5e6f70"),
            requested_at: T0,
            action,
            confirmation_text: "confirmed".to_owned(),
            confirmed: true,
        }
    }

    pub async fn submit(&self, request: ControlRequest) -> ControlAnswer {
        self.desk
            .submit(request)
            .await
            .expect("the desk is running")
    }

    /// Every trail entry as `(kind, entry body)`, in order.
    pub fn trail_entries(&self) -> Vec<(String, Value)> {
        let text = std::fs::read_to_string(self.rig.dir.path().join("trail.jsonl")).expect("trail");
        text.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|l| {
                (
                    l["kind"].as_str().unwrap_or_default().to_owned(),
                    l["entry"].clone(),
                )
            })
            .collect()
    }

    /// How many order requests of `purpose` are on the trail.
    pub fn order_requests(&self, purpose: &str) -> usize {
        self.rig
            .execution_entries()
            .iter()
            .filter(|e| e["event"] == "order_request" && e["order"]["purpose"] == purpose)
            .count()
    }
}
