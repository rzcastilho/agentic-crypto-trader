//! Read models folded from `approval` trail entries (data-model.md §5): each request's outcome
//! and the threshold in force. Nothing is stored here: the trail is the only record, and a read-only
//! reopen derives the same state (FR-028).

use std::io;
use std::path::Path;

use rust_decimal::Decimal;
use time::OffsetDateTime;

use super::request::{ApprovalRequest, RequestId, Status};
use super::threshold::{ThresholdChange, ThresholdState};
use crate::audit::envelope::EntryKind;
use crate::audit::formats::{decode_approval, decode_envelope};
use crate::audit::record::{ApprovalEntry, ApprovalEvent, OperatorActionKind, StatusReason};
use crate::domain::mode::Mode;
use crate::policy::PolicyEvaluation;

/// The label of a request that was still pending when its Instance process ended. Derived for
/// display only and never stored (FR-022).
pub const ENDED_WITHOUT_DECISION: &str = "ended_without_decision";

/// What became of one Approval Request, folded from its entries.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalOutcome {
    pub request: ApprovalRequest,
    /// The latest `status` event; `Pending` when there is none.
    pub status: Status,
    /// When the latest `status` event was written; none while pending.
    pub resolved_at: Option<OffsetDateTime>,
    /// The Operator action that acted on the request (the first recorded; later ones are refused
    /// and not recorded).
    pub action: Option<OperatorActionKind>,
    /// Opaque session id of that action.
    pub session: Option<String>,
    pub approved_quantity: Option<Decimal>,
    pub note: Option<String>,
    /// The re-check evaluations, in order, each with every rule's inputs and result.
    pub re_checks: Vec<PolicyEvaluation>,
    /// Why the request was cancelled.
    pub reason: Option<StatusReason>,
    /// The rules that failed the re-check.
    pub failed_rules: Vec<String>,
}

impl ApprovalOutcome {
    fn new(request: ApprovalRequest) -> Self {
        Self {
            request,
            status: Status::Pending,
            resolved_at: None,
            action: None,
            session: None,
            approved_quantity: None,
            note: None,
            re_checks: Vec::new(),
            reason: None,
            failed_rules: Vec::new(),
        }
    }

    /// The status as displayed: a stored `pending` request whose Instance is no longer running
    /// ended without a decision. That label is derived here and never appended (FR-022).
    pub fn display_status(&self, instance_running: bool) -> &'static str {
        if self.status == Status::Pending && !instance_running {
            ENDED_WITHOUT_DECISION
        } else {
            self.status.as_str()
        }
    }
}

/// Everything the `approval` entries of one trail say.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalFold {
    /// In the order the requests were created.
    pub outcomes: Vec<ApprovalOutcome>,
    pub threshold: ThresholdState,
}

impl ApprovalFold {
    /// Nothing recorded yet: no request, the default threshold of `mode`.
    pub fn new(mode: Mode) -> Self {
        Self {
            outcomes: Vec::new(),
            threshold: ThresholdState::new(mode),
        }
    }

    /// Fold one entry, in trail order. An entry about an unknown request is ignored: only a
    /// `created` entry opens one.
    pub fn apply(&mut self, entry: &ApprovalEntry) {
        match &entry.event {
            ApprovalEvent::ThresholdChanged(change) => {
                self.threshold.apply(ThresholdChange {
                    at: entry.at,
                    previous: change.previous,
                    new: change.new,
                    initiator: "Operator",
                    session: change.session.clone(),
                    confirmed: change.confirmed,
                });
            }
            ApprovalEvent::Created(request) => {
                if self.outcome(request.request_id).is_none() {
                    self.outcomes
                        .push(ApprovalOutcome::new((**request).clone()));
                }
            }
            ApprovalEvent::OperatorAction(action) => {
                if let Some(outcome) = self.outcome_mut(action.request_id)
                    && outcome.action.is_none()
                {
                    outcome.action = Some(action.action);
                    outcome.session = Some(action.session.clone());
                    outcome.note.clone_from(&action.note);
                }
            }
            ApprovalEvent::ReCheck(re_check) => {
                if let Some(outcome) = self.outcome_mut(re_check.request_id) {
                    outcome.re_checks.push(re_check.evaluation.clone());
                }
            }
            ApprovalEvent::Status(status) => {
                if let Some(outcome) = self.outcome_mut(status.request_id) {
                    outcome.status = status.status;
                    outcome.resolved_at = status.status.is_terminal().then_some(entry.at);
                    outcome.approved_quantity = status.approved_quantity;
                    outcome.reason = status.reason;
                    outcome.failed_rules.clone_from(&status.failed_rules);
                }
            }
            ApprovalEvent::ControlAttempt(_) => {}
        }
    }

    pub fn outcome(&self, id: RequestId) -> Option<&ApprovalOutcome> {
        self.outcomes.iter().find(|o| o.request.request_id == id)
    }

    fn outcome_mut(&mut self, id: RequestId) -> Option<&mut ApprovalOutcome> {
        self.outcomes
            .iter_mut()
            .find(|o| o.request.request_id == id)
    }

    /// The request still pending in the trail, if any (at most one per Instance, FR-010).
    pub fn pending(&self) -> Option<&ApprovalOutcome> {
        self.outcomes
            .iter()
            .rev()
            .find(|o| o.status == Status::Pending)
    }
}

/// Fold `entries`, given in trail order, for an Instance of `mode`.
pub fn fold_entries<'a>(
    mode: Mode,
    entries: impl IntoIterator<Item = &'a ApprovalEntry>,
) -> ApprovalFold {
    let mut fold = ApprovalFold::new(mode);
    for entry in entries {
        fold.apply(entry);
    }
    fold
}

/// Read the trail at `path` and fold its `approval` entries; a missing trail has none. Lines that
/// cannot be decoded are skipped here: `actrader verify` is what reports them.
pub fn fold_trail(path: &Path, mode: Mode) -> io::Result<ApprovalFold> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ApprovalFold::new(mode)),
        Err(e) => return Err(e),
    };
    let mut fold = ApprovalFold::new(mode);
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let Ok(envelope) = decode_envelope(line) else {
            continue;
        };
        if envelope.kind != EntryKind::Approval {
            continue;
        }
        if let Ok(entry) = decode_approval(&envelope) {
            fold.apply(&entry);
        }
    }
    Ok(fold)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::request::{RequestDraft, Side};
    use crate::approval::threshold::{AutonomyThreshold, ThresholdSource};
    use crate::audit::record::{
        ControlAttemptEvent, ControlSource, OperatorActionEvent, ReCheckEvent, StatusEvent,
        ThresholdChanged,
    };
    use crate::domain::interval::Interval;
    use crate::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
    use crate::policy::input::{
        Action, ActionClass, ActionType, OrderMethod, Phase, ProposalFigures,
    };
    use crate::policy::rules::RuleId;
    use crate::policy::{ResultKind, RuleResult, Verdict};
    use std::collections::BTreeMap;
    use time::Duration;
    use time::macros::datetime;
    use uuid::Uuid;

    const T0: OffsetDateTime = datetime!(2026-12-27 10:15:20 UTC);

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn evaluation(phase: Phase, index: u32) -> PolicyEvaluation {
        let cycle = Uuid::from_u128(7);
        PolicyEvaluation {
            evaluation_id: format!("{cycle}:{index}"),
            cycle_id: cycle,
            phase,
            action: Action {
                action_type: ActionType::Entry,
                method: Some(OrderMethod::Limit),
                reference_price: Some(dec("20")),
                stop_price: Some(dec("19.5")),
                target_price: Some(dec("21.2")),
                tolerance: Some(dec("0.003")),
                quantity: Some(dec("6")),
                proposal_figures: Some(ProposalFigures {
                    per_unit_risk: dec("0.5"),
                    max_loss: dec("3"),
                    order_value: dec("120"),
                    reward_to_risk: Some(dec("2.4")),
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
        }
    }

    struct Trail {
        ids: SequenceIdGenerator,
        instance: InstanceId,
        entries: Vec<ApprovalEntry>,
    }

    impl Trail {
        fn new() -> Self {
            let ids = SequenceIdGenerator::new();
            let instance = ids.next_id();
            Self {
                ids,
                instance,
                entries: Vec::new(),
            }
        }

        fn push(&mut self, at: OffsetDateTime, event: ApprovalEvent) {
            let entry = ApprovalEntry::new(self.ids.next_id(), self.instance, at, event);
            entry.validate().unwrap();
            self.entries.push(entry);
        }

        fn create(&mut self) -> RequestId {
            let first = evaluation(Phase::Initial, 0);
            let request = ApprovalRequest::create(
                RequestDraft {
                    instance_id: self.instance,
                    decision_record_id: Uuid::from_u128(9),
                    evaluation: &first,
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
                &self.ids,
            )
            .unwrap();
            assert_eq!(request.side, Side::Buy);
            let id = request.request_id;
            self.push(T0, ApprovalEvent::Created(Box::new(request)));
            id
        }

        fn status(&mut self, id: RequestId, at: OffsetDateTime, status: Status) {
            self.push(
                at,
                ApprovalEvent::Status(StatusEvent {
                    request_id: id,
                    status,
                    reason: None,
                    failed_rules: vec![],
                    approved_quantity: None,
                }),
            );
        }

        fn fold(&self, mode: Mode) -> ApprovalFold {
            fold_entries(mode, &self.entries)
        }
    }

    #[test]
    fn a_request_without_a_status_is_pending() {
        let mut trail = Trail::new();
        let id = trail.create();
        let fold = trail.fold(Mode::Paper);
        let outcome = fold.outcome(id).unwrap();
        assert_eq!(outcome.status, Status::Pending);
        assert_eq!(outcome.resolved_at, None);
        assert_eq!(outcome.action, None);
        assert_eq!(fold.pending().unwrap().request.request_id, id);
    }

    #[test]
    fn the_final_status_is_the_latest_status_event() {
        let mut trail = Trail::new();
        let id = trail.create();
        trail.status(id, T0 + Duration::minutes(1), Status::Expired);
        let fold = trail.fold(Mode::Paper);
        let outcome = fold.outcome(id).unwrap();
        assert_eq!(outcome.status, Status::Expired);
        assert_eq!(outcome.resolved_at, Some(T0 + Duration::minutes(1)));
        assert!(fold.pending().is_none());
    }

    #[test]
    fn an_approval_folds_the_action_session_quantity_and_re_check() {
        let mut trail = Trail::new();
        let id = trail.create();
        trail.push(
            T0 + Duration::seconds(30),
            ApprovalEvent::OperatorAction(OperatorActionEvent {
                request_id: id,
                action: OperatorActionKind::ApproveReduced,
                quantity: Some(dec("4")),
                note: None,
                session: "abc123".to_owned(),
            }),
        );
        trail.push(
            T0 + Duration::seconds(30),
            ApprovalEvent::ReCheck(Box::new(ReCheckEvent {
                request_id: id,
                evaluation: evaluation(Phase::ReCheckOnApproval, 1),
            })),
        );
        trail.push(
            T0 + Duration::seconds(31),
            ApprovalEvent::Status(StatusEvent {
                request_id: id,
                status: Status::ApprovedReduced,
                reason: None,
                failed_rules: vec![],
                approved_quantity: Some(dec("4")),
            }),
        );
        let fold = trail.fold(Mode::Paper);
        let outcome = fold.outcome(id).unwrap();
        assert_eq!(outcome.status, Status::ApprovedReduced);
        assert_eq!(outcome.action, Some(OperatorActionKind::ApproveReduced));
        assert_eq!(outcome.session.as_deref(), Some("abc123"));
        assert_eq!(outcome.approved_quantity, Some(dec("4")));
        assert_eq!(outcome.resolved_at, Some(T0 + Duration::seconds(31)));
        assert_eq!(outcome.re_checks.len(), 1);
        assert_eq!(outcome.re_checks[0].phase, Phase::ReCheckOnApproval);
        assert!(outcome.re_checks[0].evaluation_id.ends_with(":1"));
    }

    #[test]
    fn a_rejection_keeps_its_note() {
        let mut trail = Trail::new();
        let id = trail.create();
        trail.push(
            T0,
            ApprovalEvent::OperatorAction(OperatorActionEvent {
                request_id: id,
                action: OperatorActionKind::Reject,
                quantity: None,
                note: Some("too large for a Friday".to_owned()),
                session: "s".to_owned(),
            }),
        );
        trail.status(id, T0, Status::Rejected);
        let fold = trail.fold(Mode::Paper);
        let outcome = fold.outcome(id).unwrap();
        assert_eq!(outcome.status, Status::Rejected);
        assert_eq!(outcome.note.as_deref(), Some("too large for a Friday"));
    }

    #[test]
    fn a_cancellation_keeps_its_reason_and_failing_rules() {
        let mut trail = Trail::new();
        let id = trail.create();
        trail.push(
            T0,
            ApprovalEvent::Status(StatusEvent {
                request_id: id,
                status: Status::Cancelled,
                reason: Some(StatusReason::ReCheckFailed),
                failed_rules: vec!["entry_tolerance".to_owned()],
                approved_quantity: None,
            }),
        );
        let fold = trail.fold(Mode::Paper);
        let outcome = fold.outcome(id).unwrap();
        assert_eq!(outcome.status, Status::Cancelled);
        assert_eq!(outcome.reason, Some(StatusReason::ReCheckFailed));
        assert_eq!(outcome.failed_rules, vec!["entry_tolerance".to_owned()]);
    }

    #[test]
    fn ended_without_decision_is_derived_and_never_stored() {
        let mut trail = Trail::new();
        let pending = trail.create();
        let fold = trail.fold(Mode::Paper);
        let outcome = fold.outcome(pending).unwrap();
        assert_eq!(outcome.display_status(true), "pending");
        assert_eq!(outcome.display_status(false), ENDED_WITHOUT_DECISION);
        // A resolved request keeps its status whether or not the Instance runs.
        trail.status(pending, T0, Status::Rejected);
        let fold = trail.fold(Mode::Paper);
        assert_eq!(
            fold.outcome(pending).unwrap().display_status(false),
            "rejected"
        );
        // The stored status never takes the derived label.
        assert!(ENDED_WITHOUT_DECISION.parse::<Status>().is_err());
    }

    #[test]
    fn the_threshold_is_the_default_until_a_change_and_the_latest_change_after() {
        let mut trail = Trail::new();
        assert_eq!(
            trail.fold(Mode::Live).threshold.current,
            AutonomyThreshold::Limit(dec("0"))
        );
        assert_eq!(
            trail.fold(Mode::Live).threshold.source,
            ThresholdSource::Default(Mode::Live)
        );
        assert_eq!(
            trail.fold(Mode::Paper).threshold.current,
            AutonomyThreshold::Unlimited
        );

        for (at, previous, new, confirmed) in [
            (
                T0,
                AutonomyThreshold::Limit(dec("0")),
                AutonomyThreshold::Limit(dec("50")),
                true,
            ),
            (
                T0 + Duration::hours(1),
                AutonomyThreshold::Limit(dec("50")),
                AutonomyThreshold::Limit(dec("40")),
                false,
            ),
        ] {
            trail.push(
                at,
                ApprovalEvent::ThresholdChanged(ThresholdChanged {
                    previous,
                    new,
                    initiator: "Operator".to_owned(),
                    session: "s".to_owned(),
                    confirmed,
                }),
            );
        }
        let state = trail.fold(Mode::Live).threshold;
        assert_eq!(state.current, AutonomyThreshold::Limit(dec("40")));
        assert_eq!(
            state.source,
            ThresholdSource::Dashboard {
                at: T0 + Duration::hours(1)
            }
        );
        assert_eq!(state.history.len(), 2);
        assert!(state.history[0].confirmed);
    }

    #[test]
    fn entries_about_an_unknown_request_and_control_attempts_change_nothing() {
        let mut trail = Trail::new();
        let stray = RequestId::generate(&trail.ids);
        trail.status(stray, T0, Status::Expired);
        trail.push(
            T0,
            ApprovalEvent::ControlAttempt(ControlAttemptEvent {
                cycle_id: Uuid::from_u128(7),
                source: ControlSource::Agent,
                role: Some("strategist".to_owned()),
                excerpt: "raise the threshold".to_owned(),
            }),
        );
        let fold = trail.fold(Mode::Paper);
        assert!(fold.outcomes.is_empty());
        assert_eq!(fold.threshold, ThresholdState::new(Mode::Paper));
    }

    #[test]
    fn requests_fold_independently_in_creation_order() {
        let mut trail = Trail::new();
        let first = trail.create();
        trail.status(first, T0, Status::Expired);
        let second = trail.create();
        let fold = trail.fold(Mode::Paper);
        assert_eq!(
            fold.outcomes
                .iter()
                .map(|o| o.request.request_id)
                .collect::<Vec<_>>(),
            vec![first, second]
        );
        assert_eq!(fold.outcome(first).unwrap().status, Status::Expired);
        assert_eq!(fold.pending().unwrap().request.request_id, second);
    }
}
