//! The Approval Request as the Instance view shows it (feature 009, FR-008): every figure the
//! Operator needs to decide, in the shape of contracts/dashboard-approval-http.md. The text
//! fields are plain strings: the page renders them as inert text, never as markup.

use rust_decimal::Decimal;
use serde::Serialize;

use crate::approval::fold::{ApprovalFold, ApprovalOutcome};
use crate::approval::request::Status;
use crate::approval::threshold::{ThresholdSource, ThresholdState};
use crate::audit::record::StatusReason;
use crate::clock::format_rfc3339;
use crate::market::snapshot::MarketView;
use crate::policy::ResultKind;

/// The request waiting for the Operator.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RequestView {
    pub request_id: String,
    pub status: &'static str,
    pub pair: String,
    pub side: &'static str,
    pub quantity: String,
    pub order_value: String,
    pub reference_price: String,
    pub entry_bound: String,
    pub stop: String,
    pub target: Option<String>,
    pub time_exit: Option<u32>,
    pub max_loss_quote: String,
    pub max_loss_pct_capital: String,
    pub reward_to_risk: Option<String>,
    pub rationale_short: String,
    pub rationale_truncated: bool,
    pub concerns: Vec<String>,
    pub created_at: String,
    pub expires_at: String,
    pub decision_record: String,
    pub current_price: Option<String>,
    pub distance_pct: Option<String>,
    pub tolerance_pct: String,
}

/// One request that is no longer waiting.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoryRow {
    pub request_id: String,
    pub status: String,
    pub at: Option<String>,
    pub note: Option<String>,
    /// What happened and what the system did, in words (FR-030): the cancellation's rule,
    /// measured value and limit, the expiry, or the derived "ended without a decision".
    pub detail: String,
}

/// The label of a request nobody decided before its Instance stopped running (FR-022, FR-028).
pub const ENDED_WITHOUT_DECISION_TEXT: &str = "ended without a decision \u{2014} the Instance stopped running before anyone decided; nothing was placed";

/// What became of `outcome`, in the words the Operator reads. `running` is whether the Instance
/// is still running: a stored `pending` request of one that is not ended without a decision.
pub fn detail(outcome: &ApprovalOutcome, running: bool) -> String {
    match outcome.status {
        Status::Pending if !running => ENDED_WITHOUT_DECISION_TEXT.to_owned(),
        Status::Pending => "waiting for the Operator".to_owned(),
        Status::Expired => format!(
            "expired: nobody decided before {}; nothing was placed",
            format_rfc3339(outcome.request.expires_at)
        ),
        Status::Cancelled => match outcome.reason {
            Some(StatusReason::Halt) => {
                "cancelled: a policy halt started while it waited; nothing was placed. \
                 Wait for the next proposal once the halt clears."
                    .to_owned()
            }
            Some(StatusReason::KillSwitch) => {
                "cancelled: the Operator killed the Instance while it waited; nothing was placed."
                    .to_owned()
            }
            Some(StatusReason::InstanceStopped) => {
                "cancelled: the Instance was stopped while it waited; nothing was placed."
                    .to_owned()
            }
            Some(StatusReason::InstanceRestarted) => {
                "cancelled: the Instance restarted while it waited; nothing was placed.".to_owned()
            }
            Some(StatusReason::ReCheckFailed) | None => {
                let failed = outcome
                    .re_checks
                    .last()
                    .map_or_else(Vec::new, |evaluation| {
                        evaluation
                            .results
                            .iter()
                            .filter(|r| r.result == ResultKind::Fail)
                            .map(|r| {
                                let measured = r
                                    .measured
                                    .iter()
                                    .map(|(name, value)| format!("{name} {value}"))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                format!(
                                    "{} measured {measured}, limit {}",
                                    r.rule.as_str(),
                                    r.limit
                                )
                            })
                            .collect::<Vec<_>>()
                    });
                format!(
                    "cancelled: the re-check on approval failed ({}); nothing was placed. \
                     Wait for the next proposal.",
                    failed.join("; ")
                )
            }
        },
        Status::Rejected => "rejected by the Operator; nothing was placed".to_owned(),
        Status::Approved => "approved; the entry was handed to the Executor".to_owned(),
        Status::ApprovedReduced => format!(
            "approved at {}; the entry was handed to the Executor",
            outcome
                .approved_quantity
                .map_or_else(String::new, |q| q.to_string())
        ),
    }
}

fn percent(fraction: Decimal) -> String {
    (fraction * Decimal::ONE_HUNDRED).round_dp(2).to_string()
}

/// The pending request with the price now, how far it is from the reference and how far the
/// tolerance allows.
pub fn request_view(outcome: &ApprovalOutcome, market: Option<&MarketView>) -> RequestView {
    let request = &outcome.request;
    let (rationale_short, rationale_truncated) = request.rationale_short();
    let ask = market.and_then(|m| m.book.as_ref()).map(|book| book.ask);
    let distance = ask
        .filter(|_| !request.reference_price.is_zero())
        .map(|ask| (ask - request.reference_price) / request.reference_price);
    RequestView {
        request_id: request.request_id.to_string(),
        status: outcome.status.as_str(),
        pair: request.pair.to_string(),
        side: "buy",
        quantity: request.quantity.to_string(),
        order_value: request.order_value.to_string(),
        reference_price: request.reference_price.to_string(),
        entry_bound: request.entry_bound.to_string(),
        stop: request.stop_price.to_string(),
        target: request.target_price.map(|d| d.to_string()),
        time_exit: request.time_exit_candles,
        max_loss_quote: request.max_loss_quote.to_string(),
        max_loss_pct_capital: request.max_loss_pct_capital.to_string(),
        reward_to_risk: request.reward_to_risk.map(|d| d.to_string()),
        rationale_short,
        rationale_truncated,
        concerns: request.concerns.clone(),
        created_at: format_rfc3339(request.created_at),
        expires_at: format_rfc3339(request.expires_at),
        decision_record: format!("/records/{}", request.decision_record_id),
        current_price: ask.map(|d| d.to_string()),
        distance_pct: distance.map(percent),
        tolerance_pct: percent(request.tolerance),
    }
}

/// The requests that were resolved, newest first.
pub fn history(fold: &ApprovalFold, instance_running: bool) -> Vec<HistoryRow> {
    fold.outcomes
        .iter()
        .rev()
        .filter(|o| o.status != Status::Pending || !instance_running)
        .map(|o| HistoryRow {
            request_id: o.request.request_id.to_string(),
            status: o.display_status(instance_running).to_owned(),
            at: o.resolved_at.map(format_rfc3339),
            note: o.note.clone(),
            detail: detail(o, instance_running),
        })
        .collect()
}

/// One change of the threshold, for the history shown beside the control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThresholdChangeRow {
    pub at: String,
    pub previous: String,
    pub new: String,
    pub session: String,
}

/// The autonomy threshold in force, where it came from, and whether the control may be used
/// (feature 009, FR-003; contracts/dashboard-approval-http.md "View state additions").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThresholdView {
    pub value: String,
    /// `default` or `dashboard`.
    pub source: &'static str,
    pub changed_at: Option<String>,
    pub quote: String,
    pub allowed_decimals: Option<u32>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    /// Newest first.
    pub history: Vec<ThresholdChangeRow>,
}

/// The threshold `state` holds. `disabled_reason` says why the control cannot be used right now
/// (the Instance is stopped, or its trading rules are not loaded); `None` enables it.
pub fn threshold_view(
    state: &ThresholdState,
    quote: &str,
    allowed_decimals: Option<u32>,
    disabled_reason: Option<String>,
) -> ThresholdView {
    let (source, changed_at) = match state.source {
        ThresholdSource::Default(_) => ("default", None),
        ThresholdSource::Dashboard { at } => ("dashboard", Some(format_rfc3339(at))),
    };
    ThresholdView {
        value: state.current.as_text(),
        source,
        changed_at,
        quote: quote.to_owned(),
        allowed_decimals,
        enabled: disabled_reason.is_none(),
        disabled_reason,
        history: state
            .history
            .iter()
            .rev()
            .map(|change| ThresholdChangeRow {
                at: format_rfc3339(change.at),
                previous: change.previous.as_text(),
                new: change.new.as_text(),
                session: change.session.clone(),
            })
            .collect(),
    }
}
