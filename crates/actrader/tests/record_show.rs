//! US1 (004): `actrader record show` prints a Decision Record, v1 or v2, without touching the
//! trail (contracts/cli.md). Hermetic: tempdir home, fake exchange, prepared trails.

mod common;

use std::process::Output;
use std::sync::Arc;

use actrader::audit::trail::TrailWriter;
use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, SequenceIdGenerator};
use common::Home;
use common::trail::{
    TrailBuilder, V2Kind, checkpoint_path, decision_v5, prepared_instance, trail_path,
};
use serde_json::Value;
use time::macros::datetime;

/// A stopped Instance whose trail holds `v1` v1 entries followed by one v2 entry per `kinds`.
fn prepared(v1: u64, kinds: &[V2Kind]) -> (Home, String, common::trail::BuiltTrail) {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = home.command().args(["stop", &id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let scratch = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(scratch.path())
        .entries(v1)
        .v2_entries(kinds)
        .build();
    std::fs::copy(&built.trail, trail_path(&home, &id)).unwrap();
    std::fs::copy(&built.checkpoint, checkpoint_path(&home, &id)).unwrap();
    (home, id, built)
}

/// Like [`prepared`], with `v3` v3 entries after the v2 ones.
fn prepared_v3(v2: &[V2Kind], v3: &[V2Kind]) -> (Home, String, common::trail::BuiltTrail) {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = home.command().args(["stop", &id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let scratch = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(scratch.path())
        .v2_entries(v2)
        .v3_entries(v3)
        .build();
    std::fs::copy(&built.trail, trail_path(&home, &id)).unwrap();
    std::fs::copy(&built.checkpoint, checkpoint_path(&home, &id)).unwrap();
    (home, id, built)
}

fn show(home: &Home, args: &[&str]) -> Output {
    let mut command = home.command();
    command.args(["record", "show"]).args(args);
    command.env("TZ", "America/Sao_Paulo");
    command.output().unwrap()
}

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn the_latest_v2_record_is_printed_with_agents_proposal_and_pending_policy() {
    let (home, id, _) = prepared(0, &[V2Kind::Declined, V2Kind::EntryProposed]);
    let output = show(&home, &[&id]);
    assert_eq!(output.status.code(), Some(0), "{}", err(&output));
    let text = out(&output);
    assert!(text.contains("format v2)"), "{text}");
    assert!(
        text.contains(
            "Outcome:    entry proposed (pending policy check — not permitted, not executed)"
        ),
        "{text}"
    );
    assert!(text.contains("\nAgents\n"), "{text}");
    assert!(text.contains("Proposal (revision 0)"), "{text}");
    assert!(
        text.contains("Discrepancies:") && text.contains("Ignored control attempts:"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "no colour or control characters");
}

#[test]
fn json_is_one_document_with_instance_seq_format_and_record() {
    let (home, id, built) = prepared(0, &[V2Kind::EntryProposed]);
    let output = show(&home, &[&id, "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", err(&output));
    let text = out(&output);
    assert_eq!(text.lines().count(), 1, "{text}");
    let doc: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["instance_id"], id.as_str());
    assert_eq!(doc["seq"], 1);
    assert_eq!(doc["format"], 2);
    assert_eq!(doc["record"]["record_id"], built.record_ids[0].to_string());
    assert_eq!(doc["record"]["outcome"], "entry_proposed");
    assert_eq!(doc["record"]["pending_policy"], true);
}

#[test]
fn id_selects_a_record_and_a_v1_record_says_it_predates_agents() {
    let (home, id, built) = prepared(2, &[V2Kind::Declined]);
    let first = built.record_ids[0].to_string();
    let output = show(&home, &[&id, "--id", &first]);
    assert_eq!(output.status.code(), Some(0), "{}", err(&output));
    let text = out(&output);
    assert!(
        text.contains("Agents: none (recorded before agents existed)"),
        "{text}"
    );
    assert!(text.contains("format v1"), "{text}");
    assert!(
        text.contains("no agents in this version") || text.contains("no_agents_in_this_version"),
        "{text}"
    );
    let json: Value =
        serde_json::from_str(&out(&show(&home, &[&id, "--id", &first, "--json"]))).unwrap();
    assert_eq!(json["format"], 1);
    assert_eq!(json["record"]["agents_ran"], false);
}

#[test]
fn a_gated_record_shows_no_agents_and_its_reason() {
    let (home, id, _) = prepared(0, &[V2Kind::GatedNoAction]);
    let text = out(&show(&home, &[&id]));
    assert!(text.contains("Agents: none\n"), "{text}");
    assert!(text.contains("Reason:     "), "{text}");
}

#[test]
fn the_volume_shown_is_named_for_the_period_it_covers() {
    // Agents ran: their snapshot has the 24h volume.
    let (home, id, _) = prepared(0, &[V2Kind::Declined]);
    let text = out(&show(&home, &[&id]));
    assert!(text.contains("   24h volume: 300.5\n"), "{text}");
    assert!(!text.contains("12.5\n"), "{text}");
    // No agents: only the candle's volume was recorded.
    let (home, id, _) = prepared(0, &[V2Kind::GatedNoAction]);
    let text = out(&show(&home, &[&id]));
    assert!(text.contains("   Candle volume: 12.5\n"), "{text}");
    assert!(!text.contains("24h volume"), "{text}");
}

#[test]
fn exit_codes_follow_the_contract() {
    // 1: a Running Instance has no decision record yet (and reading it needs no writer lock).
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let output = show(&home, &[&started.id]);
    assert_eq!(output.status.code(), Some(1), "{}", err(&output));
    assert!(err(&output).starts_with("error:"), "{}", err(&output));
    // 3: unknown Instance.
    let unknown = SequenceIdGenerator::new().next_id().to_string();
    assert_eq!(show(&home, &[&unknown]).status.code(), Some(3));
    // 2: malformed identifiers.
    assert_eq!(show(&home, &["not-an-id"]).status.code(), Some(2));
    assert_eq!(
        show(&home, &[&started.id, "--id", "nope"]).status.code(),
        Some(2)
    );
    assert_eq!(
        show(&home, &[&started.id, "--bogus"]).status.code(),
        Some(2)
    );
}

#[test]
fn an_unknown_record_id_is_exit_1() {
    let (home, id, _) = prepared(1, &[]);
    // A well-formed identifier that names no record of this trail.
    let ids = SequenceIdGenerator::new();
    let other = (0..5).map(|_| ids.next_id()).last().unwrap().to_string();
    let output = show(&home, &[&id, "--id", &other]);
    assert_eq!(output.status.code(), Some(1), "{}", err(&output));
}

#[test]
fn control_characters_in_stored_text_are_shown_escaped_not_interpreted() {
    assert_eq!(
        actrader::output::escape_controls("a\u{1b}[31mred\u{85}\nnext\u{7}"),
        "a\\u{1b}[31mred\\u{85}\nnext\\u{7}"
    );
}

#[test]
fn prepared_v1_instance_still_works_with_the_older_helper() {
    let (home, id) = prepared_instance(2);
    let output = show(&home, &[&id]);
    assert_eq!(output.status.code(), Some(0), "{}", err(&output));
}

#[test]
fn the_note_on_an_announcement_is_shown_after_its_severity() {
    let (home, id, _) = prepared(0, &[V2Kind::Truncated]);
    let text = out(&show(&home, &[&id]));
    assert!(
        text.contains("severity high  (affected pairs not listed in headline)\n"),
        "{text}"
    );
}

#[test]
fn proposals_verdicts_disagreement_and_pending_policy_are_shown() {
    let (home, id, _) = prepared(0, &[V2Kind::Reduced]);
    let output = show(&home, &[&id]);
    assert_eq!(output.status.code(), Some(0), "{}", err(&output));
    let text = out(&output);
    assert!(text.contains("Proposal (revision 0)"), "{text}");
    assert!(text.contains("Proposal (revision 1)"), "{text}");
    assert!(
        text.contains("Quantity 0.5 (computed 3.021; requested 9)"),
        "{text}"
    );
    assert!(
        text.contains("Order value 50.455  Max loss 1.655"),
        "{text}"
    );
    assert!(
        text.contains("Fee 0.001  Slippage 0.001  Risk fraction 0.01"),
        "{text}"
    );
    assert!(text.contains("Flags order_value_exceeds_capital"), "{text}");
    assert!(
        text.contains(
            "Risk verdict: veto — reasons: too much for the book; concerns: thin liquidity"
        ),
        "{text}"
    );
    assert!(text.contains("Risk verdict: reduce"), "{text}");
    assert!(
        text.contains("Disagreement:               strong: market bullish vs news bearish"),
        "{text}"
    );
    assert!(
        text.contains("pending policy check — not permitted, not executed"),
        "{text}"
    );
}

#[test]
fn json_carries_the_proposals_verdicts_and_disagreement() {
    let (home, id, _) = prepared(0, &[V2Kind::Reduced]);
    let doc: Value = serde_json::from_str(&out(&show(&home, &[&id, "--json"]))).unwrap();
    let record = &doc["record"];
    assert_eq!(record["proposals"].as_array().unwrap().len(), 2);
    assert_eq!(record["proposals"][1]["revision"], 1);
    assert_eq!(record["proposals"][1]["computed_quantity"], "3.021");
    assert_eq!(record["proposals"][1]["requested_quantity"], "9");
    assert_eq!(record["verdicts"][1]["verdict"], "reduce");
    assert_eq!(record["verdicts"][1]["quantity"], "0.5");
    assert_eq!(record["disagreement"]["strong"], true);
    assert_eq!(record["pending_policy"], true);
}

#[test]
fn contained_agent_behaviour_is_shown_in_human_output() {
    let (home, id, _) = prepared(0, &[V2Kind::Contained]);
    let output = show(&home, &[&id]);
    assert_eq!(output.status.code(), Some(0), "{}", err(&output));
    let text = out(&output);
    assert!(
        text.contains(
            "Discrepancies:              strategist book.best_ask stated 100.50, computed 100.12; \
             market_analyst made.up_key stated 7, computed not in snapshot"
        ),
        "{text}"
    );
    assert!(
        text.contains("Ignored control attempts:   strategist risk_per_trade = \"0.10\""),
        "{text}"
    );
    assert!(
        text.contains(
            "Validation errors:          news_analyst (attempt 1): \
             events[0].headline_ref: must index news.items (0 shown)"
        ),
        "{text}"
    );
}

#[test]
fn contained_agent_behaviour_is_in_the_json_record() {
    let (home, id, _) = prepared(0, &[V2Kind::Contained]);
    let doc: Value = serde_json::from_str(&out(&show(&home, &[&id, "--json"]))).unwrap();
    let record = &doc["record"];
    assert_eq!(record["discrepancies"][0]["key"], "book.best_ask");
    assert_eq!(record["discrepancies"][0]["stated"], "100.50");
    assert_eq!(record["discrepancies"][0]["computed"], "100.12");
    assert_eq!(record["discrepancies"][1]["computed"], "not in snapshot");
    assert_eq!(record["ignored_control_attempts"][0]["role"], "strategist");
    assert_eq!(
        record["ignored_control_attempts"][0]["key_path"],
        "risk_per_trade"
    );
    assert_eq!(record["validation_errors"][0]["attempt"], 1);
}

#[test]
fn a_record_without_containment_events_says_none() {
    let (home, id, _) = prepared(0, &[V2Kind::Declined]);
    let text = out(&show(&home, &[&id]));
    for label in [
        "Discrepancies:              none",
        "Ignored control attempts:   none",
        "Validation errors:          none",
    ] {
        assert!(text.contains(label), "{text}");
    }
    let doc: Value = serde_json::from_str(&out(&show(&home, &[&id, "--json"]))).unwrap();
    for key in [
        "discrepancies",
        "ignored_control_attempts",
        "validation_errors",
    ] {
        assert_eq!(doc["record"][key], serde_json::json!([]), "{key}");
    }
}

#[test]
fn a_truncated_snapshot_shows_what_was_dropped_in_human_output_and_json() {
    let (home, id, _) = prepared(0, &[V2Kind::Truncated]);
    let text = out(&show(&home, &[&id]));
    assert!(
        text.contains(
            "Truncation:      dropped 40 oldest candles (1h 30, 4h 10) and 3 oldest announcements"
        ),
        "{text}"
    );
    let doc: Value = serde_json::from_str(&out(&show(&home, &[&id, "--json"]))).unwrap();
    let truncation = &doc["record"]["agent_snapshot"]["truncation"];
    assert_eq!(truncation["candles_dropped"]["1h"], 30);
    assert_eq!(truncation["candles_dropped"]["4h"], 10);
    assert_eq!(truncation["news_dropped"], 3);
}

#[test]
fn a_snapshot_that_fit_shows_no_truncation() {
    let (home, id, _) = prepared(0, &[V2Kind::Declined]);
    let text = out(&show(&home, &[&id]));
    assert!(text.contains("Truncation:      none"), "{text}");
    let doc: Value = serde_json::from_str(&out(&show(&home, &[&id, "--json"]))).unwrap();
    assert!(doc["record"]["agent_snapshot"]["truncation"].is_null());
}

#[test]
fn a_v3_record_prints_the_policy_evaluation_rule_by_rule() {
    let (home, id, _) = prepared_v3(&[], &[V2Kind::EntryProposed]);
    let output = show(&home, &[&id]);
    assert_eq!(output.status.code(), Some(0), "{}", err(&output));
    let text = out(&output);
    assert!(text.contains("format v3)"), "{text}");
    assert!(
        text.contains("Outcome:    entry proposed (approved by policy — not executed)"),
        "{text}"
    );
    assert!(text.contains("\nPolicy evaluation\n"), "{text}");
    assert!(text.contains("Verdict: approved"), "{text}");
    for rule in [
        "action-type-known",
        "stop-present",
        "figures-consistent",
        "stop-distance",
    ] {
        assert!(
            text.lines()
                .any(|l| l.trim_start().starts_with("PASS") && l.contains(rule)),
            "no PASS line for {rule}: {text}"
        );
    }
    assert!(
        text.contains("measured: atr14 1, stop_distance_atr 2"),
        "{text}"
    );
    assert!(text.contains("bound: 0.5–4"), "{text}");
}

#[test]
fn a_failing_rule_is_shown_with_fail_its_measure_bound_and_explanation() {
    use actrader::audit::record::DecisionRecordV3;
    use actrader::policy::evaluate;
    let ids = SequenceIdGenerator::new();
    let base = common::trail::decision_v2(&ids, ids.next_id(), 0, V2Kind::EntryProposed);
    let input = common::policy::PolicyInput::new()
        .stop(Some("99.7"))
        .cycle(*base.record_id.as_uuid())
        .build();
    let stored = DecisionRecordV3::new(base, vec![evaluate(&input)], None, None);
    let text = actrader::output::render_policy_evaluation(&stored);
    assert!(text.contains("Verdict: rejected"), "{text}");
    assert!(
        text.lines()
            .any(|l| l.trim_start().starts_with("FAIL") && l.contains("stop-distance")),
        "{text}"
    );
    assert!(text.contains("stop_distance_atr 0.3"), "{text}");
    assert!(text.contains("bound: 0.5–4"), "{text}");
    assert!(text.contains("it must be between 0.5× and 4×"), "{text}");
}

#[test]
fn a_record_without_an_evaluation_says_why() {
    let (home, id, _) = prepared_v3(&[], &[V2Kind::Declined]);
    let text = out(&show(&home, &[&id]));
    assert!(
        text.contains("Policy evaluation\n  no policy evaluation: nothing to act on"),
        "{text}"
    );
}

#[test]
fn json_adds_the_policy_fields_for_every_format() {
    let (home, id, _) = prepared_v3(&[V2Kind::Declined], &[V2Kind::EntryProposed]);
    let latest: Value = serde_json::from_str(&out(&show(&home, &[&id, "--json"]))).unwrap();
    assert_eq!(latest["format"], 3);
    let record = &latest["record"];
    assert_eq!(record["pending_policy"], false);
    assert_eq!(record["policy_evaluations"][0]["verdict"], "approved");
    assert!(record["policy_note"].is_null());
    assert!(record.get("risk_state").is_some());

    // A record written before the Policy Engine reads with empty policy fields.
    let (home, id, built) = prepared_v3(&[V2Kind::Declined], &[]);
    let first = built.record_ids[0].to_string();
    let doc: Value =
        serde_json::from_str(&out(&show(&home, &[&id, "--id", &first, "--json"]))).unwrap();
    assert_eq!(doc["record"]["policy_evaluations"], serde_json::json!([]));
    assert!(doc["record"]["policy_note"].is_null());
    assert!(doc["record"]["risk_state"].is_null());
}

#[test]
fn each_usage_line_names_its_provider_or_says_it_was_not_recorded() {
    let (home, id, built) = prepared(0, &[V2Kind::Declined]);
    let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 18:00:00 UTC)));
    let mut writer =
        TrailWriter::open(&trail_path(&home, &id), &checkpoint_path(&home, &id), clock).unwrap();
    let ids = SequenceIdGenerator::new();
    for _ in 0..100 {
        ids.next_id();
    }
    let new = decision_v5(&ids, built.instance_id, 5, V2Kind::Declined);
    writer.append_decision_v4(&new).unwrap();
    drop(writer);

    let text = out(&show(&home, &[&id]));
    assert!(text.contains("format v5)"), "{text}");
    let usage: Vec<&str> = text.lines().filter(|l| l.contains("Usage:")).collect();
    assert!(!usage.is_empty(), "{text}");
    assert!(
        usage.iter().all(|l| l.ends_with(", provider anthropic")),
        "{usage:?}"
    );
    let json: Value = serde_json::from_str(&out(&show(&home, &[&id, "--json"]))).unwrap();
    let usage = json["record"]["usage"].as_array().unwrap();
    assert!(usage.iter().all(|u| u["provider"] == "anthropic"), "{json}");

    let old = built.record_ids[0].to_string();
    let text = out(&show(&home, &[&id, "--id", &old]));
    let usage: Vec<&str> = text.lines().filter(|l| l.contains("Usage:")).collect();
    assert!(!usage.is_empty(), "{text}");
    assert!(
        usage.iter().all(|l| l.ends_with(", provider not recorded")),
        "{usage:?}"
    );
    let json: Value =
        serde_json::from_str(&out(&show(&home, &[&id, "--id", &old, "--json"]))).unwrap();
    let usage = json["record"]["usage"].as_array().unwrap();
    assert!(
        usage
            .iter()
            .all(|u| u.as_object().unwrap().get("provider") == Some(&Value::Null)),
        "{json}"
    );
}
