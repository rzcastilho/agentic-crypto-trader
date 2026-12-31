//! US5 1-3, 6 (feature 014): a start whose explicit settings differ from the earlier Instance's
//! asks, or is told with `--on-difference`, or refuses with exit 2 changing nothing; an omitted
//! value never asks; the choice is recorded with both value sets (quickstart
//! `recovery_start_choice.rs`; SC-007). Hermetic: paused tokio time, `ManualClock`,
//! `FakeExchange`, a tempdir home, an injected terminal.

mod common;

use actrader::instance::StopCause;
use actrader::store::read_record;
use common::recovery::RecoveryHarness;

/// A stopped Instance that ran with allocation 1000; its id.
async fn stopped_with_1000(h: &RecoveryHarness) -> actrader::ids::InstanceId {
    h.serve_history(0);
    let (first, _) = h.start_with(&["--allocation", "1000"], "").await;
    let first = first.expect("the first Instance starts");
    let id = first.snapshot().id;
    first
        .stop(StopCause::Operator)
        .await
        .expect("a normal stop");
    id
}

fn choice_entries(h: &RecoveryHarness, id: &actrader::ids::InstanceId) -> Vec<serde_json::Value> {
    h.trail_entries(id, "operator_action")
        .into_iter()
        .filter(|e| e["entry"]["action"]["type"] == "start_choice")
        .collect()
}

#[tokio::test(start_paused = true)]
async fn at_a_terminal_answer_one_resumes_with_the_previous_settings() {
    let h = RecoveryHarness::new();
    let id = stopped_with_1000(&h).await;
    h.set_interactive(true);
    let (second, asked) = h.start_with(&["--allocation", "500"], "1\n").await;
    let second = second.expect("resumes");
    assert_eq!(second.snapshot().id, id);
    assert_eq!(second.snapshot().allocation.to_string(), "1000");
    assert!(
        asked.contains("previous 1000 USDT    requested 500 USDT"),
        "{asked}"
    );
    assert!(
        asked.contains("1) resume with previous settings"),
        "{asked}"
    );
    assert!(asked.contains("2) start fresh"), "{asked}");
    // The summary says what was not applied (FR-005).
    let recovered = second.recovery().expect("a summary");
    assert_eq!(recovered.summary.settings.not_applied.len(), 1);
    let printed = actrader::output::recovery_summary(&recovered.summary, Some(&recovered.offline));
    assert!(
        printed.contains("allocation requested 500 USDT"),
        "{printed}"
    );
    // The choice is recorded with both value sets.
    let choices = choice_entries(&h, &id);
    assert_eq!(choices.len(), 1, "{choices:?}");
    let action = &choices[0]["entry"]["action"];
    assert_eq!(action["choice"], "resume_previous");
    assert_eq!(action["how_given"], "prompt");
    assert_eq!(action["differences"][0]["field"], "allocation");
    assert_eq!(action["previous_settings"]["allocation"], "1000 USDT");
    assert_eq!(action["requested_settings"]["allocation"], "500 USDT");
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn at_a_terminal_garbage_asks_again_and_two_starts_fresh() {
    let h = RecoveryHarness::new();
    let id = stopped_with_1000(&h).await;
    h.set_interactive(true);
    let (second, asked) = h.start_with(&["--allocation", "500"], "x\n\n2\n").await;
    let second = second.expect("starts fresh");
    assert_ne!(second.snapshot().id, id, "a new Instance");
    assert_eq!(second.snapshot().allocation.to_string(), "500");
    assert_eq!(asked.matches("Please answer 1 or 2.").count(), 2, "{asked}");
    assert_eq!(
        read_record(&h.paths.record_file(&id))
            .unwrap()
            .superseded_by,
        Some(second.snapshot().id)
    );
    let new_id = second.snapshot().id;
    assert_eq!(choice_entries(&h, &new_id).len(), 1);
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn end_of_input_exits_two_and_changes_nothing() {
    let h = RecoveryHarness::new();
    let id = stopped_with_1000(&h).await;
    let trail_before = h.read_trail(&id).len();
    let record_before = std::fs::read(h.paths.record_file(&id)).unwrap();
    h.set_interactive(true);
    let (second, _) = h.start_with(&["--allocation", "500"], "").await;
    let error = second.err().expect("refused");
    assert_eq!(error.exit_code(), 2);
    assert_eq!(h.read_trail(&id).len(), trail_before, "nothing written");
    assert_eq!(
        std::fs::read(h.paths.record_file(&id)).unwrap(),
        record_before
    );
    assert_eq!(h.instance_ids().len(), 1, "no Instance was created");
}

#[tokio::test(start_paused = true)]
async fn without_a_terminal_the_start_exits_two_listing_both_options() {
    let h = RecoveryHarness::new();
    let id = stopped_with_1000(&h).await;
    let record_before = std::fs::read(h.paths.record_file(&id)).unwrap();
    h.set_interactive(false);
    let (second, asked) = h.start_with(&["--allocation", "500"], "1\n").await;
    let error = second.err().expect("refused");
    assert_eq!(error.exit_code(), 2);
    assert!(asked.is_empty(), "no question without a terminal: {asked}");
    let text = error.render();
    assert!(
        text.contains("allocation") && text.contains("1000") && text.contains("500"),
        "{text}"
    );
    assert!(
        text.contains("resume-previous") && text.contains("start-fresh"),
        "{text}"
    );
    assert!(
        !text.contains("\\n"),
        "an error text shows a line break as a literal escape: {text}"
    );
    assert_eq!(
        std::fs::read(h.paths.record_file(&id)).unwrap(),
        record_before
    );
    assert_eq!(h.instance_ids().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn on_difference_decides_without_a_terminal() {
    let h = RecoveryHarness::new();
    let id = stopped_with_1000(&h).await;
    h.set_interactive(false);
    let (second, _) = h
        .start_with(
            &["--allocation", "500", "--on-difference", "resume-previous"],
            "",
        )
        .await;
    let second = second.expect("resumes");
    assert_eq!(second.snapshot().id, id);
    assert_eq!(second.snapshot().allocation.to_string(), "1000");
    let choices = choice_entries(&h, &id);
    assert_eq!(choices[0]["entry"]["action"]["how_given"], "option");
    second
        .stop(StopCause::Operator)
        .await
        .expect("a normal stop");

    let (third, _) = h
        .start_with(
            &["--allocation", "500", "--on-difference", "start-fresh"],
            "",
        )
        .await;
    let third = third.expect("starts fresh");
    assert_ne!(third.snapshot().id, id);
    assert_eq!(third.snapshot().allocation.to_string(), "500");
    third.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn an_omitted_value_asks_nothing_and_keeps_the_previous_settings() {
    let h = RecoveryHarness::new();
    let id = stopped_with_1000(&h).await;
    h.set_interactive(false);
    let (second, asked) = h.start_with(&[], "").await;
    let second = second.expect("resumes without a question");
    assert_eq!(second.snapshot().id, id);
    assert_eq!(
        second.snapshot().allocation.to_string(),
        "1000",
        "the previous allocation, not the default"
    );
    assert!(asked.is_empty(), "{asked}");
    assert!(choice_entries(&h, &id).is_empty(), "nothing was chosen");
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn an_explicit_value_equal_to_the_previous_one_is_no_difference() {
    let h = RecoveryHarness::new();
    let id = stopped_with_1000(&h).await;
    h.set_interactive(false);
    let (second, _) = h.start_with(&["--allocation", "1000.00"], "").await;
    let second = second.expect("resumes without a question");
    assert_eq!(second.snapshot().id, id);
    second.stop(StopCause::Signal).await.expect("the stop");
}

#[tokio::test(start_paused = true)]
async fn a_strategy_profile_changed_on_the_dashboard_counts_as_the_previous_one() {
    let h = RecoveryHarness::new();
    h.serve_history(0);
    let (first, _) = h.start_with(&["--strategy-profile", "breakout"], "").await;
    let first = first.expect("starts");
    let id = first.snapshot().id;
    first
        .stop(StopCause::Operator)
        .await
        .expect("a normal stop");
    h.set_interactive(false);
    // Asking for what it already ran under is no difference; asking for another one is.
    let (same, _) = h.start_with(&["--strategy-profile", "breakout"], "").await;
    let same = same.expect("resumes");
    assert_eq!(same.snapshot().id, id);
    same.stop(StopCause::Operator).await.expect("a normal stop");
    let (other, _) = h
        .start_with(&["--strategy-profile", "mean_reversion"], "")
        .await;
    let error = other.err().expect("a difference with no way to ask");
    assert_eq!(error.exit_code(), 2);
    let text = error.render();
    assert!(
        text.contains("breakout") && text.contains("mean_reversion"),
        "{text}"
    );
}
