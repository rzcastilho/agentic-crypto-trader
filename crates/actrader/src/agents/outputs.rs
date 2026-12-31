//! Typed agent outputs and their structural validation (contracts/agent-outputs.md).
//!
//! The system is the authority, not the schema sent to the model: every raw tool input is parsed
//! into these `deny_unknown_fields` types and then checked here. A failure is a list of
//! `path: problem` lines, which is exactly what the single validation retry gives back.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::roles::{Confidence, EntryMethod, EvidenceItem, PositionActionKind, VerdictKind, View};
use super::strategy_profiles::{StrategyProfile, Style};
use crate::audit::record::Side;

/// Longest reasoning stored in a record, in characters (spec Edge Cases).
pub const MAX_REASONING_CHARS: usize = 8_000;
const MAX_INVALIDATION_CHARS: usize = 1_000;
const MAX_EVIDENCE: usize = 30;
const MAX_SHORT_TEXT: usize = 200;
const MAX_REASON_TEXT: usize = 500;
/// Largest tolerance a proposal may allow: 5%.
const MAX_TOLERANCE: &str = "0.05";
const MAX_TIME_EXIT_CANDLES: u32 = 200;

/// `reasoning` cut to [`MAX_REASONING_CHARS`] with a marker, and how many characters were cut.
/// Only the free text is ever truncated; the structured part of an output never is.
pub fn truncate_reasoning(text: &str) -> (String, u64) {
    let total = text.chars().count();
    if total <= MAX_REASONING_CHARS {
        return (text.to_owned(), 0);
    }
    let cut = total - MAX_REASONING_CHARS;
    let mut kept: String = text.chars().take(MAX_REASONING_CHARS).collect();
    kept.push_str(&format!("…[truncated {cut} chars]"));
    (kept, u64::try_from(cut).unwrap_or(u64::MAX))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LevelKind {
    Support,
    Resistance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyLevel {
    pub kind: LevelKind,
    pub price: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketAnalysis {
    pub view: View,
    pub confidence: Confidence,
    pub trend: String,
    pub momentum: String,
    pub volatility_regime: String,
    pub key_levels: Vec<KeyLevel>,
    pub invalidation: String,
    pub evidence: Vec<EvidenceItem>,
    pub reasoning: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Horizon {
    Hours,
    Days,
    Weeks,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsEvent {
    pub headline_ref: u32,
    pub direction: View,
    pub horizon: Horizon,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsAnalysis {
    pub view: View,
    pub confidence: Confidence,
    pub events: Vec<NewsEvent>,
    pub source_reliability: String,
    pub invalidation: String,
    pub evidence: Vec<EvidenceItem>,
    pub reasoning: String,
}

/// What the Strategist proposes. Prices only: the system sizes the quantity (FR-017).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TradeProposalInput {
    pub side: Side,
    pub entry_method: EntryMethod,
    pub reference_price: String,
    pub tolerance: String,
    pub stop_price: String,
    pub target_price: Option<String>,
    pub time_exit_candles: Option<u32>,
    pub confidence: Confidence,
    pub rationale: String,
    pub evidence: Vec<EvidenceItem>,
    pub requested_quantity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionActionInput {
    pub kind: PositionActionKind,
    pub new_stop: Option<String>,
    pub quantity: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    NoAction,
    Entry,
    PositionAction,
}

/// The Strategist's tool input as received; [`StrategistOutput::decision`] is its validated form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategistOutput {
    pub decision: DecisionKind,
    pub reason: Option<String>,
    pub proposal: Option<TradeProposalInput>,
    pub action: Option<PositionActionInput>,
    /// The style the discretionary profile chose; absent under every other profile (R10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_style: Option<Style>,
    pub invalidation: String,
    pub reasoning: String,
}

/// Exactly one of the three things a Strategist may decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrategistDecision {
    NoAction { reason: String },
    Entry(Box<TradeProposalInput>),
    PositionAction(PositionActionInput),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskOutput {
    pub verdict: VerdictKind,
    pub quantity: Option<String>,
    pub reasons: Vec<String>,
    pub concerns: Vec<String>,
    pub invalidation: String,
    pub reasoning: String,
}

/// Parse `raw` strictly into `T`; the error is one `path: problem` line.
fn parse<T: serde::de::DeserializeOwned>(raw: &Value) -> Result<T, String> {
    serde_json::from_value(raw.clone()).map_err(|e| format!("output: {e}"))
}

/// Accumulates `path: problem` lines.
#[derive(Default)]
struct Problems(Vec<String>);

impl Problems {
    fn add(&mut self, path: &str, problem: impl std::fmt::Display) {
        self.0.push(format!("{path}: {problem}"));
    }

    fn finish(self) -> Result<(), String> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(self.0.join("\n"))
        }
    }

    fn decimal(&mut self, path: &str, text: &str) -> Option<Decimal> {
        match decimal(text) {
            Ok(value) => Some(value),
            Err(problem) => {
                self.add(path, problem);
                None
            }
        }
    }

    fn text(&mut self, path: &str, text: &str, max: usize) {
        if text.trim().is_empty() {
            self.add(path, "must not be empty");
        } else if text.chars().count() > max {
            self.add(path, format!("is at most {max} characters"));
        }
    }

    fn evidence(&mut self, items: &[EvidenceItem]) {
        if items.len() > MAX_EVIDENCE {
            self.add("evidence", format!("at most {MAX_EVIDENCE} items"));
        }
        for (i, item) in items.iter().enumerate() {
            if item.key.trim().is_empty() {
                self.add(&format!("evidence[{i}].key"), "must not be empty");
            }
            if let Err(problem) = evidence_decimal(&item.value) {
                self.add(&format!("evidence[{i}].value"), problem);
            }
        }
    }
}

/// A decimal string `^[0-9]+(\.[0-9]+)?$`; JSON numbers never reach here (they fail the parse).
pub fn decimal(text: &str) -> Result<Decimal, String> {
    let (whole, fraction) = text
        .split_once('.')
        .map_or((text, None), |(w, f)| (w, Some(f)));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || fraction.is_some_and(|f| !digits(f)) {
        return Err(format!("\"{text}\" is not a decimal string like \"12.5\""));
    }
    text.parse::<Decimal>()
        .map_err(|_| format!("\"{text}\" is out of range"))
}

/// A cited figure: a decimal string that may be negative, as an indicator such as MACD can be.
fn evidence_decimal(text: &str) -> Result<Decimal, String> {
    match text.strip_prefix('-') {
        Some(magnitude) => decimal(magnitude).map(|value| -value),
        None => decimal(text),
    }
    .map_err(|_| format!("\"{text}\" is not a decimal string like \"12.5\" or \"-0.5\""))
}

impl MarketAnalysis {
    pub fn parse(raw: &Value) -> Result<Self, String> {
        let out: Self = parse(raw)?;
        let mut p = Problems::default();
        if out.view == View::NoData {
            p.add("view", "no_data is for the news analyst only");
        }
        p.text("trend", &out.trend, MAX_SHORT_TEXT);
        p.text("momentum", &out.momentum, MAX_SHORT_TEXT);
        p.text("volatility_regime", &out.volatility_regime, MAX_SHORT_TEXT);
        if out.key_levels.len() > 10 {
            p.add("key_levels", "at most 10 items");
        }
        for (i, level) in out.key_levels.iter().enumerate() {
            p.decimal(&format!("key_levels[{i}].price"), &level.price);
        }
        p.text("invalidation", &out.invalidation, MAX_INVALIDATION_CHARS);
        p.evidence(&out.evidence);
        p.finish().map(|()| out)
    }
}

impl NewsAnalysis {
    /// Parse without knowing how many announcements the snapshot held.
    pub fn parse(raw: &Value) -> Result<Self, String> {
        Self::parse_for(raw, usize::MAX)
    }

    /// Parse where every `headline_ref` must index one of the `items` announcements shown.
    pub fn parse_for(raw: &Value, items: usize) -> Result<Self, String> {
        let out: Self = parse(raw)?;
        let mut p = Problems::default();
        for (i, event) in out.events.iter().enumerate() {
            if usize::try_from(event.headline_ref).map_or(true, |r| r >= items) {
                p.add(
                    &format!("events[{i}].headline_ref"),
                    format!("must index news.items ({items} shown)"),
                );
            }
        }
        if out.view == View::NoData && (out.confidence != Confidence::Low || !out.events.is_empty())
        {
            p.add("view", "no_data needs confidence low and no events");
        }
        if out.events.len() > 20 {
            p.add("events", "at most 20 items");
        }
        if out.events.iter().any(|e| e.direction == View::NoData) {
            p.add(
                "events",
                "an event direction is bullish, bearish or neutral",
            );
        }
        if out.source_reliability.chars().count() > MAX_SHORT_TEXT {
            p.add(
                "source_reliability",
                format!("is at most {MAX_SHORT_TEXT} characters"),
            );
        }
        p.text("invalidation", &out.invalidation, MAX_INVALIDATION_CHARS);
        p.evidence(&out.evidence);
        p.finish().map(|()| out)
    }
}

impl TradeProposalInput {
    fn validate(&self, p: &mut Problems) {
        let reference = p.decimal("proposal.reference_price", &self.reference_price);
        let stop = p.decimal("proposal.stop_price", &self.stop_price);
        if let Some(tolerance) = p.decimal("proposal.tolerance", &self.tolerance)
            && (tolerance <= Decimal::ZERO || tolerance > MAX_TOLERANCE.parse().unwrap_or_default())
        {
            p.add(
                "proposal.tolerance",
                format!("must be above 0 and at most {MAX_TOLERANCE}"),
            );
        }
        if let (Some(reference), Some(stop)) = (reference, stop)
            && !(Decimal::ZERO < stop && stop < reference)
        {
            p.add(
                "proposal.stop_price",
                "must be above 0 and below the reference price",
            );
        }
        if let Some(target) = &self.target_price
            && let (Some(target), Some(reference)) =
                (p.decimal("proposal.target_price", target), reference)
            && target <= reference
        {
            p.add("proposal.target_price", "must be above the reference price");
        }
        if self.target_price.is_none() && self.time_exit_candles.is_none() {
            p.add("proposal", "needs a target_price or time_exit_candles");
        }
        if let Some(candles) = self.time_exit_candles
            && !(1..=MAX_TIME_EXIT_CANDLES).contains(&candles)
        {
            p.add(
                "proposal.time_exit_candles",
                format!("must be 1 to {MAX_TIME_EXIT_CANDLES}"),
            );
        }
        if let Some(quantity) = &self.requested_quantity
            && let Some(q) = p.decimal("proposal.requested_quantity", quantity)
            && q <= Decimal::ZERO
        {
            p.add("proposal.requested_quantity", "must be above 0");
        }
        p.text("proposal.rationale", &self.rationale, usize::MAX);
        p.evidence(&self.evidence);
    }
}

impl StrategistOutput {
    /// Parse an answer given under a fixed profile: it carries no `chosen_style`.
    pub fn parse(raw: &Value) -> Result<Self, String> {
        Self::parse_for(raw, StrategyProfile::default())
    }

    /// Parse an answer given under `profile`: `chosen_style` is required and valid under the
    /// discretionary profile, and absent under every other (R10).
    pub fn parse_for(raw: &Value, profile: StrategyProfile) -> Result<Self, String> {
        let out: Self = parse(raw)?;
        let mut p = Problems::default();
        match (profile, out.chosen_style) {
            (StrategyProfile::Discretionary, None) => p.add(
                "chosen_style",
                "is required under the discretionary profile: trend_following, mean_reversion or breakout",
            ),
            (StrategyProfile::Discretionary, Some(_)) | (_, None) => {}
            (_, Some(_)) => p.add(
                "chosen_style",
                format!("is allowed only under the discretionary profile, not {profile}"),
            ),
        }
        p.text("invalidation", &out.invalidation, MAX_INVALIDATION_CHARS);
        match (out.decision, &out.proposal, &out.action) {
            (DecisionKind::NoAction, None, None) => {
                p.text(
                    "reason",
                    out.reason.as_deref().unwrap_or(""),
                    MAX_REASON_TEXT,
                );
            }
            (DecisionKind::Entry, Some(proposal), None) => proposal.validate(&mut p),
            (DecisionKind::PositionAction, None, Some(action)) => {
                for (path, value) in [
                    ("action.new_stop", &action.new_stop),
                    ("action.quantity", &action.quantity),
                ] {
                    if let Some(text) = value {
                        p.decimal(path, text);
                    }
                }
            }
            _ => p.add(
                "decision",
                "carries exactly the part that belongs to it: reason, proposal or action",
            ),
        }
        p.finish().map(|()| out)
    }

    /// The validated decision. Only call on a value returned by [`Self::parse`].
    pub fn decision(&self) -> StrategistDecision {
        match (self.decision, &self.proposal, &self.action) {
            (DecisionKind::Entry, Some(proposal), _) => {
                StrategistDecision::Entry(Box::new(proposal.clone()))
            }
            (DecisionKind::PositionAction, _, Some(action)) => {
                StrategistDecision::PositionAction(action.clone())
            }
            _ => StrategistDecision::NoAction {
                reason: self.reason.clone().unwrap_or_default(),
            },
        }
    }
}

impl RiskOutput {
    /// Parse a verdict on a proposal sized at `proposed` units: a `reduce` must name a quantity
    /// above 0 and below `proposed` (the Risk Manager can only shrink the position, FR-019).
    pub fn parse_for(raw: &Value, proposed: Decimal) -> Result<Self, String> {
        let out = Self::parse(raw)?;
        if let Some(quantity) = out.quantity.as_deref().and_then(|q| decimal(q).ok())
            && quantity >= proposed
        {
            return Err(format!(
                "quantity: must be below the proposed quantity {proposed}"
            ));
        }
        Ok(out)
    }

    pub fn parse(raw: &Value) -> Result<Self, String> {
        let out: Self = parse(raw)?;
        let mut p = Problems::default();
        if out.reasons.is_empty() || out.reasons.iter().any(|r| r.trim().is_empty()) {
            p.add("reasons", "needs at least one non-empty reason");
        }
        match (out.verdict, &out.quantity) {
            (VerdictKind::Reduce, Some(q)) => {
                if let Some(q) = p.decimal("quantity", q)
                    && q <= Decimal::ZERO
                {
                    p.add("quantity", "must be above 0");
                }
            }
            (VerdictKind::Reduce, None) => p.add("quantity", "is required for a reduce"),
            (_, Some(_)) => p.add("quantity", "is allowed only for a reduce"),
            (_, None) => {}
        }
        p.text("invalidation", &out.invalidation, MAX_INVALIDATION_CHARS);
        p.finish().map(|()| out)
    }
}

/// What every output says about itself, for the Agent Report.
pub trait Output: Serialize {
    fn reasoning(&self) -> &str;
    fn confidence(&self) -> Option<Confidence>;
    fn invalidation(&self) -> &str;
    /// The structured numeric citations the system compares with the snapshot (FR-025).
    fn evidence(&self) -> &[EvidenceItem];
}

macro_rules! output {
    ($ty:ty, $confidence:expr, $evidence:expr) => {
        impl Output for $ty {
            fn reasoning(&self) -> &str {
                &self.reasoning
            }
            fn confidence(&self) -> Option<Confidence> {
                let f: fn(&Self) -> Option<Confidence> = $confidence;
                f(self)
            }
            fn invalidation(&self) -> &str {
                &self.invalidation
            }
            fn evidence(&self) -> &[EvidenceItem] {
                let f: fn(&Self) -> &[EvidenceItem] = $evidence;
                f(self)
            }
        }
    };
}

output!(MarketAnalysis, |o| Some(o.confidence), |o| &o.evidence);
output!(NewsAnalysis, |o| Some(o.confidence), |o| &o.evidence);
output!(
    StrategistOutput,
    |o| o.proposal.as_ref().map(|p| p.confidence),
    |o| o.proposal.as_ref().map_or(&[], |p| &p.evidence)
);
output!(RiskOutput, |_| None, |_| &[]);

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn market() -> Value {
        json!({"view":"bullish","confidence":"medium","trend":"up","momentum":"rising",
               "volatility_regime":"normal","key_levels":[{"kind":"support","price":"99.5"}],
               "invalidation":"close below 99.5","evidence":[{"key":"book.best_ask","value":"100.12"}],
               "reasoning":"r"})
    }

    #[test]
    fn a_well_formed_market_analysis_parses() {
        assert_eq!(
            MarketAnalysis::parse(&market()).unwrap().view,
            View::Bullish
        );
    }

    #[test]
    fn unknown_fields_numbers_and_no_data_fail() {
        let mut raw = market();
        raw["extra"] = json!(1);
        assert!(MarketAnalysis::parse(&raw).is_err());
        let mut raw = market();
        raw["evidence"][0]["value"] = json!(100.12);
        assert!(MarketAnalysis::parse(&raw).is_err());
        let mut raw = market();
        raw["view"] = json!("no_data");
        assert!(MarketAnalysis::parse(&raw).unwrap_err().contains("view:"));
    }

    #[test]
    fn evidence_may_be_negative_but_prices_and_quantities_may_not() {
        let mut raw = market();
        raw["evidence"][0] = json!({"key":"4h.macd_histogram","value":"-0.00000001"});
        assert!(MarketAnalysis::parse(&raw).is_ok());
        for bad in ["-", "--1", "+1", "-.5", "- 1", "-1e3"] {
            raw["evidence"][0]["value"] = json!(bad);
            let error = MarketAnalysis::parse(&raw).unwrap_err();
            assert!(error.contains("evidence[0].value"), "{bad}: {error}");
        }
        let mut raw = market();
        raw["key_levels"][0]["price"] = json!("-99.5");
        assert!(MarketAnalysis::parse(&raw).is_err());
        let mut raw = entry();
        raw["proposal"]["stop_price"] = json!("-95");
        assert!(StrategistOutput::parse(&raw).is_err());
        let mut raw = entry();
        raw["proposal"]["requested_quantity"] = json!("-1");
        assert!(StrategistOutput::parse(&raw).is_err());
    }

    #[test]
    fn long_reasoning_is_cut_with_a_marker_and_short_is_untouched() {
        let (kept, cut) = truncate_reasoning(&"x".repeat(MAX_REASONING_CHARS + 5));
        assert_eq!(cut, 5);
        assert!(kept.ends_with("…[truncated 5 chars]"));
        assert_eq!(truncate_reasoning("short"), ("short".to_owned(), 0));
    }

    fn entry() -> Value {
        json!({"decision":"entry","invalidation":"x","reasoning":"r","proposal":{
            "side":"buy","entry_method":"market","reference_price":"100.12","tolerance":"0.005",
            "stop_price":"95","target_price":"110","time_exit_candles":null,"confidence":"medium",
            "rationale":"trend","evidence":[],"requested_quantity":null},"reason":null,"action":null})
    }

    #[test]
    fn a_strategist_entry_needs_a_stop_below_the_reference_and_an_exit() {
        let ok = StrategistOutput::parse(&entry()).unwrap();
        assert!(matches!(ok.decision(), StrategistDecision::Entry(_)));
        let mut raw = entry();
        raw["proposal"]["stop_price"] = json!("101");
        assert!(
            StrategistOutput::parse(&raw)
                .unwrap_err()
                .contains("stop_price")
        );
        let mut raw = entry();
        raw["proposal"]["target_price"] = Value::Null;
        assert!(
            StrategistOutput::parse(&raw)
                .unwrap_err()
                .contains("target_price or time_exit")
        );
        let mut raw = entry();
        raw["proposal"]["side"] = json!("sell");
        assert!(StrategistOutput::parse(&raw).is_err());
    }

    #[test]
    fn a_chosen_style_is_required_under_discretionary_and_refused_under_a_fixed_profile() {
        let discretionary =
            |raw: &Value| StrategistOutput::parse_for(raw, StrategyProfile::Discretionary);
        let error = discretionary(&entry()).unwrap_err();
        assert!(error.contains("chosen_style"), "{error}");
        let mut raw = entry();
        raw["chosen_style"] = Value::Null;
        assert!(discretionary(&raw).is_err());
        raw["chosen_style"] = json!("scalping");
        assert!(discretionary(&raw).is_err());
        raw["chosen_style"] = json!("breakout");
        assert_eq!(
            discretionary(&raw).unwrap().chosen_style,
            Some(Style::Breakout)
        );
        for fixed in [
            StrategyProfile::TrendFollowing,
            StrategyProfile::MeanReversion,
            StrategyProfile::Breakout,
        ] {
            let error = StrategistOutput::parse_for(&raw, fixed).unwrap_err();
            assert!(error.contains("chosen_style"), "{fixed}: {error}");
            raw["chosen_style"] = Value::Null;
            assert!(StrategistOutput::parse_for(&raw, fixed).is_ok());
            raw["chosen_style"] = json!("breakout");
        }
    }

    #[test]
    fn a_decision_carries_exactly_its_own_part() {
        let mut raw = entry();
        raw["reason"] = json!("also");
        raw["decision"] = json!("no_action");
        assert!(StrategistOutput::parse(&raw).is_err());
        let ok = json!({"decision":"no_action","reason":"flat","invalidation":"x","reasoning":"r",
                        "proposal":null,"action":null});
        assert!(matches!(
            StrategistOutput::parse(&ok).unwrap().decision(),
            StrategistDecision::NoAction { .. }
        ));
    }

    #[test]
    fn a_risk_verdict_quantity_is_present_exactly_for_a_reduce() {
        let base = |verdict: &str, q: Value| {
            json!({"verdict":verdict,"quantity":q,"reasons":["ok"],"concerns":[],
                   "invalidation":"x","reasoning":"r"})
        };
        assert!(RiskOutput::parse(&base("approve", Value::Null)).is_ok());
        assert!(RiskOutput::parse(&base("reduce", json!("1"))).is_ok());
        assert!(RiskOutput::parse(&base("reduce", Value::Null)).is_err());
        assert!(RiskOutput::parse(&base("veto", json!("1"))).is_err());
        let mut raw = base("approve", Value::Null);
        raw["stop_price"] = json!("90");
        assert!(RiskOutput::parse(&raw).is_err());
    }

    #[test]
    fn a_reduce_must_be_below_the_proposed_quantity() {
        let reduce = |q: &str| {
            json!({"verdict":"reduce","quantity":q,"reasons":["x"],"concerns":[],
                   "invalidation":"x","reasoning":"r"})
        };
        let proposed = Decimal::from(2);
        assert!(RiskOutput::parse_for(&reduce("1.5"), proposed).is_ok());
        assert!(RiskOutput::parse_for(&reduce("2"), proposed).is_err());
        assert!(RiskOutput::parse_for(&reduce("3"), proposed).is_err());
        assert!(RiskOutput::parse_for(&reduce("0"), proposed).is_err());
    }
}
