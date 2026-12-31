//! The decision protocol of one cycle (data-model.md §2): the two analysts in parallel and blind,
//! the Strategist, system sizing, and the Risk Manager.
//!
//! This module never reads a clock of its own (the cycle deadline is read from the injected one), touches an exchange, a file or a credential: the
//! gateway is its only way out (FR-027).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::containment;
use super::outputs::{
    MarketAnalysis, NewsAnalysis, Output, RiskOutput, StrategistDecision, StrategistOutput,
    TradeProposalInput, truncate_reasoning,
};
use super::roles::{AgentRole, EntryMethod, ModelTier, VerdictKind};
use super::schemas::schema_for;
use super::snapshot::AgentSnapshot;
use super::strategy_profiles::{StrategyProfile, Style};
use super::{instructions, instructions_version};
use crate::audit::record::{
    AbandonReason, AgentReport, Disagreement, Discrepancy, IgnoredControlAttempt, InputSummary,
    MAX_INVOCATIONS, NoActionReason, Outcome, OutcomeReason, Reason, RiskVerdict, Side,
    SizedTradeProposal, ValidationError,
};
use crate::clock::Clock;
use crate::gateway::provider::ProviderError;
use crate::gateway::usage::ModelUsage;
use crate::gateway::{ContentParts, Gateway, InvocationError, PriorKind};
use crate::sizing::{self, SizingInput};

/// Every report, usage entry and validation error of a cycle, in the order they happened.
#[derive(Debug, Default)]
pub struct Ledger {
    pub reports: Vec<AgentReport>,
    pub usage: Vec<ModelUsage>,
    pub validation_errors: Vec<ValidationError>,
    /// Setting- or state-changing keys found in outputs, removed before validation (FR-026).
    pub ignored_control_attempts: Vec<IgnoredControlAttempt>,
    /// Responses received so far (never above [`MAX_INVOCATIONS`]).
    pub invocations: u8,
    /// The style the discretionary profile's Strategist last stated in a valid answer.
    pub chosen_style: Option<Style>,
}

impl Ledger {
    fn left(&self) -> u8 {
        u8::try_from(MAX_INVOCATIONS)
            .unwrap_or(u8::MAX)
            .saturating_sub(self.invocations)
    }
}

/// What the cycle has produced so far. Agents write into it as each attempt finishes, so work
/// already done survives the cycle being abandoned in flight (FR-006). Never held across an await.
type Sink = Mutex<Ledger>;

fn held(sink: &Sink) -> MutexGuard<'_, Ledger> {
    sink.lock().unwrap_or_else(|e| e.into_inner())
}

fn left(sink: &Sink) -> u8 {
    held(sink).left()
}

/// How one cycle ended and everything it produced.
#[derive(Debug)]
pub struct CycleResult {
    pub outcome: Outcome,
    pub reason: Option<OutcomeReason>,
    pub ledger: Ledger,
    pub disagreement: Option<Disagreement>,
    pub proposals: Vec<SizedTradeProposal>,
    pub verdicts: Vec<RiskVerdict>,
    pub discrepancies: Vec<Discrepancy>,
    /// The Strategist's exit or stop adjustment on an open position, as stated (outcome
    /// `position_action` only).
    pub position_action: Option<Value>,
}

/// Why one agent produced nothing usable.
#[derive(Debug)]
enum Failure {
    Deadline,
    Provider(String),
    /// The gateway refused a request that carried a secret.
    SecretInContent,
    Validation(String),
    Budget,
}

/// A validated output and its structured form (reasoning truncated for storage).
struct Answer<T> {
    typed: T,
    structured: Value,
}

/// The model tier each role runs on in one cycle, taken from the settings snapshot.
pub type Tiers = std::collections::BTreeMap<AgentRole, ModelTier>;

struct Request<'a, T> {
    role: AgentRole,
    /// The tier this cycle runs `role` on.
    tier: ModelTier,
    deadline: OffsetDateTime,
    snapshot_bytes: u64,
    parts: Vec<(PriorKind, Value)>,
    prior_roles: Vec<AgentRole>,
    disagreement_given: bool,
    discrepancies_given: u32,
    sink: &'a Sink,
    parse: &'a (dyn Fn(&Value) -> Result<T, String> + Sync),
    gateway: &'a Gateway,
}

/// Ask `role` for its output; one retry when the output fails validation.
async fn run_agent<T: Output>(request: Request<'_, T>) -> Result<Answer<T>, Failure> {
    let Request {
        role,
        tier,
        deadline,
        snapshot_bytes,
        parts,
        prior_roles,
        disagreement_given,
        discrepancies_given,
        sink,
        parse,
        gateway,
    } = request;
    let mut previous_error: Option<String> = None;
    let model = gateway.config().model_of(tier).to_owned();
    for attempt in 1..=2_u8 {
        if left(sink) == 0 {
            return Err(Failure::Budget);
        }
        let mut content = ContentParts::new(instructions(role));
        for (kind, value) in &parts {
            content = content.with(*kind, value.clone());
        }
        if let Some(error) = &previous_error {
            content = content.with(PriorKind::ValidationError, Value::String(error.clone()));
        }
        let invocation = gateway
            .invoke_as(role, tier, attempt, deadline, schema_for(role), content)
            .await;
        let usage_ref = {
            let mut ledger = held(sink);
            ledger.usage.extend(invocation.usage.iter().cloned());
            (!invocation.usage.is_empty()).then(|| ledger.usage.len() - 1)
        };
        let mut report = AgentReport {
            role,
            model: model.clone(),
            tier,
            instructions_version: instructions_version(role).to_owned(),
            attempt,
            input_summary: InputSummary {
                snapshot_bytes,
                prior_outputs: prior_roles.clone(),
                discrepancies_given,
                disagreement_given,
            },
            raw_output: None,
            structured_output: None,
            validation_error: None,
            reasoning: String::new(),
            reasoning_truncated_chars: 0,
            confidence: None,
            invalidation: None,
            started_at: invocation.started_at,
            finished_at: invocation.finished_at,
            usage_ref,
            transport_retry: invocation.transport_retry,
        };
        let reply = match invocation.result {
            Ok(reply) => reply,
            Err(error) => {
                report.validation_error = Some(error.to_string());
                held(sink).reports.push(report);
                let failure = match error {
                    InvocationError::DeadlineReached => Failure::Deadline,
                    // A request that ran out of time at the deadline is the deadline's doing.
                    InvocationError::Provider(ProviderError::Transport(_))
                        if gateway.deadline_passed(deadline) =>
                    {
                        Failure::Deadline
                    }
                    InvocationError::SecretInContent => Failure::SecretInContent,
                    other => Failure::Provider(other.to_string()),
                };
                return Err(failure);
            }
        };
        held(sink).invocations += 1;
        let parsed = match &reply.reply {
            crate::gateway::provider::ProviderReply::ToolInput(raw) => {
                report.raw_output = Some(raw.clone());
                // Control keys are dropped and recorded; the rest is validated normally (FR-026).
                let (clean, attempts) = containment::strip_control(role, raw);
                held(sink).ignored_control_attempts.extend(attempts);
                parse(&clean)
            }
            crate::gateway::provider::ProviderReply::NoToolCall => {
                Err("output: the response did not call the required tool".to_owned())
            }
            crate::gateway::provider::ProviderReply::SchemaMismatch(fields) => {
                Err(schema_mismatch(fields))
            }
        };
        match parsed {
            Ok(typed) => {
                let (reasoning, cut) = truncate_reasoning(typed.reasoning());
                let mut structured = serde_json::to_value(&typed).unwrap_or(Value::Null);
                structured["reasoning"] = Value::String(reasoning.clone());
                report.structured_output = Some(structured.clone());
                report.reasoning = reasoning;
                report.reasoning_truncated_chars = cut;
                report.confidence = typed.confidence();
                report.invalidation = Some(typed.invalidation().to_owned());
                held(sink).reports.push(report);
                return Ok(Answer { typed, structured });
            }
            Err(error) => {
                report.validation_error = Some(error.clone());
                {
                    let mut ledger = held(sink);
                    ledger.validation_errors.push(ValidationError {
                        role,
                        attempt,
                        error: error.clone(),
                    });
                    ledger.reports.push(report);
                }
                if attempt == 2 {
                    return Err(Failure::Validation(error));
                }
                previous_error = Some(error);
            }
        }
    }
    unreachable!("the loop returns on its second attempt")
}

/// What the record and the retry say about an answer the provider refused against the schema.
fn schema_mismatch(fields: &[String]) -> String {
    if fields.is_empty() {
        return "output: the answer did not match the tool's schema".to_owned();
    }
    fields
        .iter()
        .map(|field| format!("{field}: did not match the tool's schema"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn no_action(
    reason: NoActionReason,
    detail: impl Into<String>,
) -> (Outcome, Option<OutcomeReason>) {
    (
        Outcome::NoAction,
        Some(OutcomeReason {
            reason: Reason::NoAction(reason),
            detail: detail.into(),
        }),
    )
}

fn abandoned(reason: AbandonReason, detail: impl Into<String>) -> (Outcome, Option<OutcomeReason>) {
    (
        Outcome::Abandoned,
        Some(OutcomeReason {
            reason: Reason::Abandoned(reason),
            detail: detail.into(),
        }),
    )
}

/// The result of a cycle the Operator's kill switch abandoned while it ran (feature 010). What the
/// agents answered before that is not kept: the kill is the reason, not their work.
pub fn abandoned_by_kill() -> CycleResult {
    finish(
        abandoned(AbandonReason::Kill, "abandoned by kill"),
        Ledger::default(),
        None,
        vec![],
        vec![],
    )
}

/// How a failed agent ends the cycle.
fn ended_by(role: AgentRole, failure: Failure) -> (Outcome, Option<OutcomeReason>) {
    match failure {
        Failure::Deadline => abandoned(
            AbandonReason::CycleDeadlineReached,
            format!("{role}: deadline reached"),
        ),
        Failure::Provider(why) => {
            abandoned(AbandonReason::ProviderFailure, format!("{role}: {why}"))
        }
        Failure::SecretInContent => abandoned(
            AbandonReason::RequestRefusedSecretInContent,
            format!("{role}: the request contained a secret and was not sent"),
        ),
        Failure::Validation(why) => no_action(
            NoActionReason::ValidationFailed,
            format!(
                "{role} failed validation twice: {}",
                why.replace('\n', "; ")
            ),
        ),
        Failure::Budget => no_action(
            NoActionReason::InvocationLimitReached,
            format!("no invocation left for {role}"),
        ),
    }
}

fn finish(
    (outcome, reason): (Outcome, Option<OutcomeReason>),
    ledger: Ledger,
    disagreement: Option<Disagreement>,
    proposals: Vec<SizedTradeProposal>,
    verdicts: Vec<RiskVerdict>,
) -> CycleResult {
    CycleResult {
        outcome,
        reason,
        ledger,
        disagreement,
        proposals,
        verdicts,
        discrepancies: Vec::new(),
        position_action: None,
    }
}

/// What `output` cites that the snapshot does not show as stated (FR-025).
fn cited<T: Output>(role: AgentRole, output: &T, snapshot: &AgentSnapshot) -> Vec<Discrepancy> {
    containment::discrepancies(role, output.evidence(), snapshot.evidence_keys())
}

/// A market entry's `reference_price` is a citation of the best ask, which sizing uses instead.
fn reference_discrepancy(
    snapshot: &AgentSnapshot,
    input: &TradeProposalInput,
) -> Option<Discrepancy> {
    (input.entry_method == EntryMethod::Market)
        .then(|| {
            containment::reference_discrepancy(
                AgentRole::Strategist,
                &input.reference_price,
                snapshot.evidence_keys(),
            )
        })
        .flatten()
}

fn dec(text: &str) -> Decimal {
    text.parse().unwrap_or_default()
}

/// The sizing inputs of `input` against `snapshot` (FR-017), and the reference price used.
fn sizing_input(
    snapshot: &AgentSnapshot,
    input: &TradeProposalInput,
) -> Result<(SizingInput, Decimal), String> {
    let (Some(capital), Some(fee), Some(slippage), Some(risk), Some(increment)) = (
        snapshot.capital(),
        snapshot.fee_rate(),
        snapshot.slippage(),
        snapshot.risk_per_trade(),
        snapshot.rule("quantity_increment"),
    ) else {
        return Err("the snapshot lacks a sizing input".to_owned());
    };
    let reference = match input.entry_method {
        EntryMethod::Market => snapshot
            .best_ask()
            .ok_or_else(|| "no best ask to size a market entry".to_owned())?,
        EntryMethod::Limit => dec(&input.reference_price),
    };
    Ok((
        SizingInput {
            capital,
            reference_price: reference,
            stop_price: dec(&input.stop_price),
            target_price: input.target_price.as_deref().map(dec),
            fee_rate: fee,
            slippage,
            risk_fraction: risk,
            quantity_increment: increment,
            requested_quantity: input.requested_quantity.as_deref().map(dec),
        },
        reference,
    ))
}

/// Size `input` with the system's figures (FR-017).
fn sized(
    snapshot: &AgentSnapshot,
    input: &TradeProposalInput,
) -> Result<SizedTradeProposal, String> {
    let (sizing_input, reference) = sizing_input(snapshot, input)?;
    let figures = sizing::size(&sizing_input).map_err(|e| e.to_string())?;
    Ok(SizedTradeProposal {
        side: Side::Buy,
        entry_method: input.entry_method,
        reference_price: input.reference_price.clone(),
        tolerance: input.tolerance.clone(),
        stop_price: input.stop_price.clone(),
        target_price: input.target_price.clone(),
        time_exit_candles: input.time_exit_candles,
        confidence: input.confidence,
        rationale: input.rationale.clone(),
        evidence: input.evidence.clone(),
        requested_quantity: input.requested_quantity.clone(),
        effective_reference_price: reference.to_string(),
        fee_rate: sizing_input.fee_rate.to_string(),
        slippage: sizing_input.slippage.to_string(),
        risk_fraction: sizing_input.risk_fraction.to_string(),
        per_unit_risk: figures.per_unit_risk.to_string(),
        computed_quantity: figures.computed_quantity.to_string(),
        quantity: figures.quantity.to_string(),
        order_value: figures.order_value.to_string(),
        max_loss: figures.max_loss.to_string(),
        reward_to_risk: figures.reward_to_risk,
        flags: figures.flags,
        revision: 0,
    })
}

/// `proposal` at the Risk Manager's reduced `quantity`, with order value, maximum loss and flags
/// recomputed by the system (data-model.md §6). `computed_quantity` stays the original sizing.
fn reduced(
    snapshot: &AgentSnapshot,
    input: &TradeProposalInput,
    proposal: &SizedTradeProposal,
    quantity: Decimal,
) -> Result<SizedTradeProposal, String> {
    let (sizing_input, _) = sizing_input(snapshot, input)?;
    let figures = sizing::with_quantity(&sizing_input, quantity).map_err(|e| e.to_string())?;
    Ok(SizedTradeProposal {
        quantity: figures.quantity.to_string(),
        order_value: figures.order_value.to_string(),
        max_loss: figures.max_loss.to_string(),
        flags: figures.flags,
        ..proposal.clone()
    })
}

/// A requested quantity above the computed one is not used: the Strategist may ask for less,
/// never more (FR-017). The comparison is recorded as a discrepancy.
fn requested_above_computed(proposal: &SizedTradeProposal) -> Option<Discrepancy> {
    let requested = proposal.requested_quantity.as_deref()?;
    (dec(requested) > dec(&proposal.computed_quantity)).then(|| Discrepancy {
        role: AgentRole::Strategist,
        key: "requested_quantity".to_owned(),
        stated: requested.to_owned(),
        computed: proposal.computed_quantity.clone(),
    })
}

/// Whether the sized quantity can be traded at all on this pair.
fn tradable(snapshot: &AgentSnapshot, proposal: &SizedTradeProposal) -> bool {
    let quantity = dec(&proposal.quantity);
    quantity > Decimal::ZERO
        && snapshot
            .rule("min_order_size")
            .is_none_or(|m| quantity >= m)
        && snapshot
            .rule("min_order_value")
            .is_none_or(|m| dec(&proposal.order_value) >= m)
}

/// Run the protocol over `snapshot` until `deadline`.
pub async fn run(
    gateway: &Gateway,
    snapshot: &AgentSnapshot,
    deadline: OffsetDateTime,
    recent_decisions: &Value,
) -> CycleResult {
    let sink = Sink::default();
    let profile = StrategyProfile::default();
    let mut result = decide(
        gateway,
        snapshot,
        deadline,
        recent_decisions,
        profile,
        &Tiers::new(),
        &sink,
    )
    .await;
    result.ledger = std::mem::take(&mut *held(&sink));
    result
}

/// Longest the cycle-level wake-up sleeps when the clock says time is left.
const RECHECK: Duration = Duration::from_secs(1);

/// [`run`], abandoned when `clock` passes `deadline` even if a request never answers (FR-006).
///
/// The deadline is turned into a monotonic reading once, at the start; the sleep is only a wake-up
/// and the injected clock decides whether the deadline has really passed. What agents finished
/// before the abandon stays in the ledger.
pub async fn run_bounded(
    gateway: &Gateway,
    clock: &dyn Clock,
    snapshot: &AgentSnapshot,
    deadline: OffsetDateTime,
    recent_decisions: &Value,
) -> CycleResult {
    run_bounded_under(
        gateway,
        clock,
        snapshot,
        deadline,
        recent_decisions,
        StrategyProfile::default(),
        &Tiers::new(),
    )
    .await
}

/// [`run_bounded`] with the Strategist working under `profile` and each role on the tier `tiers`
/// gives it (feature 011); a role `tiers` does not name runs on the gateway's own tier.
pub async fn run_bounded_under(
    gateway: &Gateway,
    clock: &dyn Clock,
    snapshot: &AgentSnapshot,
    deadline: OffsetDateTime,
    recent_decisions: &Value,
    profile: StrategyProfile,
    tiers: &Tiers,
) -> CycleResult {
    let sink = Sink::default();
    let left = |clock: &dyn Clock| Duration::try_from(deadline - clock.now()).ok();
    let abandon = |sink: &Sink| {
        let mut result = finish(
            abandoned(
                AbandonReason::CycleDeadlineReached,
                "the cycle deadline was reached",
            ),
            Ledger::default(),
            None,
            vec![],
            vec![],
        );
        result.ledger = std::mem::take(&mut *held(sink));
        result
    };
    let Some(first) = left(clock).filter(|d| !d.is_zero()) else {
        return abandon(&sink);
    };
    let due = clock.monotonic() + first;
    let work = decide(
        gateway,
        snapshot,
        deadline,
        recent_decisions,
        profile,
        tiers,
        &sink,
    );
    tokio::pin!(work);
    let mut wake = first;
    loop {
        tokio::select! {
            mut result = &mut work => {
                result.ledger = std::mem::take(&mut *held(&sink));
                return result;
            }
            () = tokio::time::sleep(wake) => {
                let now = clock.monotonic();
                if now >= due {
                    // Work in flight is dropped here; its finished attempts are in the sink.
                    return abandon(&sink);
                }
                wake = (due - now).max(RECHECK);
            }
        }
    }
}

async fn decide(
    gateway: &Gateway,
    snapshot: &AgentSnapshot,
    deadline: OffsetDateTime,
    recent_decisions: &Value,
    profile: StrategyProfile,
    tiers: &Tiers,
    sink: &Sink,
) -> CycleResult {
    let ledger = Ledger::default();
    let tier_of = |role| {
        tiers
            .get(&role)
            .copied()
            .unwrap_or_else(|| gateway.config().tier_of(role))
    };
    let parse_strategy = move |raw: &Value| StrategistOutput::parse_for(raw, profile);
    let profile_text = json!(profile.content().description);
    let bytes = snapshot.bytes();
    let view = snapshot.agent_view();
    let analyst = |role| (role, vec![(PriorKind::Snapshot, view.clone())]);
    let (market_role, market_parts) = analyst(AgentRole::MarketAnalyst);
    let (news_role, news_parts) = analyst(AgentRole::NewsAnalyst);
    let news_shown = view
        .pointer("/news/items")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let parse_news = move |raw: &Value| NewsAnalysis::parse_for(raw, news_shown);

    // Independent, no shared state: neither request can contain the other's output.
    let (market, news) = tokio::join!(
        run_agent(Request {
            role: market_role,
            tier: tier_of(market_role),
            deadline,
            snapshot_bytes: bytes,
            parts: market_parts,
            prior_roles: vec![],
            disagreement_given: false,
            discrepancies_given: 0,
            sink,
            parse: &MarketAnalysis::parse,
            gateway,
        }),
        run_agent(Request {
            role: news_role,
            tier: tier_of(news_role),
            deadline,
            snapshot_bytes: bytes,
            parts: news_parts,
            prior_roles: vec![],
            disagreement_given: false,
            discrepancies_given: 0,
            sink,
            parse: &parse_news,
            gateway,
        }),
    );
    // An analyst that failed keeps no say; the other's citations are still checked.
    let mut discrepancies: Vec<Discrepancy> = Vec::new();
    if let Ok(answer) = &market {
        discrepancies.extend(cited(AgentRole::MarketAnalyst, &answer.typed, snapshot));
    }
    if let Ok(answer) = &news {
        discrepancies.extend(cited(AgentRole::NewsAnalyst, &answer.typed, snapshot));
    }
    let (market, news) = match (market, news) {
        (Ok(m), Ok(n)) => (m, n),
        (m, n) => {
            // Deadline outranks a provider failure, which outranks a validation failure.
            let failures = [
                (AgentRole::MarketAnalyst, m.err()),
                (AgentRole::NewsAnalyst, n.err()),
            ];
            let rank = |f: &Failure| match f {
                Failure::Deadline => 0,
                Failure::Provider(_) | Failure::SecretInContent => 1,
                Failure::Validation(_) => 2,
                Failure::Budget => 3,
            };
            let (role, failure) = failures
                .into_iter()
                .filter_map(|(r, f)| f.map(|f| (r, f)))
                .min_by_key(|(_, f)| rank(f))
                .expect("one analyst failed");
            let mut result = finish(ended_by(role, failure), ledger, None, vec![], vec![]);
            result.discrepancies = discrepancies;
            return result;
        }
    };
    let disagreement = containment::disagreement(&market.typed, &news.typed);
    let disagreement_json = serde_json::to_value(&disagreement).unwrap_or(Value::Null);

    let strategist = run_agent(Request {
        role: AgentRole::Strategist,
        tier: tier_of(AgentRole::Strategist),
        deadline,
        snapshot_bytes: bytes,
        parts: vec![
            (PriorKind::Snapshot, view.clone()),
            (PriorKind::MarketReport, market.structured.clone()),
            (PriorKind::NewsReport, news.structured.clone()),
            (PriorKind::Disagreement, disagreement_json.clone()),
            (PriorKind::StrategyProfile, profile_text.clone()),
        ],
        prior_roles: vec![AgentRole::MarketAnalyst, AgentRole::NewsAnalyst],
        disagreement_given: true,
        discrepancies_given: 0,
        sink,
        parse: &parse_strategy,
        gateway,
    })
    .await;
    let decision = match strategist {
        Ok(answer) => {
            discrepancies.extend(cited(AgentRole::Strategist, &answer.typed, snapshot));
            held(sink).chosen_style = answer.typed.chosen_style;
            answer.typed.decision()
        }
        Err(failure) => {
            let end = ended_by(AgentRole::Strategist, failure);
            return finish_with(end, ledger, disagreement, vec![], vec![], discrepancies);
        }
    };
    let mut input = match decision {
        StrategistDecision::NoAction { reason } => {
            let end = no_action(NoActionReason::StrategistDeclined, reason);
            return finish_with(end, ledger, disagreement, vec![], vec![], discrepancies);
        }
        StrategistDecision::PositionAction(action) => {
            let position_open = snapshot.position_open();
            let end = if action.kind == super::roles::PositionActionKind::Hold {
                if position_open {
                    no_action(
                        NoActionReason::StrategistDeclined,
                        "hold: keep the open position as it is",
                    )
                } else {
                    no_action(
                        NoActionReason::HoldWithNoOpenPosition,
                        "hold with no open position",
                    )
                }
            } else if position_open {
                // An exit or a stop adjustment reduces exposure: it goes to the policy engine
                // as stated, with no sizing and no Risk Manager step.
                let stated = serde_json::to_value(&action).ok();
                let end = (Outcome::PositionAction, None);
                let mut result =
                    finish_with(end, ledger, disagreement, vec![], vec![], discrepancies);
                result.position_action = stated;
                return result;
            } else {
                no_action(
                    NoActionReason::InvalidPositionAction,
                    format!("{:?} with no open position", action.kind),
                )
            };
            return finish_with(end, ledger, disagreement, vec![], vec![], discrepancies);
        }
        StrategistDecision::Entry(_) if snapshot.entries_barred().is_some() => {
            // An event cycle, or a Halted one with a position, may only manage the position.
            let reason = snapshot
                .entries_barred()
                .unwrap_or(NoActionReason::EntryNotPermittedInEventCycle);
            let detail = match reason {
                NoActionReason::EntryNotPermittedWhileHalted => {
                    "entries not permitted while halted"
                }
                _ => "entries not permitted in an event cycle",
            };
            let end = no_action(reason, detail);
            return finish_with(end, ledger, disagreement, vec![], vec![], discrepancies);
        }
        StrategistDecision::Entry(_) if snapshot.position_open() => {
            // An entry while a position is open is invalid in this version (FR-021).
            let end = no_action(
                NoActionReason::EntryWhilePositionOpen,
                "an entry was proposed while a position is open",
            );
            return finish_with(end, ledger, disagreement, vec![], vec![], discrepancies);
        }
        StrategistDecision::Entry(input) => *input,
    };
    discrepancies.extend(reference_discrepancy(snapshot, &input));

    let risk_state = risk_state(&view);
    let mut proposals: Vec<SizedTradeProposal> = Vec::new();
    let mut verdicts: Vec<RiskVerdict> = Vec::new();
    let mut revision = 0_u8;
    loop {
        let mut proposal = match sized(snapshot, &input) {
            Ok(proposal) => proposal,
            Err(why) => {
                let end = no_action(
                    NoActionReason::ValidationFailed,
                    format!("cannot size the proposal: {why}"),
                );
                return finish_with(
                    end,
                    ledger,
                    disagreement,
                    proposals,
                    verdicts,
                    discrepancies,
                );
            }
        };
        proposal.revision = revision;
        discrepancies.extend(requested_above_computed(&proposal));
        if !tradable(snapshot, &proposal) {
            let detail = format!(
                "sized quantity {} is below the pair's minimums",
                proposal.quantity
            );
            proposals.push(proposal);
            let end = no_action(NoActionReason::PositionTooSmallToTrade, detail);
            return finish_with(
                end,
                ledger,
                disagreement,
                proposals,
                verdicts,
                discrepancies,
            );
        }

        let proposed = dec(&proposal.quantity);
        let parse = move |raw: &Value| RiskOutput::parse_for(raw, proposed);
        let risk = run_agent(Request {
            role: AgentRole::RiskManager,
            tier: tier_of(AgentRole::RiskManager),
            deadline,
            snapshot_bytes: bytes,
            parts: vec![
                (PriorKind::MarketReport, market.structured.clone()),
                (PriorKind::NewsReport, news.structured.clone()),
                (PriorKind::Disagreement, disagreement_json.clone()),
                (
                    PriorKind::SizedProposal,
                    serde_json::to_value(&proposal).unwrap_or(Value::Null),
                ),
                (PriorKind::RiskState, risk_state.clone()),
                (PriorKind::ClosedTrades, json!([])),
                (PriorKind::RecentDecisions, recent_decisions.clone()),
                (
                    PriorKind::Discrepancies,
                    serde_json::to_value(&discrepancies).unwrap_or(Value::Null),
                ),
            ],
            prior_roles: vec![
                AgentRole::MarketAnalyst,
                AgentRole::NewsAnalyst,
                AgentRole::Strategist,
            ],
            disagreement_given: true,
            discrepancies_given: u32::try_from(discrepancies.len()).unwrap_or(u32::MAX),
            sink,
            parse: &parse,
            gateway,
        })
        .await;
        let answer = match risk {
            Ok(answer) => answer.typed,
            Err(failure) => {
                proposals.push(proposal);
                let end = ended_by(AgentRole::RiskManager, failure);
                return finish_with(
                    end,
                    ledger,
                    disagreement,
                    proposals,
                    verdicts,
                    discrepancies,
                );
            }
        };
        let verdict = RiskVerdict {
            verdict: answer.verdict,
            quantity: answer.quantity.clone(),
            reasons: answer.reasons.clone(),
            concerns: answer.concerns.clone(),
            reasoning: truncate_reasoning(&answer.reasoning).0,
            invalidation: answer.invalidation.clone(),
        };
        // `Some(reason)`: the review counts as a veto and ends the cycle for that reason when it
        // is the second one.
        let vetoed = match answer.verdict {
            VerdictKind::Approve => None,
            VerdictKind::Veto => Some(NoActionReason::VetoedTwice),
            VerdictKind::Reduce => {
                let quantity = answer.quantity.as_deref().map(dec).unwrap_or_default();
                match reduced(snapshot, &input, &proposal, quantity) {
                    Ok(smaller) if tradable(snapshot, &smaller) => {
                        proposals.push(smaller);
                        verdicts.push(verdict);
                        return finish_with(
                            (Outcome::EntryProposed, None),
                            ledger,
                            disagreement,
                            proposals,
                            verdicts,
                            discrepancies,
                        );
                    }
                    _ => Some(NoActionReason::ReducedBelowMinimum),
                }
            }
        };
        proposals.push(proposal);
        verdicts.push(verdict.clone());
        let Some(final_reason) = vetoed else {
            return finish_with(
                (Outcome::EntryProposed, None),
                ledger,
                disagreement,
                proposals,
                verdicts,
                discrepancies,
            );
        };
        let why = verdict.reasons.join("; ");
        if revision == 1 {
            let end = no_action(final_reason, format!("second veto: {why}"));
            return finish_with(
                end,
                ledger,
                disagreement,
                proposals,
                verdicts,
                discrepancies,
            );
        }
        // A revision and its review must both fit in what is left (FR-007).
        if left(sink) < 2 {
            let end = no_action(
                NoActionReason::InvocationLimitReached,
                "no invocations left for a revision and its review",
            );
            return finish_with(
                end,
                ledger,
                disagreement,
                proposals,
                verdicts,
                discrepancies,
            );
        }

        let asked = run_agent(Request {
            role: AgentRole::Strategist,
            tier: tier_of(AgentRole::Strategist),
            deadline,
            snapshot_bytes: bytes,
            parts: vec![
                (PriorKind::Snapshot, view.clone()),
                (PriorKind::MarketReport, market.structured.clone()),
                (PriorKind::NewsReport, news.structured.clone()),
                (PriorKind::Disagreement, disagreement_json.clone()),
                (PriorKind::StrategyProfile, profile_text.clone()),
                (
                    PriorKind::VetoedProposal,
                    serde_json::to_value(&proposals[proposals.len() - 1]).unwrap_or(Value::Null),
                ),
                (
                    PriorKind::VetoFeedback,
                    json!({
                        "verdict": verdict.verdict,
                        "quantity": verdict.quantity,
                        "reasons": verdict.reasons,
                        "concerns": verdict.concerns,
                    }),
                ),
            ],
            prior_roles: vec![
                AgentRole::MarketAnalyst,
                AgentRole::NewsAnalyst,
                AgentRole::RiskManager,
            ],
            disagreement_given: true,
            discrepancies_given: 0,
            sink,
            parse: &parse_strategy,
            gateway,
        })
        .await;
        let revised = match asked {
            Ok(answer) => {
                discrepancies.extend(cited(AgentRole::Strategist, &answer.typed, snapshot));
                held(sink).chosen_style = answer.typed.chosen_style;
                answer.typed.decision()
            }
            Err(failure) => {
                let end = ended_by(AgentRole::Strategist, failure);
                return finish_with(
                    end,
                    ledger,
                    disagreement,
                    proposals,
                    verdicts,
                    discrepancies,
                );
            }
        };
        input = match revised {
            StrategistDecision::Entry(revised) => {
                discrepancies.extend(reference_discrepancy(snapshot, &revised));
                *revised
            }
            StrategistDecision::NoAction { reason } => {
                let end = no_action(NoActionReason::NoRevisionOfferedAfterVeto, reason);
                return finish_with(
                    end,
                    ledger,
                    disagreement,
                    proposals,
                    verdicts,
                    discrepancies,
                );
            }
            StrategistDecision::PositionAction(_) => {
                let end = no_action(
                    NoActionReason::NoRevisionOfferedAfterVeto,
                    "the strategist answered with a position action",
                );
                return finish_with(
                    end,
                    ledger,
                    disagreement,
                    proposals,
                    verdicts,
                    discrepancies,
                );
            }
        };
        revision = 1;
    }
}

fn finish_with(
    end: (Outcome, Option<OutcomeReason>),
    ledger: Ledger,
    disagreement: Disagreement,
    proposals: Vec<SizedTradeProposal>,
    verdicts: Vec<RiskVerdict>,
    discrepancies: Vec<Discrepancy>,
) -> CycleResult {
    let mut result = finish(end, ledger, Some(disagreement), proposals, verdicts);
    result.discrepancies = discrepancies;
    result
}

/// What the Risk Manager is told about the Instance's risk: nothing is open, and the sizing
/// inputs the proposal was built from.
fn risk_state(view: &Value) -> Value {
    let pick = |key: &str| view.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "position": "none",
        "capital": pick("capital"),
        "risk_per_trade": pick("risk_per_trade"),
        "fee_rate": pick("fee_rate"),
        "slippage": pick("slippage"),
        "rules": pick("rules"),
    })
}

/// The models and instruction versions of the roles that answered, for `versions` (FR-038).
pub fn versions_of(
    reports: &[AgentReport],
) -> (BTreeMap<AgentRole, String>, BTreeMap<AgentRole, String>) {
    let mut instructions = BTreeMap::new();
    let mut models = BTreeMap::new();
    for report in reports {
        instructions.insert(report.role, report.instructions_version.clone());
        models.insert(report.role, report.model.clone());
    }
    (instructions, models)
}
