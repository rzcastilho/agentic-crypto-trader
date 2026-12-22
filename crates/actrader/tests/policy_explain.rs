//! Feature 005: rule explanations and the entry-vs-reducing missing-input mapping (FR-005, FR-011,
//! research P5; data-model.md `RuleResult.explanation`, `.limit`, `.note`).

use actrader::policy::ResultKind;
use actrader::policy::explain::{fail, missing_input, pass, unavailable_text};
use actrader::policy::input::ActionClass;
use actrader::policy::rules::RuleId;

fn measured() -> Vec<(&'static str, String)> {
    vec![
        ("stop_distance_atr", "0.3".to_owned()),
        ("atr14", "1".to_owned()),
    ]
}

#[test]
fn a_failing_explanation_names_the_rule_the_measured_value_and_the_bound() {
    let r = fail(
        RuleId::StopDistance,
        &measured(),
        "0.5–4",
        "stop distance is 0.3× ATR14",
    );
    assert_eq!(r.rule, RuleId::StopDistance);
    assert_eq!(r.result, ResultKind::Fail);
    assert_eq!(r.limit, "0.5–4");
    assert_eq!(r.unavailable, None);
    assert_eq!(r.note, None);
    for needle in ["stop-distance", "failed", "0.3", "0.5–4"] {
        assert!(
            r.explanation.contains(needle),
            "{needle} in {}",
            r.explanation
        );
    }
}

#[test]
fn a_passing_explanation_names_the_same_things() {
    let r = pass(
        RuleId::Spread,
        &[("spread_pct", "0.1".to_owned())],
        "≤ 0.2%",
        "spread is 0.1%",
    );
    assert_eq!(r.result, ResultKind::Pass);
    for needle in ["spread", "passed", "0.1", "≤ 0.2%"] {
        assert!(
            r.explanation.contains(needle),
            "{needle} in {}",
            r.explanation
        );
    }
}

#[test]
fn measured_values_are_kept_by_name_and_sorted() {
    let r = pass(
        RuleId::StopDistance,
        &measured(),
        "0.5–4",
        "inside the band",
    );
    let names: Vec<&str> = r.measured.keys().map(String::as_str).collect();
    assert_eq!(names, ["atr14", "stop_distance_atr"]);
    assert_eq!(r.measured["stop_distance_atr"], "0.3");
}

#[test]
fn a_missing_input_fails_an_entry() {
    let r = missing_input(
        RuleId::Liquidity,
        ActionClass::Entry,
        "fewer than 20 closed candles",
        "≤ 1%",
    );
    assert_eq!(r.result, ResultKind::Fail);
    assert_eq!(
        r.unavailable.as_deref(),
        Some("input unavailable: fewer than 20 closed candles")
    );
    assert!(r.measured.is_empty());
    assert_eq!(r.limit, "≤ 1%");
    assert!(r.explanation.contains("liquidity"), "{}", r.explanation);
    assert!(r.explanation.contains("≤ 1%"), "{}", r.explanation);
    assert!(
        r.explanation.contains("input unavailable"),
        "{}",
        r.explanation
    );
}

#[test]
fn a_missing_input_passes_a_reducing_action() {
    let r = missing_input(
        RuleId::StopBelowBid,
        ActionClass::Reducing,
        "best bid",
        "below the best bid",
    );
    assert_eq!(r.result, ResultKind::Pass);
    assert_eq!(
        r.unavailable.as_deref(),
        Some("input unavailable: best bid")
    );
    assert!(r.measured.is_empty());
    assert!(
        r.explanation.contains("stop-below-bid"),
        "{}",
        r.explanation
    );
}

#[test]
fn the_unavailable_text_has_one_fixed_shape() {
    assert_eq!(unavailable_text("ATR14"), "input unavailable: ATR14");
}

#[test]
fn explanations_are_deterministic() {
    let a = fail(RuleId::StopDistance, &measured(), "0.5–4", "too tight");
    let b = fail(RuleId::StopDistance, &measured(), "0.5–4", "too tight");
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
}
