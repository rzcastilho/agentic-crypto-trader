//! The Approval Request: the entry that waits for the Operator, frozen at creation (FR-009), its
//! expiry rule and its display text (data-model.md `ApprovalRequest`).
//!
//! Pure: ids come from the injected [`IdGenerator`] and the creation time is a value.

use std::fmt;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::threshold::AutonomyThreshold;
use crate::domain::interval::Interval;
use crate::domain::pair::Pair;
use crate::error::ValueError;
use crate::ids::{IdGenerator, InstanceId};
use crate::policy::input::{ActionType, OrderMethod};
use crate::policy::{PolicyEvaluation, Verdict};

/// The default and loosest approval expiry: a request never outlives this unless the Operator
/// set another in-force expiry (FR-021, feature 011 R5).
pub const EXPIRY_CAP: Duration = Duration::minutes(30);
/// How many sentences of the Strategist's rationale the request panel shows.
pub const RATIONALE_SENTENCES: usize = 3;
/// The longest Operator note, in characters (FR-016).
pub const NOTE_MAX_CHARS: usize = 500;

/// The identifier of one Approval Request: a UUID v7 from the injected generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(Uuid);

impl RequestId {
    /// The next id of `ids` (production: v7 from the clock; tests: a deterministic sequence).
    pub fn generate(ids: &dyn IdGenerator) -> Self {
        Self(*ids.next_id().as_uuid())
    }

    pub fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.hyphenated())
    }
}

impl FromStr for RequestId {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let uuid = Uuid::try_parse(s)
            .ok()
            .filter(|u| u.hyphenated().to_string() == s)
            .ok_or_else(|| {
                ValueError::new(
                    format!("\"{s}\" is not an Approval Request identifier"),
                    "copy the identifier from the request on the Instance view",
                )
            })?;
        Ok(Self(uuid))
    }
}

impl Serialize for RequestId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for RequestId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(|e: ValueError| serde::de::Error::custom(e.to_string()))
    }
}

/// Where a request stands. The latest appended `status` event wins; `Pending` when none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Approved,
    ApprovedReduced,
    Rejected,
    Expired,
    Cancelled,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::ApprovedReduced => "approved_reduced",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }

    /// Every status but `Pending` is terminal: exactly one terminal transition per request
    /// (FR-023).
    pub fn is_terminal(self) -> bool {
        self != Self::Pending
    }
}

impl FromStr for Status {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        [
            Self::Pending,
            Self::Approved,
            Self::ApprovedReduced,
            Self::Rejected,
            Self::Expired,
            Self::Cancelled,
        ]
        .into_iter()
        .find(|status| status.as_str() == s)
        .ok_or(())
    }
}

/// An Approval Request is only ever for a buy: entries are long-only (Constitution IX).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Buy,
}

/// Why a request cannot be built from an evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    #[error("only an approved entry evaluation can become an Approval Request")]
    NotAnApprovedEntry,
    #[error("the entry lacks a figure a request freezes: {0}")]
    MissingFigure(&'static str),
}

/// What the cycle runner knows when it parks an entry.
#[derive(Debug, Clone)]
pub struct RequestDraft<'a> {
    pub instance_id: InstanceId,
    pub decision_record_id: Uuid,
    /// The approved first-pass evaluation of the entry (`<cycle_id>:0`).
    pub evaluation: &'a PolicyEvaluation,
    pub pair: Pair,
    pub interval: Interval,
    /// The approval expiry in force when the request is created.
    pub expiry: Duration,
    pub time_exit_candles: Option<u32>,
    /// The Strategist's rationale, stored unaltered.
    pub rationale: String,
    /// The Risk Manager's concerns; empty when none were raised.
    pub concerns: Vec<String>,
    /// The Instance's capital, for `max_loss_pct_capital`.
    pub capital: Decimal,
    pub threshold: AutonomyThreshold,
    pub created_at: OffsetDateTime,
}

/// One entry waiting for the Operator. Every figure is frozen when the request is created; a
/// later threshold change never touches it (FR-006, FR-009).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequest {
    pub request_id: RequestId,
    pub instance_id: InstanceId,
    pub cycle_id: Uuid,
    pub decision_record_id: Uuid,
    /// `<cycle_id>:0`.
    pub first_evaluation_id: String,
    pub pair: Pair,
    pub side: Side,
    pub method: OrderMethod,
    #[serde(with = "crate::policy::input::decimal")]
    pub quantity: Decimal,
    #[serde(with = "crate::policy::input::decimal")]
    pub reference_price: Decimal,
    #[serde(with = "crate::policy::input::decimal")]
    pub tolerance: Decimal,
    #[serde(with = "crate::policy::input::decimal")]
    pub stop_price: Decimal,
    #[serde(with = "crate::policy::input::decimal_opt")]
    pub target_price: Option<Decimal>,
    pub time_exit_candles: Option<u32>,
    #[serde(with = "crate::policy::input::decimal")]
    pub order_value: Decimal,
    /// `reference × (1 + tolerance)`: the dearest price the entry may fill at (006 FR-006).
    #[serde(with = "crate::policy::input::decimal")]
    pub entry_bound: Decimal,
    #[serde(with = "crate::policy::input::decimal")]
    pub max_loss_quote: Decimal,
    #[serde(with = "crate::policy::input::decimal")]
    pub max_loss_pct_capital: Decimal,
    #[serde(with = "crate::policy::input::decimal_opt")]
    pub reward_to_risk: Option<Decimal>,
    pub rationale: String,
    pub concerns: Vec<String>,
    pub threshold_at_creation: AutonomyThreshold,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

impl ApprovalRequest {
    /// Freeze `draft` into a request. The id is drawn from `ids`; the figures are the Policy
    /// Engine's own (never an agent's); `expires_at` follows [`expires_at`].
    pub fn create(draft: RequestDraft<'_>, ids: &dyn IdGenerator) -> Result<Self, RequestError> {
        let evaluation = draft.evaluation;
        let action = &evaluation.action;
        if evaluation.verdict != Verdict::Approved || action.action_type != ActionType::Entry {
            return Err(RequestError::NotAnApprovedEntry);
        }
        let figures = action
            .proposal_figures
            .as_ref()
            .ok_or(RequestError::MissingFigure("proposal figures"))?;
        let quantity = action
            .quantity
            .ok_or(RequestError::MissingFigure("quantity"))?;
        let reference = action
            .reference_price
            .ok_or(RequestError::MissingFigure("reference price"))?;
        let tolerance = action
            .tolerance
            .ok_or(RequestError::MissingFigure("tolerance"))?;
        let stop = action
            .stop_price
            .ok_or(RequestError::MissingFigure("stop price"))?;
        let method = action.method.ok_or(RequestError::MissingFigure("method"))?;
        let max_loss_pct_capital = if draft.capital.is_zero() {
            Decimal::ZERO
        } else {
            (figures.max_loss / draft.capital * Decimal::ONE_HUNDRED).round_dp(2)
        };
        Ok(Self {
            request_id: RequestId::generate(ids),
            instance_id: draft.instance_id,
            cycle_id: evaluation.cycle_id,
            decision_record_id: draft.decision_record_id,
            first_evaluation_id: evaluation.evaluation_id.clone(),
            pair: draft.pair,
            side: Side::Buy,
            method,
            quantity,
            reference_price: reference,
            tolerance,
            stop_price: stop,
            target_price: action.target_price,
            time_exit_candles: draft.time_exit_candles,
            order_value: figures.order_value,
            entry_bound: reference * (Decimal::ONE + tolerance),
            max_loss_quote: figures.max_loss,
            max_loss_pct_capital,
            reward_to_risk: figures.reward_to_risk,
            rationale: draft.rationale,
            concerns: draft.concerns,
            threshold_at_creation: draft.threshold,
            created_at: draft.created_at,
            expires_at: expires_at(draft.created_at, draft.interval, draft.expiry),
        })
    }

    /// The rationale as the panel shows it: its first [`RATIONALE_SENTENCES`] sentences, and
    /// whether any was cut. The stored rationale is not altered.
    pub fn rationale_short(&self) -> (String, bool) {
        truncate_sentences(&self.rationale, RATIONALE_SENTENCES)
    }
}

/// `min(next candle close after created_at, created_at + expiry in force)` (FR-021).
pub fn expires_at(
    created_at: OffsetDateTime,
    interval: Interval,
    expiry: Duration,
) -> OffsetDateTime {
    interval
        .next_close_after(created_at)
        .min(created_at + expiry)
}

/// The first `max` sentences of `text` (a sentence ends at `.`, `!` or `?` followed by whitespace
/// or the end of the text) and whether more text was left out.
pub fn truncate_sentences(text: &str, max: usize) -> (String, bool) {
    let mut count = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let ends = matches!(c, '.' | '!' | '?')
            && chars.peek().is_none_or(|(_, next)| next.is_whitespace());
        if ends {
            count += 1;
            if count == max {
                let end = i + c.len_utf8();
                let rest = &text[end..];
                return (text[..end].trim().to_owned(), !rest.trim().is_empty());
            }
        }
    }
    (text.trim().to_owned(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SequenceIdGenerator;
    use crate::policy::ResultKind;
    use crate::policy::input::{Action, Phase, ProposalFigures};
    use crate::policy::rules::RuleId;
    use std::collections::BTreeMap;
    use time::macros::datetime;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    #[test]
    fn expiry_is_the_next_close_when_it_is_sooner_than_thirty_minutes() {
        assert_eq!(
            expires_at(
                datetime!(2026-12-27 10:15:20 UTC),
                Interval::M15,
                EXPIRY_CAP
            ),
            datetime!(2026-12-27 10:30:00 UTC)
        );
        assert_eq!(
            expires_at(datetime!(2026-12-27 10:00:05 UTC), Interval::M5, EXPIRY_CAP),
            datetime!(2026-12-27 10:05:00 UTC)
        );
    }

    #[test]
    fn the_expiry_in_force_shortens_the_request() {
        let ten = Duration::minutes(10);
        assert_eq!(
            expires_at(datetime!(2026-12-27 10:15:20 UTC), Interval::H1, ten),
            datetime!(2026-12-27 10:25:20 UTC)
        );
        // The next close still wins when it comes sooner than the expiry.
        assert_eq!(
            expires_at(datetime!(2026-12-27 10:55:00 UTC), Interval::H1, ten),
            datetime!(2026-12-27 11:00:00 UTC)
        );
        // An expiry longer than the 30 minutes of 009 is honoured up to the interval.
        assert_eq!(
            expires_at(
                datetime!(2026-12-27 10:00:05 UTC),
                Interval::H1,
                Duration::minutes(45)
            ),
            datetime!(2026-12-27 10:45:05 UTC)
        );
    }

    #[test]
    fn expiry_is_capped_at_thirty_minutes_on_a_long_interval() {
        assert_eq!(
            expires_at(datetime!(2026-12-27 08:00:20 UTC), Interval::H4, EXPIRY_CAP),
            datetime!(2026-12-27 08:30:20 UTC)
        );
        assert_eq!(
            expires_at(datetime!(2026-12-27 10:00:00 UTC), Interval::H1, EXPIRY_CAP),
            datetime!(2026-12-27 10:30:00 UTC)
        );
        assert_eq!(
            expires_at(datetime!(2026-12-27 10:29:59 UTC), Interval::D1, EXPIRY_CAP),
            datetime!(2026-12-27 10:59:59 UTC)
        );
    }

    #[test]
    fn a_rationale_is_cut_after_three_sentences() {
        let text = "One. Two! Three? Four. Five.";
        assert_eq!(
            truncate_sentences(text, RATIONALE_SENTENCES),
            ("One. Two! Three?".to_owned(), true)
        );
        assert_eq!(
            truncate_sentences("One. Two.", 3),
            ("One. Two.".to_owned(), false)
        );
        assert_eq!(
            truncate_sentences("One. Two. Three.", 3),
            ("One. Two. Three.".to_owned(), false)
        );
        assert_eq!(
            truncate_sentences("One. Two. Three.   ", 3),
            ("One. Two. Three.".to_owned(), false)
        );
    }

    #[test]
    fn a_sentence_ends_only_before_whitespace_or_the_end() {
        // Decimals and abbreviations without a following space do not split.
        assert_eq!(
            truncate_sentences(
                "RSI is 31.5 and falling. MACD turned.v2 ok. Third. Fourth.",
                3
            ),
            (
                "RSI is 31.5 and falling. MACD turned.v2 ok. Third.".to_owned(),
                true
            )
        );
        assert_eq!(
            truncate_sentences("Wait... what?! Yes. No. Maybe.", 3),
            ("Wait... what?! Yes.".to_owned(), true)
        );
        assert_eq!(
            truncate_sentences("no punctuation at all", 3),
            ("no punctuation at all".to_owned(), false)
        );
        assert_eq!(truncate_sentences("", 3), (String::new(), false));
    }

    fn evaluation(verdict: Verdict, with_figures: bool) -> PolicyEvaluation {
        let cycle = Uuid::from_u128(7);
        let figures = ProposalFigures {
            per_unit_risk: dec("0.5"),
            max_loss: dec("3.00"),
            order_value: dec("120.00"),
            reward_to_risk: Some(dec("2.40")),
            quantity: dec("6"),
        };
        PolicyEvaluation {
            evaluation_id: format!("{cycle}:0"),
            cycle_id: cycle,
            phase: Phase::Initial,
            action: Action {
                action_type: ActionType::Entry,
                method: Some(OrderMethod::Limit),
                reference_price: Some(dec("20.00")),
                stop_price: Some(dec("19.50")),
                target_price: Some(dec("21.20")),
                tolerance: Some(dec("0.003")),
                quantity: Some(dec("6")),
                proposal_figures: with_figures.then_some(figures),
            },
            action_digest: "d".to_owned(),
            action_class: crate::policy::input::ActionClass::Entry,
            verdict,
            results: vec![crate::policy::RuleResult {
                rule: RuleId::ActionTypeKnown,
                result: if verdict == Verdict::Approved {
                    ResultKind::Pass
                } else {
                    ResultKind::Fail
                },
                measured: BTreeMap::new(),
                limit: String::new(),
                unavailable: None,
                note: None,
                explanation: String::new(),
            }],
            limits: BTreeMap::new(),
            note: None,
            evaluated_at: datetime!(2026-12-27 10:15:20 UTC),
        }
    }

    fn draft(evaluation: &PolicyEvaluation) -> RequestDraft<'_> {
        let ids = SequenceIdGenerator::new();
        RequestDraft {
            instance_id: ids.next_id(),
            decision_record_id: Uuid::from_u128(9),
            evaluation,
            pair: "BTC/USDT".parse().unwrap(),
            interval: Interval::M15,
            expiry: crate::approval::request::EXPIRY_CAP,
            time_exit_candles: Some(12),
            rationale: "Momentum is turning. Volume confirms. Stop is tight. Target is near."
                .to_owned(),
            concerns: vec![],
            capital: dec("1000"),
            threshold: AutonomyThreshold::Limit(dec("50")),
            created_at: datetime!(2026-12-27 10:15:20 UTC),
        }
    }

    #[test]
    fn a_request_freezes_the_figures_of_the_first_pass() {
        let ids = SequenceIdGenerator::new();
        let evaluation = evaluation(Verdict::Approved, true);
        let request = ApprovalRequest::create(draft(&evaluation), &ids).unwrap();
        assert_eq!(request.side, Side::Buy);
        assert_eq!(request.cycle_id, Uuid::from_u128(7));
        assert_eq!(
            request.first_evaluation_id,
            format!("{}:0", Uuid::from_u128(7))
        );
        assert_eq!(request.quantity, dec("6"));
        assert_eq!(request.order_value, dec("120.00"));
        assert_eq!(request.entry_bound, dec("20.06"));
        assert_eq!(request.max_loss_quote, dec("3.00"));
        assert_eq!(request.max_loss_pct_capital, dec("0.30"));
        assert_eq!(request.reward_to_risk, Some(dec("2.40")));
        assert_eq!(
            request.threshold_at_creation,
            AutonomyThreshold::Limit(dec("50"))
        );
        assert_eq!(request.expires_at, datetime!(2026-12-27 10:30:00 UTC));
        assert_eq!(request.request_id.to_string().len(), 36);
    }

    #[test]
    fn the_request_id_comes_from_the_injected_generator() {
        let evaluation = evaluation(Verdict::Approved, true);
        let a = ApprovalRequest::create(draft(&evaluation), &SequenceIdGenerator::new()).unwrap();
        let b = ApprovalRequest::create(draft(&evaluation), &SequenceIdGenerator::new()).unwrap();
        assert_eq!(a.request_id, b.request_id);
        let ids = SequenceIdGenerator::new();
        let c = ApprovalRequest::create(draft(&evaluation), &ids).unwrap();
        let d = ApprovalRequest::create(draft(&evaluation), &ids).unwrap();
        assert_ne!(c.request_id, d.request_id);
    }

    #[test]
    fn the_stored_rationale_is_unaltered_and_the_short_one_is_cut() {
        let ids = SequenceIdGenerator::new();
        let evaluation = evaluation(Verdict::Approved, true);
        let request = ApprovalRequest::create(draft(&evaluation), &ids).unwrap();
        assert_eq!(
            request.rationale,
            "Momentum is turning. Volume confirms. Stop is tight. Target is near."
        );
        assert_eq!(
            request.rationale_short(),
            (
                "Momentum is turning. Volume confirms. Stop is tight.".to_owned(),
                true
            )
        );
    }

    #[test]
    fn only_an_approved_entry_with_its_figures_becomes_a_request() {
        let ids = SequenceIdGenerator::new();
        let rejected = evaluation(Verdict::Rejected, true);
        assert_eq!(
            ApprovalRequest::create(draft(&rejected), &ids).unwrap_err(),
            RequestError::NotAnApprovedEntry
        );
        let bare = evaluation(Verdict::Approved, false);
        assert_eq!(
            ApprovalRequest::create(draft(&bare), &ids).unwrap_err(),
            RequestError::MissingFigure("proposal figures")
        );
        let mut exit = evaluation(Verdict::Approved, true);
        exit.action.action_type = ActionType::FullExit;
        assert_eq!(
            ApprovalRequest::create(draft(&exit), &ids).unwrap_err(),
            RequestError::NotAnApprovedEntry
        );
    }

    #[test]
    fn a_request_round_trips_through_json_and_its_side_is_buy() {
        let ids = SequenceIdGenerator::new();
        let evaluation = evaluation(Verdict::Approved, true);
        let request = ApprovalRequest::create(draft(&evaluation), &ids).unwrap();
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["side"], "buy");
        assert_eq!(json["expires_at"], "2026-12-27T10:30:00Z");
        let back: ApprovalRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back, request);
    }

    #[test]
    fn statuses_are_terminal_but_pending() {
        for (text, terminal) in [
            ("pending", false),
            ("approved", true),
            ("approved_reduced", true),
            ("rejected", true),
            ("expired", true),
            ("cancelled", true),
        ] {
            let status: Status = text.parse().unwrap();
            assert_eq!(status.as_str(), text);
            assert_eq!(status.is_terminal(), terminal);
            assert_eq!(
                serde_json::to_string(&status).unwrap(),
                format!("\"{text}\"")
            );
        }
        assert!("ended_without_decision".parse::<Status>().is_err());
    }

    #[test]
    fn a_request_id_parses_only_the_canonical_form() {
        let id = RequestId::generate(&SequenceIdGenerator::new());
        assert_eq!(id.to_string().parse::<RequestId>().unwrap(), id);
        assert!(id.to_string().to_uppercase().parse::<RequestId>().is_err());
        assert!("nope".parse::<RequestId>().is_err());
    }
}
