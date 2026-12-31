//! `InstanceViewState` (data-model.md §2, contracts/view-state.md): everything the Instance view
//! shows at one instant, built by the pure [`build`] from already-read inputs. Money and price
//! figures are strings copied from `output::PaperView` (the `status` code path); nothing here
//! computes a money figure and nothing here reads a file or the clock.

use rust_decimal::Decimal;
use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::approval_view::{
    HistoryRow, RequestView, ThresholdView, history, request_view, threshold_view,
};
use super::chart::{ChartModel, LineIn, LineKind, MarkerIn, MarkerKind};
use super::risk_panel::{self, RiskPanelEntry};
use crate::approval::fold::ApprovalFold;
use crate::approval::threshold::ThresholdState;
use crate::audit::ai_availability_file::{Reported, UNKNOWN_DETAIL};
use crate::audit::execution_entry::{ExecOrigin, ExitType, OrderSide, PositionStatus};
use crate::audit::records::RecordIndex;
use crate::audit::spend_entry::CycleMode;
use crate::audit::trades::{TradePosition, Trades};
use crate::clock::format_rfc3339;
use crate::config::limits::LimitKey;
use crate::control::banner::{self, Banner, BannerInput};
use crate::control::flatten::FlattenState;
use crate::control::fold::ControlFold;
use crate::control::request::{KillChoice, KillStatus, Origin};
use crate::domain::interval::Interval;
use crate::domain::state::InstanceState;
use crate::market::snapshot::{FeedStateView, MarketView};
use crate::output::{PaperView, money_text, percent_text, stale_reason, warm_up_row};
use crate::policy::PolicyEvaluation;
use crate::policy::risk_state::{HaltRule, InstanceRiskState};
use crate::store::Record;

pub const FORMAT: u32 = 1;
pub const SIMULATED_LABEL: &str = "SIMULATED — paper trading";
pub const NO_PRICE: &str = "not available — no price received yet";
pub const NO_POSITION: &str = "no open position";
pub const VALUED_AT: &str = "valued at best bid";
pub const TRADES_PER_PAGE: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Header {
    pub instance_id: String,
    pub exchange: String,
    pub pair: String,
    pub interval: String,
    pub mode: String,
    pub simulated_label: String,
    pub state: String,
    pub state_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connection {
    pub last_market_data_at: Option<String>,
    pub stale: bool,
    pub stale_reasons: Vec<String>,
    pub feed: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
// `Open` is the common case and the whole panel is one value; boxing would only add noise.
#[allow(clippy::large_enum_variant)]
pub enum PositionPanel {
    None {
        text: String,
    },
    Open {
        quantity: String,
        average_entry: String,
        current_value: String,
        unrealized: String,
        unrealized_pct: String,
        stop: Option<String>,
        target: Option<String>,
        distance_to_stop: String,
        distance_to_stop_pct: String,
        distance_to_target: String,
        distance_to_target_pct: String,
        valued_at: String,
        entry_record: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenOrderRow {
    pub order_id: String,
    pub purpose: String,
    pub side: String,
    pub price: String,
    pub quantity: String,
    pub filled_quantity: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CapitalPanel {
    pub allocation: String,
    pub free_cash: String,
    pub reserved_cash: String,
    pub equity: String,
    pub result_today: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TradeRow {
    pub position_id: String,
    pub status: String,
    pub entry_time: String,
    pub exit_time: Option<String>,
    pub result: Option<String>,
    pub entry_record: Option<String>,
    pub exit_record: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TradesPage {
    pub page: usize,
    pub per_page: usize,
    pub total: usize,
    pub older: Option<usize>,
    pub newer: Option<usize>,
    pub rows: Vec<TradeRow>,
}

/// A policy halt in force (data-model.md `InstanceViewState.halts`): what stopped new entries,
/// how far, and what clears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HaltBanner {
    pub rule: String,
    pub cause: String,
    pub measured: String,
    pub limit: String,
    pub since: String,
    pub resume: String,
    /// Always true: a halt stops new entries only (FR-013).
    pub exits_keep_working: bool,
}

/// Said under every halt.
pub const EXITS_KEEP_WORKING: &str = "Exits and protective stops keep working.";

pub fn halts(state: Option<&InstanceRiskState>) -> Vec<HaltBanner> {
    state.map_or_else(Vec::new, |state| {
        state
            .active_halts
            .iter()
            .map(|halt| HaltBanner {
                rule: halt.rule.as_str().replace('-', "_"),
                cause: match halt.rule {
                    HaltRule::InstanceDailyLoss => "daily loss limit reached",
                    HaltRule::InstanceDrawdown => "drawdown limit reached",
                    HaltRule::AiSpendDailyCap => "AI daily spend cap reached",
                    HaltRule::AiSpend30Day => "AI spend over 5 % of the allocation in 30 days",
                    HaltRule::Unreconciled { .. } => "state unsure after a restart or failed write",
                }
                .to_owned(),
                measured: format!("{}%", halt.measured),
                limit: format!("≤ {}%", halt.limit),
                since: format_rfc3339(halt.since),
                resume: halt.resume.text().to_owned(),
                exits_keep_working: true,
            })
            .collect()
    })
}

/// AI is unavailable, or its availability cannot be read (008,
/// contracts/ai-availability.md §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiBanner {
    /// A reason of the sidecar, or `unknown`.
    pub reason: String,
    pub detail: String,
    pub since: Option<String>,
    /// Always true: only new entries depend on the model.
    pub exits_keep_working: bool,
}

fn ai_banner(reported: Option<&Reported>) -> Option<AiBanner> {
    let (reason, detail, since) = match reported? {
        Reported::Unknown => ("unknown", UNKNOWN_DETAIL.to_owned(), None),
        Reported::Known(state) if state.available => return None,
        Reported::Known(state) => (
            state.reason.map_or("unknown", |r| r.as_str()),
            state.detail.clone().unwrap_or_default(),
            state.since.clone(),
        ),
    };
    Some(AiBanner {
        reason: reason.to_owned(),
        detail,
        since,
        exits_keep_working: true,
    })
}

/// What a first-cycle panel says happens at the close of the candle (data-model.md §2.6).
pub const FIRST_CYCLE_SENTENCE: &str =
    "the agent team looks at the market and decides to enter or take no action";

/// Said when cycles have completed and none traded (FR-022).
pub const NO_ACTION_TEXT: &str = "Cycles have completed and none has traded yet. A cycle that \
    decides to take no action is normal: the agent team only enters when the setup, the risk \
    limits and the policy all agree.";

/// The result of the audit-trail verification (research D13): `Failed` names the first failing
/// entry and the command to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Integrity {
    pub ok: bool,
    pub first_failing_seq: Option<u64>,
    pub command: Option<String>,
}

impl Integrity {
    pub fn ok() -> Self {
        Self {
            ok: true,
            first_failing_seq: None,
            command: None,
        }
    }

    pub fn failed(first_seq: u64, instance_id: &str) -> Self {
        Self {
            ok: false,
            first_failing_seq: Some(first_seq),
            command: Some(format!("actrader verify {instance_id}")),
        }
    }

    /// The warning every page shows when the check failed (FR-032).
    pub fn warning(&self) -> Option<String> {
        let (seq, command) = self.first_failing_seq.zip(self.command.as_deref())?;
        Some(format!(
            "record integrity check failed at entry {seq} — run: {command}"
        ))
    }
}

/// When the first cycle runs, until the first Decision Record exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirstCycle {
    /// The close of the current candle; `None` while warm-up is pending (no time is promised).
    pub at: Option<String>,
    pub server_now: String,
    pub warm_up: Option<String>,
    pub what_happens: String,
}

/// The "no action is normal" note and the record it links to (FR-022).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoActionNote {
    pub text: String,
    pub latest_record: String,
}

/// How the latest cycle was run when it ran reduced (feature 012, FR-019, FR-020): a quiet one
/// asked the Market Analyst alone; an escalated one went on to a full cycle, and says why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CycleModeNote {
    /// `reduced` or `reduced_escalated`.
    pub mode: String,
    pub text: String,
    /// Why a reduced cycle went on as a full one; absent for a quiet reduced cycle.
    pub escalation_reason: Option<String>,
}

impl CycleModeNote {
    /// The note for a cycle that ran in `mode`; `None` for every mode but the reduced ones, so a
    /// full cycle is left unmarked.
    pub fn of(mode: CycleMode, escalation_reason: Option<&str>) -> Option<Self> {
        let (label, text) = match mode {
            CycleMode::Reduced => (
                "reduced",
                "The latest cycle was reduced: the market was quiet, so only the Market Analyst ran.",
            ),
            CycleMode::ReducedEscalated => (
                "reduced_escalated",
                "The latest cycle started reduced and went on as a full cycle.",
            ),
            _ => return None,
        };
        Some(Self {
            mode: label.to_owned(),
            text: text.to_owned(),
            escalation_reason: escalation_reason.map(str::to_owned),
        })
    }
}

fn cycle_mode_note(inputs: &Inputs<'_>) -> Option<CycleModeNote> {
    let (mode, why) = inputs.cycle_mode?;
    CycleModeNote::of(mode, why)
}

/// A stopped Instance's final state (FR-025).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FinalState {
    pub reason: String,
    pub as_of: String,
    pub label: String,
    /// Present when a simulated position remains open.
    pub position_note: Option<String>,
}

/// The close of the candle that is forming at `now` (candles are aligned to the epoch).
fn candle_close(now: OffsetDateTime, interval: Interval) -> OffsetDateTime {
    let secs = i64::try_from(interval.duration().as_secs()).unwrap_or(i64::MAX);
    let close = (now.unix_timestamp().div_euclid(secs) + 1) * secs;
    OffsetDateTime::from_unix_timestamp(close).unwrap_or(now)
}

fn first_cycle(inputs: &Inputs<'_>) -> Option<FirstCycle> {
    if inputs.index.is_some_and(|i| !i.is_empty()) || is_final(inputs) {
        return None;
    }
    let pending = inputs
        .market
        .map(|m| &m.warm_up)
        .filter(|w| !w.complete)
        .map(warm_up_row);
    Some(FirstCycle {
        at: pending
            .is_none()
            .then(|| format_rfc3339(candle_close(inputs.now, inputs.record.interval))),
        server_now: format_rfc3339(inputs.now),
        warm_up: pending.map(|text| format!("warm-up: {text}")),
        what_happens: FIRST_CYCLE_SENTENCE.to_owned(),
    })
}

fn no_action_note(inputs: &Inputs<'_>) -> Option<NoActionNote> {
    let latest = inputs.index?.latest()?;
    inputs.trades.positions.is_empty().then(|| NoActionNote {
        text: NO_ACTION_TEXT.to_owned(),
        latest_record: latest.to_string(),
    })
}

fn is_final(inputs: &Inputs<'_>) -> bool {
    inputs.mode_label == "final" || inputs.record.state == InstanceState::Stopped
}

fn final_state(inputs: &Inputs<'_>, position: &PositionPanel) -> Option<FinalState> {
    if !is_final(inputs) {
        return None;
    }
    let record = inputs.record;
    let as_of = record
        .stopped_at
        .clone()
        .unwrap_or_else(|| record.state_changed_at.clone());
    let position_note = match position {
        PositionPanel::Open { stop, target, .. } => Some(format!(
            "simulated position remains open and is no longer monitored (stop {}, target {})",
            stop.as_deref().unwrap_or("none"),
            target.as_deref().unwrap_or("none"),
        )),
        PositionPanel::None { .. } => None,
    };
    Some(FinalState {
        reason: record.state_reason.clone(),
        label: format!("final stored state, as of {as_of}"),
        as_of,
        position_note,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstanceViewState {
    pub format: u32,
    pub version: u64,
    pub generated_at: String,
    pub mode_label: String,
    pub header: Header,
    pub connection: Connection,
    pub integrity: Integrity,
    pub halts: Vec<HaltBanner>,
    /// The daily AI spend cap holds entries (feature 012); absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_pause: Option<risk_panel::SpendPause>,
    /// The 30-day AI spend warning is raised (feature 012); absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_warning: Option<risk_panel::SpendWarning>,
    pub ai_unavailable: Option<AiBanner>,
    pub first_cycle: Option<FirstCycle>,
    pub no_action_note: Option<NoActionNote>,
    /// The latest cycle ran reduced (feature 012); absent for a full cycle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_mode_note: Option<CycleModeNote>,
    pub position: PositionPanel,
    pub orders: Vec<OpenOrderRow>,
    pub capital: CapitalPanel,
    pub risk: Vec<RiskPanelEntry>,
    pub trades: TradesPage,
    pub chart: ChartModel,
    pub final_state: Option<FinalState>,
    /// The Instance's own clock, for the countdown of a request (feature 009).
    pub instance_now: String,
    /// The request waiting for the Operator, if any.
    pub approval: Option<RequestView>,
    /// The requests that are no longer waiting, newest first.
    pub approval_history: Vec<HistoryRow>,
    /// The autonomy threshold in force and whether its control may be used.
    pub threshold: ThresholdView,
    /// The kill in force: who, when, the choice and how far a flatten got (feature 010).
    pub killed: Option<KilledView>,
    /// Why the Instance is Halted or Killed, what it measures now and what resumes it; absent in
    /// every other state (feature 010, data-model.md §7).
    pub banner: Option<Banner>,
    /// The Operator Actions on the trail, newest first (feature 010).
    pub operator_actions: Vec<OperatorActionRow>,
    /// Which manual position controls may be used now, and why not (feature 010, user story 4).
    pub controls: ControlsView,
}

/// One manual control: usable, or the reason it is not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlState {
    pub enabled: bool,
    /// Why the control is off; empty when it is on.
    pub reason: String,
}

impl ControlState {
    fn on() -> Self {
        Self {
            enabled: true,
            reason: String::new(),
        }
    }

    fn off(reason: &str) -> Self {
        Self {
            enabled: false,
            reason: reason.to_owned(),
        }
    }
}

/// The four manual controls of the position and the entry order they act on (user story 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlsView {
    pub close: ControlState,
    pub cancel_entry: ControlState,
    pub tighten_stop: ControlState,
    pub request_cycle: ControlState,
    /// The resting entry order the cancel acts on, if one rests.
    pub entry_order_id: Option<String>,
    /// The stop in force, for the tighten dialog.
    pub current_stop: Option<String>,
}

/// What each manual control may do given the lifecycle state, the position and the resting
/// orders. The desk decides again when the control arrives; this only says why a button is off.
fn controls(
    state: InstanceState,
    position: &PositionPanel,
    orders: &[OpenOrderRow],
) -> ControlsView {
    let (held, stop) = match position {
        PositionPanel::Open { stop, .. } => (true, stop.clone()),
        PositionPanel::None { .. } => (false, None),
    };
    let entry = orders
        .iter()
        .find(|o| o.purpose == "entry")
        .map(|o| o.order_id.clone());
    let live = matches!(
        state,
        InstanceState::Running | InstanceState::Halted | InstanceState::Killed
    );
    let gate = |reason: &str, ok: bool, why: &str| {
        if !live {
            ControlState::off("The Instance is not running.")
        } else if ok {
            ControlState::on()
        } else {
            ControlState::off(&format!("{reason}{why}"))
        }
    };
    let killed = state == InstanceState::Killed;
    let close = if killed {
        ControlState::off("The Instance is Killed; resume it or let the flatten finish.")
    } else {
        gate("", held, "No position is open.")
    };
    let tighten = if killed {
        ControlState::off("The Instance is Killed; its stop stays as it is.")
    } else {
        gate(
            "",
            held,
            "No position is open, so there is no stop to tighten.",
        )
    };
    let cancel = gate(
        "",
        entry.is_some(),
        "No entry order is resting. Reject the approval request instead, if one waits.",
    );
    let cycle = match state {
        InstanceState::Running => ControlState::on(),
        InstanceState::Halted if held => ControlState::on(),
        InstanceState::Halted => {
            ControlState::off("Halted with no position: a cycle could do nothing.")
        }
        InstanceState::Killed => ControlState::off("The Instance is Killed and runs no cycles."),
        _ => ControlState::off("The Instance is not running."),
    };
    ControlsView {
        close,
        cancel_entry: cancel,
        tighten_stop: tighten,
        request_cycle: cycle,
        entry_order_id: entry,
        current_stop: stop,
    }
}

/// One Operator Action as the history shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OperatorActionRow {
    pub at: String,
    pub action_type: String,
    pub origin: String,
    pub outcome: String,
    /// What the refusal said, when the action was refused.
    pub reason: Option<String>,
    pub state_before: String,
    pub state_after: String,
    /// `Kill switch` for a kill, `Operator-initiated` for a control on the position or a cycle,
    /// empty for a resume (feature 010, user story 4).
    pub mark: &'static str,
}

/// The mark an Operator Action carries in the history.
fn action_mark(action_type: &str) -> &'static str {
    match action_type {
        "kill" => "Kill switch",
        "close_position" | "cancel_entry" | "tighten_stop" | "request_cycle" => {
            "Operator-initiated"
        }
        _ => "",
    }
}

/// How many Operator Actions the page keeps.
const OPERATOR_ACTIONS_SHOWN: usize = 20;

fn word<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn operator_actions(fold: Option<&ControlFold>) -> Vec<OperatorActionRow> {
    fold.map_or_else(Vec::new, |fold| {
        fold.history
            .iter()
            .rev()
            .take(OPERATOR_ACTIONS_SHOWN)
            .map(|entry| OperatorActionRow {
                at: format_rfc3339(entry.at),
                mark: action_mark(&word(&entry.action_type)),
                action_type: word(&entry.action_type),
                origin: match &entry.origin {
                    Origin::Dashboard { session } => format!("dashboard, session {session}"),
                    Origin::CommandLine => "command line".to_owned(),
                },
                outcome: word(&entry.outcome),
                reason: entry.refusal.as_ref().map(|r| r.message.clone()),
                state_before: entry.before.state.as_str().to_owned(),
                state_after: entry.after.state.as_str().to_owned(),
            })
            .collect()
    })
}

fn banner(inputs: &Inputs<'_>, position: &PositionPanel, open_orders: usize) -> Option<Banner> {
    let summary = inputs.risk_state.map(InstanceRiskState::summary);
    let halts = inputs.risk_state.map_or(&[][..], |s| &s.active_halts[..]);
    let position_qty = match position {
        PositionPanel::Open { quantity, .. } => quantity.parse().unwrap_or_default(),
        PositionPanel::None { .. } => Decimal::ZERO,
    };
    let kill = inputs.control.and_then(|fold| fold.kill.as_ref()).map(|k| {
        let (flatten, residual) = match &k.flatten {
            None => ("none: the positions were kept".to_owned(), None),
            Some(FlattenState::Confirmed { residual }) => ("confirmed".to_owned(), *residual),
            Some(other) => (format!("unconfirmed: {other:?}"), None),
        };
        KillStatus {
            choice: k.choice,
            origin: k.origin.clone(),
            at: k.at,
            flatten,
            residual,
        }
    });
    banner::derive(&BannerInput {
        state: inputs.record.state,
        halts,
        summary: summary.as_ref(),
        audit_unwritable: false,
        kill: kill.as_ref(),
        position_qty,
        open_orders,
        now: inputs.now,
    })
}

/// A kill in force as the page shows it (contracts/dashboard-control-http.md, view state).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KilledView {
    /// `keep_positions` or `flatten`.
    pub choice: &'static str,
    pub at: String,
    /// `dashboard, session <id>` or `command line`.
    pub origin: String,
    /// `none: the positions were kept`, `confirmed`, or what is still unconfirmed.
    pub flatten: String,
    /// What a confirmed flatten left below the minimum order size.
    pub residual: Option<String>,
    /// A flatten that is not confirmed yet: the position is not sold.
    pub unconfirmed: bool,
}

fn killed(fold: Option<&ControlFold>) -> Option<KilledView> {
    let kill = fold?.kill.as_ref()?;
    let (flatten, residual, unconfirmed) = match &kill.flatten {
        None => ("none: the positions were kept".to_owned(), None, false),
        Some(FlattenState::Confirmed { residual }) => (
            "confirmed".to_owned(),
            residual.map(|r| r.to_string()),
            false,
        ),
        Some(other) => (format!("unconfirmed: {other:?}"), None, true),
    };
    Some(KilledView {
        choice: match kill.choice {
            KillChoice::KeepPositions => "keep_positions",
            KillChoice::Flatten => "flatten",
        },
        at: format_rfc3339(kill.at),
        origin: match &kill.origin {
            Origin::Dashboard { session } => format!("dashboard, session {session}"),
            Origin::CommandLine => "command line".to_owned(),
        },
        flatten,
        residual,
        unconfirmed,
    })
}

/// Whether the Instance's process is still running, halted or not: a request nobody decided
/// before it ended is "ended without a decision" (FR-022).
fn instance_alive(state: InstanceState) -> bool {
    matches!(state, InstanceState::Running | InstanceState::Halted)
}

/// The threshold control's value and whether it may be used: not once the Instance has stopped,
/// and not before the trading rules say how many decimals a value may have (US2.8).
fn threshold(inputs: &Inputs<'_>) -> ThresholdView {
    let state = inputs.approval.map_or_else(
        || ThresholdState::new(inputs.record.mode),
        |fold| fold.threshold.clone(),
    );
    let decimals = inputs
        .market
        .map(|view| view.rules.price_increment.normalize().scale());
    let reason = if inputs.mode_label == "final" || inputs.record.state != InstanceState::Running {
        Some("The Instance is not running, so the threshold cannot be changed.".to_owned())
    } else if decimals.is_none() {
        Some(
            "The pair's trading rules are not loaded yet, so the allowed decimal places are unknown."
                .to_owned(),
        )
    } else {
        None
    };
    threshold_view(&state, inputs.record.pair.quote(), decimals, reason)
}

/// Everything [`build`] reads.
pub struct Inputs<'a> {
    pub record: &'a Record,
    pub market: Option<&'a MarketView>,
    pub paper: Option<&'a PaperView>,
    pub trades: &'a Trades,
    pub index: Option<&'a RecordIndex>,
    pub chart: ChartModel,
    pub trades_page: usize,
    pub mode_label: &'static str,
    pub now: OffsetDateTime,
    /// The Instance's risk state (005 sidecar); `None` until its first risk evaluation.
    pub risk_state: Option<&'a InstanceRiskState>,
    /// The AI availability sidecar; `None` with no file or a terminal Instance.
    pub ai: Option<&'a Reported>,
    /// The latest policy evaluation on the trail, for the per-action limits.
    pub latest: Option<&'a PolicyEvaluation>,
    /// How the latest cycle ran against the AI spend controls, and why it escalated.
    pub cycle_mode: Option<(CycleMode, Option<&'a str>)>,
    /// The limit in force for each key (the Instance's own settings).
    pub limit_of: &'a dyn Fn(LimitKey) -> Decimal,
    /// The latest audit-trail verification result (research D13).
    pub integrity: Integrity,
    /// What the `approval` entries of the trail say; `None` when they were not read.
    pub approval: Option<&'a ApprovalFold>,
    /// What the `operator_action` entries of the trail say; `None` when they were not read.
    pub control: Option<&'a ControlFold>,
}

fn exit_rule(exit: ExitType) -> &'static str {
    match exit {
        ExitType::Stop => "stop",
        ExitType::Target => "target",
        ExitType::AgentExit => "agent_exit",
        ExitType::Time => "time",
        ExitType::Forced => "forced",
    }
}

/// The cycles whose decisions moved the position, first to last: its decision references or, when
/// the trail names none on the position's own entries, the decisions that placed its orders (the
/// entry order first).
pub(super) fn decision_cycles(trade: &TradePosition) -> Vec<Uuid> {
    let mut cycles: Vec<Uuid> = trade
        .position
        .decision_refs
        .iter()
        .map(|r| r.cycle_id)
        .collect();
    if cycles.is_empty() {
        let mut orders: Vec<_> = trade.orders.iter().map(|o| &o.order).collect();
        orders.sort_by_key(|o| o.order_id != trade.position.entry_order_id);
        for order in orders {
            if let ExecOrigin::Decision(d) = &order.origin
                && !cycles.contains(&d.cycle_id)
            {
                cycles.push(d.cycle_id);
            }
        }
    }
    cycles
}

fn record_of(trade: &TradePosition, index: Option<&RecordIndex>, last: bool) -> Option<String> {
    let cycles = decision_cycles(trade);
    let cycle = if last { cycles.last() } else { cycles.first() }?;
    index?.record_of_cycle(cycle).map(|id| id.to_string())
}

/// The link of a position's exit: the exiting cycle's record for an agent exit, the entry record
/// for a system rule (research D6) with the rule to highlight.
fn exit_link(
    trade: &TradePosition,
    index: Option<&RecordIndex>,
) -> (Option<String>, Option<String>) {
    match trade.position.exit_type {
        Some(ExitType::AgentExit) if decision_cycles(trade).len() > 1 => {
            (record_of(trade, index, true), None)
        }
        Some(rule) => (
            record_of(trade, index, false),
            Some(exit_rule(rule).to_owned()),
        ),
        None => (None, None),
    }
}

/// Fill markers for the chart: one entry marker per position, one exit marker per closed one.
pub fn markers(trades: &Trades, index: Option<&RecordIndex>) -> Vec<MarkerIn> {
    let mut out = Vec::new();
    for trade in &trades.positions {
        let p = &trade.position;
        out.push(MarkerIn {
            kind: MarkerKind::Entry,
            position_id: p.position_id.to_string(),
            time: p.opened_at,
            price: p.average_entry,
            record: record_of(trade, index, false),
            rule: None,
        });
        if let (PositionStatus::Closed, Some(closed_at)) = (p.status, p.closed_at) {
            let (record, rule) = exit_link(trade, index);
            let price = trade
                .orders
                .iter()
                .filter(|o| o.order.side == OrderSide::Sell)
                .flat_map(|o| o.fills.iter())
                .last()
                .map_or(p.average_entry, |fill| fill.price);
            out.push(MarkerIn {
                kind: MarkerKind::Exit,
                position_id: p.position_id.to_string(),
                time: closed_at,
                price,
                record,
                rule,
            });
        }
    }
    out
}

/// Entry/stop/target lines for the open position (stop and target only when set).
pub fn lines(paper: Option<&PaperView>) -> Vec<LineIn> {
    let Some(position) = paper.and_then(|p| p.position.as_ref()) else {
        return Vec::new();
    };
    let mut out = vec![
        LineIn {
            kind: LineKind::Entry,
            price: position.average_entry,
        },
        LineIn {
            kind: LineKind::Stop,
            price: position.stop_price,
        },
    ];
    if let Some(target) = position.target_price {
        out.push(LineIn {
            kind: LineKind::Target,
            price: target,
        });
    }
    out
}

fn header(record: &Record) -> Header {
    Header {
        instance_id: record.id.to_string(),
        exchange: record.exchange.as_str().to_owned(),
        pair: record.pair.to_string(),
        interval: record.interval.as_str().to_owned(),
        mode: record.mode.as_str().to_owned(),
        simulated_label: SIMULATED_LABEL.to_owned(),
        state: record.state.as_str().to_owned(),
        state_reason: record.state_reason.clone(),
    }
}

fn connection(market: Option<&MarketView>) -> Connection {
    let Some(view) = market else {
        return Connection {
            last_market_data_at: None,
            stale: true,
            stale_reasons: vec!["no data yet".to_owned()],
            feed: "polling only".to_owned(),
        };
    };
    let last = [
        view.last_received.bid_ask,
        view.last_received.candles,
        view.last_received.volume,
    ]
    .into_iter()
    .flatten()
    .max();
    Connection {
        last_market_data_at: last.map(format_rfc3339),
        stale: view.stale.stale,
        stale_reasons: view
            .stale
            .reasons
            .iter()
            .map(|r| stale_reason(*r).to_owned())
            .collect(),
        feed: match view.feed.state {
            FeedStateView::Live => "live",
            FeedStateView::ReconnectingPolling => "reconnecting, polling",
            FeedStateView::PollingOnly => "polling only",
        }
        .to_owned(),
    }
}

fn position_panel(
    paper: Option<&PaperView>,
    trades: &Trades,
    index: Option<&RecordIndex>,
) -> PositionPanel {
    let Some((view, position)) = paper.and_then(|v| v.position.as_ref().map(|p| (v, p))) else {
        return PositionPanel::None {
            text: NO_POSITION.to_owned(),
        };
    };
    let na = || NO_PRICE.to_owned();
    let valuation = view.valuation.as_ref();
    let entry_record = trades
        .positions
        .iter()
        .find(|t| t.position.position_id == position.position_id)
        .and_then(|t| record_of(t, index, false));
    PositionPanel::Open {
        quantity: position.quantity.normalize().to_string(),
        average_entry: money_text(position.average_entry),
        current_value: valuation.map_or_else(na, |v| money_text(v.current_value)),
        unrealized: view.unrealized.map_or_else(na, money_text),
        unrealized_pct: valuation.map_or_else(na, |v| percent_text(v.unrealized_pct)),
        stop: Some(money_text(position.stop_price)),
        target: position.target_price.map(money_text),
        distance_to_stop: valuation.map_or_else(na, |v| money_text(v.distance_to_stop)),
        distance_to_stop_pct: valuation.map_or_else(na, |v| percent_text(v.distance_to_stop_pct)),
        distance_to_target: valuation
            .and_then(|v| v.distance_to_target)
            .map_or_else(na, money_text),
        distance_to_target_pct: valuation
            .and_then(|v| v.distance_to_target_pct)
            .map_or_else(na, percent_text),
        valued_at: VALUED_AT.to_owned(),
        entry_record,
    }
}

fn orders(paper: Option<&PaperView>) -> Vec<OpenOrderRow> {
    paper.map_or_else(Vec::new, |view| {
        view.open_orders
            .iter()
            .map(|o| OpenOrderRow {
                order_id: o.order_id.to_string(),
                purpose: o.purpose.as_str().to_owned(),
                side: format!("{:?}", o.side).to_lowercase(),
                price: o
                    .limit_price
                    .or(o.stop_price)
                    .map_or_else(|| "market".to_owned(), money_text),
                quantity: o.quantity.normalize().to_string(),
                filled_quantity: o.filled_quantity.normalize().to_string(),
                status: o.status.as_str().to_owned(),
            })
            .collect()
    })
}

fn realized_today(trades: &Trades, now: OffsetDateTime) -> Decimal {
    let midnight = now.replace_time(time::Time::MIDNIGHT);
    trades
        .positions
        .iter()
        .map(|t| &t.position)
        .filter(|p| p.closed_at.is_some_and(|at| at >= midnight))
        .map(|p| p.net_result)
        .sum()
}

fn capital(paper: Option<&PaperView>, trades: &Trades, now: OffsetDateTime) -> CapitalPanel {
    let Some(view) = paper else {
        return CapitalPanel {
            allocation: "not available".to_owned(),
            free_cash: "not available".to_owned(),
            reserved_cash: "not available".to_owned(),
            equity: "not available".to_owned(),
            result_today: "not available".to_owned(),
        };
    };
    let account = &view.account;
    let quote = &account.quote_asset;
    let equity_value = match (&view.position, &view.valuation) {
        (None, _) => Some(Decimal::ZERO),
        (Some(_), Some(v)) => Some(v.current_value),
        (Some(_), None) => None,
    };
    let unrealized = match (&view.position, view.unrealized) {
        (None, _) => Some(Decimal::ZERO),
        (Some(_), unrealized) => unrealized,
    };
    CapitalPanel {
        allocation: format!("{} {quote}", account.allocation.normalize()),
        free_cash: money_text(account.cash_free),
        reserved_cash: account.cash_reserved.normalize().to_string(),
        equity: equity_value.map_or_else(
            || NO_PRICE.to_owned(),
            |v| money_text(account.cash_free + account.cash_reserved + v),
        ),
        result_today: unrealized.map_or_else(
            || NO_PRICE.to_owned(),
            |u| money_text(realized_today(trades, now) + u),
        ),
    }
}

fn trades_page(trades: &Trades, page: usize, index: Option<&RecordIndex>) -> TradesPage {
    let total = trades.positions.len();
    let pages = total.div_ceil(TRADES_PER_PAGE).max(1);
    let page = if (1..=pages).contains(&page) { page } else { 1 };
    let rows = trades
        .positions
        .iter()
        .skip((page - 1) * TRADES_PER_PAGE)
        .take(TRADES_PER_PAGE)
        .map(|t| {
            let p = &t.position;
            let closed = p.status == PositionStatus::Closed;
            let (exit_record, rule) = if closed {
                exit_link(t, index)
            } else {
                (None, None)
            };
            TradeRow {
                position_id: p.position_id.to_string(),
                status: if closed { "closed" } else { "open" }.to_owned(),
                entry_time: format_rfc3339(p.opened_at),
                exit_time: p.closed_at.map(format_rfc3339),
                result: closed.then(|| money_text(p.net_result)),
                entry_record: record_of(t, index, false),
                exit_record: exit_record.map(|r| match rule {
                    Some(rule) if p.exit_type != Some(ExitType::AgentExit) => {
                        format!("{r}?highlight=exit&rule={rule}")
                    }
                    _ => r,
                }),
            }
        })
        .collect();
    TradesPage {
        page,
        per_page: TRADES_PER_PAGE,
        total,
        older: (page < pages).then_some(page + 1),
        newer: (page > 1).then_some(page - 1),
        rows,
    }
}

/// Build the view. `previous` supplies the version: it increases only when the content (anything
/// but `version` and `generated_at`) differs from the previous state.
pub fn build(inputs: &Inputs<'_>, previous: Option<&InstanceViewState>) -> InstanceViewState {
    let position = position_panel(inputs.paper, inputs.trades, inputs.index);
    let order_rows = orders(inputs.paper);
    let view_controls = controls(inputs.record.state, &position, &order_rows);
    let mut state = InstanceViewState {
        format: FORMAT,
        version: 0,
        generated_at: format_rfc3339(inputs.now),
        mode_label: inputs.mode_label.to_owned(),
        header: header(inputs.record),
        connection: connection(inputs.market),
        integrity: inputs.integrity.clone(),
        halts: halts(inputs.risk_state),
        spend_pause: risk_panel::spend_pause(inputs.risk_state, inputs.now),
        spend_warning: risk_panel::spend_warning(inputs.risk_state),
        ai_unavailable: ai_banner(inputs.ai),
        first_cycle: first_cycle(inputs),
        no_action_note: no_action_note(inputs),
        cycle_mode_note: cycle_mode_note(inputs),
        final_state: final_state(inputs, &position),
        position,
        orders: order_rows,
        capital: capital(inputs.paper, inputs.trades, inputs.now),
        risk: risk_panel::entries(&risk_panel::Inputs {
            limit_of: inputs.limit_of,
            state: inputs.risk_state,
            latest: inputs.latest,
            now: inputs.now,
        }),
        trades: trades_page(inputs.trades, inputs.trades_page, inputs.index),
        chart: inputs.chart.clone(),
        instance_now: format_rfc3339(inputs.now),
        // A request of an Instance that is no longer running waits for no one: it moves to the
        // history as "ended without a decision" and the panel offers no control (FR-022).
        approval: inputs
            .approval
            .filter(|_| instance_alive(inputs.record.state))
            .and_then(ApprovalFold::pending)
            .map(|outcome| request_view(outcome, inputs.market)),
        approval_history: inputs
            .approval
            .map(|fold| history(fold, instance_alive(inputs.record.state)))
            .unwrap_or_default(),
        threshold: threshold(inputs),
        killed: killed(inputs.control),
        banner: None,
        operator_actions: operator_actions(inputs.control),
        controls: view_controls,
    };
    state.banner = banner(inputs, &state.position, state.orders.len());
    state.version = match previous {
        None => 1,
        Some(prev) => {
            let mut same = prev.clone();
            same.version = 0;
            same.generated_at.clone_from(&state.generated_at);
            // The server's now moves every refresh; it is not content.
            if let (Some(old), Some(new)) = (same.first_cycle.as_mut(), state.first_cycle.as_ref())
            {
                old.server_now.clone_from(&new.server_now);
            }
            // Likewise the Instance's clock.
            same.instance_now.clone_from(&state.instance_now);
            if same == state {
                prev.version
            } else {
                prev.version + 1
            }
        }
    };
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::trades::TradePosition;
    use crate::config::ResolvedConfig;
    use crate::domain::interval::Interval;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use crate::store::SCHEMA_VERSION;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-12-21 10:07:12 UTC);

    fn record() -> Record {
        let config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::M15);
        Record {
            schema_version: SCHEMA_VERSION,
            id: SequenceIdGenerator::new().next_id(),
            exchange: config.exchange.value,
            pair: config.pair.value.clone(),
            interval: config.interval.value,
            mode: config.mode.value,
            allocation: config.allocation.value,
            settings: Vec::new(),
            state: crate::domain::state::InstanceState::Running,
            state_reason: "startup complete".to_owned(),
            state_changed_at: "2026-12-21T10:00:00Z".to_owned(),
            transitions: Vec::new(),
            dashboard_address: None,
            pid: 1,
            started_at: "2026-12-21T10:00:00Z".to_owned(),
            stopped_at: None,
            settings_snapshot: None,
            superseded_by: None,
            orderly_stop: None,
            last_liveness_at: None,
            recovery: None,
        }
    }

    fn json_position(status: &str, closed_at: Option<&str>, net: &str) -> serde_json::Value {
        serde_json::json!({
            "position_id": "00000000-0000-4000-8000-000000000001", "status": status,
            "quantity": "0.01", "average_entry": "64000", "cost_basis": "640",
            "stop_price": "63000", "target_price": "66000", "stop_order_id": null,
            "target_order_id": null, "protection_generation": 0, "time_exit_at": null,
            "entry_order_id": "00000000-0000-4000-8000-000000000002",
            "opened_at": "2026-12-21T09:00:00Z", "closed_at": closed_at,
            "exit_type": closed_at.map(|_| "stop"), "gross_result": net, "fees_quote": "0",
            "net_result": net, "gap_risk_quote": "0",
            "decision_refs": [], "dust_quantity": "0", "bought_value": "640",
            "bought_quantity": "0.01", "sold_value": "630", "sold_quantity": "0.01"
        })
    }

    fn paper(bid: Option<&str>, with_position: bool) -> PaperView {
        let position: Option<crate::execution::Position> = with_position
            .then(|| serde_json::from_value(json_position("open", None, "0")).unwrap());
        let bid: Option<Decimal> = bid.map(|b| b.parse().unwrap());
        let valuation = position
            .as_ref()
            .zip(bid)
            .map(|(p, b)| crate::output::PositionValuation::of(p, b));
        let unrealized = position
            .as_ref()
            .zip(bid)
            .map(|(p, b)| p.quantity * (b - p.average_entry));
        PaperView {
            account: serde_json::from_value(serde_json::json!({
                "quote_asset": "USDT", "base_asset": "BTC", "allocation": "1000",
                "cash_free": "357.90", "cash_reserved": "0", "base_held": "0.01",
                "base_committed": "0", "dust": "0", "fees_paid_quote": "0",
                "total_bought_quantity": "0", "total_sold_quantity": "0",
                "total_buy_cost": "0", "total_sale_proceeds": "0"
            }))
            .unwrap_or_else(|e| panic!("account json: {e}")),
            position,
            open_orders: Vec::new(),
            last_event_cycle_at: None,
            unprotected_reason: None,
            unrealized,
            monitoring: "active".to_owned(),
            valuation,
        }
    }

    fn default_limit(key: LimitKey) -> Decimal {
        key.spec().default
    }

    fn inputs<'a>(
        record: &'a Record,
        paper: Option<&'a PaperView>,
        trades: &'a Trades,
    ) -> Inputs<'a> {
        Inputs {
            risk_state: None,
            ai: None,
            latest: None,
            cycle_mode: None,
            limit_of: &default_limit,
            record,
            market: None,
            paper,
            trades,
            index: None,
            chart: super::super::chart::layout(&[], Interval::M15, &[], &[]),
            trades_page: 1,
            mode_label: "live",
            now: NOW,
            integrity: Integrity::ok(),
            approval: None,
            control: None,
        }
    }

    #[test]
    fn first_cycle_is_the_close_of_the_current_candle_for_every_interval() {
        for (interval, at) in [
            (Interval::M5, "2026-12-21T10:10:00Z"),
            (Interval::M15, "2026-12-21T10:15:00Z"),
            (Interval::M30, "2026-12-21T10:30:00Z"),
            (Interval::H1, "2026-12-21T11:00:00Z"),
            (Interval::H4, "2026-12-21T12:00:00Z"),
            (Interval::D1, "2026-12-22T00:00:00Z"),
        ] {
            assert_eq!(
                format_rfc3339(candle_close(NOW, interval)),
                at,
                "{interval}"
            );
        }
        // Exactly on a close the forming candle is the next one.
        assert_eq!(
            format_rfc3339(candle_close(
                datetime!(2026-12-21 10:15:00 UTC),
                Interval::M15
            )),
            "2026-12-21T10:30:00Z"
        );
    }

    #[test]
    fn first_cycle_names_the_time_the_server_now_and_what_happens() {
        let record = record();
        let trades = Trades::default();
        let state = build(&inputs(&record, None, &trades), None);
        let first = state.first_cycle.expect("no record yet");
        assert_eq!(first.at.as_deref(), Some("2026-12-21T10:15:00Z"));
        assert_eq!(first.server_now, "2026-12-21T10:07:12Z");
        assert_eq!(first.warm_up, None);
        assert_eq!(first.what_happens, FIRST_CYCLE_SENTENCE);
        assert_eq!(state.no_action_note, None, "no cycle has completed");
        assert_eq!(state.final_state, None);
    }

    #[test]
    fn the_server_now_alone_does_not_make_a_new_version() {
        let record = record();
        let trades = Trades::default();
        let first = build(&inputs(&record, None, &trades), None);
        let mut later = inputs(&record, None, &trades);
        later.now = NOW + time::Duration::seconds(3);
        let next = build(&later, Some(&first));
        assert_eq!(next.version, first.version);
        assert_ne!(next.generated_at, first.generated_at);
    }

    #[test]
    fn integrity_failure_names_the_entry_and_the_command() {
        let record = record();
        let trades = Trades::default();
        let mut with = inputs(&record, None, &trades);
        with.integrity = Integrity::failed(7, "abc");
        let state = build(&with, None);
        assert!(!state.integrity.ok);
        assert_eq!(state.integrity.first_failing_seq, Some(7));
        assert_eq!(
            state.integrity.warning().as_deref(),
            Some("record integrity check failed at entry 7 — run: actrader verify abc")
        );
        assert_eq!(Integrity::ok().warning(), None);
    }

    #[test]
    fn a_stopped_instance_carries_its_final_state() {
        let mut record = record();
        record.state = InstanceState::Stopped;
        record.state_reason = "stopped by the Operator".to_owned();
        record.stopped_at = Some("2026-12-21T10:05:00Z".to_owned());
        let trades = Trades::default();
        let open = paper(Some("64210"), true);
        let state = build(&inputs(&record, Some(&open), &trades), None);
        let fin = state.final_state.expect("stopped");
        assert_eq!(fin.reason, "stopped by the Operator");
        assert_eq!(fin.label, "final stored state, as of 2026-12-21T10:05:00Z");
        let note = fin.position_note.expect("a position is open");
        assert!(note.contains("simulated position remains open and is no longer monitored"));
        assert!(note.contains("63000"), "{note}");
        assert_eq!(
            state.first_cycle, None,
            "a stopped Instance has no next cycle"
        );

        let flat = build(&inputs(&record, None, &trades), None);
        assert_eq!(flat.final_state.expect("stopped").position_note, None);
    }

    #[test]
    fn header_says_simulated_and_names_the_instance() {
        let record = record();
        let trades = Trades::default();
        let state = build(&inputs(&record, None, &trades), None);
        assert_eq!(state.header.simulated_label, "SIMULATED — paper trading");
        assert_eq!(state.header.pair, "BTC/USDT");
        assert_eq!(state.header.mode, "paper");
        assert_eq!(state.header.state, "Running");
        assert_eq!(state.mode_label, "live");
        assert_eq!(state.format, 1);
    }

    #[test]
    fn no_position_says_so() {
        let record = record();
        let trades = Trades::default();
        let view = paper(None, false);
        let state = build(&inputs(&record, Some(&view), &trades), None);
        assert_eq!(
            state.position,
            PositionPanel::None {
                text: "no open position".to_owned()
            }
        );
    }

    #[test]
    fn open_position_figures_equal_the_paper_view_strings() {
        let record = record();
        let trades = Trades::default();
        let view = paper(Some("64210"), true);
        let state = build(&inputs(&record, Some(&view), &trades), None);
        let PositionPanel::Open {
            quantity,
            average_entry,
            current_value,
            unrealized,
            unrealized_pct,
            distance_to_stop,
            distance_to_stop_pct,
            distance_to_target,
            distance_to_target_pct,
            valued_at,
            ..
        } = state.position
        else {
            panic!("open position expected");
        };
        let v = view.valuation.as_ref().unwrap();
        assert_eq!(quantity, "0.01");
        assert_eq!(average_entry, "64000.00");
        assert_eq!(current_value, money_text(v.current_value));
        assert_eq!(current_value, "642.10");
        assert_eq!(unrealized, money_text(view.unrealized.unwrap()));
        assert_eq!(unrealized, "2.10");
        assert_eq!(unrealized_pct, percent_text(v.unrealized_pct));
        assert_eq!(distance_to_stop, "1210.00");
        assert_eq!(distance_to_stop_pct, percent_text(v.distance_to_stop_pct));
        assert_eq!(distance_to_target, "1790.00");
        assert_eq!(
            distance_to_target_pct,
            percent_text(v.distance_to_target_pct.unwrap())
        );
        assert_eq!(valued_at, "valued at best bid");
    }

    #[test]
    fn no_best_bid_is_never_zero() {
        let record = record();
        let trades = Trades::default();
        let view = paper(None, true);
        let state = build(&inputs(&record, Some(&view), &trades), None);
        let PositionPanel::Open {
            current_value,
            unrealized,
            unrealized_pct,
            distance_to_stop,
            distance_to_stop_pct,
            distance_to_target,
            distance_to_target_pct,
            ..
        } = state.position
        else {
            panic!("open position expected");
        };
        for text in [
            current_value,
            unrealized,
            unrealized_pct,
            distance_to_stop,
            distance_to_stop_pct,
            distance_to_target,
            distance_to_target_pct,
        ] {
            assert_eq!(text, "not available — no price received yet");
        }
        assert_eq!(
            state.capital.equity,
            "not available — no price received yet"
        );
    }

    #[test]
    fn capital_strings_come_from_the_account() {
        let record = record();
        let trades = Trades::default();
        let view = paper(Some("64210"), true);
        let state = build(&inputs(&record, Some(&view), &trades), None);
        assert_eq!(state.capital.allocation, "1000 USDT");
        assert_eq!(state.capital.free_cash, "357.90");
        assert_eq!(state.capital.reserved_cash, "0");
        assert_eq!(state.capital.equity, "1000.00");
        assert_eq!(state.capital.result_today, "2.10");
    }

    #[test]
    fn version_increments_only_on_content_change() {
        let record = record();
        let trades = Trades::default();
        let view = paper(Some("64210"), true);
        let first = build(&inputs(&record, Some(&view), &trades), None);
        assert_eq!(first.version, 1);
        let mut later = inputs(&record, Some(&view), &trades);
        later.now = NOW + time::Duration::seconds(1);
        let same = build(&later, Some(&first));
        assert_eq!(same.version, 1, "a later clock alone is not a change");
        assert_ne!(same.generated_at, first.generated_at);
        let moved = paper(Some("64300"), true);
        let changed = build(&inputs(&record, Some(&moved), &trades), Some(&same));
        assert_eq!(changed.version, 2);
    }

    #[test]
    fn serialised_state_holds_no_secret_and_money_is_strings() {
        let record = record();
        let trades = Trades::default();
        let view = paper(Some("64210"), true);
        let state = build(&inputs(&record, Some(&view), &trades), None);
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["position"]["unrealized"], "2.10");
        assert_eq!(json["position"]["status"], "open");
        let text = json.to_string();
        assert!(!text.contains("actrader-session") && !text.contains("api_key"));
    }

    fn closed_trades(count: usize) -> Trades {
        let positions = (0..count)
            .map(|i| {
                let mut value = json_position("closed", Some("2026-12-21T09:30:00Z"), "-10");
                for key in [
                    "bought_value",
                    "bought_quantity",
                    "sold_value",
                    "sold_quantity",
                ] {
                    value.as_object_mut().unwrap().remove(key);
                }
                value["position_id"] = format!("00000000-0000-4000-8000-{i:012}").into();
                TradePosition {
                    position: serde_json::from_value(value).unwrap(),
                    orders: Vec::new(),
                }
            })
            .collect();
        Trades {
            quote_asset: "USDT".into(),
            base_asset: "BTC".into(),
            positions,
            discarded: Vec::new(),
        }
    }

    #[test]
    fn trades_page_is_fixed_size_with_older_and_newer_links() {
        let record = record();
        let trades = closed_trades(120);
        let mut i = inputs(&record, None, &trades);
        let first = build(&i, None).trades;
        assert_eq!(
            (first.per_page, first.rows.len(), first.total),
            (50, 50, 120)
        );
        assert_eq!((first.older, first.newer), (Some(2), None));
        i.trades_page = 3;
        let last = build(&i, None).trades;
        assert_eq!(
            (last.rows.len(), last.older, last.newer),
            (20, None, Some(2))
        );
        i.trades_page = 99;
        assert_eq!(
            build(&i, None).trades.page,
            1,
            "out of range falls back to 1"
        );
        i.trades_page = 0;
        assert_eq!(build(&i, None).trades.page, 1);
    }

    #[test]
    fn trades_rows_carry_status_result_and_times() {
        let record = record();
        let trades = closed_trades(1);
        let rows = build(&inputs(&record, None, &trades), None).trades.rows;
        assert_eq!(rows[0].status, "closed");
        assert_eq!(rows[0].result.as_deref(), Some("-10.00"));
        assert_eq!(rows[0].exit_time.as_deref(), Some("2026-12-21T09:30:00Z"));
        assert!(rows[0].entry_record.is_none(), "no record index, no link");
    }

    fn open_position() -> PositionPanel {
        PositionPanel::Open {
            quantity: "0.5".to_owned(),
            average_entry: "100".to_owned(),
            current_value: "50".to_owned(),
            unrealized: "0".to_owned(),
            unrealized_pct: "0".to_owned(),
            stop: Some("95".to_owned()),
            target: None,
            distance_to_stop: "5".to_owned(),
            distance_to_stop_pct: "5".to_owned(),
            distance_to_target: "0".to_owned(),
            distance_to_target_pct: "0".to_owned(),
            valued_at: "now".to_owned(),
            entry_record: None,
        }
    }

    fn entry_order() -> OpenOrderRow {
        OpenOrderRow {
            order_id: "o-1".to_owned(),
            purpose: "entry".to_owned(),
            side: "buy".to_owned(),
            price: "100".to_owned(),
            quantity: "1".to_owned(),
            filled_quantity: "0".to_owned(),
            status: "open".to_owned(),
        }
    }

    #[test]
    fn a_running_instance_with_a_position_and_a_resting_entry_offers_all_four_controls() {
        let view = controls(InstanceState::Running, &open_position(), &[entry_order()]);
        assert!(view.close.enabled && view.tighten_stop.enabled);
        assert!(view.cancel_entry.enabled && view.request_cycle.enabled);
        assert_eq!(view.entry_order_id.as_deref(), Some("o-1"));
        assert_eq!(view.current_stop.as_deref(), Some("95"));
    }

    #[test]
    fn controls_that_cannot_work_say_why() {
        let flat = PositionPanel::None {
            text: "No position".to_owned(),
        };
        let view = controls(InstanceState::Running, &flat, &[]);
        assert!(!view.close.enabled && view.close.reason.contains("No position"));
        assert!(!view.tighten_stop.enabled);
        assert!(!view.cancel_entry.enabled && view.cancel_entry.reason.contains("Reject"));
        assert!(view.request_cycle.enabled);

        let killed = controls(InstanceState::Killed, &open_position(), &[]);
        assert!(!killed.close.enabled && !killed.tighten_stop.enabled);
        assert!(!killed.request_cycle.enabled && killed.request_cycle.reason.contains("Killed"));

        let halted_flat = controls(InstanceState::Halted, &flat, &[]);
        assert!(!halted_flat.request_cycle.enabled);
        let halted_held = controls(InstanceState::Halted, &open_position(), &[]);
        assert!(halted_held.close.enabled && halted_held.request_cycle.enabled);

        let stopped = controls(InstanceState::Stopped, &open_position(), &[entry_order()]);
        assert!(!stopped.close.enabled && !stopped.cancel_entry.enabled);
    }

    #[test]
    fn the_history_marks_kills_and_manual_controls_but_not_resumes() {
        assert_eq!(action_mark("kill"), "Kill switch");
        assert_eq!(action_mark("close_position"), "Operator-initiated");
        assert_eq!(action_mark("tighten_stop"), "Operator-initiated");
        assert_eq!(action_mark("resume_killed"), "");
    }
}
