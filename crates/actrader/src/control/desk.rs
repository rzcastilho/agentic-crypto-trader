//! The control desk: the single actor that serialises every Operator control (feature 010).
//!
//! One tokio task per Instance owns the folded control history and takes [`ControlRequest`]s from
//! the dashboard (in process) and the CLI inbox over one `mpsc` channel, strictly one at a time, so
//! a second request waits for the first and no two controls interleave (FR-009).
//!
//! For each request the desk
//!
//! 1. answers a repeated `request_id` from its remembered answer and acts once (research R12);
//! 2. checks the request against the Instance's own facts ([`validate::check`]);
//! 3. for an order command, evaluates the Policy Engine (phase `operator_action` or
//!    `kill_switch`) under a control cycle id drawn from the injected [`IdGenerator`] (R4);
//! 4. appends the Operator Action entry, with the evaluation, **before** anything is done, up to
//!    three attempts; a trail that cannot be written refuses the control and changes nothing
//!    (FR-010, R8, Constitution II);
//! 5. issues one single-use [`Approval`] against that durable entry and hands the command to the
//!    Executor (R3).
//!
//! Nothing here reads the system clock or draws an id inline, and nothing reaches a gateway or an
//! AI provider (FR-033). A kill that flattens keeps a [`Flatten`] running on the desk's own timer:
//! each sale and each re-protection is evaluated and approved on its own under the kill's control
//! cycle id (R3, R4), and the flatten leaves only by confirmation (user story 1). A manual close
//! (user story 4) runs the same machine under the Operator's control cycle id, with `manual_close`
//! sales in the `operator_action` phase; a requested cycle is recorded and then handed to the
//! cycle runner through [`ControlEnv::request_cycle`].

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use rust_decimal::Decimal;
use time::OffsetDateTime;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::consequence::{ConsequenceFigures, consequence};
use super::flatten::{Event, Flatten, FlattenState};
use super::fold::ControlFold;
use super::request::{
    ActionType as ControlActionType, ChangeDirection, ControlAction, ControlAnswer, ControlRequest,
    ControlStatus, HistoryRow, KillChoice, Origin, Outcome, PeakFlag, ProfilePreview, ProfileReply,
    RefusalReason, SettingChange, SettingsOutcome, SettingsPreview, SettingsRefusal,
    SettingsRequest, SettingsView,
};
use super::validate::{self, Applicability, ControlFacts};
use crate::audit::operator_action::{
    AiSpendChange, OPERATOR_ACTION_ENTRY_VERSION, SettingsChange, SettingsChangeKind,
    SettingsPromoted,
};
use crate::audit::record::{
    ActionValues, ExecutionEvent, FlattenAttempt, FlattenAttemptOutcome, KillDetail,
    OperatorActionEntry, Refusal, Residual,
};
use crate::audit::trail::{TrailError, TrailWriter};
use crate::clock::Clock;
use crate::config::ProfileName;
use crate::config::file::{self, PROFILE_NAME_FORM};
use crate::config::limits::{self, ChangeKind, LimitKey};
use crate::config::settings::{
    AgentRole, ModelTier, Promotion, SettingKey, SettingValue, SettingsAnswer, SettingsBook,
    SettingsInForce, SettingsSnapshot, SpendChange, Transition, check_spend_bounds,
    classify_spend_change,
};
use crate::domain::interval::Interval;
use crate::domain::state::InstanceState;
use crate::execution::RecordRef;
use crate::execution::executor::{EntryOrigin, ExecutableAction};
use crate::execution::position::PositionSnapshot;
use crate::execution::task::{ExecutionHandle, ExecutionReport};
use crate::ids::{IdGenerator, InstanceId};
use crate::policy::approval::{AppendReceipt, Approval};
use crate::policy::input::{Action, ActionType, EvaluationInput, Phase};
use crate::policy::{PolicyEvaluation, ResultKind, Verdict, evaluate_indexed};

/// Appends to try before a control is refused for an unwritable trail (research R8).
pub const APPEND_ATTEMPTS: u32 = 3;

/// The refusal rule of a control that could not be recorded.
pub const RULE_TRAIL_UNWRITABLE: &str = "control-trail-unwritable";

/// The refusal rule of a request the desk cannot read as a control.
pub const RULE_REQUEST_INVALID: &str = "control-request-invalid";

/// The refusal rule of a control this Instance cannot carry out (no cycle runner to ask).
pub const RULE_STILL_UNEXPLAINED: &str = "control-reconcile-unexplained";
pub const RULE_NOT_AVAILABLE: &str = "control-not-available";

/// The refusal rule of an order command the Executor did not carry out.
pub const RULE_NOT_CARRIED_OUT: &str = "control-not-carried-out";

/// The evaluation index of a kill's first sale; index 0 is the cancel of pending entries.
const FIRST_SALE_EVAL: u32 = 1;

/// How long to wait before a promotion whose trail entry could not be written is tried again.
const PROMOTE_RETRY: time::Duration = time::Duration::seconds(1);

/// Settings events kept for a slow listener before it misses one (it refetches the page).
const EVENT_BUFFER: usize = 16;

/// Requests waiting for the desk before a sender has to wait.
const COMMAND_BUFFER: usize = 32;

/// Where the desk records an Operator Action. The real implementation is the Instance's shared
/// trail writer; a test supplies one that fails a chosen number of attempts.
pub trait ControlTrail: Send + Sync {
    /// Append `entry`; the receipt is the proof that it is durable.
    fn append_operator_action(
        &self,
        entry: &OperatorActionEntry,
    ) -> Result<AppendReceipt, TrailError>;
}

impl ControlTrail for Mutex<TrailWriter> {
    fn append_operator_action(
        &self,
        entry: &OperatorActionEntry,
    ) -> Result<AppendReceipt, TrailError> {
        let mut trail = self.lock().unwrap_or_else(|e| e.into_inner());
        trail
            .append_operator_action(entry)
            .map(|(_, receipt)| receipt)
    }
}

/// What the desk needs to know of the Instance that it cannot read from the Executor: lifecycle
/// state, halts, the book, the trading rules, the limits. The Instance implements it.
pub trait ControlEnv: Send + Sync {
    /// The Instance's own facts at this moment, for the applicability check.
    fn facts(&self, position: &PositionSnapshot, fold: &ControlFold) -> ControlFacts;
    /// The figures an action is recorded with (`before` and `after`).
    fn values(&self, position: &PositionSnapshot) -> ActionValues;
    /// The Instance as shown in an answer.
    fn status(&self, position: &PositionSnapshot, fold: &ControlFold) -> ControlStatus;
    /// What a drawdown resume with `peak` leaves: the state it lands in (`Running`, or `Halted`
    /// while another halt holds) and the peak. Pure; asked before the control is recorded.
    fn resumed_values(
        &self,
        position: &PositionSnapshot,
        fold: &ControlFold,
        peak: PeakFlag,
    ) -> ActionValues;
    /// Lift the drawdown halt with the Operator's peak choice, in the risk state and the
    /// lifecycle. Called only after the control is recorded.
    fn resume_drawdown(&self, peak: PeakFlag);
    /// Lift the 30-day AI spend halt (feature 012), in the risk state and the lifecycle. Called
    /// only after the control is recorded.
    fn resume_ai_spend(&self) {}
    /// The Policy Engine input for `action` in `phase` under the control cycle `cycle_id`.
    fn evaluation_input(&self, action: Action, phase: Phase, cycle_id: Uuid) -> EvaluationInput;
    /// Move the Instance to `to` with `reason` (every transition carries one).
    fn transition(&self, to: InstanceState, reason: &str);
    /// The trail could not be written for a control: the Instance halts for it (003 FR-022).
    fn trail_unwritable(&self, error: &TrailError);
    /// Ask the cycle runner for one decision cycle now (`trigger = requested`). `false` when there
    /// is no runner to ask. Called only after the control is recorded.
    fn request_cycle(&self) -> bool {
        false
    }
    /// What the records and the venue disagree on for the position (quantity, stop) the Executor
    /// holds, one line each; empty when they agree or when there is no fold to compare against
    /// (feature 014, reconciliation).
    fn position_differences(&self, _held: Option<(Decimal, Decimal)>) -> Vec<String> {
        Vec::new()
    }
    /// Checks of the stored state that must pass for a reconcile to clear an unsure halt: the
    /// risk state reads, the trail chain verifies, the clock is not behind liveness (feature
    /// 014). Each problem is one line naming the check and the file or record.
    fn reconcile_problems(&self) -> Vec<String> {
        Vec::new()
    }
    /// Lift the unsure halt after a reconcile that found the state consistent. Called only after
    /// the control is recorded; `true` when a halt was cleared.
    fn clear_unreconciled(&self) -> bool {
        false
    }
    /// The Instance's figures a loosening's cost is worked out from (feature 011, FR-014).
    fn consequence_figures(&self, position: &PositionSnapshot) -> ConsequenceFigures;
    /// The account's `profiles` directory, where Configuration Profiles are saved and deleted.
    /// `None` when the Instance has no account directory to write to.
    fn profiles_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// The settings snapshot changed (a pending change was created, replaced or cancelled, or
    /// the pending changes were promoted): keep it in the lifecycle record (feature 011, R16).
    fn settings_changed(&self, _snapshot: &SettingsSnapshot) {}
}

/// Everything the desk is built from.
pub struct DeskConfig {
    pub instance_id: InstanceId,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGenerator>,
    pub trail: Arc<dyn ControlTrail>,
    pub execution: ExecutionHandle,
    pub env: Arc<dyn ControlEnv>,
    /// The Approval Desk: a kill cancels the pending request there (user story 1, FR-004).
    pub approvals: Option<crate::approval::desk::DeskHandle>,
    /// Tells the cycle runner to stop scheduling cycles and abandon the running one.
    pub kill: Option<Arc<crate::audit::cycle::KillSignal>>,
    /// The control history and kill in force, folded from the trail at start (restart).
    pub fold: ControlFold,
    /// The settings in force at start (`SettingsInForce₀`); the desk publishes every later one.
    pub settings: Arc<SettingsInForce>,
    /// The Instance's interval: pending settings come into force at the next candle close.
    pub interval: Interval,
    /// The Instance's allocated capital: the most a daily AI spend cap may be (feature 012).
    pub allocation: Decimal,
}

/// A request waits with the place its answer goes.
enum Job {
    Control {
        request: Box<ControlRequest>,
        reply: oneshot::Sender<ControlAnswer>,
    },
    Settings {
        request: SettingsRequest,
        reply: oneshot::Sender<SettingsReply>,
    },
}

/// What the desk answers a [`SettingsRequest`] with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsReply {
    /// The outcome of a change.
    Answer(SettingsAnswer),
    /// What a promotion put in force; `None` when nothing was due.
    Promoted(Option<Promotion>),
    /// The outcome of a recorded change.
    Outcome(SettingsOutcome),
    /// What saving a profile would do, or did.
    Profile(Box<ProfileReply>),
    /// The settings and their history.
    View(Box<SettingsView>),
    /// What a limit change would cost.
    Preview(Box<SettingsPreview>),
}

/// What changed in the settings, for the dashboard's event stream (contracts
/// dashboard-settings-http.md, SSE `settings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsEvent {
    /// Form keys that changed (or came into force).
    pub changed: Vec<String>,
    pub promoted: bool,
    pub in_force_from: Option<OffsetDateTime>,
}

/// The senders' way in: dashboard routes and the CLI inbox poll.
#[derive(Debug, Clone)]
pub struct DeskHandle {
    jobs: mpsc::Sender<Job>,
    settings: watch::Receiver<Arc<SettingsInForce>>,
    events: broadcast::Sender<SettingsEvent>,
}

impl DeskHandle {
    /// Queue `request` and wait for its answer. `None` when the desk has stopped.
    pub async fn submit(&self, request: ControlRequest) -> Option<ControlAnswer> {
        let (reply, answer) = oneshot::channel();
        let job = Job::Control {
            request: Box::new(request),
            reply,
        };
        self.jobs.send(job).await.ok()?;
        answer.await.ok()
    }

    /// The settings in force, published by the desk on every promotion. A cycle clones the
    /// `Arc` once at its start and uses only that (FR-011).
    pub fn settings(&self) -> watch::Receiver<Arc<SettingsInForce>> {
        self.settings.clone()
    }

    /// The settings in force now.
    pub fn settings_in_force(&self) -> Arc<SettingsInForce> {
        Arc::clone(&self.settings.borrow())
    }

    async fn ask(&self, request: SettingsRequest) -> Option<SettingsReply> {
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job::Settings { request, reply })
            .await
            .ok()?;
        answer.await.ok()
    }

    /// Record the Operator's wish for `key`: pending until the next candle close, or a no-change
    /// or a cancellation of what was pending. `None` when the desk has stopped.
    pub async fn change_setting(
        &self,
        request_id: Uuid,
        key: SettingKey,
        value: SettingValue,
    ) -> Option<SettingsAnswer> {
        match self
            .ask(SettingsRequest::Change {
                request_id,
                key,
                value,
            })
            .await?
        {
            SettingsReply::Answer(answer) => Some(answer),
            _ => None,
        }
    }

    /// Judge, record and apply an Operator's change (feature 011): the answer says whether it
    /// is pending, a no-change, a cancellation, or refused and why. `None` when the desk has
    /// stopped.
    pub async fn apply_setting(&self, change: SettingChange) -> Option<SettingsOutcome> {
        match self.ask(SettingsRequest::Apply(Box::new(change))).await? {
            SettingsReply::Outcome(outcome) => Some(outcome),
            _ => None,
        }
    }

    /// Refuse and record a tier the Operator named that does not exist (feature 011, FR-029).
    /// `None` when the desk has stopped.
    pub async fn refuse_unknown_tier(
        &self,
        request_id: Uuid,
        role: AgentRole,
        text: String,
        origin: Origin,
    ) -> Option<SettingsOutcome> {
        match self
            .ask(SettingsRequest::UnknownTier {
                request_id,
                role,
                text,
                origin,
            })
            .await?
        {
            SettingsReply::Outcome(outcome) => Some(outcome),
            _ => None,
        }
    }

    /// Save the values in force with the pending ones as profile `name` (or, with `preview`, say
    /// what saving would do). `None` when the desk has stopped.
    pub async fn save_profile(
        &self,
        request_id: Uuid,
        name: String,
        overwrite_confirmed: bool,
        preview: bool,
        origin: Origin,
        confirmation_text: String,
    ) -> Option<ProfileReply> {
        match self
            .ask(SettingsRequest::SaveProfile {
                request_id,
                name,
                overwrite_confirmed,
                preview,
                origin,
                confirmation_text,
            })
            .await?
        {
            SettingsReply::Profile(reply) => Some(*reply),
            _ => None,
        }
    }

    /// What setting `key` to `value` would cost, from the Instance's figures now. Nothing is
    /// recorded. `None` when the desk has stopped.
    pub async fn preview_setting(&self, key: LimitKey, value: Decimal) -> Option<SettingsPreview> {
        match self.ask(SettingsRequest::Preview { key, value }).await? {
            SettingsReply::Preview(preview) => Some(*preview),
            _ => None,
        }
    }

    /// The settings, pending changes and history as the settings page shows them.
    pub async fn settings_view(&self) -> Option<SettingsView> {
        match self.ask(SettingsRequest::View).await? {
            SettingsReply::View(view) => Some(*view),
            _ => None,
        }
    }

    /// Settings events: a change was recorded, or pending changes came into force.
    pub fn settings_events(&self) -> broadcast::Receiver<SettingsEvent> {
        self.events.subscribe()
    }

    /// Put the pending changes in force if the candle close they wait for has come.
    pub async fn promote_due(&self) -> Option<Promotion> {
        match self.ask(SettingsRequest::PromoteDue).await? {
            SettingsReply::Promoted(promotion) => promotion,
            _ => None,
        }
    }
}

/// The receiving end of a desk's channel, held until the desk is started.
pub struct DeskInbox {
    jobs: mpsc::Receiver<Job>,
    settings: watch::Sender<Arc<SettingsInForce>>,
    events: broadcast::Sender<SettingsEvent>,
}

/// A flatten that has not been confirmed yet, with what each of its order commands is bound to.
struct ActiveFlatten {
    machine: Flatten,
    /// The kill's control cycle id: every sale and re-protection is approved under it (R4).
    cycle_id: Uuid,
    /// The durable Operator Action entry the kill was recorded in.
    receipt: AppendReceipt,
    /// The next evaluation index under `cycle_id`; one single-use Approval per order command.
    next_eval: u32,
    /// A manual close (Operator, `operator_action`) rather than a kill's flatten.
    manual: bool,
    /// The Operator Action the close or kill was recorded as: the cause every sale's client order
    /// id is derived from (data-model.md §5).
    action_id: Uuid,
}

impl ActiveFlatten {
    /// The sale's action type and the phase it is evaluated in.
    fn sale_kind(&self) -> (ActionType, Phase) {
        if self.manual {
            (ActionType::ManualClose, Phase::OperatorAction)
        } else {
            (ActionType::KillSell, Phase::KillSwitch)
        }
    }
}

pub struct ControlDesk {
    config: DeskConfig,
    fold: ControlFold,
    /// Every answer given in this run, by request id, so a repeat is answered, not repeated.
    answers: HashMap<Uuid, ControlAnswer>,
    /// The flatten of the kill in force, until it is confirmed.
    flatten: Option<ActiveFlatten>,
    /// What is in force and what waits for the next candle close (feature 011).
    book: SettingsBook,
    /// Publishes the settings in force; a promotion is the only thing that sends.
    settings: watch::Sender<Arc<SettingsInForce>>,
    events: broadcast::Sender<SettingsEvent>,
    /// After a promotion that could not be recorded: not before this time.
    promote_not_before: Option<OffsetDateTime>,
    /// Whether the promotion timer may fire; a fire that found nothing due disarms it.
    promote_armed: bool,
    /// Every answer given to a recorded settings change in this run, by request id.
    settings_replies: HashMap<Uuid, SettingsOutcome>,
    /// Every answer given to a saved profile in this run, by request id.
    profile_replies: HashMap<Uuid, ProfileReply>,
}

impl ControlDesk {
    /// A handle that can be given out before the desk exists (the dashboard holds it from the
    /// start), and the inbox that [`Self::spawn_on`] later starts the desk on.
    pub fn channel(initial: Arc<SettingsInForce>) -> (DeskHandle, DeskInbox) {
        let (jobs, inbox) = mpsc::channel(COMMAND_BUFFER);
        let (settings_tx, settings_rx) = watch::channel(initial);
        let (events, _) = broadcast::channel(EVENT_BUFFER);
        (
            DeskHandle {
                jobs,
                settings: settings_rx,
                events: events.clone(),
            },
            DeskInbox {
                jobs: inbox,
                settings: settings_tx,
                events,
            },
        )
    }

    /// Start the desk's task on `inbox`. It ends when every [`DeskHandle`] is dropped, or when the
    /// returned task is aborted.
    pub fn spawn_on(config: DeskConfig, inbox: DeskInbox) -> JoinHandle<()> {
        let fold = config.fold.clone();
        inbox.settings.send_replace(Arc::clone(&config.settings));
        let book = SettingsBook::new(Arc::clone(&config.settings), config.interval);
        let desk = Self {
            config,
            fold,
            answers: HashMap::new(),
            flatten: None,
            book,
            settings: inbox.settings,
            events: inbox.events,
            promote_not_before: None,
            promote_armed: true,
            settings_replies: HashMap::new(),
            profile_replies: HashMap::new(),
        };
        tokio::spawn(desk.run(inbox.jobs))
    }

    /// Start the desk's task. It ends when every [`DeskHandle`] is dropped.
    pub fn spawn(config: DeskConfig) -> (DeskHandle, JoinHandle<()>) {
        let (handle, inbox) = Self::channel(Arc::clone(&config.settings));
        (handle, Self::spawn_on(config, inbox))
    }

    async fn run(mut self, mut inbox: mpsc::Receiver<Job>) {
        loop {
            let wait = self.flatten_wait();
            let promote = self.promote_wait().filter(|_| self.promote_armed);
            tokio::select! {
                job = inbox.recv() => {
                    // Anything that happens may change what is pending or due: look again.
                    self.promote_armed = true;
                    match job {
                        None => break,
                        Some(Job::Control { request, reply }) => {
                            let answer = self.process(*request).await;
                            let _ = reply.send(answer);
                        }
                        Some(Job::Settings { request, reply }) => {
                            let _ = reply.send(self.settings_request(request).await);
                        }
                    }
                }
                () = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {
                    self.flatten_step().await;
                }
                () = tokio::time::sleep(promote.unwrap_or_default()), if promote.is_some() => {
                    self.promote_due();
                    // A timer that fired with nothing due (the injected clock is behind the
                    // runtime's) waits for the next request instead of spinning; a trail that
                    // could not be written is tried again after its back-off.
                    if self.promote_not_before.is_none() {
                        self.promote_armed = false;
                    }
                }
            }
        }
    }

    /// A settings request. A change is judged against the value in force and recorded in the
    /// book; the lifecycle snapshot follows every change of the pending set (R16). A repeated
    /// request id gets the answer already given.
    async fn settings_request(&mut self, request: SettingsRequest) -> SettingsReply {
        match request {
            SettingsRequest::Change {
                request_id,
                key,
                value,
            } => {
                if let Some(answer) = self.book.outcome(&request_id) {
                    return SettingsReply::Answer(answer.clone());
                }
                let transition = self.book.change(key, value, request_id, self.now());
                let answer = match transition {
                    Transition::NoChange => SettingsAnswer::NoChange,
                    Transition::CancelledPending => SettingsAnswer::CancelledPending,
                    Transition::Pending { .. } => SettingsAnswer::Pending {
                        key,
                        promote_at: self.book.promote_at().unwrap_or_else(|| self.now()),
                    },
                };
                self.book.record_outcome(request_id, answer.clone());
                if transition != Transition::NoChange {
                    self.config.env.settings_changed(&self.book.snapshot());
                }
                SettingsReply::Answer(answer)
            }
            SettingsRequest::PromoteDue => SettingsReply::Promoted(self.promote_due()),
            SettingsRequest::View => {
                SettingsReply::View(Box::new(settings_view(self.book.snapshot(), &self.fold)))
            }
            SettingsRequest::Preview { key, value } => {
                SettingsReply::Preview(Box::new(self.preview(key, value).await))
            }
            SettingsRequest::UnknownTier {
                request_id,
                role,
                text,
                origin,
            } => {
                if let Some(answer) = self.settings_replies.get(&request_id) {
                    return SettingsReply::Outcome(answer.clone());
                }
                let outcome = self
                    .refuse_unknown_tier(request_id, role, &text, origin)
                    .await;
                if matches!(outcome, SettingsOutcome::Refused { recorded: true, .. }) {
                    self.settings_replies.insert(request_id, outcome.clone());
                }
                SettingsReply::Outcome(outcome)
            }
            SettingsRequest::SaveProfile {
                request_id,
                name,
                overwrite_confirmed,
                preview,
                origin,
                confirmation_text,
            } => {
                if !preview && let Some(reply) = self.profile_replies.get(&request_id) {
                    return SettingsReply::Profile(Box::new(reply.clone()));
                }
                let reply = self
                    .save_profile(
                        request_id,
                        &name,
                        overwrite_confirmed,
                        preview,
                        origin,
                        confirmation_text,
                    )
                    .await;
                if matches!(reply, ProfileReply::Saved { .. }) {
                    self.profile_replies.insert(request_id, reply.clone());
                }
                SettingsReply::Profile(Box::new(reply))
            }
            SettingsRequest::Apply(change) => {
                if let Some(answer) = self.settings_replies.get(&change.request_id) {
                    return SettingsReply::Outcome(answer.clone());
                }
                let request_id = change.request_id;
                let outcome = self.apply_setting(*change).await;
                // A change that was not recorded (a loosening without its token, an unwritable
                // trail) may be sent again with the same form and must be judged again.
                let remembered = !matches!(
                    outcome,
                    SettingsOutcome::Refused {
                        recorded: false,
                        ..
                    }
                );
                if remembered {
                    self.settings_replies.insert(request_id, outcome.clone());
                }
                SettingsReply::Outcome(outcome)
            }
        }
    }

    /// What `key` set to `value` would cost, from the figures now (feature 011, FR-014).
    async fn preview(&self, key: LimitKey, value: Decimal) -> SettingsPreview {
        let in_force = self.book.in_force().limit(key);
        let snapshot = self.config.execution.snapshot().await;
        let figures = self.config.env.consequence_figures(&snapshot);
        SettingsPreview {
            in_force,
            direction: limits::direction(key, in_force, value),
            pending: self.book.pending().contains_key(&SettingKey::Limit(key)),
            consequence: consequence(key, in_force, value, &figures),
        }
    }

    /// Record that `text` is no tier of `role`, and answer with the refusal.
    async fn refuse_unknown_tier(
        &mut self,
        request_id: Uuid,
        role: AgentRole,
        text: &str,
        origin: Origin,
    ) -> SettingsOutcome {
        let key = SettingKey::Tier(role);
        let in_force = self.book.in_force().value(key);
        let in_force_text = in_force.display(key);
        let previous_text = self
            .book
            .pending()
            .get(&key)
            .map_or_else(|| in_force_text.clone(), |p| p.value.display(key));
        let change = SettingChange {
            request_id,
            key,
            value: in_force,
            origin,
            confirmed: false,
            confirmation_text: String::new(),
            confirmed_against: None,
            figures_used: Vec::new(),
        };
        let available = ModelTier::ALL.map(ModelTier::as_str).join(", ");
        let message = format!(
            "\"{text}\" is not a model tier. The {} stays at {in_force_text}. Nothing was changed; the available tiers are {available}.",
            setting_label(key)
        );
        self.refuse(
            &change,
            (SettingsRefusal::UnknownTier { role }, message),
            &in_force_text,
            &previous_text,
            text,
        )
        .await
    }

    /// Judge `change`, record it before it is acted on, then put it in the book.
    async fn apply_setting(&mut self, change: SettingChange) -> SettingsOutcome {
        let in_force = Arc::clone(self.book.in_force());
        let key = change.key;
        let in_force_text = in_force.value(key).display(key);
        let previous_text = self
            .book
            .pending()
            .get(&key)
            .map_or_else(|| in_force_text.clone(), |p| p.value.display(key));
        let new_text = change.value.display(key);

        let (kind, direction) = match (key, change.value) {
            (SettingKey::Limit(limit), SettingValue::Limit(new)) => {
                let interval = self.config.interval;
                if let Some(refusal) = self.limit_refusal(limit, new, &in_force_text) {
                    return self
                        .refuse(&change, refusal, &in_force_text, &previous_text, &new_text)
                        .await;
                }
                match limits::direction(limit, in_force.limit(limit), new) {
                    ChangeKind::Loosen => (SettingsChangeKind::Loosen, ChangeDirection::Loosen),
                    ChangeKind::Tighten => (SettingsChangeKind::Tighten, ChangeDirection::Tighten),
                    ChangeKind::Unchanged => {
                        let _ = interval;
                        (SettingsChangeKind::Unchanged, ChangeDirection::Neutral)
                    }
                }
            }
            (SettingKey::StrategyProfile | SettingKey::Tier(_), _) => {
                (SettingsChangeKind::Unchanged, ChangeDirection::Neutral)
            }
            // A price is never a loosening (feature 012, R2): no confirmation, in force at the
            // next promotion. The change is recorded as an `AiPriceChange` before it is acted on.
            (SettingKey::Price(..), SettingValue::Price(_)) => {
                if let Err(error) = check_spend_bounds(key, change.value, Decimal::ZERO) {
                    let message = format!(
                        "{error} Nothing was changed; the {} stays at {in_force_text}.",
                        setting_label(key)
                    );
                    return self
                        .refuse(
                            &change,
                            (
                                SettingsRefusal::OutOfBounds {
                                    bound: error.to_string(),
                                },
                                message,
                            ),
                            &in_force_text,
                            &previous_text,
                            &new_text,
                        )
                        .await;
                }
                match classify_spend_change(key, in_force.value(key), change.value) {
                    Some(SpendChange::Tighten) => {
                        (SettingsChangeKind::Tighten, ChangeDirection::Tighten)
                    }
                    _ => (SettingsChangeKind::Unchanged, ChangeDirection::Neutral),
                }
            }
            // The daily AI spend cap (feature 012, FR-009): a raise is a loosening and is
            // confirmed with its consequence; a lowering is not. It is recorded as an
            // `AiDailyCapChange` and comes into force at the next promotion.
            (SettingKey::DailySpendCap, SettingValue::DailyCap(_)) => {
                if let Err(error) = check_spend_bounds(key, change.value, self.config.allocation) {
                    let message = format!(
                        "{error} Nothing was changed; the {} stays at {in_force_text}.",
                        setting_label(key)
                    );
                    return self
                        .refuse(
                            &change,
                            (
                                SettingsRefusal::OutOfBounds {
                                    bound: error.to_string(),
                                },
                                message,
                            ),
                            &in_force_text,
                            &previous_text,
                            &new_text,
                        )
                        .await;
                }
                match classify_spend_change(key, in_force.value(key), change.value) {
                    Some(SpendChange::Loosen) => {
                        (SettingsChangeKind::Loosen, ChangeDirection::Loosen)
                    }
                    Some(SpendChange::Tighten) => {
                        (SettingsChangeKind::Tighten, ChangeDirection::Tighten)
                    }
                    _ => (SettingsChangeKind::Unchanged, ChangeDirection::Neutral),
                }
            }
            _ => {
                return SettingsOutcome::Refused {
                    refusal: SettingsRefusal::Unsupported,
                    message: "The value does not belong to that setting. Nothing was changed."
                        .to_owned(),
                    recorded: false,
                    in_force: in_force_text,
                };
            }
        };

        if direction == ChangeDirection::Loosen && !change.confirmed {
            return SettingsOutcome::Refused {
                refusal: SettingsRefusal::ConfirmationRequired,
                message: format!(
                    "Loosening {} needs a confirmation. Nothing was changed; the limit stays at {}. Preview the change, read what it costs, and confirm it.",
                    setting_label(key),
                    in_force_text
                ),
                recorded: false,
                in_force: in_force_text,
            };
        }

        if direction == ChangeDirection::Loosen {
            // The confirmation was worked out against one value in force; if another is in force
            // now, what the Operator read is no longer true (FR-017).
            let current = in_force.value(key);
            let stale = match (change.confirmed_against, current) {
                (Some(shown), SettingValue::Limit(now) | SettingValue::DailyCap(Some(now))) => {
                    shown != now
                }
                _ => true,
            };
            if stale {
                let message = format!(
                    "The {} changed after the confirmation was shown, so it was not applied. The limit in force is now {in_force_text}. Nothing was changed; preview the change again and confirm it.",
                    setting_label(key)
                );
                return self
                    .refuse(
                        &change,
                        (SettingsRefusal::Stale, message),
                        &in_force_text,
                        &previous_text,
                        &new_text,
                    )
                    .await;
            }
        }

        let (outcome, change_kind) = if change.value == in_force.value(key) {
            if self.book.pending().contains_key(&key) {
                (Outcome::CancelledPending, SettingsChangeKind::Unchanged)
            } else {
                (Outcome::NoChange, SettingsChangeKind::Unchanged)
            }
        } else {
            (Outcome::Pending, kind)
        };
        let snapshot = self.config.execution.snapshot().await;
        let values = self.config.env.values(&snapshot);
        let mut entry = self.settings_entry(
            &change,
            outcome,
            SettingsChange {
                setting: key.form_key(),
                previous: previous_text,
                new: new_text.clone(),
                in_force_before: in_force_text.clone(),
                kind: change_kind,
                bound: None,
                figures_used: change.figures_used.clone(),
                profile: None,
                profile_values: None,
                promoted: None,
            },
            None,
            values,
        );
        if self.append(&mut entry).is_none() {
            return SettingsOutcome::Refused {
                refusal: SettingsRefusal::TrailUnwritable {
                    attempts: APPEND_ATTEMPTS,
                },
                message: format!(
                    "Nothing was changed: the audit trail could not be written (tried {APPEND_ATTEMPTS} times). The {} stays at {in_force_text}. Check disk space and permissions of the Instance's records folder, then retry.",
                    setting_label(key)
                ),
                recorded: false,
                in_force: in_force_text,
            };
        }

        let now = self.now();
        let transition = self.book.change(key, change.value, change.request_id, now);
        let result = match transition {
            Transition::NoChange => SettingsOutcome::NoChange,
            Transition::CancelledPending => SettingsOutcome::CancelledPending,
            Transition::Pending { .. } => SettingsOutcome::Pending {
                action_id: change.request_id,
                direction,
                promote_at: self.book.promote_at().unwrap_or(now),
            },
        };
        if transition != Transition::NoChange {
            self.config.env.settings_changed(&self.book.snapshot());
        }
        let _ = self.events.send(SettingsEvent {
            changed: vec![key.form_key()],
            promoted: false,
            in_force_from: None,
        });
        result
    }

    /// The refusal of a limit value, if it is beyond a bound or contradicts the interval.
    fn limit_refusal(
        &self,
        limit: LimitKey,
        new: Decimal,
        in_force_text: &str,
    ) -> Option<(SettingsRefusal, String)> {
        let interval = self.config.interval;
        let label = capitalised(limit.spec().label);
        let bounds = limits::bounds_for(limit, interval);
        let (lo, hi) = (
            limits::format_limit(limit, bounds.tightest.min(bounds.loosest)),
            limits::format_limit(limit, bounds.tightest.max(bounds.loosest)),
        );
        let shown = limits::format_limit(limit, new);
        if limit == LimitKey::ApprovalExpiry && new > bounds.loosest && new <= limit.spec().loosest
        {
            return Some((
                SettingsRefusal::Inconsistent,
                format!(
                    "Approval expiry cannot be {shown}: it cannot be longer than the {} interval. Nothing was changed; the limit stays at {in_force_text}. Enter a value between {lo} and {hi}.",
                    interval.as_str()
                ),
            ));
        }
        limits::check_bounds_at(limit, new, interval).err().map(|refusal| {
            let edge = if refusal.bound == bounds.loosest { "loosest" } else { "tightest" };
            let bound = limits::format_limit(limit, refusal.bound);
            (
                SettingsRefusal::OutOfBounds { bound: bound.clone() },
                format!(
                    "{label} cannot be {shown}. The {edge} allowed is {bound}. Nothing was changed; the limit stays at {in_force_text}. Enter a value between {lo} and {hi}."
                ),
            )
        })
    }

    /// Record a refusal on the trail and answer it.
    async fn refuse(
        &mut self,
        change: &SettingChange,
        (refusal, message): (SettingsRefusal, String),
        in_force_text: &str,
        previous_text: &str,
        new_text: &str,
    ) -> SettingsOutcome {
        let snapshot = self.config.execution.snapshot().await;
        let values = self.config.env.values(&snapshot);
        let bound = match &refusal {
            SettingsRefusal::OutOfBounds { bound } => Some(bound.clone()),
            _ => None,
        };
        let reason = Refusal {
            rule_id: format!("setting-{}", refusal.reason().replace('_', "-")),
            measured: Some(new_text.to_owned()),
            limit: bound.clone().or_else(|| Some(in_force_text.to_owned())),
            message: message.clone(),
        };
        let mut entry = self.settings_entry(
            change,
            Outcome::Refused,
            SettingsChange {
                setting: change.key.form_key(),
                previous: previous_text.to_owned(),
                new: new_text.to_owned(),
                in_force_before: in_force_text.to_owned(),
                kind: SettingsChangeKind::Refused,
                bound,
                figures_used: Vec::new(),
                profile: None,
                profile_values: None,
                promoted: None,
            },
            Some(reason),
            values,
        );
        let recorded = self.append(&mut entry).is_some();
        let (refusal, message) = if recorded {
            (refusal, message)
        } else {
            (
                SettingsRefusal::TrailUnwritable {
                    attempts: APPEND_ATTEMPTS,
                },
                format!(
                    "Nothing was changed: the audit trail could not be written (tried {APPEND_ATTEMPTS} times). The {} stays at {in_force_text}. Check disk space and permissions of the Instance's records folder, then retry.",
                    setting_label(change.key)
                ),
            )
        };
        SettingsOutcome::Refused {
            refusal,
            message,
            recorded,
            in_force: in_force_text.to_owned(),
        }
    }

    /// The body v2 Operator Action entry of a settings change, not yet appended.
    fn settings_entry(
        &self,
        change: &SettingChange,
        outcome: Outcome,
        settings: SettingsChange,
        refusal: Option<Refusal>,
        values: ActionValues,
    ) -> OperatorActionEntry {
        let action_type = match change.key {
            SettingKey::Limit(_) => ControlActionType::LimitChange,
            SettingKey::StrategyProfile => ControlActionType::StrategyProfileChange,
            SettingKey::Tier(_) => ControlActionType::ModelTierChange,
            // The desk does not accept the spend keys yet (feature 012 T018/T031 add their
            // action types); this arm only keeps the match exhaustive.
            SettingKey::Price(..) => ControlActionType::AiPriceChange,
            SettingKey::DailySpendCap => ControlActionType::AiDailyCapChange,
        };
        let shown = (settings.in_force_before.clone(), settings.new.clone());
        // A price change carries its body v3 `ai_spend` part and no `settings` part.
        let (settings, ai_spend) = match change.key {
            SettingKey::Price(tier, _) => (
                None,
                Some(AiSpendChange::AiPrice {
                    tier: tier.to_string(),
                    kind: settings.kind,
                    previous: settings.previous.clone(),
                    new: settings.new.clone(),
                }),
            ),
            SettingKey::DailySpendCap => (
                None,
                Some(AiSpendChange::AiDailyCap {
                    previous: settings.previous.clone(),
                    new: settings.new.clone(),
                    kind: settings.kind,
                }),
            ),
            _ => (Some(settings), None),
        };
        let text = if change.confirmation_text.is_empty() {
            let (before, new) = shown.clone();
            format!(
                "Change {} from {before} to {new}.",
                setting_label(change.key),
            )
        } else {
            change.confirmation_text.clone()
        };
        OperatorActionEntry {
            v: OPERATOR_ACTION_ENTRY_VERSION,
            record_id: self.config.ids.next_id(),
            instance_id: self.config.instance_id,
            action_id: change.request_id,
            action_type,
            origin: change.origin.clone(),
            confirmation_text: text,
            confirmation_given: true,
            outcome,
            refusal,
            before: values.clone(),
            after: values,
            kill: None,
            decision_ref: None,
            evaluation: None,
            ai_spend,
            settings,
            at: self.now(),
        }
    }

    /// The fifteen values a saved profile holds: in force with the pending ones applied, by form
    /// key, in the notation the profile file is read in.
    fn profile_values(&self) -> BTreeMap<String, String> {
        SettingKey::all()
            .into_iter()
            .map(|key| {
                let value = self
                    .book
                    .pending()
                    .get(&key)
                    .map_or_else(|| self.book.in_force().value(key), |p| p.value);
                let text = match value {
                    SettingValue::Strategy(profile) => profile.name().to_owned(),
                    other => other.display(key),
                };
                (key.form_key(), text)
            })
            .collect()
    }

    fn profile_refused(reason: &'static str, message: String) -> ProfileReply {
        ProfileReply::Refused { reason, message }
    }

    /// Preview, or carry out, saving the profile `name` (user story 6). The file is written
    /// first and then recorded; when the record cannot be made the file is put back.
    async fn save_profile(
        &mut self,
        request_id: Uuid,
        name: &str,
        overwrite_confirmed: bool,
        preview: bool,
        origin: Origin,
        confirmation_text: String,
    ) -> ProfileReply {
        let Ok(parsed) = name.parse::<ProfileName>() else {
            return Self::profile_refused(
                "invalid_name",
                format!(
                    "\"{name}\" is not a profile name. Nothing was saved. Use {PROFILE_NAME_FORM}."
                ),
            );
        };
        let Some(dir) = self.config.env.profiles_dir() else {
            return Self::profile_refused(
                "unavailable",
                "This Instance has no account folder to save a profile in. Nothing was saved."
                    .to_owned(),
            );
        };
        let values = self.profile_values();
        let existing = file::find_profile_ignoring_case(&dir, parsed.as_str());
        let old_text = existing
            .as_ref()
            .and_then(|(_, path)| std::fs::read_to_string(path).ok());
        let old_values = old_text
            .as_deref()
            .and_then(file::profile_entries)
            .unwrap_or_default();
        let new_keys: std::collections::BTreeSet<String> =
            values.keys().map(|k| file::file_key(k)).collect();
        let dropped_keys: Vec<String> = old_values
            .keys()
            .filter(|k| !new_keys.contains(*k))
            .cloned()
            .collect();
        let final_name = existing
            .as_ref()
            .map_or_else(|| parsed.to_string(), |(own, _)| own.clone());
        if preview {
            return ProfileReply::Preview(ProfilePreview {
                name: final_name,
                values,
                exists: existing.is_some(),
                old_values,
                dropped_keys,
            });
        }
        let exists = existing.is_some();
        if exists && !overwrite_confirmed {
            return Self::profile_refused(
                "confirmation_required",
                format!(
                    "A profile named \"{final_name}\" exists. Nothing was saved. Preview the save again and confirm the overwrite."
                ),
            );
        }
        let text = file::render_profile(&self.config.instance_id.to_string(), self.now(), &values);
        let path = match file::write_profile(&dir, &final_name, &text) {
            Ok(path) => path,
            Err(error) => {
                return Self::profile_refused(
                    "io_error",
                    format!(
                        "The profile could not be written: {error}. Nothing was saved. Check the permissions of {}, then retry.",
                        dir.display()
                    ),
                );
            }
        };
        let snapshot = self.config.execution.snapshot().await;
        let action_values = self.config.env.values(&snapshot);
        let (action_type, recorded_values) = if exists {
            (ControlActionType::ConfigProfileOverwritten, old_values)
        } else {
            (ControlActionType::ConfigProfileSaved, values)
        };
        let mut entry = self.profile_entry(
            request_id,
            action_type,
            origin,
            confirmation_text,
            &final_name,
            recorded_values,
            action_values,
        );
        if self.append(&mut entry).is_none() {
            // Put the folder back as it was: the old file, or none.
            match &old_text {
                Some(old) => {
                    let _ = file::write_profile(&dir, &final_name, old);
                }
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
            return Self::profile_refused(
                "trail_unwritable",
                format!(
                    "Nothing was saved: the audit trail could not be written (tried {APPEND_ATTEMPTS} times). Check disk space and permissions of the Instance's records folder, then retry."
                ),
            );
        }
        ProfileReply::Saved {
            name: final_name,
            path,
            overwritten: exists,
            action_id: request_id,
        }
    }

    /// Delete a profile on the Operator's request from the command line and record it.
    fn delete_profile(
        &mut self,
        request: &ControlRequest,
        name: &str,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let refuse = |this: &Self, what: String, next: &str| {
            let reason = refusal("profile-delete", &what, "Nothing was deleted.", next);
            this.answer(request, Outcome::Refused, Some(reason), snapshot)
        };
        let Some(dir) = self.config.env.profiles_dir() else {
            return refuse(
                self,
                "This Instance has no account folder to delete a profile from.".to_owned(),
                "Delete the profile with `actrader profile delete` while no Instance is running.",
            );
        };
        if name.parse::<ProfileName>().is_err() {
            return refuse(
                self,
                format!("\"{name}\" is not a profile name."),
                &format!("Use {PROFILE_NAME_FORM}."),
            );
        }
        let Some(path) = file::find_profile_exact(&dir, name) else {
            return refuse(
                self,
                format!("There is no profile named \"{name}\" in {}.", dir.display()),
                "Run `actrader profile list` to see the profiles there are.",
            );
        };
        let old_text = std::fs::read_to_string(&path).ok();
        let old_values = old_text
            .as_deref()
            .and_then(file::profile_entries)
            .unwrap_or_default();
        let values = self.config.env.values(snapshot);
        let mut entry = self.profile_entry(
            request.request_id,
            ControlActionType::ConfigProfileDeleted,
            request.origin.clone(),
            request.confirmation_text.clone(),
            name,
            old_values,
            values,
        );
        // Recorded before it is acted on; a record that cannot be made leaves the file alone.
        if self.append(&mut entry).is_none() {
            return self.trail_unwritable(request, snapshot);
        }
        if let Err(error) = std::fs::remove_file(&path) {
            let reason = refusal(
                "profile-delete",
                &format!("The profile file could not be deleted: {error}."),
                "The deletion is on the trail, but the file is still there.",
                &format!("Delete {} yourself.", path.display()),
            );
            return self.answer(request, Outcome::Refused, Some(reason), snapshot);
        }
        self.answer(request, Outcome::Done, None, snapshot)
    }

    #[allow(clippy::too_many_arguments)]
    fn profile_entry(
        &self,
        action_id: Uuid,
        action_type: ControlActionType,
        origin: Origin,
        confirmation_text: String,
        profile: &str,
        profile_values: BTreeMap<String, String>,
        values: ActionValues,
    ) -> OperatorActionEntry {
        let text = if confirmation_text.is_empty() {
            match action_type {
                ControlActionType::ConfigProfileDeleted => format!("Delete profile {profile}."),
                _ => format!("Save profile {profile}."),
            }
        } else {
            confirmation_text
        };
        OperatorActionEntry {
            v: OPERATOR_ACTION_ENTRY_VERSION,
            record_id: self.config.ids.next_id(),
            instance_id: self.config.instance_id,
            action_id,
            action_type,
            origin,
            confirmation_text: text,
            confirmation_given: true,
            outcome: Outcome::Done,
            refusal: None,
            before: values.clone(),
            after: values,
            kill: None,
            decision_ref: None,
            evaluation: None,
            ai_spend: None,
            settings: Some(SettingsChange {
                setting: "profile".to_owned(),
                previous: profile.to_owned(),
                new: profile.to_owned(),
                in_force_before: profile.to_owned(),
                kind: SettingsChangeKind::Unchanged,
                bound: None,
                figures_used: Vec::new(),
                profile: Some(profile.to_owned()),
                profile_values: Some(profile_values),
                promoted: None,
            }),
            at: self.now(),
        }
    }

    /// How long until the pending changes are due; `None` with nothing pending.
    fn promote_wait(&self) -> Option<std::time::Duration> {
        let at = self.book.promote_at()?;
        let now = self.now();
        let due = self.promote_not_before.map_or(at, |t| t.max(at));
        Some(std::time::Duration::try_from(due - now).unwrap_or_default())
    }

    /// Put the pending changes in force if their candle close has come: record the promotion on
    /// the trail first, then publish the new snapshot and keep it in the lifecycle record. A
    /// trail that cannot be written leaves them pending; the desk tries again shortly.
    fn promote_due(&mut self) -> Option<Promotion> {
        let now = self.now();
        if !self.book.is_due(now) || self.promote_not_before.is_some_and(|t| now < t) {
            return None;
        }
        let mut pending: Vec<_> = self.book.pending().iter().map(|(k, c)| (*k, *c)).collect();
        pending.sort_by_key(|(_, c)| c.changed_at);
        let action_ids: Vec<Uuid> = pending.iter().map(|(_, c)| c.action_id).collect();
        let origin = action_ids
            .first()
            .and_then(|id| self.fold.recorded(*id))
            .map_or(Origin::CommandLine, |e| e.origin.clone());
        let first = pending.first().map(|(k, _)| *k)?;
        let values = ActionValues {
            state: InstanceState::Running,
            position_qty: None,
            stop: None,
            peak: None,
            threshold: String::new(),
        };
        let mut entry = OperatorActionEntry {
            v: OPERATOR_ACTION_ENTRY_VERSION,
            record_id: self.config.ids.next_id(),
            instance_id: self.config.instance_id,
            action_id: *self.config.ids.next_id().as_uuid(),
            action_type: ControlActionType::SettingsPromoted,
            origin,
            confirmation_text: String::new(),
            confirmation_given: false,
            outcome: Outcome::Done,
            refusal: None,
            before: values.clone(),
            after: values,
            kill: None,
            decision_ref: None,
            evaluation: None,
            ai_spend: None,
            settings: Some(SettingsChange {
                setting: first.form_key(),
                previous: String::new(),
                new: String::new(),
                in_force_before: String::new(),
                kind: SettingsChangeKind::Unchanged,
                bound: None,
                figures_used: Vec::new(),
                profile: None,
                profile_values: None,
                promoted: Some(SettingsPromoted {
                    action_ids,
                    in_force_from: now,
                }),
            }),
            at: now,
        };
        if self.append(&mut entry).is_none() {
            self.promote_not_before = Some(now + PROMOTE_RETRY);
            return None;
        }
        self.promote_not_before = None;
        let promotion = self.book.promote(now)?;
        self.settings.send_replace(Arc::clone(&promotion.in_force));
        self.config.env.settings_changed(&self.book.snapshot());
        let _ = self.events.send(SettingsEvent {
            changed: pending.iter().map(|(k, _)| k.form_key()).collect(),
            promoted: true,
            in_force_from: Some(promotion.in_force_from),
        });
        Some(promotion)
    }

    /// How long until the flatten's next sale is due; `None` when no flatten is waiting.
    fn flatten_wait(&self) -> Option<std::time::Duration> {
        let active = self.flatten.as_ref()?;
        let FlattenState::WaitingPrice { next_at } = active.machine.state() else {
            return None;
        };
        let left = next_at.map_or(time::Duration::ZERO, |at| at - self.now());
        Some(std::time::Duration::try_from(left).unwrap_or_default())
    }

    fn now(&self) -> OffsetDateTime {
        self.config.clock.now()
    }

    /// A fresh control cycle id (research R4).
    fn control_cycle(&self) -> Uuid {
        *self.config.ids.next_id().as_uuid()
    }

    async fn process(&mut self, request: ControlRequest) -> ControlAnswer {
        if let Some(answer) = self.answers.get(&request.request_id) {
            return answer.clone();
        }
        let answer = self.apply(&request).await;
        self.answers.insert(request.request_id, answer.clone());
        answer
    }

    async fn apply(&mut self, request: &ControlRequest) -> ControlAnswer {
        let snapshot = self.config.execution.snapshot().await;
        if let ControlAction::ConfigProfileDelete { name } = &request.action {
            return self.delete_profile(request, name, &snapshot);
        }
        if let Err(error) = request.validate() {
            // Not an Operator Action: the guard refused the request before the desk saw it.
            let reason = refusal(
                RULE_REQUEST_INVALID,
                &format!("The control request is not valid: {error}."),
                "Nothing was done.",
                "Send the control again from the page or the command line.",
            );
            return self.answer(request, Outcome::Refused, Some(reason), &snapshot);
        }
        let mut facts = self.config.env.facts(&snapshot, &self.fold);
        facts.close_in_progress |= self.flatten.as_ref().is_some_and(|f| f.manual);
        let before = self.config.env.values(&snapshot);
        match validate::check(&request.action, &facts) {
            Applicability::Applicable => {}
            Applicability::NoChange(text) => {
                return self
                    .record_only(request, Outcome::NoChange, None, &text, before, &snapshot)
                    .await;
            }
            Applicability::Refused(reason) => {
                return self
                    .record_only(
                        request,
                        Outcome::Refused,
                        Some(complete(reason)),
                        "",
                        before,
                        &snapshot,
                    )
                    .await;
            }
        }
        match &request.action {
            ControlAction::ClosePosition => self.close_position(request, before, &snapshot).await,
            ControlAction::CancelEntry { .. } => {
                let action = control_action(ActionType::CancelEntry, None, None);
                self.order_command(request, action, Phase::OperatorAction, before, &snapshot)
                    .await
            }
            ControlAction::TightenStop { new_stop } => {
                let action = control_action(ActionType::TightenStop, Some(*new_stop), None);
                self.order_command(request, action, Phase::OperatorAction, before, &snapshot)
                    .await
            }
            ControlAction::Kill {
                choice: KillChoice::KeepPositions,
            } => {
                self.kill_keeping_positions(request, before, &snapshot, false)
                    .await
            }
            ControlAction::Kill {
                choice: KillChoice::Flatten,
            } => self.kill_flattening(request, before, &snapshot).await,
            ControlAction::ResumeKilled { .. } => {
                self.resume_killed(request, before, &snapshot).await
            }
            ControlAction::ResumeDrawdown { peak, .. } => {
                self.resume_drawdown(request, *peak, before, &snapshot)
                    .await
            }
            ControlAction::RequestCycle => self.request_cycle(request, before, &snapshot).await,
            ControlAction::Reconcile => self.reconcile(request, before, &snapshot).await,
            ControlAction::ResumeAiSpend { acknowledged } => {
                self.resume_ai_spend(
                    request,
                    *acknowledged,
                    facts.ai_spend_halt,
                    before,
                    &snapshot,
                )
                .await
            }
            ControlAction::ConfigProfileDelete { .. } => unreachable!("handled before the check"),
        }
    }

    /// Close the position at market. Recorded with the sale's evaluation first; then the sale runs
    /// on the flatten machine, so a sale that fails puts the stop and target back and is retried
    /// on the flatten schedule, each attempt with an Approval of its own (user story 4).
    async fn close_position(
        &mut self,
        request: &ControlRequest,
        before: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let cycle_id = self.control_cycle();
        let Some((_, evaluation)) = self.sale(
            snapshot,
            ActionType::ManualClose,
            Phase::OperatorAction,
            cycle_id,
        ) else {
            return self
                .record_only(request, Outcome::Refused, None, "", before, snapshot)
                .await;
        };
        if evaluation.verdict != Verdict::Approved {
            let reason = rejection(&evaluation);
            return self
                .record_only(
                    request,
                    Outcome::Refused,
                    Some(reason),
                    "",
                    before,
                    snapshot,
                )
                .await;
        }
        let mut entry = self.entry(request, Outcome::Done, None, before.clone(), before);
        entry.evaluation = Some(evaluation);
        let Some(receipt) = self.append(&mut entry) else {
            return self.trail_unwritable(request, snapshot);
        };
        let min = self.config.env.facts(snapshot, &self.fold).min_quantity;
        self.flatten = Some(ActiveFlatten {
            machine: Flatten::new(min),
            cycle_id,
            receipt,
            next_eval: FIRST_SALE_EVAL,
            manual: true,
            action_id: request.request_id,
        });
        self.flatten_step().await;
        let after = self.config.execution.snapshot().await;
        self.answer(request, Outcome::Done, None, &after)
    }

    /// Ask for one decision cycle now. Recorded first; the cycle runner then runs it with the same
    /// protocol, deadline, autonomy and limits as a scheduled one (`trigger = requested`).
    /// Re-run reconciliation in process (feature 014, FR-022): settle open intents by lookup,
    /// compare the records with the venue, check the stored state again. A consistent or
    /// corrected result clears the unsure halt; anything else leaves it, with the differences.
    /// The Operator Action is `rerun_reconciliation`, whichever way it ends.
    async fn reconcile(
        &mut self,
        request: &ControlRequest,
        before: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let resolution = self.config.execution.resolve_open_intents().await;
        let held = self.config.execution.snapshot().await;
        let mut problems = self.config.env.reconcile_problems();
        problems.extend(
            resolution
                .unsettled
                .iter()
                .map(|id| format!("the order intent {id} cannot be settled against the venue log")),
        );
        problems.extend(
            self.config
                .env
                .position_differences(held.position.as_ref().map(|p| (p.quantity, p.stop_price))),
        );
        if !problems.is_empty() {
            let reason = refusal(
                RULE_STILL_UNEXPLAINED,
                &format!("Still unexplained: {}.", problems.join("; ")),
                "The Instance stays Halted; no entry is placed and the stop in force is kept.",
                "Fix the cause and run `actrader reconcile` again, or stop and `start --fresh`.",
            );
            let mut entry = self.entry(
                request,
                Outcome::Refused,
                Some(reason.clone()),
                before.clone(),
                before,
            );
            let Some(_) = self.append(&mut entry) else {
                return self.trail_unwritable(request, snapshot);
            };
            return self.answer(request, Outcome::Refused, Some(reason), snapshot);
        }
        // Consistent: the record comes first, then the halt is lifted (like every control).
        let mut entry = self.entry(request, Outcome::Done, None, before.clone(), before);
        let Some(_) = self.append(&mut entry) else {
            return self.trail_unwritable(request, snapshot);
        };
        self.config.env.clear_unreconciled();
        self.answer(request, Outcome::Done, None, &held)
    }

    async fn request_cycle(
        &mut self,
        request: &ControlRequest,
        before: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let mut entry = self.entry(request, Outcome::Done, None, before.clone(), before.clone());
        let Some(_) = self.append(&mut entry) else {
            return self.trail_unwritable(request, snapshot);
        };
        if self.config.env.request_cycle() {
            return self.answer(request, Outcome::Done, None, snapshot);
        }
        let reason = refusal(
            RULE_NOT_AVAILABLE,
            "This Instance has no cycle runner to ask.",
            "Nothing was started.",
            "Check the Instance's status.",
        );
        self.answer(request, Outcome::Refused, Some(reason), snapshot)
    }

    /// The control that applies, as one order command: evaluate, record, approve, execute.
    async fn order_command(
        &mut self,
        request: &ControlRequest,
        action: Action,
        phase: Phase,
        before: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let cycle_id = self.control_cycle();
        let input = self
            .config
            .env
            .evaluation_input(action.clone(), phase, cycle_id);
        let evaluation = evaluate_indexed(&input, 0);
        if evaluation.verdict != Verdict::Approved {
            let reason = rejection(&evaluation);
            return self
                .record_only(
                    request,
                    Outcome::Refused,
                    Some(reason),
                    "",
                    before,
                    snapshot,
                )
                .await;
        }
        let mut entry = self.entry(request, Outcome::Done, None, before.clone(), before);
        entry.evaluation = Some(evaluation.clone());
        let Some(receipt) = self.append(&mut entry) else {
            return self.trail_unwritable(request, snapshot);
        };
        let Some(approval) = Approval::issue(&evaluation, &receipt) else {
            return self.answer(request, Outcome::Refused, None, snapshot);
        };
        let report = self
            .config
            .execution
            .execute(ExecutableAction::Approved {
                action,
                approval,
                origin: EntryOrigin::Automatic,
                cycle_id,
                record_ref: RecordRef {
                    cycle_id,
                    record_seq: receipt.seq(),
                },
                time_exit_candles: None,
                approving_close: self.now(),
            })
            .await;
        let after = self.config.execution.snapshot().await;
        match carried_out(&report) {
            Ok(()) => self.answer(request, Outcome::Done, None, &after),
            Err(reason) => self.answer(request, Outcome::Refused, Some(*reason), &after),
        }
    }

    /// Kill with the positions kept: record, stop entries, then cancel what rests.
    async fn kill_keeping_positions(
        &mut self,
        request: &ControlRequest,
        before: ActionValues,
        snapshot: &PositionSnapshot,
        flatten: bool,
    ) -> ControlAnswer {
        let cycle_id = self.control_cycle();
        let mut after = before.clone();
        after.state = InstanceState::Killed;
        let mut entry = self.entry(request, Outcome::Done, None, before, after);
        let cancel = snapshot.pending_entry.then(|| {
            let action = control_action(ActionType::KillCancel, None, None);
            let input =
                self.config
                    .env
                    .evaluation_input(action.clone(), Phase::KillSwitch, cycle_id);
            (action, evaluate_indexed(&input, 0))
        });
        let sale = flatten
            .then(|| self.sale(snapshot, ActionType::KillSell, Phase::KillSwitch, cycle_id))
            .flatten();
        entry.evaluation = sale
            .as_ref()
            .map(|(_, evaluation)| evaluation.clone())
            .or_else(|| cancel.as_ref().map(|(_, evaluation)| evaluation.clone()));
        let Some(receipt) = self.append(&mut entry) else {
            return self.trail_unwritable(request, snapshot);
        };
        // Recorded: now act. No entry is placed from here on, and a manual close under way ends
        // unless the kill itself flattens.
        if !flatten {
            self.flatten = None;
        }
        self.config
            .env
            .transition(InstanceState::Killed, "killed by the Operator");
        self.config.execution.set_killed(true).await;
        if let Some(kill) = &self.config.kill {
            kill.set(true);
        }
        if let Some(approvals) = &self.config.approvals
            && let Err(error) = approvals.cancel_for_kill().await
        {
            tracing::warn!(%error, "the pending Approval Request could not be cancelled by the kill");
        }
        if let Some((action, evaluation)) = cancel
            && let Some(approval) = Approval::issue(&evaluation, &receipt)
        {
            let _ = self
                .execute_approved(action, approval, cycle_id, &receipt, request.request_id)
                .await;
        }
        if flatten {
            let facts = self.config.env.facts(snapshot, &self.fold);
            self.flatten = Some(ActiveFlatten {
                machine: Flatten::new(facts.min_quantity),
                cycle_id,
                receipt,
                next_eval: FIRST_SALE_EVAL,
                manual: false,
                action_id: request.request_id,
            });
            self.flatten_step().await;
        }
        let after = self.config.execution.snapshot().await;
        self.answer(request, Outcome::Done, None, &after)
    }

    /// Let a Killed Instance trade again: `Running`, or `Halted` when a halt is still active
    /// (FR-013). Recorded first; then the state moves and the Executor accepts entries again.
    /// Nothing is placed, the autonomy threshold and the peak are untouched, and what the kill
    /// cancelled is not revived.
    async fn resume_killed(
        &mut self,
        request: &ControlRequest,
        before: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let facts = self.config.env.facts(snapshot, &self.fold);
        let (to, reason) = if facts.daily_halt_active
            || facts.drawdown_halt_active
            || facts.ai_spend_halt.is_some()
        {
            (
                InstanceState::Halted,
                "resumed from killed by the Operator; a halt is still active",
            )
        } else {
            (
                InstanceState::Running,
                "resumed from killed by the Operator",
            )
        };
        let mut after = before.clone();
        after.state = to;
        let mut entry = self.entry(request, Outcome::Done, None, before, after);
        if self.append(&mut entry).is_none() {
            return self.trail_unwritable(request, snapshot);
        }
        // Recorded: now act. The flatten (if any) is over; entries are accepted again.
        self.flatten = None;
        self.config.env.transition(to, reason);
        self.config.execution.set_killed(false).await;
        if let Some(kill) = &self.config.kill {
            kill.set(false);
        }
        let after = self.config.execution.snapshot().await;
        self.answer(request, Outcome::Done, None, &after)
    }

    /// Lift a drawdown halt: the peak is the Operator's explicit choice (no default), a kept peak
    /// is refused while the drawdown is at or over the limit, and the daily-loss and audit halts
    /// are never lifted here (all checked by [`validate::check`]). Recorded first; then the risk
    /// state and the lifecycle move. A halt still active after it keeps the Instance Halted
    /// (FR-017, FR-018).
    async fn resume_drawdown(
        &mut self,
        request: &ControlRequest,
        peak: PeakFlag,
        before: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let after = self.config.env.resumed_values(snapshot, &self.fold, peak);
        let mut entry = self.entry(request, Outcome::Done, None, before, after);
        if self.append(&mut entry).is_none() {
            return self.trail_unwritable(request, snapshot);
        }
        self.config.env.resume_drawdown(peak);
        let after = self.config.execution.snapshot().await;
        self.answer(request, Outcome::Done, None, &after)
    }

    /// Lift the 30-day AI spend halt: the Operator's acknowledgement is required (checked by the
    /// request), the Operator Action is recorded first with the text shown and the figures the
    /// halt stood at, and only then is the halt cleared. A Killed Instance stays Killed; the kill
    /// resume leaves this halt in force and the reverse (feature 012, FR-016).
    async fn resume_ai_spend(
        &mut self,
        request: &ControlRequest,
        acknowledged: bool,
        halt: Option<validate::AiSpendHaltFacts>,
        before: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let halt = halt.unwrap_or(validate::AiSpendHaltFacts {
            rolling_30d: Decimal::ZERO,
            pct: Decimal::ZERO,
            allocation: Decimal::ZERO,
            threshold_pct: 0,
            above: false,
        });
        let mut after = before.clone();
        if after.state == InstanceState::Halted {
            after.state = InstanceState::Running;
        }
        let mut entry = self.entry(request, Outcome::Done, None, before, after);
        entry.ai_spend = Some(AiSpendChange::Resume {
            acknowledged,
            shown_text: request.confirmation_text.clone(),
            rolling_30d: halt.rolling_30d.normalize().to_string(),
            pct: halt.pct.normalize().to_string(),
            threshold: halt.threshold_pct.to_string(),
            allocation: halt.allocation.normalize().to_string(),
            above: halt.above,
        });
        if self.append(&mut entry).is_none() {
            return self.trail_unwritable(request, snapshot);
        }
        self.config.env.resume_ai_spend();
        let after = self.config.execution.snapshot().await;
        self.answer(request, Outcome::Done, None, &after)
    }

    /// Kill and sell what the Instance holds, however long that takes.
    async fn kill_flattening(
        &mut self,
        request: &ControlRequest,
        before: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        self.kill_keeping_positions(request, before, snapshot, true)
            .await
    }

    /// The evaluation of the market sale of what is held now (`kill_sell`, or `manual_close` for
    /// the Operator's close), if anything is held.
    fn sale(
        &self,
        snapshot: &PositionSnapshot,
        action_type: ActionType,
        phase: Phase,
        cycle_id: Uuid,
    ) -> Option<(Action, PolicyEvaluation)> {
        let quantity = snapshot.position.as_ref().map(|p| p.quantity)?;
        let action = control_action(action_type, None, Some(quantity));
        let input = self
            .config
            .env
            .evaluation_input(action.clone(), phase, cycle_id);
        Some((action, evaluate_indexed(&input, FIRST_SALE_EVAL)))
    }

    /// Hand one approved order command to the Executor under the kill's control cycle.
    async fn execute_approved(
        &self,
        action: Action,
        approval: Approval,
        cycle_id: Uuid,
        receipt: &AppendReceipt,
        cause: Uuid,
    ) -> ExecutionReport {
        self.config
            .execution
            .execute_caused(
                ExecutableAction::Approved {
                    action,
                    approval,
                    origin: EntryOrigin::Automatic,
                    cycle_id,
                    record_ref: RecordRef {
                        cycle_id,
                        record_seq: receipt.seq(),
                    },
                    time_exit_candles: None,
                    approving_close: self.now(),
                },
                Some(cause),
            )
            .await
    }

    /// One turn of the flatten: sell what remains; when that fails, put the stop and target back
    /// for what remains and wait out the backoff (data-model.md §6). Each sale and each
    /// re-protection is evaluated and approved on its own.
    async fn flatten_step(&mut self) {
        let Some(mut active) = self.flatten.take() else {
            return;
        };
        let now = self.now();
        active.machine.step(Event::TimerElapsed, now);
        let snapshot = self.config.execution.snapshot().await;
        let min = self.config.env.facts(&snapshot, &self.fold).min_quantity;
        let remaining = snapshot
            .position
            .as_ref()
            .map_or(Decimal::ZERO, |p| p.quantity);
        if remaining < min {
            active.machine.step(Event::PositionGone { remaining }, now);
        } else {
            self.flatten_sale(&mut active, remaining).await;
        }
        if let FlattenState::Confirmed {
            residual: Some(quantity),
        } = active.machine.state()
        {
            let residual = ExecutionEvent::Residual(Residual {
                quantity: *quantity,
                min_quantity: min,
                at: self.now(),
            });
            self.config.execution.record_flatten(residual).await;
        }
        if !active.manual
            && let Some(kill) = self.fold.kill.as_mut()
        {
            kill.flatten = Some(active.machine.state().clone());
        }
        if !active.machine.is_confirmed() {
            self.flatten = Some(active);
        }
    }

    /// The sale of `remaining` and, when it did not clear the position, the re-protection.
    async fn flatten_sale(&mut self, active: &mut ActiveFlatten, remaining: Decimal) {
        let attempt = active.machine.attempts() + 1;
        active.machine.step(Event::SellIssued, self.now());
        let index = active.next_eval;
        active.next_eval += 1;
        let (sell, phase) = active.sale_kind();
        let action = control_action(sell, None, Some(remaining));
        let input = self
            .config
            .env
            .evaluation_input(action.clone(), phase, active.cycle_id);
        let evaluation = evaluate_indexed(&input, index);
        let report = match Approval::issue(&evaluation, &active.receipt) {
            Some(approval) => Some(
                self.execute_approved(
                    action,
                    approval,
                    active.cycle_id,
                    &active.receipt,
                    active.action_id,
                )
                .await,
            ),
            None => None,
        };
        let sold = matches!(report, Some(ExecutionReport::ExitFilled { .. }));
        let outcome = if sold {
            FlattenAttemptOutcome::Placed
        } else if matches!(report, Some(ExecutionReport::ExitRejected(_))) {
            FlattenAttemptOutcome::Failed
        } else {
            FlattenAttemptOutcome::NoPrice
        };
        let after = self.config.execution.snapshot().await;
        let left = after
            .position
            .as_ref()
            .map_or(Decimal::ZERO, |p| p.quantity);
        if sold {
            active
                .machine
                .step(Event::SellFilled { remaining: left }, self.now());
        } else {
            active.machine.step(Event::SellFailed, self.now());
        }
        let next_at =
            (!active.machine.is_confirmed()).then(|| self.now() + super::flatten::backoff(attempt));
        // Only an attempt that issued an order request is on the trail; one skipped for want of
        // a price is operational detail (contracts/trail-entries-v7.md).
        if outcome == FlattenAttemptOutcome::NoPrice {
            tracing::info!(
                attempt,
                ?next_at,
                "the flatten attempt was skipped: no price"
            );
        } else {
            let record = ExecutionEvent::FlattenAttempt(FlattenAttempt {
                attempt,
                outcome,
                next_at,
            });
            self.config.execution.record_flatten(record).await;
        }
        if *active.machine.state() == FlattenState::Restoring {
            self.flatten_restore(active, &after, left).await;
        }
    }

    /// Put the stop and target back in force for `remaining`, at the prices they had.
    async fn flatten_restore(
        &mut self,
        active: &mut ActiveFlatten,
        snapshot: &PositionSnapshot,
        remaining: Decimal,
    ) {
        if let Some(position) = snapshot.position.as_ref() {
            let index = active.next_eval;
            active.next_eval += 1;
            let action = Action {
                action_type: ActionType::RestoreProtection,
                stop_price: Some(position.stop_price),
                target_price: position.target_price,
                quantity: Some(remaining),
                ..control_action(ActionType::RestoreProtection, None, None)
            };
            let input = self.config.env.evaluation_input(
                action.clone(),
                active.sale_kind().1,
                active.cycle_id,
            );
            let evaluation = evaluate_indexed(&input, index);
            let restored = match Approval::issue(&evaluation, &active.receipt) {
                Some(approval) => {
                    self.execute_approved(
                        action,
                        approval,
                        active.cycle_id,
                        &active.receipt,
                        active.action_id,
                    )
                    .await
                }
                None => ExecutionReport::Failed("re-protection was not approved".to_owned()),
            };
            if !matches!(restored, ExecutionReport::ProtectionRestored) {
                tracing::warn!(?restored, "the flatten could not put the protection back");
            }
        }
        active.machine.step(Event::ProtectionRestored, self.now());
    }

    /// A control that changes nothing: it is recorded all the same (FR-011).
    async fn record_only(
        &mut self,
        request: &ControlRequest,
        outcome: Outcome,
        reason: Option<RefusalReason>,
        no_change_text: &str,
        values: ActionValues,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let mut entry = self.entry(request, outcome, reason.clone(), values.clone(), values);
        if outcome == Outcome::NoChange {
            entry.confirmation_text = format!("{} ({no_change_text})", entry.confirmation_text);
        }
        if self.append(&mut entry).is_none() {
            return self.trail_unwritable(request, snapshot);
        }
        self.answer(request, outcome, reason, snapshot)
    }

    /// The Operator Action entry of `request`, not yet appended.
    fn entry(
        &self,
        request: &ControlRequest,
        outcome: Outcome,
        reason: Option<RefusalReason>,
        before: ActionValues,
        after: ActionValues,
    ) -> OperatorActionEntry {
        // A resume after the spend halt is a body v3 entry whichever way it ends; the figures are
        // filled in by the resume itself, a refusal or "already cleared" records none.
        let resume = match &request.action {
            ControlAction::ResumeAiSpend { acknowledged } => Some(AiSpendChange::Resume {
                acknowledged: *acknowledged,
                shown_text: request.confirmation_text.clone(),
                rolling_30d: "not recorded here".to_owned(),
                pct: "not recorded here".to_owned(),
                threshold: "not recorded here".to_owned(),
                allocation: "not recorded here".to_owned(),
                above: false,
            }),
            _ => None,
        };
        OperatorActionEntry {
            v: if resume.is_some() {
                OPERATOR_ACTION_ENTRY_VERSION
            } else {
                crate::audit::record::OPERATOR_ACTION_ENTRY_V1
            },
            record_id: self.config.ids.next_id(),
            instance_id: self.config.instance_id,
            action_id: request.request_id,
            action_type: request.action.action_type(),
            origin: request.origin.clone(),
            confirmation_text: request.confirmation_text.clone(),
            confirmation_given: request.confirmed,
            outcome,
            refusal: reason.map(|r| Refusal {
                rule_id: r.rule,
                measured: r.measured,
                limit: r.limit,
                message: r.what,
            }),
            before,
            after,
            kill: match &request.action {
                ControlAction::Kill { choice } => Some(KillDetail { choice: *choice }),
                _ => None,
            },
            decision_ref: None,
            evaluation: None,
            ai_spend: resume,
            settings: None,
            at: self.now(),
        }
    }

    /// Append `entry` up to [`APPEND_ATTEMPTS`] times; on success fold it into the history. When
    /// every attempt fails the Instance is told, once (003 FR-022).
    fn append(&mut self, entry: &mut OperatorActionEntry) -> Option<AppendReceipt> {
        let mut last = None;
        for _ in 0..APPEND_ATTEMPTS {
            entry.at = self.now();
            match self.config.trail.append_operator_action(entry) {
                Ok(receipt) => {
                    self.fold.apply_operator_action(entry);
                    return Some(receipt);
                }
                Err(error) => {
                    tracing::warn!(%error, "an Operator Action could not be recorded");
                    last = Some(error);
                }
            }
        }
        if let Some(error) = last {
            self.config.env.trail_unwritable(&error);
        }
        None
    }

    fn trail_unwritable(
        &self,
        request: &ControlRequest,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let reason = refusal(
            RULE_TRAIL_UNWRITABLE,
            "The audit trail could not be written, so the control could not be recorded.",
            "Nothing was done: orders, the stop and the target are as they were.",
            "Stop this Instance, fix the cause, and start a new one.",
        );
        self.answer(request, Outcome::Refused, Some(reason), snapshot)
    }

    fn answer(
        &self,
        request: &ControlRequest,
        outcome: Outcome,
        reason: Option<RefusalReason>,
        snapshot: &PositionSnapshot,
    ) -> ControlAnswer {
        let reason = match (outcome, reason) {
            (Outcome::Refused, None) => Some(refusal(
                RULE_NOT_CARRIED_OUT,
                "The control was not carried out.",
                "Nothing was changed.",
                "Check the Instance's status and try again.",
            )),
            (Outcome::Refused, reason) => reason.map(complete),
            _ => None,
        };
        ControlAnswer {
            request_id: request.request_id,
            outcome,
            reason,
            status: self.config.env.status(snapshot, &self.fold),
            answered_at: self.now(),
        }
    }
}

/// The Policy Engine action of an Operator or kill-switch order command.
fn control_action(
    action_type: ActionType,
    stop_price: Option<Decimal>,
    quantity: Option<Decimal>,
) -> Action {
    Action {
        action_type,
        method: None,
        reference_price: None,
        stop_price,
        target_price: None,
        tolerance: None,
        quantity,
        proposal_figures: None,
    }
}

fn refusal(rule: &str, what: &str, did: &str, next: &str) -> RefusalReason {
    complete(RefusalReason {
        rule: rule.to_owned(),
        measured: None,
        limit: None,
        what: what.to_owned(),
        did: did.to_owned(),
        next: next.to_owned(),
    })
}

/// Every refusal says what happened, what was done and what to do next (NFR-7.4): a part a rule
/// left empty is filled in rather than shown blank.
fn complete(mut reason: RefusalReason) -> RefusalReason {
    if reason.what.trim().is_empty() {
        reason.what = format!("The control was refused by the rule {}.", reason.rule);
    }
    if reason.did.trim().is_empty() {
        reason.did = "Nothing was changed.".to_owned();
    }
    if reason.next.trim().is_empty() {
        reason.next = "Check the Instance's status and try again.".to_owned();
    }
    reason
}

/// The first failing rule of a rejected evaluation, as a refusal.
fn rejection(evaluation: &PolicyEvaluation) -> RefusalReason {
    let failed = evaluation
        .results
        .iter()
        .find(|r| r.result == ResultKind::Fail);
    match failed {
        Some(result) => complete(RefusalReason {
            rule: result.rule.as_str().to_owned(),
            measured: Some(
                result
                    .measured
                    .iter()
                    .map(|(k, v)| format!("{k} {v}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            )
            .filter(|m| !m.is_empty()),
            limit: Some(result.limit.clone()).filter(|l| !l.is_empty()),
            what: result.explanation.clone(),
            did: "Nothing was changed.".to_owned(),
            next: "Change the request so that it satisfies the rule, or leave it.".to_owned(),
        }),
        None => refusal(
            RULE_NOT_CARRIED_OUT,
            "The Policy Engine did not approve the control.",
            "Nothing was changed.",
            "Check the Instance's status and try again.",
        ),
    }
}

/// Whether the Executor carried an order command out; otherwise why not.
fn carried_out(report: &ExecutionReport) -> Result<(), Box<RefusalReason>> {
    match report {
        ExecutionReport::ExitFilled { .. }
        | ExecutionReport::StopTightened
        | ExecutionReport::EntryCancelled { .. }
        | ExecutionReport::ProtectionRestored => Ok(()),
        other => Err(Box::new(refusal(
            RULE_NOT_CARRIED_OUT,
            &format!("The Executor did not carry the control out ({other:?})."),
            "Nothing more was changed; the stop and the target are as they were.",
            "Check the Instance's status and try again.",
        ))),
    }
}

/// The plain name of a setting as it appears in messages.
fn setting_label(key: SettingKey) -> String {
    match key {
        SettingKey::Limit(limit) => limit.spec().label.to_owned(),
        SettingKey::StrategyProfile => "strategy profile".to_owned(),
        SettingKey::Tier(role) => format!("model tier of the {} role", role.as_str()),
        SettingKey::Price(tier, kind) => format!("{tier} tier {} price", kind.key()),
        SettingKey::DailySpendCap => "daily AI spend cap".to_owned(),
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The settings page's view: `snapshot` and the history of the settings actions in `fold`, newest
/// first. A promotion adds no row of its own; it shows as "in force from" on the actions it put
/// in force (feature 011).
pub fn settings_view(snapshot: SettingsSnapshot, fold: &ControlFold) -> SettingsView {
    let mut history: Vec<_> = fold
        .history
        .iter()
        .filter(|e| e.settings.is_some() && e.action_type != ControlActionType::SettingsPromoted)
        .filter_map(|e| {
            let change = e.settings.as_ref()?;
            Some(HistoryRow {
                at: e.at,
                setting: change.setting.clone(),
                previous: change.previous.clone(),
                new: change.new.clone(),
                kind: match change.kind {
                    SettingsChangeKind::Loosen => "loosen",
                    SettingsChangeKind::Tighten => "tighten",
                    SettingsChangeKind::Unchanged => "unchanged",
                    SettingsChangeKind::Refused => "refused",
                },
                outcome: match e.outcome {
                    Outcome::Done => "done",
                    Outcome::NoChange => "no_change",
                    Outcome::Refused => "refused",
                    Outcome::Pending => "pending",
                    Outcome::CancelledPending => "cancelled_pending",
                },
                in_force_from: fold.in_force_from(e.action_id),
                refusal: e.refusal.as_ref().map(|r| r.message.clone()),
            })
        })
        .collect();
    history.reverse();
    SettingsView { snapshot, history }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_always_says_what_it_did_and_what_next() {
        let blank = RefusalReason {
            rule: "some_rule".to_owned(),
            measured: None,
            limit: None,
            what: "  ".to_owned(),
            did: String::new(),
            next: String::new(),
        };
        let filled = complete(blank);
        for text in [&filled.what, &filled.did, &filled.next] {
            assert!(!text.trim().is_empty(), "{filled:?}");
        }
        assert!(filled.what.contains("some_rule"));
    }

    #[test]
    fn a_complete_refusal_is_left_as_it_is() {
        let reason = refusal("r", "It broke.", "Nothing was changed.", "Try again.");
        assert_eq!(complete(reason.clone()), reason);
        assert_eq!(reason.what, "It broke.");
    }
}
