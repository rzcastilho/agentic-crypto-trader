//! Plain-language rule explanations and the missing-input mapping for entry and reducing actions.
//!
//! Pure: text is built from the rule id, the measured value and the bound, with no time source,
//! file or network access.

use std::collections::BTreeMap;

use super::input::ActionClass;
use super::rules::RuleId;
use super::{ResultKind, RuleResult};

/// What clears a daily-loss halt, in plain language.
pub const RESUME_DAILY_RESET: &str = "automatic at the daily reset, 00:00 universal time";

/// What clears a drawdown halt, in plain language.
pub const RESUME_OPERATOR: &str = "Operator resume with acknowledgement";

/// What the guardrails do not cover, shown verbatim by `actrader risk` (FR-034).
pub const NOT_COVERED: [&str; 3] = [
    "A stop does not guarantee the exit price; a gap through the stop can cause a larger loss than planned.",
    "Limits do not make a losing strategy profitable; a strategy can lose steadily inside every limit until a drawdown halt.",
    "The exchange itself is a risk the product cannot limit.",
];

/// The `unavailable` text for a missing input: `input unavailable: <what>`.
pub fn unavailable_text(what: &str) -> String {
    format!("input unavailable: {what}")
}

fn measured_map(measured: &[(&str, String)]) -> BTreeMap<String, String> {
    measured
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect()
}

/// `a 1, b 2`, in the sorted order of the map, for the explanation text.
fn measured_text(measured: &BTreeMap<String, String>) -> String {
    measured
        .iter()
        .map(|(name, value)| format!("{name} {value}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn build(
    rule: RuleId,
    result: ResultKind,
    measured: BTreeMap<String, String>,
    limit: &str,
    detail: &str,
) -> RuleResult {
    let word = match result {
        ResultKind::Pass => "passed",
        ResultKind::Fail => "failed",
    };
    let explanation = if measured.is_empty() {
        format!("{} {word}: {detail}; bound {limit}.", rule.as_str())
    } else {
        format!(
            "{} {word}: {detail}; measured {}; bound {limit}.",
            rule.as_str(),
            measured_text(&measured)
        )
    };
    RuleResult {
        rule,
        result,
        measured,
        limit: limit.to_owned(),
        unavailable: None,
        note: None,
        explanation,
    }
}

/// A passing result. `detail` is the plain-language sentence; the explanation adds the rule id, the
/// measured values and the bound (FR-011).
pub fn pass(rule: RuleId, measured: &[(&str, String)], limit: &str, detail: &str) -> RuleResult {
    build(
        rule,
        ResultKind::Pass,
        measured_map(measured),
        limit,
        detail,
    )
}

/// A failing result, explained the same way.
pub fn fail(rule: RuleId, measured: &[(&str, String)], limit: &str, detail: &str) -> RuleResult {
    build(
        rule,
        ResultKind::Fail,
        measured_map(measured),
        limit,
        detail,
    )
}

/// The result for a rule whose input is missing: a failure for an entry, a pass for a reducing
/// action (missing data never blocks an exit), with `unavailable = "input unavailable: <what>"`
/// and nothing measured (FR-005, FR-011).
pub fn missing_input(rule: RuleId, class: ActionClass, what: &str, limit: &str) -> RuleResult {
    let (result, consequence) = match class {
        ActionClass::Entry => (ResultKind::Fail, "entries fail when data is missing"),
        ActionClass::Reducing => (ResultKind::Pass, "exits are not blocked by missing data"),
    };
    let unavailable = unavailable_text(what);
    let mut built = build(
        rule,
        result,
        BTreeMap::new(),
        limit,
        &format!("{unavailable}, {consequence}"),
    );
    built.unavailable = Some(unavailable);
    built
}
