//! The Decision Record page (data-model.md §7, contracts/dashboard-http.md §5): one stored cycle
//! told in a fixed order. [`build`] turns the decoded record, its trade and the live valuation
//! into plain values; [`render`] turns those into markup. Money and prices are copied from stored
//! strings, never recomputed; the maximum loss comes only from the stored `risk_per_trade` rule
//! result of the cycle. Agent text is [`PlainText`] only: it is never markup and never a link.
//! Approval and Trade Review do not exist and are never emitted.

use std::fmt::Write as _;

use serde_json::Value;

use super::html::{PlainText, Shell, esc, help_term, page};
use crate::audit::execution_entry::{
    ExecOrigin, ExecutionEvent, ExitType, OrderRecord, PositionStatus,
};
use crate::audit::record::{AgentReport, Outcome};
use crate::audit::records::{LoadedRecord, RecordIndex};
use crate::audit::trades::{TradePosition, Trades};
use crate::clock::format_rfc3339;
use crate::policy::input::ActionClass;
use crate::policy::rules::RuleId;
use crate::policy::{PolicyEvaluation, ResultKind, RuleResult, Verdict};

/// The section ids in the order the page shows them.
#[cfg(test)]
const SECTION_ORDER: [&str; 8] = [
    "summary",
    "snapshot",
    "agents",
    "proposal",
    "objections",
    "policy",
    "orders-fills",
    "result",
];

/// What the cycle risked (data-model.md §7.1). `amount` and `share` are the stored
/// `risk_per_trade` measurements as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaxLoss {
    Taken {
        amount: String,
        share: String,
    },
    NotTaken {
        amount: String,
        share: String,
    },
    NothingAtRisk,
    SeeEntry {
        result: String,
        entry_record: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub outcome: String,
    pub why: String,
    pub max_loss: MaxLoss,
    pub integrity_warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotSection {
    pub candle_close_time: String,
    pub last_price: String,
    pub bid: String,
    pub ask: String,
    pub freshness: String,
    pub warm_up: String,
    pub indicators: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCard {
    pub role: String,
    pub view: Option<String>,
    pub confidence: Option<String>,
    pub reasoning: String,
    /// `[truncated N chars]` when the stored reasoning was cut.
    pub truncation: Option<String>,
    /// What would change the agent's mind.
    pub invalidation: Option<String>,
    /// `ok`, or `no output` with `reason`.
    pub state: String,
    pub reason: Option<String>,
    pub discrepancies: Vec<String>,
    /// Tokens, cost and provider of the request behind this output.
    pub usage: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalCard {
    pub entry_method: String,
    pub entry_price: String,
    pub stop: String,
    pub target: Option<String>,
    pub quantity: String,
    pub order_value: String,
    pub max_loss: String,
    pub reward_to_risk: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Objections {
    pub verdict: String,
    pub reasons: Vec<String>,
    pub concerns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRow {
    pub rule_id: String,
    pub name: String,
    pub limit: String,
    pub measured: String,
    pub passed: bool,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderRow {
    pub purpose: String,
    pub side: String,
    pub kind: String,
    pub price: String,
    pub quantity: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillRow {
    pub purpose: String,
    pub price: String,
    pub quantity: String,
    pub fee: String,
    pub slippage: String,
    pub time: String,
    /// Set on the fill that closed the position and the page was opened with `highlight=exit`.
    pub exit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OrdersFills {
    pub orders: Vec<OrderRow>,
    pub fills: Vec<FillRow>,
    /// Refusals and discards of the cycle's actions, in words.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultSection {
    /// No trade came of this cycle.
    NoTrade(String),
    Open {
        quantity: String,
        /// The live valuation; `None` for a stored source.
        live_unrealized: Option<String>,
    },
    Closed {
        net_result: String,
        closed_by: String,
        closed_at: String,
        exit_record: Option<String>,
        highlight: bool,
    },
}

/// One re-check on approval: the rules it ran and how each came out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReCheckRow {
    pub evaluation_id: String,
    pub passed: bool,
    /// `(rule, passed, measured)` for every rule, failed ones first.
    pub rules: Vec<(String, bool, String)>,
}

/// The Approval Request this cycle's entry waited on (feature 009, FR-027).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalSection {
    pub request_id: String,
    pub status: String,
    pub threshold: String,
    pub quantity: String,
    pub order_value: String,
    pub reference_price: String,
    pub max_loss: String,
    pub created_at: String,
    pub expires_at: String,
    pub resolved_at: Option<String>,
    pub action: Option<String>,
    pub approved_quantity: Option<String>,
    pub note: Option<String>,
    pub cancellation: Option<String>,
    pub re_checks: Vec<ReCheckRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRecordView {
    pub record_id: String,
    pub seq: u64,
    pub format: u32,
    pub summary: Summary,
    pub snapshot: SnapshotSection,
    pub agents: Vec<AgentCard>,
    pub agents_note: Option<String>,
    pub proposal: Option<ProposalCard>,
    pub objections: Option<Objections>,
    pub policy: Vec<PolicyRow>,
    pub policy_note: Option<String>,
    /// Present only when this cycle's entry went above the autonomy threshold.
    pub approval: Option<ApprovalSection>,
    pub orders_fills: OrdersFills,
    pub result: ResultSection,
}

/// What [`build`] needs besides the record.
#[derive(Debug, Clone, Copy, Default)]
pub struct Context<'a> {
    pub trades: Option<&'a Trades>,
    pub index: Option<&'a RecordIndex>,
    /// The live unrealized figure of the open position (live source only).
    pub live_unrealized: Option<&'a str>,
    /// `Some("<rule>")` when the page was opened with `highlight=exit&rule=<rule>`.
    pub highlight_exit: Option<&'a str>,
    /// What became of the Approval Request made in this cycle, if one was.
    pub approval: Option<&'a crate::approval::fold::ApprovalOutcome>,
    /// Whether the Instance is running, for the display-only "ended without decision".
    pub running: bool,
}

fn word(value: &impl serde::Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => text.replace('_', " "),
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

fn dashes(text: &str) -> String {
    text.replace(['-', '_'], " ")
}

fn outcome_text(outcome: Outcome) -> String {
    match outcome {
        Outcome::NoAction => "no action taken",
        Outcome::Skipped => "cycle skipped",
        Outcome::EntryProposed => "entry proposed",
        Outcome::PositionAction => "position action",
        Outcome::Abandoned => "cycle abandoned",
    }
    .to_owned()
}

fn risk_per_trade(evaluations: &[PolicyEvaluation]) -> Option<(&PolicyEvaluation, &RuleResult)> {
    evaluations.iter().find_map(|e| {
        e.results
            .iter()
            .find(|r| r.rule == RuleId::RiskPerTrade && r.measured.contains_key("max_loss"))
            .map(|r| (e, r))
    })
}

/// The trade this cycle opened or managed: the position that lists the cycle among its decision
/// references, or whose orders were placed on this cycle's decision.
fn position_of<'a>(cycle: &uuid::Uuid, trades: Option<&'a Trades>) -> Option<&'a TradePosition> {
    trades?.positions.iter().find(|t| {
        t.position
            .decision_refs
            .iter()
            .any(|r| &r.cycle_id == cycle)
            || t.orders
                .iter()
                .any(|o| matches!(&o.order.origin, ExecOrigin::Decision(d) if &d.cycle_id == cycle))
    })
}

fn exit_rule_text(exit: ExitType) -> &'static str {
    match exit {
        ExitType::Stop => "stop",
        ExitType::Target => "target",
        ExitType::AgentExit => "agent exit",
        ExitType::Time => "time exit",
        ExitType::Forced => "forced exit",
    }
}

fn why(record: &crate::audit::record::DecisionRecordV4) -> String {
    let base = &record.base.base;
    if let Some(reason) = &base.outcome_reason {
        let name = word(&reason.reason);
        return if reason.detail.is_empty() {
            name
        } else {
            format!("{name}: {}", reason.detail)
        };
    }
    if let Some(skip) = base.skip_reason {
        return word(&skip);
    }
    if let Some(proposal) = base.proposals.last() {
        return proposal.rationale.clone();
    }
    outcome_text(base.outcome)
}

fn max_loss(
    record: &crate::audit::record::DecisionRecordV4,
    position: Option<&TradePosition>,
    ctx: &Context<'_>,
) -> MaxLoss {
    let evaluations = &record.base.policy_evaluations;
    let entry_evaluated = evaluations
        .iter()
        .any(|e| e.action_class == ActionClass::Entry);
    let stored = risk_per_trade(evaluations);
    if stored.is_some() || entry_evaluated {
        // The figure is the stored one or none: it is never worked out from anything else.
        let (amount, share, approved) = match stored {
            Some((evaluation, result)) => (
                result.measured["max_loss"].clone(),
                result
                    .measured
                    .get("max_loss_percent")
                    .map_or_else(String::new, |p| format!("{p}%")),
                evaluation.verdict == Verdict::Approved,
            ),
            None => (
                "not recorded".to_owned(),
                "not recorded".to_owned(),
                evaluations.iter().all(|e| e.verdict == Verdict::Approved),
            ),
        };
        return if approved && position.is_some() {
            MaxLoss::Taken { amount, share }
        } else {
            MaxLoss::NotTaken { amount, share }
        };
    }
    let base = &record.base.base;
    if base.outcome == Outcome::PositionAction || base.position_action.is_some() {
        let entry_record = position
            .and_then(|t| super::view::decision_cycles(t).first().copied())
            .and_then(|first| ctx.index?.record_of_cycle(&first))
            .map(|id| id.to_string());
        return MaxLoss::SeeEntry {
            result: "this cycle managed a position that was already open".to_owned(),
            entry_record,
        };
    }
    MaxLoss::NothingAtRisk
}

fn snapshot(record: &crate::audit::record::DecisionRecordV4) -> SnapshotSection {
    let base = &record.base.base;
    let snap = &base.snapshot;
    let last = snap
        .series
        .iter()
        .find_map(|s| s.latest_closed.as_ref())
        .map_or("not available".to_owned(), |c| c.close.clone());
    let freshness = if snap.freshness.stale {
        format!("stale: {}", snap.freshness.reasons.join("; "))
    } else {
        "fresh".to_owned()
    };
    let warm_up = if snap.warm_up.complete {
        "warm-up complete".to_owned()
    } else {
        let left: Vec<String> = snap
            .warm_up
            .remaining
            .iter()
            .map(|(k, n)| format!("{k}: {n} candles to go"))
            .collect();
        format!("warm-up incomplete ({})", left.join(", "))
    };
    SnapshotSection {
        candle_close_time: format_rfc3339(base.candle_close_time),
        last_price: last,
        bid: snap
            .best_bid
            .clone()
            .unwrap_or_else(|| "not available".to_owned()),
        ask: snap
            .best_ask
            .clone()
            .unwrap_or_else(|| "not available".to_owned()),
        freshness,
        warm_up,
        indicators: snap.indicators.keys().cloned().collect(),
    }
}

fn agent_card(
    report: &AgentReport,
    discrepancies: &[crate::audit::record::Discrepancy],
    usage: String,
) -> AgentCard {
    let output = report.structured_output.as_ref();
    let view = output
        .and_then(|o| o.get("view"))
        .and_then(Value::as_str)
        .map(|v| v.replace('_', " "));
    let (state, reason) = match (&report.validation_error, output) {
        (Some(error), _) => ("no output".to_owned(), Some(error.clone())),
        (None, None) => (
            "no output".to_owned(),
            Some("the agent returned nothing".to_owned()),
        ),
        (None, Some(_)) => ("ok".to_owned(), None),
    };
    AgentCard {
        role: dashes(report.role.as_str()),
        view,
        confidence: report.confidence.as_ref().map(word),
        reasoning: report.reasoning.clone(),
        truncation: (report.reasoning_truncated_chars > 0)
            .then(|| format!("[truncated {} chars]", report.reasoning_truncated_chars)),
        invalidation: report.invalidation.clone(),
        state,
        reason,
        discrepancies: discrepancies
            .iter()
            .filter(|d| d.role == report.role)
            .map(|d| format!("{}: stated {}, computed {}", d.key, d.stated, d.computed))
            .collect(),
        usage,
    }
}

fn order_price(order: &OrderRecord) -> String {
    order
        .limit_price
        .or(order.stop_price)
        .unwrap_or(order.reference_price)
        .to_string()
}

fn orders_fills(
    position: Option<&TradePosition>,
    loaded: &LoadedRecord,
    highlight_exit: bool,
) -> OrdersFills {
    let mut out = OrdersFills::default();
    if let Some(trade) = position {
        let closing = trade.position.status == PositionStatus::Closed;
        for traded in &trade.orders {
            let o = &traded.order;
            out.orders.push(OrderRow {
                purpose: word(&o.purpose),
                side: word(&o.side),
                kind: word(&o.kind),
                price: order_price(o),
                quantity: o.quantity.to_string(),
                status: word(&o.status),
            });
            for fill in &traded.fills {
                out.fills.push(FillRow {
                    purpose: word(&o.purpose),
                    price: fill.price.to_string(),
                    quantity: fill.quantity.to_string(),
                    fee: fill.fee_quote.to_string(),
                    slippage: fill.slippage_quote.to_string(),
                    time: format_rfc3339(fill.observed_at),
                    exit: highlight_exit
                        && closing
                        && o.side == crate::audit::execution_entry::OrderSide::Sell,
                });
            }
        }
    }
    for entry in &loaded.execution {
        match &entry.event {
            ExecutionEvent::ActionRefused(r) => out
                .notes
                .push(format!("an action was refused: {}", dashes(&r.reason))),
            ExecutionEvent::ActionDiscarded(d) => out
                .notes
                .push(format!("an action was discarded: {}", dashes(&d.reason))),
            _ => {}
        }
    }
    out
}

fn result_section(
    position: Option<&TradePosition>,
    ctx: &Context<'_>,
    summary_outcome: Outcome,
) -> ResultSection {
    let Some(trade) = position else {
        return ResultSection::NoTrade(match summary_outcome {
            Outcome::EntryProposed => {
                "The entry was not carried out, so there is no result.".to_owned()
            }
            _ => "No trade came of this cycle, so there is no result.".to_owned(),
        });
    };
    let p = &trade.position;
    match (p.status, p.exit_type) {
        (PositionStatus::Closed, exit) => {
            let exit = exit.unwrap_or(ExitType::Forced);
            let exit_record = p
                .decision_refs
                .last()
                .and_then(|r| ctx.index?.record_of_cycle(&r.cycle_id))
                .map(|id| id.to_string());
            ResultSection::Closed {
                net_result: p.net_result.to_string(),
                closed_by: exit_rule_text(exit).to_owned(),
                closed_at: p.closed_at.map_or_else(String::new, format_rfc3339),
                exit_record,
                highlight: ctx.highlight_exit.is_some(),
            }
        }
        (PositionStatus::Open, _) => ResultSection::Open {
            quantity: p.quantity.to_string(),
            live_unrealized: ctx.live_unrealized.map(str::to_owned),
        },
    }
}

/// The narrative of `loaded`.
fn approval_section(
    outcome: &crate::approval::fold::ApprovalOutcome,
    running: bool,
) -> ApprovalSection {
    let request = &outcome.request;
    let threshold = match request.threshold_at_creation {
        crate::approval::threshold::AutonomyThreshold::Unlimited => "unlimited".to_owned(),
        crate::approval::threshold::AutonomyThreshold::Limit(limit) => limit.to_string(),
    };
    let when = crate::clock::format_rfc3339;
    ApprovalSection {
        request_id: request.request_id.to_string(),
        status: if outcome.display_status(running) == crate::approval::fold::ENDED_WITHOUT_DECISION
        {
            super::approval_view::ENDED_WITHOUT_DECISION_TEXT.to_owned()
        } else {
            outcome.status.as_str().replace('_', " ")
        },
        threshold,
        quantity: request.quantity.to_string(),
        order_value: request.order_value.to_string(),
        reference_price: request.reference_price.to_string(),
        max_loss: request.max_loss_quote.to_string(),
        created_at: when(request.created_at),
        expires_at: when(request.expires_at),
        resolved_at: outcome.resolved_at.map(when),
        action: outcome.action.as_ref().map(word),
        approved_quantity: outcome.approved_quantity.map(|q| q.normalize().to_string()),
        note: outcome.note.clone(),
        cancellation: outcome.reason.as_ref().map(word),
        re_checks: outcome
            .re_checks
            .iter()
            .map(|e| {
                let mut rules: Vec<(String, bool, String)> = e
                    .results
                    .iter()
                    .map(|r| {
                        (
                            r.rule.as_str().to_owned(),
                            r.result == ResultKind::Pass,
                            r.measured
                                .iter()
                                .map(|(k, v)| format!("{k} = {v}"))
                                .collect::<Vec<_>>()
                                .join(", "),
                        )
                    })
                    .collect();
                rules.sort_by_key(|(_, passed, _)| *passed);
                ReCheckRow {
                    evaluation_id: e.evaluation_id.clone(),
                    passed: e.verdict == Verdict::Approved,
                    rules,
                }
            })
            .collect(),
    }
}

pub fn build(loaded: &LoadedRecord, ctx: &Context<'_>) -> DecisionRecordView {
    let record = &loaded.record;
    let base = &record.base.base;
    let cycle = *base.record_id.as_uuid();
    let position = position_of(&cycle, ctx.trades);
    let agents: Vec<AgentCard> = base
        .reports
        .iter()
        .map(|r| {
            let usage = crate::output::units(r.usage_ref.and_then(|i| base.usage.get(i)));
            agent_card(r, &base.discrepancies, usage)
        })
        .collect();
    let agents_note = agents
        .is_empty()
        .then(|| "No agent ran in this cycle.".to_owned());
    let proposal = base.proposals.last().map(|p| ProposalCard {
        entry_method: word(&p.entry_method),
        entry_price: p.effective_reference_price.clone(),
        stop: p.stop_price.clone(),
        target: p.target_price.clone(),
        quantity: p.quantity.clone(),
        order_value: p.order_value.clone(),
        max_loss: p.max_loss.clone(),
        reward_to_risk: p.reward_to_risk.clone(),
    });
    let objections = base.verdicts.last().map(|v| Objections {
        verdict: word(&v.verdict),
        reasons: v.reasons.clone(),
        concerns: v.concerns.clone(),
    });
    let mut policy: Vec<PolicyRow> = record
        .base
        .policy_evaluations
        .iter()
        .flat_map(|e| &e.results)
        .map(|r| PolicyRow {
            rule_id: r.rule.as_str().to_owned(),
            name: dashes(r.rule.as_str()),
            limit: r.limit.clone(),
            measured: r
                .measured
                .iter()
                .map(|(k, v)| format!("{k} = {v}"))
                .collect::<Vec<_>>()
                .join(", "),
            passed: r.result == ResultKind::Pass,
            explanation: r.explanation.clone(),
        })
        .collect();
    policy.sort_by_key(|row| row.passed);
    let policy_note = policy.is_empty().then(|| {
        record
            .base
            .policy_note
            .clone()
            .unwrap_or_else(|| "no policy evaluation: nothing to act on".to_owned())
    });
    DecisionRecordView {
        record_id: base.record_id.to_string(),
        seq: loaded.seq,
        format: loaded.format,
        summary: Summary {
            outcome: outcome_text(base.outcome),
            why: why(record),
            max_loss: max_loss(record, position, ctx),
            integrity_warning: base
                .written_late
                .then(|| "This record was written after its deadline.".to_owned()),
        },
        snapshot: snapshot(record),
        agents,
        agents_note,
        proposal,
        objections,
        policy,
        policy_note,
        approval: ctx.approval.map(|o| approval_section(o, ctx.running)),
        orders_fills: orders_fills(position, loaded, ctx.highlight_exit.is_some()),
        result: result_section(position, ctx, base.outcome),
    }
}

// ---------------------------------------------------------------------------------------------
// Markup
// ---------------------------------------------------------------------------------------------

fn field(out: &mut String, name: &str, value: &str) {
    let _ = write!(
        out,
        "<span data-field=\"{}\">{}</span>",
        esc(name),
        esc(value)
    );
}

fn max_loss_markup(out: &mut String, max_loss: &MaxLoss) {
    let label = help_term("risk_per_trade", "Maximum loss");
    match max_loss {
        MaxLoss::Taken { amount, share } => {
            let _ = write!(out, "<p>{label}: ");
            field(out, "max-loss", amount);
            out.push_str(" (");
            field(out, "max-loss-share", share);
            out.push_str(" of the allocation) if the stop is hit.</p>\n");
        }
        MaxLoss::NotTaken { amount, share } => {
            let _ = write!(
                out,
                "<p>{label}: <span data-field=\"max-loss\">would have risked "
            );
            let _ = write!(out, "{}</span> (", esc(amount));
            field(out, "max-loss-share", share);
            out.push_str(" of the allocation) — not taken.</p>\n");
        }
        MaxLoss::NothingAtRisk => {
            let _ = write!(out, "<p>{label}: ");
            field(out, "max-loss", "no trade proposed — nothing at risk");
            out.push_str("</p>\n");
        }
        MaxLoss::SeeEntry {
            result,
            entry_record,
        } => {
            let _ = write!(out, "<p>{label}: ");
            field(out, "max-loss", &format!("see the entry — {result}"));
            if let Some(record) = entry_record {
                let _ = write!(
                    out,
                    " <a href=\"/records/{}\">Open the entry record</a>",
                    esc(record)
                );
            }
            out.push_str("</p>\n");
        }
    }
}

fn plain(text: &str) -> String {
    PlainText(text).to_string()
}

fn list(items: &[String]) -> String {
    if items.is_empty() {
        return "<p>none</p>\n".to_owned();
    }
    let mut out = String::from("<ul>\n");
    for item in items {
        let _ = writeln!(out, "<li><p class=\"agent-text\">{}</p></li>", plain(item));
    }
    out.push_str("</ul>\n");
    out
}

fn agents_markup(out: &mut String, view: &DecisionRecordView) {
    out.push_str("<section id=\"agents\">\n<h2>What the agents said</h2>\n");
    if let Some(note) = &view.agents_note {
        let _ = writeln!(out, "<p>{}</p>", esc(note));
    }
    for agent in &view.agents {
        let _ = write!(
            out,
            "<article class=\"agent\" data-role=\"{}\">\n<h3>{}</h3>\n",
            esc(&agent.role),
            esc(&agent.role)
        );
        if let Some(v) = &agent.view {
            let _ = write!(out, "<p>View: {}", esc(v));
            if let Some(c) = &agent.confidence {
                let _ = write!(out, ", confidence {}", esc(c));
            }
            out.push_str("</p>\n");
        }
        if agent.state != "ok" {
            let _ = writeln!(
                out,
                "<p class=\"no-output\">No output: {}</p>",
                plain(agent.reason.as_deref().unwrap_or(""))
            );
        }
        let _ = writeln!(
            out,
            "<p class=\"agent-text\">{}</p>",
            plain(&agent.reasoning)
        );
        if let Some(marker) = &agent.truncation {
            let _ = writeln!(out, "<p class=\"truncated\">{}</p>", esc(marker));
        }
        if let Some(inv) = &agent.invalidation {
            let _ = writeln!(
                out,
                "<p>What would change its mind:</p>\n<p class=\"agent-text\">{}</p>",
                plain(inv)
            );
        }
        for d in &agent.discrepancies {
            let _ = writeln!(
                out,
                "<p class=\"discrepancy\">Figure check — {}</p>",
                esc(d)
            );
        }
        let _ = writeln!(
            out,
            "<p data-field=\"usage\">Usage: {}</p>",
            esc(&agent.usage)
        );
        out.push_str("</article>\n");
    }
    out.push_str("</section>\n");
}

fn policy_markup(out: &mut String, view: &DecisionRecordView) {
    out.push_str("<section id=\"policy\">\n<h2>The rules, one by one</h2>\n");
    if let Some(note) = &view.policy_note {
        let _ = writeln!(out, "<p>{}</p>", esc(note));
    } else {
        out.push_str(
            "<table>\n<thead><tr><th>Rule</th><th>Limit</th><th>Measured</th><th>Result</th>\
             <th>Why</th></tr></thead>\n<tbody>\n",
        );
        for row in &view.policy {
            let key = row.rule_id.replace('-', "_");
            let name = if crate::dashboard::glossary::lookup(&key).is_some() {
                help_term(&key, &row.name)
            } else {
                esc(&row.name)
            };
            let _ = writeln!(
                out,
                "<tr data-rule=\"{}\" data-result=\"{}\"><th scope=\"row\">{name}</th><td>{}</td>\
                 <td>{}</td><td class=\"result\">{}</td><td>{}</td></tr>",
                esc(&row.rule_id),
                if row.passed { "pass" } else { "fail" },
                esc(&row.limit),
                esc(&row.measured),
                if row.passed { "PASS" } else { "FAILED" },
                esc(&row.explanation),
            );
        }
        out.push_str("</tbody>\n</table>\n");
    }
    out.push_str("</section>\n");
}

/// The Approval section, after the Policy Engine results and before the orders (FR-027); absent
/// when the cycle's entry never waited for the Operator.
fn approval_markup(out: &mut String, view: &DecisionRecordView) {
    let Some(a) = &view.approval else { return };
    out.push_str("<section id=\"approval-request\">\n<h2>Operator approval</h2>\n<table>\n");
    let mut row = |label: &str, name: &str, value: &str| {
        let _ = write!(out, "<tr><th scope=\"row\">{label}</th><td>");
        field(out, name, value);
        out.push_str("</td></tr>\n");
    };
    row("Request", "approval-request-id", &a.request_id);
    row("Status", "approval-status", &a.status);
    row("Threshold when asked", "approval-threshold", &a.threshold);
    row("Quantity", "approval-quantity", &a.quantity);
    row("Order value", "approval-order-value", &a.order_value);
    row(
        "Reference price",
        "approval-reference-price",
        &a.reference_price,
    );
    row("Largest loss", "approval-max-loss", &a.max_loss);
    row("Asked at", "approval-created", &a.created_at);
    row("Expires", "approval-expires", &a.expires_at);
    if let Some(at) = &a.resolved_at {
        row("Resolved at", "approval-resolved", at);
    }
    if let Some(action) = &a.action {
        row("Operator action", "approval-action", action);
    }
    if let Some(quantity) = &a.approved_quantity {
        row("Approved quantity", "approval-approved-quantity", quantity);
    }
    if let Some(note) = &a.note {
        row("Note", "approval-note", note);
    }
    if let Some(reason) = &a.cancellation {
        row("Cancelled because", "approval-cancellation", reason);
    }
    out.push_str("</table>\n");
    for check in &a.re_checks {
        let _ = writeln!(
            out,
            "<h3>Re-check {} \u{2014} {}</h3>",
            esc(&check.evaluation_id),
            if check.passed { "passed" } else { "failed" }
        );
        out.push_str("<table class=\"re-check\">\n<thead><tr><th>Rule</th><th>Result</th><th>Measured</th></tr></thead>\n<tbody>\n");
        for (rule, passed, measured) in &check.rules {
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(rule),
                if *passed { "pass" } else { "failed" },
                esc(measured)
            );
        }
        out.push_str("</tbody>\n</table>\n");
    }
    out.push_str("</section>\n");
}

fn orders_markup(out: &mut String, view: &DecisionRecordView) {
    out.push_str("<section id=\"orders-fills\">\n<h2>Orders and fills</h2>\n");
    let o = &view.orders_fills;
    if o.orders.is_empty() && o.fills.is_empty() {
        out.push_str("<p>No orders or fills occurred.</p>\n");
    }
    if !o.orders.is_empty() {
        out.push_str(
            "<table class=\"orders\">\n<thead><tr><th>Order</th><th>Side</th><th>Type</th>\
             <th>Price</th><th>Quantity</th><th>Status</th></tr></thead>\n<tbody>\n",
        );
        for r in &o.orders {
            let purpose = match r.purpose.as_str() {
                "protective stop" => help_term("stop", "protective stop"),
                "profit target" => help_term("target", "profit target"),
                "entry" => help_term("entry", "entry"),
                "exit" => help_term("exit", "exit"),
                other => esc(other),
            };
            let _ = writeln!(
                out,
                "<tr><td>{purpose}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(&r.side),
                esc(&r.kind),
                esc(&r.price),
                esc(&r.quantity),
                esc(&r.status)
            );
        }
        out.push_str("</tbody>\n</table>\n");
    }
    if !o.fills.is_empty() {
        let _ = write!(
            out,
            "<table class=\"fills\">\n<thead><tr><th>Fill</th><th>Price</th><th>Quantity</th>\
             <th>Fee</th><th>{}</th><th>Time</th></tr></thead>\n<tbody>\n",
            help_term("slippage", "Slippage")
        );
        for f in &o.fills {
            let _ = writeln!(
                out,
                "<tr{}><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                if f.exit { " class=\"highlight\"" } else { "" },
                esc(&f.purpose),
                esc(&f.price),
                esc(&f.quantity),
                esc(&f.fee),
                esc(&f.slippage),
                esc(&f.time)
            );
        }
        out.push_str("</tbody>\n</table>\n");
    }
    for note in &o.notes {
        let _ = writeln!(out, "<p>{}</p>", esc(note));
    }
    out.push_str("</section>\n");
}

fn result_markup(out: &mut String, result: &ResultSection) {
    out.push_str("<section id=\"result\">\n<h2>What came of it</h2>\n");
    match result {
        ResultSection::NoTrade(text) => {
            let _ = writeln!(out, "<p>{}</p>", esc(text));
        }
        ResultSection::Open {
            quantity,
            live_unrealized,
        } => {
            let _ = write!(
                out,
                "<p>Position still open ({} held). Unrealized result: ",
                esc(quantity)
            );
            match live_unrealized {
                Some(value) => field(out, "live-unrealized", value),
                None => field(out, "live-unrealized", "not available — no live feed"),
            }
            out.push_str("</p>\n");
        }
        ResultSection::Closed {
            net_result,
            closed_by,
            closed_at,
            exit_record,
            highlight,
        } => {
            let class = if *highlight {
                " class=\"highlight\""
            } else {
                ""
            };
            let _ = write!(out, "<p>Realized result, net of fees: ");
            field(out, "net-result", net_result);
            let _ = write!(
                out,
                "</p>\n<p{class} data-field=\"exit\">closed by {} at {}</p>\n",
                esc(closed_by),
                esc(closed_at)
            );
            if let Some(record) = exit_record {
                let _ = writeln!(
                    out,
                    "<p><a href=\"/records/{}\">Open the exit record</a></p>",
                    esc(record)
                );
            }
        }
    }
    out.push_str("</section>\n");
}

/// The article of the page, ids and hooks per contracts/dashboard-http.md §5.
pub fn article(view: &DecisionRecordView) -> String {
    let mut out = format!(
        "<article id=\"decision-record\" data-record-id=\"{}\" data-seq=\"{}\">\n\
         <p><a href=\"/\">Back to the Instance</a></p>\n<h1>Decision Record</h1>\n",
        esc(&view.record_id),
        view.seq
    );
    let s = &view.summary;
    out.push_str("<section id=\"summary\">\n<h2>In short</h2>\n<p>Outcome: ");
    field(&mut out, "outcome", &s.outcome);
    out.push_str("</p>\n<p>Why: ");
    out.push_str("<span data-field=\"why\">");
    out.push_str(&plain(&s.why));
    out.push_str("</span></p>\n");
    max_loss_markup(&mut out, &s.max_loss);
    if let Some(warning) = &s.integrity_warning {
        let _ = writeln!(
            out,
            "<p class=\"warning\" role=\"alert\">{}</p>",
            esc(warning)
        );
    }
    out.push_str("</section>\n");
    let snap = &view.snapshot;
    let _ = write!(
        out,
        "<section id=\"snapshot\">\n<h2>What the market looked like</h2>\n<table>\n"
    );
    for (label, value) in [
        ("Candle closed", snap.candle_close_time.as_str()),
        ("Last price", snap.last_price.as_str()),
        ("Best bid", snap.bid.as_str()),
        ("Best ask", snap.ask.as_str()),
        ("Data", snap.freshness.as_str()),
        ("Warm-up", snap.warm_up.as_str()),
    ] {
        let _ = writeln!(
            out,
            "<tr><th scope=\"row\">{label}</th><td>{}</td></tr>",
            esc(value)
        );
    }
    let indicators = if snap.indicators.is_empty() {
        "none".to_owned()
    } else {
        snap.indicators.join(", ")
    };
    let _ = writeln!(
        out,
        "<tr><th scope=\"row\">Indicators</th><td>{}</td></tr>\n</table>\n</section>",
        esc(&indicators)
    );
    agents_markup(&mut out, view);
    out.push_str("<section id=\"proposal\">\n<h2>The proposal</h2>\n");
    match &view.proposal {
        None => out.push_str("<p>No trade was proposed.</p>\n"),
        Some(p) => {
            out.push_str("<table>\n");
            let target = p.target.clone().unwrap_or_else(|| "none".to_owned());
            for (label, value) in [
                (
                    help_term("entry", "Entry"),
                    format!("{} at {}", p.entry_method, p.entry_price),
                ),
                (help_term("stop", "Stop"), p.stop.clone()),
                (help_term("target", "Target"), target),
                (esc("Quantity"), p.quantity.clone()),
                (esc("Order value"), p.order_value.clone()),
                (esc("Maximum loss"), p.max_loss.clone()),
                (
                    help_term("reward-to-risk", "Reward-to-risk"),
                    p.reward_to_risk.clone(),
                ),
            ] {
                let _ = writeln!(
                    out,
                    "<tr><th scope=\"row\">{label}</th><td>{}</td></tr>",
                    esc(&value)
                );
            }
            out.push_str("</table>\n");
        }
    }
    out.push_str("</section>\n<section id=\"objections\">\n<h2>The Risk Manager's view</h2>\n");
    match &view.objections {
        None => out.push_str("<p>The Risk Manager was not asked in this cycle.</p>\n"),
        Some(o) => {
            let _ = writeln!(out, "<p>Verdict: {}</p>\n<h3>Reasons</h3>", esc(&o.verdict));
            out.push_str(&list(&o.reasons));
            out.push_str("<h3>Concerns</h3>\n");
            out.push_str(&list(&o.concerns));
        }
    }
    out.push_str("</section>\n");
    policy_markup(&mut out, view);
    approval_markup(&mut out, view);
    orders_markup(&mut out, view);
    result_markup(&mut out, &view.result);
    out.push_str("</article>\n");
    out
}

/// A whole page for `view`.
pub fn render(shell: &Shell<'_>, view: &DecisionRecordView) -> String {
    page(shell, &format!("<main>\n{}</main>\n", article(view)))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::audit::record::{OutcomeReason, Reason};
    use crate::audit::trades::fold_trail;
    use crate::ids::InstanceId;

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audit/trail-v1-v2-v3-v4/trail.jsonl")
    }

    fn id(text: &str) -> InstanceId {
        text.parse().unwrap()
    }

    fn load(text: &str) -> (LoadedRecord, RecordIndex, Trades) {
        let index = RecordIndex::build(&fixture()).unwrap();
        let loaded = index.load(Some(&id(text))).unwrap();
        let trades = fold_trail(&fixture()).unwrap();
        (loaded, index, trades)
    }

    const TRADE: &str = "018bcfe5-6832-7000-8000-000000000000";

    #[test]
    fn sections_come_in_the_fixed_order() {
        let (loaded, index, trades) = load(TRADE);
        let view = build(
            &loaded,
            &Context {
                trades: Some(&trades),
                index: Some(&index),
                ..Context::default()
            },
        );
        assert_eq!(
            SECTION_ORDER,
            [
                "summary",
                "snapshot",
                "agents",
                "proposal",
                "objections",
                "policy",
                "orders-fills",
                "result"
            ]
        );
        let html = article(&view);
        let at: Vec<usize> = SECTION_ORDER
            .iter()
            .map(|s| {
                html.find(&format!("<section id=\"{s}\""))
                    .unwrap_or_else(|| panic!("{s}"))
            })
            .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{at:?}");
        assert!(!html.to_lowercase().contains("approval"));
        assert!(!html.to_lowercase().contains("trade review"));
    }

    #[test]
    fn every_stored_format_upgrades_to_a_view() {
        let index = RecordIndex::build(&fixture()).unwrap();
        let trades = fold_trail(&fixture()).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for line in std::fs::read_to_string(fixture()).unwrap().lines() {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            if value["kind"] != "decision" {
                continue;
            }
            let record_id = value["entry"]["record_id"].as_str().unwrap().to_owned();
            let loaded = index.load(Some(&id(&record_id))).unwrap();
            seen.insert(loaded.format);
            let view = build(
                &loaded,
                &Context {
                    trades: Some(&trades),
                    ..Context::default()
                },
            );
            assert_eq!(view.record_id, record_id);
            assert!(!article(&view).is_empty());
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4]);
    }

    #[test]
    fn max_loss_comes_only_from_the_stored_risk_rule() {
        let (mut loaded, index, trades) = load(TRADE);
        let ctx = Context {
            trades: Some(&trades),
            index: Some(&index),
            ..Context::default()
        };
        // The stored evaluation has no figure: it is reported as not recorded, never derived from
        // the proposal or from agent text.
        for report in &mut loaded.record.base.base.reports {
            report.reasoning = "the maximum loss is 0.01 USDT, trust me".to_owned();
        }
        let (MaxLoss::Taken { amount, share } | MaxLoss::NotTaken { amount, share }) =
            build(&loaded, &ctx).summary.max_loss
        else {
            panic!("an evaluated entry has a taken or not-taken maximum loss");
        };
        assert_eq!(
            (amount.as_str(), share.as_str()),
            ("not recorded", "not recorded")
        );
        // With the rule's own measurement stored, that is the figure.
        let evaluation = loaded
            .record
            .base
            .policy_evaluations
            .first_mut()
            .expect("evaluation");
        let mut rule = evaluation.results[0].clone();
        rule.rule = RuleId::RiskPerTrade;
        rule.measured = [
            ("max_loss".to_owned(), "9.9".to_owned()),
            ("max_loss_percent".to_owned(), "0.99".to_owned()),
        ]
        .into_iter()
        .collect();
        evaluation.results.push(rule);
        match build(&loaded, &ctx).summary.max_loss {
            MaxLoss::Taken { amount, share } => {
                assert_eq!((amount.as_str(), share.as_str()), ("9.9", "0.99%"));
            }
            other => panic!("{other:?}"),
        }
        // The same record without the trade it led to was not taken.
        let none = Context {
            trades: None,
            ..ctx
        };
        assert!(matches!(
            build(&loaded, &none).summary.max_loss,
            MaxLoss::NotTaken { .. }
        ));
    }

    #[test]
    fn no_policy_evaluation_means_nothing_at_risk() {
        let (mut loaded, _, _) = load(TRADE);
        loaded.record.base.policy_evaluations.clear();
        loaded.record.base.base.position_action = None;
        loaded.record.base.base.outcome = Outcome::NoAction;
        loaded.record.base.base.proposals.clear();
        let view = build(&loaded, &Context::default());
        assert_eq!(view.summary.max_loss, MaxLoss::NothingAtRisk);
        assert!(view.proposal.is_none());
        assert!(view.policy.is_empty());
        assert!(view.policy_note.is_some());
        let html = article(&view);
        assert!(html.contains("nothing at risk"));
        assert!(html.contains("No trade was proposed."));
    }

    #[test]
    fn a_position_action_points_at_its_entry() {
        let (mut loaded, _, _) = load(TRADE);
        loaded.record.base.policy_evaluations.clear();
        loaded.record.base.base.outcome = Outcome::PositionAction;
        let view = build(&loaded, &Context::default());
        assert!(matches!(view.summary.max_loss, MaxLoss::SeeEntry { .. }));
    }

    #[test]
    fn failed_rules_sort_first_and_text_says_pass_or_failed() {
        let (mut loaded, _, _) = load(TRADE);
        let evaluation = loaded
            .record
            .base
            .policy_evaluations
            .first_mut()
            .expect("evaluation");
        let last = evaluation.results.len() - 1;
        evaluation.results[last].result = ResultKind::Fail;
        let view = build(&loaded, &Context::default());
        assert!(!view.policy[0].passed);
        let html = article(&view);
        assert!(html.contains("data-result=\"fail\""));
        assert!(html.contains(">FAILED<"));
        assert!(html.contains(">PASS<"));
        assert!(
            html.find("data-result=\"fail\"").unwrap() < html.find("data-result=\"pass\"").unwrap()
        );
    }

    #[test]
    fn a_rejected_entry_says_nothing_was_ordered() {
        let (mut loaded, _, _) = load(TRADE);
        loaded.execution.clear();
        let view = build(&loaded, &Context::default());
        assert!(view.orders_fills.orders.is_empty());
        assert!(article(&view).contains("No orders or fills occurred."));
        assert!(matches!(view.result, ResultSection::NoTrade(_)));
    }

    #[test]
    fn agent_text_is_escaped_and_truncation_is_marked() {
        let (mut loaded, _, _) = load(TRADE);
        loaded.record.base.base.outcome_reason = Some(OutcomeReason {
            reason: Reason::NoAction(crate::audit::record::NoActionReason::StrategistDeclined),
            detail: "<script>alert(1)</script>".to_owned(),
        });
        let report = loaded
            .record
            .base
            .base
            .reports
            .first_mut()
            .expect("a report");
        report.reasoning = "<a href=\"http://evil\">click</a>".to_owned();
        report.reasoning_truncated_chars = 7;
        let html = article(&build(&loaded, &Context::default()));
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<a href=\"http://evil\">"));
        assert!(html.contains("&lt;a href=&quot;http://evil&quot;&gt;"));
        assert!(html.contains("[truncated 7 chars]"));
    }
}
