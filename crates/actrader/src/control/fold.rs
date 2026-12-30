//! `KillProgress` and Operator Action history folded from the trail (data-model.md §6).
//!
//! The trail is the record: nothing here is stored. After a restart the desk folds the trail and
//! finds an interrupted flatten exactly where it stopped. Lines that cannot be decoded are
//! skipped; `actrader verify` is what reports them.

use std::io;
use std::path::Path;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::request::{ActionType, KillChoice, Origin, Outcome};
use crate::approval::request::{RequestId, Status};
use crate::audit::envelope::{EntryKind, Envelope};
use crate::audit::formats::{
    decode_approval, decode_envelope, decode_execution, decode_operator_action,
};
use crate::audit::record::{
    ApprovalEntry, ApprovalEvent, ExecutionEntry, ExecutionEvent, FlattenAttemptOutcome,
    OperatorActionEntry, OrderStatus, StatusReason,
};

/// Where a flatten (or a manual close, which drives the same states) stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FlattenState {
    /// Chosen, no sale attempted yet.
    Pending,
    /// A sale was placed (1-based `attempt`) and its fill is not yet seen.
    Selling { attempt: u32 },
    /// The sale failed or no price was available; stop and target are being re-placed for the
    /// remaining quantity.
    Restoring,
    /// Waiting for the backoff timer; the next sale is due at `next_at`.
    WaitingPrice {
        #[serde(with = "time::serde::rfc3339::option")]
        next_at: Option<OffsetDateTime>,
    },
    /// The position is gone (or below the minimum order size, then `residual` is its quantity).
    Confirmed { residual: Option<Decimal> },
}

impl FlattenState {
    pub fn is_confirmed(&self) -> bool {
        matches!(self, Self::Confirmed { .. })
    }
}

/// What the kill cancelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cancelled {
    /// An order, by its client id.
    Order { client_id: String },
    /// A pending Approval Request.
    Approval { request_id: RequestId },
}

/// The kill in force, derived from the trail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KillProgress {
    pub choice: KillChoice,
    pub origin: Origin,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// `None` when the positions were kept.
    pub flatten: Option<FlattenState>,
    pub cancelled: Vec<Cancelled>,
}

impl KillProgress {
    /// Whether a flatten is still under way (not confirmed).
    pub fn flatten_in_progress(&self) -> bool {
        self.flatten.as_ref().is_some_and(|f| !f.is_confirmed())
    }
}

/// Everything the desk reads back from the trail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlFold {
    /// Every Operator Action, in trail order, refused and no-change ones included.
    pub history: Vec<OperatorActionEntry>,
    /// The kill in force; cleared by a done `resume_killed`.
    pub kill: Option<KillProgress>,
    /// When each settings action came into force, from the `settings_promoted` entry that named
    /// it. Such an entry adds no history row of its own (feature 011).
    pub in_force_from: std::collections::BTreeMap<uuid::Uuid, OffsetDateTime>,
}

impl ControlFold {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `action_id` was already acted on (research R12).
    pub fn recorded(&self, action_id: uuid::Uuid) -> Option<&OperatorActionEntry> {
        self.history.iter().find(|a| a.action_id == action_id)
    }

    /// When the settings action `action_id` came into force; `None` while it is pending, never
    /// took effect, or is not a settings action.
    pub fn in_force_from(&self, action_id: uuid::Uuid) -> Option<OffsetDateTime> {
        self.in_force_from.get(&action_id).copied()
    }

    pub fn apply_operator_action(&mut self, entry: &OperatorActionEntry) {
        if entry.action_type == ActionType::SettingsPromoted {
            let promoted = entry.settings.as_ref().and_then(|s| s.promoted.as_ref());
            for (id, at) in promoted.into_iter().flat_map(|p| {
                p.action_ids
                    .iter()
                    .map(|id| (*id, p.in_force_from))
                    .collect::<Vec<_>>()
            }) {
                self.in_force_from.insert(id, at);
            }
            return;
        }
        self.history.push(entry.clone());
        if entry.outcome != Outcome::Done {
            return;
        }
        match entry.action_type {
            ActionType::Kill => {
                let choice = entry.kill.map_or(KillChoice::KeepPositions, |k| k.choice);
                self.kill = Some(KillProgress {
                    choice,
                    origin: entry.origin.clone(),
                    at: entry.at,
                    flatten: (choice == KillChoice::Flatten).then_some(FlattenState::Pending),
                    cancelled: Vec::new(),
                });
            }
            ActionType::ResumeKilled => self.kill = None,
            _ => {}
        }
    }

    pub fn apply_execution(&mut self, entry: &ExecutionEntry) {
        let Some(kill) = self.kill.as_mut() else {
            return;
        };
        match &entry.event {
            ExecutionEvent::OrderUpdate(update) if update.status == OrderStatus::Cancelled => {
                kill.cancelled.push(Cancelled::Order {
                    client_id: update.client_id.clone(),
                });
            }
            event => {
                let Some(flatten) = kill.flatten.as_mut() else {
                    return;
                };
                match event {
                    ExecutionEvent::FlattenAttempt(attempt) => {
                        *flatten = match attempt.outcome {
                            FlattenAttemptOutcome::Placed => FlattenState::Selling {
                                attempt: attempt.attempt,
                            },
                            FlattenAttemptOutcome::NoPrice | FlattenAttemptOutcome::Failed => {
                                FlattenState::WaitingPrice {
                                    next_at: attempt.next_at,
                                }
                            }
                        };
                    }
                    ExecutionEvent::ProtectionRestored(_) => {
                        if !matches!(flatten, FlattenState::WaitingPrice { .. }) {
                            *flatten = FlattenState::Restoring;
                        }
                    }
                    ExecutionEvent::Residual(residual) => {
                        *flatten = FlattenState::Confirmed {
                            residual: Some(residual.quantity),
                        };
                    }
                    ExecutionEvent::PositionClosed(_) if !flatten.is_confirmed() => {
                        *flatten = FlattenState::Confirmed { residual: None };
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn apply_approval(&mut self, entry: &ApprovalEntry) {
        let Some(kill) = self.kill.as_mut() else {
            return;
        };
        if let ApprovalEvent::Status(status) = &entry.event
            && status.status == Status::Cancelled
            && status.reason == Some(StatusReason::KillSwitch)
        {
            kill.cancelled.push(Cancelled::Approval {
                request_id: status.request_id,
            });
        }
    }

    /// Apply one decoded trail line; kinds this fold does not read are ignored.
    pub fn apply_envelope(&mut self, envelope: &Envelope) {
        match envelope.kind {
            EntryKind::OperatorAction => {
                if let Ok(entry) = decode_operator_action(envelope) {
                    self.apply_operator_action(&entry);
                }
            }
            EntryKind::Execution => {
                if let Ok(entry) = decode_execution(envelope) {
                    self.apply_execution(&entry);
                }
            }
            EntryKind::Approval => {
                if let Ok(entry) = decode_approval(envelope) {
                    self.apply_approval(&entry);
                }
            }
            _ => {}
        }
    }
}

/// Fold decoded entries, given in trail order.
pub fn fold_envelopes<'a>(envelopes: impl IntoIterator<Item = &'a Envelope>) -> ControlFold {
    let mut fold = ControlFold::new();
    for envelope in envelopes {
        fold.apply_envelope(envelope);
    }
    fold
}

/// Read the trail at `path` and fold it; a missing trail has no history.
pub fn fold_trail(path: &Path) -> io::Result<ControlFold> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ControlFold::new()),
        Err(e) => return Err(e),
    };
    let mut fold = ControlFold::new();
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        if let Ok(envelope) = decode_envelope(line) {
            fold.apply_envelope(&envelope);
        }
    }
    Ok(fold)
}
