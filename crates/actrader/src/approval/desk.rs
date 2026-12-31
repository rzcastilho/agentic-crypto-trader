//! The approval desk: the single actor that holds the pending request, takes the Operator's
//! commands, ticks expiry, re-checks policy on approval, and hands the approved entry to the
//! Executor (plan.md; research R2, R3).
//!
//! One tokio task per Instance owns the pending request and the threshold. The dashboard and the
//! cycle runner send [`DeskCommand`]s over one `mpsc` channel and wait on a `oneshot` reply, so
//! commands are processed strictly in arrival order and "first valid action wins" (FR-023) needs
//! no lock. Every state change is appended to the trail before the reply is sent or the Executor
//! is called (FR-018, FR-024).
//!
//! This is the skeleton: the task, the channel, the tick and the snapshot. The commands that need
//! a story's rules answer [`DeskError::NotImplemented`] until that story fills them in (`Park` and
//! `Decide` with the first story, `ChangeThreshold` with the second, `ExpireDue` and the
//! cancellations with the fourth).
//!
//! Nothing here reads the system clock, draws an id or a token inline, or reaches an AI provider:
//! time comes from the injected [`Clock`], ids from the injected [`IdGenerator`], confirmation
//! tokens from the injected [`TokenSource`] (FR-031).

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rust_decimal::Decimal;
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::decision::{DecisionError, OperatorAction, OperatorDecision, validate_note};
use super::fold::fold_trail;
use super::recheck::RecheckSource;
use super::request::{ApprovalRequest, RequestDraft, RequestId, Status};
use super::threshold::{AutonomyThreshold, ThresholdChange, ThresholdState, TokenSource};
use crate::audit::record::{
    ApprovalEntry, ApprovalEvent, OperatorActionEvent, OperatorActionKind, ReCheckEvent,
    StatusEvent, StatusReason, ThresholdChanged,
};
use crate::clock::Clock;
use crate::domain::interval::Interval;
use crate::domain::mode::Mode;
use crate::domain::pair::Pair;
use crate::execution::RecordRef;
use crate::execution::executor::{EntryOrigin, ExecutableAction};
use crate::execution::task::{ExecutionHandle, ExecutionReport, SharedTrail};
use crate::ids::{IdGenerator, InstanceId};
use crate::policy::approval::{AppendReceipt, Approval};
use crate::policy::figures::recompute;
use crate::policy::input::{Action, EvaluationInput, ProposalFigures};
use crate::policy::{PolicyEvaluation, ResultKind, Verdict, evaluate_indexed};

/// How often the desk compares the clock with the pending request's expiry (research R5). Far
/// below the 2 s bound of FR-020 and SC-004.
pub const TICK: Duration = Duration::from_millis(250);

/// Commands waiting for the desk before a sender has to wait.
const COMMAND_BUFFER: usize = 32;

/// What the cycle runner hands the desk when an entry goes above the threshold.
#[derive(Debug, Clone)]
pub struct ParkInput {
    pub decision_record_id: Uuid,
    /// The approved first-pass evaluation of the entry (`<cycle_id>:0`).
    pub evaluation: PolicyEvaluation,
    pub pair: Pair,
    pub interval: Interval,
    /// The approval expiry in force for the cycle that proposed the entry.
    pub expiry: time::Duration,
    pub time_exit_candles: Option<u32>,
    /// The Strategist's rationale, stored unaltered.
    pub rationale: String,
    /// The Risk Manager's concerns.
    pub concerns: Vec<String>,
    pub capital: Decimal,
    /// The close of the candle whose cycle proposed the entry.
    pub approving_close: OffsetDateTime,
}

/// What a sender may ask of the desk. Every command carries its own reply channel.
#[derive(Debug)]
pub enum DeskCommand {
    /// Hold an entry for the Operator: append `created`, then answer.
    Park { input: Box<ParkInput>, reply: Reply },
    /// The cycle's Decision Record for the parked entry is durable at `record_seq`: the
    /// Executor's order will trace to it.
    Recorded {
        request_id: RequestId,
        record_seq: u64,
        reply: Reply,
    },
    /// A candle closed at `close_time`: expire a request whose expiry is at or before it, before
    /// the cycle of that close is gated (FR-010).
    ExpireDue {
        close_time: OffsetDateTime,
        reply: Reply,
    },
    /// A loss halt tripped: cancel the pending request (FR-022).
    CancelForHalt { reply: Reply },
    /// The Instance is stopping: cancel the pending request before the Stopped record (FR-022).
    CancelForStop { reply: Reply },
    /// The Operator killed the Instance: cancel the pending request and park nothing more until
    /// it is resumed (feature 010, FR-004).
    CancelForKill { reply: Reply },
    /// The Operator approved, approved a reduced quantity, or rejected (FR-014 to FR-018).
    Decide {
        request_id: RequestId,
        action: Box<OperatorAction>,
        reply: Reply,
    },
    /// The Operator changed the threshold; a raise needs the confirmation token (FR-003, FR-004).
    ChangeThreshold {
        value: AutonomyThreshold,
        confirm_token: Option<String>,
        session: String,
        /// The quote currency, for the confirmation text.
        quote: String,
        reply: Reply,
    },
    /// The desk's state, for the dashboard and for tests.
    Snapshot { reply: Reply },
}

/// Where a command's answer goes.
pub type Reply = oneshot::Sender<Result<DeskReply, DeskError>>;

/// What the desk answers.
#[derive(Debug, Clone, PartialEq)]
pub enum DeskReply {
    /// The desk's state.
    Snapshot(Box<DeskSnapshot>),
    /// The command was carried out; nothing to report.
    Done,
    /// The entry waits for the Operator under this request.
    Parked { request_id: RequestId },
    /// The Operator approved and the re-check passed; the Executor has the entry.
    Approved {
        evaluation_id: String,
        at: OffsetDateTime,
        /// Whether the Executor placed an entry order (a refusal or discard is recorded by it).
        placed: bool,
        /// The quantity of a reduced approval; `None` for a plain one.
        approved_quantity: Option<Decimal>,
    },
    /// The threshold already had the asked value: nothing was recorded (FR-003).
    ThresholdUnchanged { threshold: AutonomyThreshold },
    /// The threshold now has `new`, and the change is recorded.
    ThresholdApplied {
        previous: AutonomyThreshold,
        new: AutonomyThreshold,
        at: OffsetDateTime,
    },
    /// A raise waits for the Operator's confirmation; nothing changed (FR-004).
    ConfirmationRequired {
        previous: AutonomyThreshold,
        new: AutonomyThreshold,
        text: String,
        confirm_token: String,
    },
    /// The Operator rejected the request; nothing was placed (FR-016).
    Rejected {
        at: OffsetDateTime,
        note: Option<String>,
    },
    /// The Operator approved but the re-check failed: the request was cancelled, nothing placed.
    ReCheckFailed {
        evaluation_id: String,
        failed_rules: Vec<String>,
        /// The same rules with what was measured, the limit and a plain-language explanation
        /// (FR-018, SC-005).
        failures: Vec<FailedRule>,
    },
}

/// One rule that failed the re-check, as the Operator is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRule {
    pub rule: String,
    /// What was measured, as `name value` pairs in name order.
    pub measured: String,
    pub limit: String,
    pub explanation: String,
}

/// Why a command was not carried out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeskError {
    /// The rules of this command belong to a story that is not built yet.
    #[error("the desk does not handle `{0}` yet")]
    NotImplemented(&'static str),
    /// The desk is not running: its task ended, or was never started.
    #[error("the approval desk is not running")]
    Stopped,
    /// The record store refused the append, so nothing was done (FR-024).
    #[error("the record could not be written; nothing was done")]
    NotRecorded,
    /// The Instance is killed: nothing is parked or approved until the Operator resumes it.
    #[error("the Instance is killed; no Approval Request is taken")]
    Killed,
    /// No request with that id is waiting.
    #[error("no such Approval Request is waiting")]
    UnknownRequest,
    /// Another request is already waiting (at most one, FR-010).
    #[error("another Approval Request is already waiting")]
    AlreadyPending,
    /// The confirmation of a raise is unknown, used, expired, for other values, or void because
    /// the threshold changed since; nothing changed (FR-004).
    #[error("the confirmation is no longer valid; nothing changed")]
    ConfirmationStale,
    /// The decision is refused before anything is recorded; the request stays pending (FR-014).
    #[error("{0}")]
    Invalid(DecisionError),
    /// The request's time to decide ran out at `expired_at`; it was recorded as expired and
    /// nothing was placed (FR-020, FR-021).
    #[error("the Approval Request expired")]
    Expired { expired_at: OffsetDateTime },
    /// Another action got there first: the request has the outcome of that action, and nothing
    /// further was done (FR-023).
    #[error("the Approval Request was already {}", .0.status.as_str())]
    AlreadyResolved(Box<Resolution>),
}

/// How the Operator's action resolved a request: what a later action on it is told (FR-023).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// The request's final status.
    pub status: Status,
    /// When the winning action was recorded.
    pub at: OffsetDateTime,
    /// The winning action.
    pub action: OperatorActionKind,
    /// The opaque id of the dashboard session that sent it; never the session secret.
    pub session: String,
}

/// The desk's state at one moment.
#[derive(Debug, Clone, PartialEq)]
pub struct DeskSnapshot {
    pub threshold: ThresholdState,
    /// The request waiting for the Operator, if any (at most one, FR-010).
    pub pending: Option<ApprovalRequest>,
    /// How many expiry ticks have run, for tests of the wake-up.
    pub ticks: u64,
}

/// The sending side: cloneable, held by the dashboard and the cycle runner.
#[derive(Debug, Clone)]
pub struct DeskHandle {
    tx: mpsc::Sender<DeskCommand>,
}

/// The receiving side, handed to [`ApprovalDesk::spawn`]. Created with the handle so the
/// dashboard can hold the handle before the desk has the trail it appends to; commands sent in
/// between wait in the channel.
#[derive(Debug)]
pub struct DeskInbox {
    rx: mpsc::Receiver<DeskCommand>,
}

impl DeskHandle {
    /// A handle and the inbox of the desk it will talk to.
    pub fn channel() -> (Self, DeskInbox) {
        let (tx, rx) = mpsc::channel(COMMAND_BUFFER);
        (Self { tx }, DeskInbox { rx })
    }

    async fn ask(
        &self,
        command: impl FnOnce(Reply) -> DeskCommand,
    ) -> Result<DeskReply, DeskError> {
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(command(reply))
            .await
            .map_err(|_| DeskError::Stopped)?;
        answer.await.map_err(|_| DeskError::Stopped)?
    }

    pub async fn park(&self, input: ParkInput) -> Result<DeskReply, DeskError> {
        self.ask(|reply| DeskCommand::Park {
            input: Box::new(input),
            reply,
        })
        .await
    }

    pub async fn recorded(
        &self,
        request_id: RequestId,
        record_seq: u64,
    ) -> Result<DeskReply, DeskError> {
        self.ask(|reply| DeskCommand::Recorded {
            request_id,
            record_seq,
            reply,
        })
        .await
    }

    pub async fn expire_due(&self, close_time: OffsetDateTime) -> Result<DeskReply, DeskError> {
        self.ask(|reply| DeskCommand::ExpireDue { close_time, reply })
            .await
    }

    pub async fn cancel_for_halt(&self) -> Result<DeskReply, DeskError> {
        self.ask(|reply| DeskCommand::CancelForHalt { reply }).await
    }

    /// A kill: the pending request is cancelled with reason `kill_switch`, and a request parked
    /// afterwards is refused with [`DeskError::Killed`].
    pub async fn cancel_for_kill(&self) -> Result<DeskReply, DeskError> {
        self.ask(|reply| DeskCommand::CancelForKill { reply }).await
    }

    pub async fn cancel_for_stop(&self) -> Result<DeskReply, DeskError> {
        self.ask(|reply| DeskCommand::CancelForStop { reply }).await
    }

    pub async fn decide(
        &self,
        request_id: RequestId,
        action: OperatorAction,
    ) -> Result<DeskReply, DeskError> {
        self.ask(|reply| DeskCommand::Decide {
            request_id,
            action: Box::new(action),
            reply,
        })
        .await
    }

    pub async fn change_threshold(
        &self,
        value: AutonomyThreshold,
        confirm_token: Option<String>,
        session: String,
        quote: String,
    ) -> Result<DeskReply, DeskError> {
        self.ask(|reply| DeskCommand::ChangeThreshold {
            value,
            confirm_token,
            session,
            quote,
            reply,
        })
        .await
    }

    pub async fn snapshot(&self) -> Result<DeskSnapshot, DeskError> {
        match self.ask(|reply| DeskCommand::Snapshot { reply }).await? {
            DeskReply::Snapshot(snapshot) => Ok(*snapshot),
            _ => Err(DeskError::NotImplemented("snapshot")),
        }
    }
}

/// What the desk is built from.
pub struct DeskConfig {
    pub instance_id: InstanceId,
    pub mode: Mode,
    pub clock: Arc<dyn Clock>,
    /// Request ids and the ids of the entries the desk appends (FR-031).
    pub ids: Arc<dyn IdGenerator>,
    /// Raise-confirmation tokens (FR-031).
    pub tokens: Arc<dyn TokenSource>,
    /// The Instance's trail writer, shared with the cycle runner.
    pub trail: SharedTrail,
    /// Where a re-check on approval gets its inputs; without it an approval cannot be re-checked.
    pub recheck: Option<Arc<dyn RecheckSource>>,
    /// Where an approved entry goes; without it an approval is recorded and nothing is placed.
    pub execution: Option<ExecutionHandle>,
}

/// What the desk keeps beside the request: what the Executor needs and the re-check re-evaluates.
#[derive(Debug, Clone)]
struct Held {
    /// The approved first-pass action, frozen.
    action: Action,
    time_exit_candles: Option<u32>,
    approving_close: OffsetDateTime,
    /// The Decision Record of the cycle, once the runner has said it is durable.
    record_seq: Option<u64>,
    /// The index of the next evaluation of the request's cycle (`<cycle_id>:<n>`).
    next_evaluation: u32,
}

/// The actor. Built by [`ApprovalDesk::spawn`]; nothing outside this module holds one.
pub struct ApprovalDesk {
    config: DeskConfig,
    threshold: ThresholdState,
    pending: Option<ApprovalRequest>,
    held: Option<Held>,
    /// The request that expired last and when, so a late decision on it is answered `Expired`
    /// rather than as unknown.
    expired: Option<(RequestId, OffsetDateTime)>,
    /// How each request the Operator acted on was resolved, so a second action on it is refused
    /// with that outcome (FR-023). One entry per request of this run; requests are few.
    resolved: HashMap<RequestId, Resolution>,
    /// The Operator killed the Instance: no request is parked (feature 010).
    killed: bool,
    ticks: u64,
}

impl ApprovalDesk {
    /// Start the desk's task on `inbox`. It ends when every [`DeskHandle`] is dropped, or when
    /// the returned task is aborted.
    pub fn spawn(inbox: DeskInbox, config: DeskConfig) -> JoinHandle<()> {
        let threshold = ThresholdState::new(config.mode);
        Self::spawn_with(inbox, config, threshold)
    }

    /// As [`Self::spawn`], starting from `threshold`: a desk reopened with the value it had, or a
    /// test that sets the threshold directly.
    pub fn spawn_with(
        inbox: DeskInbox,
        config: DeskConfig,
        threshold: ThresholdState,
    ) -> JoinHandle<()> {
        let desk = Self {
            threshold,
            config,
            pending: None,
            held: None,
            expired: None,
            resolved: HashMap::new(),
            killed: false,
            ticks: 0,
        };
        tokio::spawn(desk.run(inbox.rx))
    }

    async fn run(mut self, mut commands: mpsc::Receiver<DeskCommand>) {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                // A command that is already waiting goes before the next tick.
                biased;
                command = commands.recv() => match command {
                    Some(command) => self.handle(command).await,
                    None => return,
                },
                _ = tick.tick() => self.on_tick(),
            }
        }
    }

    async fn handle(&mut self, command: DeskCommand) {
        let (reply, answer) = match command {
            DeskCommand::Snapshot { reply } => {
                let snapshot = DeskReply::Snapshot(Box::new(self.snapshot()));
                (reply, Ok(snapshot))
            }
            DeskCommand::Park { input, reply } => (reply, self.park(*input)),
            DeskCommand::Recorded {
                request_id,
                record_seq,
                reply,
            } => {
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.request_id == request_id)
                    && let Some(held) = &mut self.held
                {
                    held.record_seq = Some(record_seq);
                }
                (reply, Ok(DeskReply::Done))
            }
            DeskCommand::ExpireDue { close_time, reply } => (reply, self.expire_due(close_time)),
            DeskCommand::CancelForHalt { reply } => (reply, self.cancel(StatusReason::Halt)),
            DeskCommand::CancelForStop { reply } => {
                (reply, self.cancel(StatusReason::InstanceStopped))
            }
            DeskCommand::CancelForKill { reply } => {
                self.killed = true;
                (reply, self.cancel(StatusReason::KillSwitch))
            }
            DeskCommand::Decide {
                request_id,
                action,
                reply,
            } => (reply, self.decide(request_id, *action).await),
            DeskCommand::ChangeThreshold {
                value,
                confirm_token,
                session,
                quote,
                reply,
            } => (
                reply,
                self.change_threshold(value, confirm_token, session, &quote),
            ),
        };
        // The sender may have given up waiting; the command's effect, if any, already stands.
        let _ = reply.send(answer);
    }

    fn snapshot(&self) -> DeskSnapshot {
        DeskSnapshot {
            threshold: self.threshold.clone(),
            pending: self.pending.clone(),
            ticks: self.ticks,
        }
    }

    /// One wake-up: compare the injected clock with the stored expiry (research R5). The outcome
    /// never depends on how late the tick ran: the comparison is with the stored time.
    fn on_tick(&mut self) {
        self.ticks += 1;
        let now = self.config.clock.now();
        if self.pending.as_ref().is_some_and(|p| now >= p.expires_at) {
            let _ = self.expire_pending(now);
        }
    }

    /// A candle closed at `close_time`: a request that expires at or before it is expired now,
    /// before the cycle of that close is gated (FR-010). Nothing pending, or nothing due, is Done.
    fn expire_due(&mut self, close_time: OffsetDateTime) -> Result<DeskReply, DeskError> {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.expires_at <= close_time)
        {
            self.expire_pending(self.config.clock.now())?;
        }
        Ok(DeskReply::Done)
    }

    /// Cancel the pending request because a halt tripped or the Instance is stopping. The status
    /// is appended before the request is forgotten; nothing is placed (FR-022).
    fn cancel(&mut self, reason: StatusReason) -> Result<DeskReply, DeskError> {
        let Some(request) = &self.pending else {
            return Ok(DeskReply::Done);
        };
        let event = ApprovalEvent::Status(StatusEvent {
            request_id: request.request_id,
            status: Status::Cancelled,
            reason: Some(reason),
            failed_rules: Vec::new(),
            approved_quantity: None,
        });
        self.append(self.config.clock.now(), event)?;
        self.pending = None;
        self.held = None;
        Ok(DeskReply::Done)
    }

    /// Change the threshold (FR-003 to FR-006, research R9). A lower value applies at once; a
    /// raise first answers with the text to confirm and a single-use token, and applies only when
    /// that token comes back. A pending request is never touched, in either direction.
    fn change_threshold(
        &mut self,
        value: AutonomyThreshold,
        confirm_token: Option<String>,
        session: String,
        quote: &str,
    ) -> Result<DeskReply, DeskError> {
        let now = self.config.clock.now();
        let previous = self.threshold.current;
        if value == previous {
            return Ok(DeskReply::ThresholdUnchanged {
                threshold: previous,
            });
        }
        let confirmed = previous.is_raise(value);
        if confirmed {
            let Some(token) = confirm_token else {
                let raise = self
                    .threshold
                    .begin_raise(self.config.tokens.as_ref(), value, now);
                return Ok(DeskReply::ConfirmationRequired {
                    previous,
                    new: value,
                    text: AutonomyThreshold::confirmation_text(previous, value, quote),
                    confirm_token: raise.token.clone(),
                });
            };
            self.threshold
                .confirm_raise(&token, value, now)
                .map_err(|_| DeskError::ConfirmationStale)?;
        }
        // Recorded first: a change that was not written is not made (FR-024).
        self.append(
            now,
            ApprovalEvent::ThresholdChanged(ThresholdChanged {
                previous,
                new: value,
                initiator: "Operator".to_owned(),
                session: session.clone(),
                confirmed,
            }),
        )?;
        self.threshold.apply(ThresholdChange {
            at: now,
            previous,
            new: value,
            initiator: "Operator",
            session,
            confirmed,
        });
        Ok(DeskReply::ThresholdApplied {
            previous,
            new: value,
            at: now,
        })
    }

    /// Append `status expired` for the pending request, and only then forget it. If the append
    /// fails the request stays pending: nothing is forgotten that was not recorded (FR-024).
    fn expire_pending(&mut self, now: OffsetDateTime) -> Result<(), DeskError> {
        let Some(request) = &self.pending else {
            return Ok(());
        };
        let request_id = request.request_id;
        let expired_at = request.expires_at;
        let event = ApprovalEvent::Status(StatusEvent {
            request_id,
            status: Status::Expired,
            reason: None::<StatusReason>,
            failed_rules: Vec::new(),
            approved_quantity: None,
        });
        self.append(now, event)?;
        self.pending = None;
        self.held = None;
        self.expired = Some((request_id, expired_at));
        Ok(())
    }

    /// Hold an entry for the Operator: freeze the request, append `created`, and only then let it
    /// exist. If the append fails nothing is held and the cycle records why (FR-007, FR-024).
    fn park(&mut self, input: ParkInput) -> Result<DeskReply, DeskError> {
        if self.killed {
            return Err(DeskError::Killed);
        }
        if self.pending.is_some() {
            return Err(DeskError::AlreadyPending);
        }
        let now = self.config.clock.now();
        let request = ApprovalRequest::create(
            RequestDraft {
                instance_id: self.config.instance_id,
                decision_record_id: input.decision_record_id,
                evaluation: &input.evaluation,
                pair: input.pair,
                interval: input.interval,
                expiry: input.expiry,
                time_exit_candles: input.time_exit_candles,
                rationale: input.rationale,
                concerns: input.concerns,
                capital: input.capital,
                threshold: self.threshold.current,
                created_at: now,
            },
            self.config.ids.as_ref(),
        )
        .map_err(|_| DeskError::NotRecorded)?;
        self.append(now, ApprovalEvent::Created(Box::new(request.clone())))?;
        let request_id = request.request_id;
        self.held = Some(Held {
            action: input.evaluation.action.clone(),
            time_exit_candles: input.time_exit_candles,
            approving_close: input.approving_close,
            record_seq: None,
            next_evaluation: 1,
        });
        self.pending = Some(request);
        Ok(DeskReply::Parked { request_id })
    }

    /// The Operator's decision on the pending request. Everything is appended before it is
    /// acted on, and the Executor is called only with the approval the re-check issued
    /// (FR-014, FR-017, FR-018).
    async fn decide(
        &mut self,
        request_id: RequestId,
        action: OperatorAction,
    ) -> Result<DeskReply, DeskError> {
        let (Some(request), Some(held)) = (self.pending.clone(), self.held.clone()) else {
            return Err(self.refusal(request_id));
        };
        if request.request_id != request_id {
            return Err(self.refusal(request_id));
        }
        // At or after the expiry nothing is approved or rejected: record the expiry if the tick
        // has not yet, and answer that it expired (FR-020, FR-021).
        let now = self.config.clock.now();
        if now >= request.expires_at {
            self.expire_pending(now)?;
            return Err(DeskError::Expired {
                expired_at: request.expires_at,
            });
        }
        let session = action.session.clone();
        if let OperatorDecision::Reject { note } = action.decision {
            return self.reject(request_id, note, session);
        }
        let (Some(record_seq), Some(recheck)) = (held.record_seq, self.config.recheck.clone())
        else {
            return Err(DeskError::NotRecorded);
        };
        let cycle_id = request.cycle_id;
        // Built before anything is recorded, so a missing input changes nothing.
        let mut input = recheck
            .input(cycle_id, &held.action, now)
            .ok_or(DeskError::NotRecorded)?;
        // Checked before anything is recorded: a refused quantity leaves the request pending.
        let decision = action
            .decision
            .validate(request.quantity, request.reference_price, &input.rules)
            .map_err(DeskError::Invalid)?;
        let approved_quantity = match decision {
            OperatorDecision::ApproveReduced { quantity } => {
                reduce_to(&mut input, quantity)?;
                Some(quantity)
            }
            _ => None,
        };
        let held = &Held {
            action: input.action.clone(),
            ..held
        };
        self.append(
            now,
            ApprovalEvent::OperatorAction(OperatorActionEvent {
                request_id,
                action: if approved_quantity.is_some() {
                    OperatorActionKind::ApproveReduced
                } else {
                    OperatorActionKind::Approve
                },
                quantity: approved_quantity,
                note: None,
                session: session.clone(),
            }),
        )?;
        let kind = if approved_quantity.is_some() {
            OperatorActionKind::ApproveReduced
        } else {
            OperatorActionKind::Approve
        };
        let evaluation = evaluate_indexed(&input, held.next_evaluation);
        let receipt = self.append(
            now,
            ApprovalEvent::ReCheck(Box::new(ReCheckEvent {
                request_id,
                evaluation: evaluation.clone(),
            })),
        )?;
        if evaluation.verdict != Verdict::Approved {
            let failures = failures(&evaluation);
            let failed_rules = failures.iter().map(|f| f.rule.clone()).collect::<Vec<_>>();
            self.append(
                now,
                ApprovalEvent::Status(StatusEvent {
                    request_id,
                    status: Status::Cancelled,
                    reason: Some(StatusReason::ReCheckFailed),
                    failed_rules: failed_rules.clone(),
                    approved_quantity: None,
                }),
            )?;
            self.pending = None;
            self.held = None;
            self.resolve(request_id, Status::Cancelled, now, kind, session);
            return Ok(DeskReply::ReCheckFailed {
                evaluation_id: evaluation.evaluation_id,
                failed_rules,
                failures,
            });
        }
        self.append(
            now,
            ApprovalEvent::Status(StatusEvent {
                request_id,
                status: if approved_quantity.is_some() {
                    Status::ApprovedReduced
                } else {
                    Status::Approved
                },
                reason: None,
                failed_rules: Vec::new(),
                approved_quantity,
            }),
        )?;
        self.pending = None;
        self.held = None;
        let status = if approved_quantity.is_some() {
            Status::ApprovedReduced
        } else {
            Status::Approved
        };
        self.resolve(request_id, status, now, kind, session);
        let placed = self
            .place(&evaluation, &receipt, request_id, held, record_seq)
            .await;
        Ok(DeskReply::Approved {
            evaluation_id: evaluation.evaluation_id,
            at: now,
            placed,
            approved_quantity,
        })
    }

    /// Reject the pending request: the note is checked, then recorded with the action, and the
    /// status follows. Nothing is placed and no re-check runs (FR-016).
    fn reject(
        &mut self,
        request_id: RequestId,
        note: Option<String>,
        session: String,
    ) -> Result<DeskReply, DeskError> {
        let note = validate_note(note).map_err(DeskError::Invalid)?;
        let now = self.config.clock.now();
        self.append(
            now,
            ApprovalEvent::OperatorAction(OperatorActionEvent {
                request_id,
                action: OperatorActionKind::Reject,
                quantity: None,
                note: note.clone(),
                session: session.clone(),
            }),
        )?;
        self.append(
            now,
            ApprovalEvent::Status(StatusEvent {
                request_id,
                status: Status::Rejected,
                reason: None,
                failed_rules: Vec::new(),
                approved_quantity: None,
            }),
        )?;
        self.pending = None;
        self.held = None;
        self.resolve(
            request_id,
            Status::Rejected,
            now,
            OperatorActionKind::Reject,
            session,
        );
        Ok(DeskReply::Rejected { at: now, note })
    }

    /// Remember how the Operator's action resolved `request_id`, after the resolution is
    /// recorded, so a second action on it is refused with this outcome (FR-023).
    fn resolve(
        &mut self,
        request_id: RequestId,
        status: Status,
        at: OffsetDateTime,
        action: OperatorActionKind,
        session: String,
    ) {
        self.resolved.insert(
            request_id,
            Resolution {
                status,
                at,
                action,
                session,
            },
        );
    }

    /// Why an action on `request_id` cannot be carried out when it is not the pending request:
    /// it was resolved by an earlier action, it expired, or it is not known.
    fn refusal(&self, request_id: RequestId) -> DeskError {
        if let Some(resolution) = self.resolved.get(&request_id) {
            return DeskError::AlreadyResolved(Box::new(resolution.clone()));
        }
        match self.expired {
            Some((id, expired_at)) if id == request_id => DeskError::Expired { expired_at },
            _ => DeskError::UnknownRequest,
        }
    }

    /// Hand the approved entry to the Executor with the re-check's approval. A refusal or a
    /// failure is the Executor's to record; the request stays approved and nothing is retried
    /// (FR-017).
    async fn place(
        &self,
        evaluation: &PolicyEvaluation,
        receipt: &AppendReceipt,
        request_id: RequestId,
        held: &Held,
        record_seq: u64,
    ) -> bool {
        let (Some(execution), Some(approval)) =
            (&self.config.execution, Approval::issue(evaluation, receipt))
        else {
            return false;
        };
        let cycle_id = evaluation.cycle_id;
        let report = execution
            .execute(ExecutableAction::Approved {
                origin: EntryOrigin::ApprovalRequest(request_id),
                action: evaluation.action.clone(),
                approval,
                cycle_id,
                record_ref: RecordRef {
                    cycle_id,
                    record_seq,
                },
                time_exit_candles: held.time_exit_candles,
                approving_close: held.approving_close,
            })
            .await;
        matches!(report, ExecutionReport::EntryPlaced { .. })
    }

    /// Append one `approval` entry; durable on return. The error means nothing was recorded.
    fn append(&self, at: OffsetDateTime, event: ApprovalEvent) -> Result<AppendReceipt, DeskError> {
        let entry = ApprovalEntry::new(
            self.config.ids.next_id(),
            self.config.instance_id,
            at,
            event,
        );
        let mut trail = self.config.trail.lock().unwrap_or_else(|e| e.into_inner());
        trail
            .append_approval(&entry)
            .map(|(_, receipt)| receipt)
            .map_err(|_| DeskError::NotRecorded)
    }
}

/// What [`settle_pending_at_restart`] recorded: the ids of the requests it settled, as text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestartApprovalOutcome {
    /// Requests whose stored expiry had passed: recorded `expired` at that time.
    pub expired: Vec<String>,
    /// Requests still inside their window: recorded `cancelled`, reason `instance_restarted`.
    pub cancelled: Vec<String>,
}

/// Settle every Approval Request the stored trail at `trail_path` still holds as pending, before
/// the restarted Instance's desk starts (feature 014, FR-014). A request whose stored expiry has
/// passed at `now` is `expired`, recorded at that expiry time; any other is `cancelled` with the
/// reason `instance_restarted`, recorded at `now`. Nothing is placed.
///
/// The desk of a restarted Instance starts with nothing pending, so the Operator's approval of
/// any of these requests is refused as unknown (FR-014). A rerun folds the trail, finds nothing
/// pending and records nothing, so it is safe to repeat after an interrupted recovery (FR-015).
/// Each status is appended (durable) before the next request is looked at; an append that fails
/// stops the settling with the requests recorded so far still recorded.
pub fn settle_pending_at_restart(
    trail_path: &Path,
    trail: &SharedTrail,
    mode: Mode,
    instance_id: InstanceId,
    ids: &dyn IdGenerator,
    now: OffsetDateTime,
) -> io::Result<RestartApprovalOutcome> {
    let fold = fold_trail(trail_path, mode)?;
    let mut outcome = RestartApprovalOutcome::default();
    for pending in fold.outcomes.iter().filter(|o| o.status == Status::Pending) {
        let request_id = pending.request.request_id;
        let expires_at = pending.request.expires_at;
        let expired = expires_at <= now;
        let (at, status, reason) = if expired {
            (expires_at, Status::Expired, None)
        } else {
            (
                now,
                Status::Cancelled,
                Some(StatusReason::InstanceRestarted),
            )
        };
        let entry = ApprovalEntry::new(
            ids.next_id(),
            instance_id,
            at,
            ApprovalEvent::Status(StatusEvent {
                request_id,
                status,
                reason,
                failed_rules: Vec::new(),
                approved_quantity: None,
            }),
        );
        trail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .append_approval(&entry)
            .map_err(io::Error::other)?;
        if expired {
            outcome.expired.push(request_id.to_string());
        } else {
            outcome.cancelled.push(request_id.to_string());
        }
    }
    Ok(outcome)
}

/// Re-size the entry in `input` to the reduced `quantity`: the stop, target and every other field
/// stay as proposed, and the attached figures are recomputed so the re-check judges the order that
/// would be placed (FR-014).
fn reduce_to(input: &mut EvaluationInput, quantity: Decimal) -> Result<(), DeskError> {
    input.action.quantity = Some(quantity);
    let figures = recompute(
        &input.action,
        &input.limits,
        &input.rules,
        input.risk.capital,
    )
    .map_err(|_| DeskError::NotRecorded)?;
    input.action.proposal_figures = Some(ProposalFigures {
        per_unit_risk: figures.per_unit_risk,
        max_loss: figures.max_loss,
        order_value: figures.order_value,
        reward_to_risk: figures.reward_to_risk,
        quantity: figures.quantity,
    });
    Ok(())
}

/// The rules that failed `evaluation`, with what was measured, the limit and why it matters.
fn failures(evaluation: &PolicyEvaluation) -> Vec<FailedRule> {
    evaluation
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .map(|r| FailedRule {
            rule: r.rule.as_str().to_owned(),
            measured: r
                .measured
                .iter()
                .map(|(name, value)| format!("{name} {value}"))
                .collect::<Vec<_>>()
                .join(", "),
            limit: r.limit.clone(),
            explanation: r.explanation.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::approval::fold::fold_trail;
    use crate::approval::request::RequestDraft;
    use crate::approval::threshold::{SequenceTokenSource, ThresholdSource};
    use crate::audit::checkpoint::Checkpoint;
    use crate::audit::trail::TrailWriter;
    use crate::clock::ManualClock;
    use crate::ids::SequenceIdGenerator;
    use crate::policy::input::{
        Action, ActionClass, ActionType, OrderMethod, Phase, ProposalFigures,
    };
    use crate::policy::{ResultKind, RuleResult, Verdict, rules::RuleId};
    use std::collections::BTreeMap;
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-27 10:15:20 UTC);

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    struct Rig {
        _dir: tempfile::TempDir,
        trail_path: std::path::PathBuf,
        trail: SharedTrail,
        clock: Arc<ManualClock>,
        ids: Arc<SequenceIdGenerator>,
        instance: InstanceId,
        fail: Arc<AtomicBool>,
    }

    impl Rig {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let trail_path = dir.path().join("trail.jsonl");
            let checkpoint = dir.path().join("checkpoint.json");
            let clock = Arc::new(ManualClock::new(T0));
            Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
            let fail = Arc::new(AtomicBool::new(false));
            let writer = TrailWriter::open(&trail_path, &checkpoint, clock.clone())
                .unwrap()
                .with_failing_sink(Arc::clone(&fail), std::io::ErrorKind::Other);
            let ids = Arc::new(SequenceIdGenerator::new());
            let instance = ids.next_id();
            Self {
                _dir: dir,
                trail_path,
                trail: Arc::new(Mutex::new(writer)),
                clock,
                ids,
                instance,
                fail,
            }
        }

        fn config(&self, mode: Mode) -> DeskConfig {
            DeskConfig {
                instance_id: self.instance,
                mode,
                clock: self.clock.clone(),
                ids: self.ids.clone(),
                tokens: Arc::new(SequenceTokenSource::new()),
                trail: Arc::clone(&self.trail),
                recheck: None,
                execution: None,
            }
        }

        fn start(&self, mode: Mode) -> (DeskHandle, JoinHandle<()>) {
            let (handle, inbox) = DeskHandle::channel();
            (handle, ApprovalDesk::spawn(inbox, self.config(mode)))
        }
    }

    /// Let `span` of paused time pass in tick-sized steps, giving the desk's task a turn after
    /// each: one big jump would run a single tick (missed ticks are delayed, not replayed).
    async fn pass(span: Duration) {
        let mut left = span;
        while !left.is_zero() {
            let step = left.min(TICK);
            tokio::time::advance(step).await;
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            left -= step;
        }
    }

    fn request(rig: &Rig) -> ApprovalRequest {
        let cycle = Uuid::from_u128(7);
        let evaluation = PolicyEvaluation {
            evaluation_id: format!("{cycle}:0"),
            cycle_id: cycle,
            phase: Phase::Initial,
            action: Action {
                action_type: ActionType::Entry,
                method: Some(OrderMethod::Limit),
                reference_price: Some(dec("20")),
                stop_price: Some(dec("19.5")),
                target_price: None,
                tolerance: Some(dec("0.003")),
                quantity: Some(dec("6")),
                proposal_figures: Some(ProposalFigures {
                    per_unit_risk: dec("0.5"),
                    max_loss: dec("3"),
                    order_value: dec("120"),
                    reward_to_risk: None,
                    quantity: dec("6"),
                }),
            },
            action_digest: "d".to_owned(),
            action_class: ActionClass::Entry,
            verdict: Verdict::Approved,
            results: vec![RuleResult {
                rule: RuleId::ActionTypeKnown,
                result: ResultKind::Pass,
                measured: BTreeMap::new(),
                limit: String::new(),
                unavailable: None,
                note: None,
                explanation: String::new(),
            }],
            limits: BTreeMap::new(),
            note: None,
            evaluated_at: T0,
        };
        ApprovalRequest::create(
            RequestDraft {
                instance_id: rig.instance,
                decision_record_id: cycle,
                evaluation: &evaluation,
                pair: "BTC/USDT".parse().unwrap(),
                interval: Interval::M15,
                expiry: crate::approval::request::EXPIRY_CAP,
                time_exit_candles: None,
                rationale: "Because.".to_owned(),
                concerns: vec![],
                capital: dec("1000"),
                threshold: AutonomyThreshold::Limit(dec("50")),
                created_at: T0,
            },
            rig.ids.as_ref(),
        )
        .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_fresh_desk_holds_the_default_threshold_of_its_mode() {
        let rig = Rig::new();
        for (mode, expected) in [
            (Mode::Paper, AutonomyThreshold::Unlimited),
            (Mode::Backtest, AutonomyThreshold::Unlimited),
            (Mode::Live, AutonomyThreshold::Limit(Decimal::ZERO)),
        ] {
            let (handle, _task) = rig.start(mode);
            let snapshot = handle.snapshot().await.unwrap();
            assert_eq!(snapshot.threshold.current, expected);
            assert_eq!(snapshot.threshold.source, ThresholdSource::Default(mode));
            assert_eq!(snapshot.pending, None);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn commands_wait_in_the_channel_until_the_desk_starts_and_are_answered_in_order() {
        let rig = Rig::new();
        let (handle, inbox) = DeskHandle::channel();
        let first = tokio::spawn({
            let handle = handle.clone();
            async move { handle.snapshot().await }
        });
        tokio::task::yield_now().await;
        let second = tokio::spawn({
            let handle = handle.clone();
            async move {
                handle
                    .change_threshold(
                        AutonomyThreshold::Unlimited,
                        None,
                        "s".to_owned(),
                        "USDT".to_owned(),
                    )
                    .await
            }
        });
        tokio::task::yield_now().await;
        // Nothing has been answered: there is no desk yet.
        assert!(!first.is_finished() && !second.is_finished());
        let _task = ApprovalDesk::spawn(inbox, rig.config(Mode::Live));
        assert_eq!(
            first.await.unwrap().unwrap().threshold.current,
            AutonomyThreshold::Limit(Decimal::ZERO)
        );
        // Live starts at zero: unlimited is a raise, so it waits for its confirmation.
        assert!(matches!(
            second.await.unwrap(),
            Ok(DeskReply::ConfirmationRequired { .. })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn commands_with_nothing_pending_are_done_and_a_decision_on_nothing_changes_nothing() {
        let rig = Rig::new();
        let (handle, _task) = rig.start(Mode::Paper);
        assert_eq!(handle.expire_due(T0).await, Ok(DeskReply::Done));
        assert_eq!(handle.cancel_for_halt().await, Ok(DeskReply::Done));
        assert_eq!(handle.cancel_for_stop().await, Ok(DeskReply::Done));
        assert_eq!(
            handle
                .decide(
                    RequestId::generate(rig.ids.as_ref()),
                    OperatorAction {
                        decision: crate::approval::decision::OperatorDecision::Approve,
                        session: "s".to_owned(),
                        received_at: T0,
                    }
                )
                .await,
            Err(DeskError::UnknownRequest)
        );
        let snapshot = handle.snapshot().await.unwrap();
        assert_eq!(snapshot.threshold, ThresholdState::new(Mode::Paper));
        assert!(
            fold_trail(&rig.trail_path, Mode::Paper)
                .unwrap()
                .outcomes
                .is_empty()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_tick_wakes_every_250_ms_of_paused_time() {
        let rig = Rig::new();
        let (handle, _task) = rig.start(Mode::Paper);
        let before = handle.snapshot().await.unwrap().ticks;
        pass(Duration::from_secs(1)).await;
        let after = handle.snapshot().await.unwrap().ticks;
        assert!(after - before >= 4, "{before} -> {after}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_sender_learns_when_the_desk_is_gone() {
        let rig = Rig::new();
        let (handle, task) = rig.start(Mode::Paper);
        task.abort();
        let _ = task.await;
        assert_eq!(handle.snapshot().await, Err(DeskError::Stopped));
        let (orphan, inbox) = DeskHandle::channel();
        drop(inbox);
        assert_eq!(orphan.snapshot().await, Err(DeskError::Stopped));
    }

    #[tokio::test(start_paused = true)]
    async fn the_tick_expires_a_pending_request_against_the_injected_clock() {
        let rig = Rig::new();
        let (handle, inbox) = DeskHandle::channel();
        let desk = ApprovalDesk {
            threshold: ThresholdState::new(Mode::Paper),
            config: rig.config(Mode::Paper),
            pending: Some(request(&rig)),
            held: None,
            expired: None,
            resolved: HashMap::new(),
            killed: false,
            ticks: 0,
        };
        let expires_at = desk.pending.as_ref().unwrap().expires_at;
        assert_eq!(expires_at, datetime!(2026-12-27 10:30:00 UTC));
        let _task = tokio::spawn(async move {
            let rx = inbox.rx;
            desk.run(rx).await;
        });

        // Wall time stands still at T0: many ticks, nothing expires.
        pass(Duration::from_secs(2)).await;
        assert!(handle.snapshot().await.unwrap().pending.is_some());
        assert!(
            fold_trail(&rig.trail_path, Mode::Paper)
                .unwrap()
                .outcomes
                .is_empty()
        );

        // The clock reaches the stored expiry; the next tick records it and forgets the request.
        rig.clock.advance(Duration::from_secs(14 * 60 + 40));
        pass(Duration::from_millis(300)).await;
        let snapshot = handle.snapshot().await.unwrap();
        assert_eq!(snapshot.pending, None);
        let trail = std::fs::read_to_string(&rig.trail_path).unwrap();
        assert_eq!(trail.lines().count(), 1, "{trail}");
        assert!(trail.contains("\"status\":\"expired\""), "{trail}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_append_leaves_the_request_pending() {
        let rig = Rig::new();
        let (handle, inbox) = DeskHandle::channel();
        let desk = ApprovalDesk {
            threshold: ThresholdState::new(Mode::Paper),
            config: rig.config(Mode::Paper),
            pending: Some(request(&rig)),
            held: None,
            expired: None,
            resolved: HashMap::new(),
            killed: false,
            ticks: 0,
        };
        rig.clock.advance(Duration::from_secs(16 * 60));
        rig.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        let _task = tokio::spawn(async move {
            let rx = inbox.rx;
            desk.run(rx).await;
        });
        pass(Duration::from_millis(600)).await;
        assert!(
            handle.snapshot().await.unwrap().pending.is_some(),
            "nothing was recorded, so nothing is forgotten"
        );
        // The writer stops after its first failure, so every later tick fails the same way.
        assert!(rig.trail.lock().unwrap().is_failed());
        pass(Duration::from_millis(600)).await;
        assert!(handle.snapshot().await.unwrap().pending.is_some());
    }

    /// Store `request` as `created` in the rig's trail, the way a crashed run left it.
    fn store_pending(rig: &Rig) -> RequestId {
        let request = request(rig);
        let request_id = request.request_id;
        let entry = ApprovalEntry::new(
            rig.ids.next_id(),
            rig.instance,
            T0,
            ApprovalEvent::Created(Box::new(request)),
        );
        rig.trail.lock().unwrap().append_approval(&entry).unwrap();
        request_id
    }

    fn settle(rig: &Rig, now: OffsetDateTime) -> RestartApprovalOutcome {
        settle_pending_at_restart(
            &rig.trail_path,
            &rig.trail,
            Mode::Paper,
            rig.instance,
            rig.ids.as_ref(),
            now,
        )
        .unwrap()
    }

    #[test]
    fn a_request_past_its_expiry_is_expired_at_its_stored_expiry() {
        let rig = Rig::new();
        let request_id = store_pending(&rig);
        let outcome = settle(&rig, datetime!(2026-12-27 11:45:00 UTC));
        assert_eq!(outcome.expired, vec![request_id.to_string()]);
        assert!(outcome.cancelled.is_empty());
        let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
        let settled = fold.outcome(request_id).unwrap();
        assert_eq!(settled.status, Status::Expired);
        assert_eq!(
            settled.resolved_at,
            Some(datetime!(2026-12-27 10:30:00 UTC))
        );
        assert!(fold.pending().is_none());
    }

    #[test]
    fn a_request_inside_its_window_is_cancelled_as_instance_restarted() {
        let rig = Rig::new();
        let request_id = store_pending(&rig);
        let now = datetime!(2026-12-27 10:20:00 UTC);
        let outcome = settle(&rig, now);
        assert!(outcome.expired.is_empty());
        assert_eq!(outcome.cancelled, vec![request_id.to_string()]);
        let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
        let settled = fold.outcome(request_id).unwrap();
        assert_eq!(settled.status, Status::Cancelled);
        assert_eq!(settled.reason, Some(StatusReason::InstanceRestarted));
        assert_eq!(settled.resolved_at, Some(now));
    }

    #[test]
    fn a_request_expiring_exactly_now_is_expired() {
        let rig = Rig::new();
        store_pending(&rig);
        let outcome = settle(&rig, datetime!(2026-12-27 10:30:00 UTC));
        assert_eq!(outcome.expired.len(), 1);
        assert!(outcome.cancelled.is_empty());
    }

    #[test]
    fn settling_twice_records_nothing_the_second_time() {
        let rig = Rig::new();
        store_pending(&rig);
        let now = datetime!(2026-12-27 10:20:00 UTC);
        assert_eq!(settle(&rig, now).cancelled.len(), 1);
        let lines = std::fs::read_to_string(&rig.trail_path)
            .unwrap()
            .lines()
            .count();
        // A rerun, even much later, finds the request settled and writes nothing.
        let again = settle(&rig, datetime!(2026-12-28 10:20:00 UTC));
        assert_eq!(again, RestartApprovalOutcome::default());
        let after = std::fs::read_to_string(&rig.trail_path)
            .unwrap()
            .lines()
            .count();
        assert_eq!(lines, after);
    }

    #[test]
    fn an_empty_trail_settles_nothing() {
        let rig = Rig::new();
        assert_eq!(
            settle(&rig, T0),
            RestartApprovalOutcome::default(),
            "no request, nothing recorded"
        );
        assert!(
            !rig.trail_path.exists()
                || std::fs::read_to_string(&rig.trail_path).unwrap().is_empty()
        );
    }

    #[test]
    fn a_failed_append_is_an_error_and_the_request_stays_pending_in_the_trail() {
        let rig = Rig::new();
        let request_id = store_pending(&rig);
        rig.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        let result = settle_pending_at_restart(
            &rig.trail_path,
            &rig.trail,
            Mode::Paper,
            rig.instance,
            rig.ids.as_ref(),
            datetime!(2026-12-27 10:20:00 UTC),
        );
        assert!(result.is_err());
        let fold = fold_trail(&rig.trail_path, Mode::Paper).unwrap();
        assert_eq!(fold.outcome(request_id).unwrap().status, Status::Pending);
    }

    #[tokio::test(start_paused = true)]
    async fn the_restarted_desk_refuses_an_approval_of_a_settled_request() {
        for now in [
            datetime!(2026-12-27 10:20:00 UTC),
            datetime!(2026-12-27 11:00:00 UTC),
        ] {
            let rig = Rig::new();
            let request_id = store_pending(&rig);
            settle(&rig, now);
            // The desk of the restarted Instance holds nothing, so the Operator cannot approve
            // what it does not hold (FR-014), and nothing more is recorded.
            let (handle, _task) = rig.start(Mode::Paper);
            let lines = std::fs::read_to_string(&rig.trail_path)
                .unwrap()
                .lines()
                .count();
            let approve = OperatorAction {
                decision: OperatorDecision::Approve,
                session: "1f2e3d4c5b6a7988".to_owned(),
                received_at: now,
            };
            assert_eq!(
                handle.decide(request_id, approve).await,
                Err(DeskError::UnknownRequest)
            );
            assert!(handle.snapshot().await.unwrap().pending.is_none());
            let after = std::fs::read_to_string(&rig.trail_path)
                .unwrap()
                .lines()
                .count();
            assert_eq!(lines, after);
        }
    }
}
