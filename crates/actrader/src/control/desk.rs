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

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rust_decimal::Decimal;
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::flatten::{Event, Flatten, FlattenState};
use super::fold::ControlFold;
use super::request::{
    ControlAction, ControlAnswer, ControlRequest, ControlStatus, KillChoice, Outcome, PeakFlag,
    RefusalReason,
};
use super::validate::{self, Applicability, ControlFacts};
use crate::audit::record::{
    ActionValues, ExecutionEvent, FlattenAttempt, FlattenAttemptOutcome, KillDetail,
    OperatorActionEntry, Refusal, Residual,
};
use crate::audit::trail::{TrailError, TrailWriter};
use crate::clock::Clock;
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
pub const RULE_NOT_AVAILABLE: &str = "control-not-available";

/// The refusal rule of an order command the Executor did not carry out.
pub const RULE_NOT_CARRIED_OUT: &str = "control-not-carried-out";

/// The evaluation index of a kill's first sale; index 0 is the cancel of pending entries.
const FIRST_SALE_EVAL: u32 = 1;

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
}

/// A request waits with the place its answer goes.
struct Job {
    request: Box<ControlRequest>,
    reply: oneshot::Sender<ControlAnswer>,
}

/// The senders' way in: dashboard routes and the CLI inbox poll.
#[derive(Debug, Clone)]
pub struct DeskHandle {
    jobs: mpsc::Sender<Job>,
}

impl DeskHandle {
    /// Queue `request` and wait for its answer. `None` when the desk has stopped.
    pub async fn submit(&self, request: ControlRequest) -> Option<ControlAnswer> {
        let (reply, answer) = oneshot::channel();
        let job = Job {
            request: Box::new(request),
            reply,
        };
        self.jobs.send(job).await.ok()?;
        answer.await.ok()
    }
}

/// The receiving end of a desk's channel, held until the desk is started.
pub struct DeskInbox(mpsc::Receiver<Job>);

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
}

impl ControlDesk {
    /// A handle that can be given out before the desk exists (the dashboard holds it from the
    /// start), and the inbox that [`Self::spawn_on`] later starts the desk on.
    pub fn channel() -> (DeskHandle, DeskInbox) {
        let (jobs, inbox) = mpsc::channel(COMMAND_BUFFER);
        (DeskHandle { jobs }, DeskInbox(inbox))
    }

    /// Start the desk's task on `inbox`. It ends when every [`DeskHandle`] is dropped, or when the
    /// returned task is aborted.
    pub fn spawn_on(config: DeskConfig, inbox: DeskInbox) -> JoinHandle<()> {
        let fold = config.fold.clone();
        let desk = Self {
            config,
            fold,
            answers: HashMap::new(),
            flatten: None,
        };
        tokio::spawn(desk.run(inbox.0))
    }

    /// Start the desk's task. It ends when every [`DeskHandle`] is dropped.
    pub fn spawn(config: DeskConfig) -> (DeskHandle, JoinHandle<()>) {
        let (handle, inbox) = Self::channel();
        (handle, Self::spawn_on(config, inbox))
    }

    async fn run(mut self, mut inbox: mpsc::Receiver<Job>) {
        loop {
            let wait = self.flatten_wait();
            tokio::select! {
                job = inbox.recv() => {
                    let Some(job) = job else { break };
                    let answer = self.process(*job.request).await;
                    let _ = job.reply.send(answer);
                }
                () = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {
                    self.flatten_step().await;
                }
            }
        }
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
        });
        self.flatten_step().await;
        let after = self.config.execution.snapshot().await;
        self.answer(request, Outcome::Done, None, &after)
    }

    /// Ask for one decision cycle now. Recorded first; the cycle runner then runs it with the same
    /// protocol, deadline, autonomy and limits as a scheduled one (`trigger = requested`).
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
                .execute_approved(action, approval, cycle_id, &receipt)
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
        let (to, reason) = if facts.daily_halt_active || facts.drawdown_halt_active {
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
    ) -> ExecutionReport {
        self.config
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
                self.execute_approved(action, approval, active.cycle_id, &active.receipt)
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
                    self.execute_approved(action, approval, active.cycle_id, &active.receipt)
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
        OperatorActionEntry {
            v: crate::audit::record::OPERATOR_ACTION_ENTRY_VERSION,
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
