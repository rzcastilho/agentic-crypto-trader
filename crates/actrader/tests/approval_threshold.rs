//! User Story 2 (feature 009), scenarios 2.1–2.5 and 2.7: the threshold starts at its mode's
//! default, a lower value applies at once, a raise needs its server-issued confirmation, and
//! nothing about a pending request changes with it (FR-003 to FR-005, research R9).
//!
//! Hermetic: manual clock, paused tokio time, deterministic token sequence.
mod common;

use actrader::approval::desk::{DeskError, DeskReply};
use actrader::approval::threshold::{
    AutonomyThreshold, RAISE_TOKEN_VALIDITY, ThresholdError, ThresholdSource,
};
use common::gated::{GatedRig, dec, entry_of_quantity};

fn limit(text: &str) -> AutonomyThreshold {
    AutonomyThreshold::Limit(dec(text))
}

async fn change(
    rig: &GatedRig,
    value: AutonomyThreshold,
    token: Option<&str>,
) -> Result<DeskReply, DeskError> {
    rig.desk
        .change_threshold(
            value,
            token.map(str::to_owned),
            "1f2e3d4c5b6a7988".to_owned(),
            "USDT".to_owned(),
        )
        .await
}

fn changes(rig: &GatedRig) -> Vec<serde_json::Value> {
    rig.bodies("approval")
        .into_iter()
        .filter(|e| e["event"] == "threshold_changed")
        .collect()
}

async fn token_for(rig: &GatedRig, value: AutonomyThreshold) -> String {
    match change(rig, value, None).await {
        Ok(DeskReply::ConfirmationRequired { confirm_token, .. }) => confirm_token,
        other => panic!("expected a confirmation request, got {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_paper_instance_starts_unlimited() {
    let rig = GatedRig::start(None);
    let snapshot = rig.desk.snapshot().await.unwrap();
    assert_eq!(snapshot.threshold.current, AutonomyThreshold::Unlimited);
    assert!(matches!(
        snapshot.threshold.source,
        ThresholdSource::Default(_)
    ));
}

#[tokio::test(start_paused = true)]
async fn lowering_applies_at_once_and_records_previous_and_new() {
    let rig = GatedRig::start(None);
    let reply = change(&rig, limit("50"), None).await.unwrap();
    assert!(matches!(
        reply,
        DeskReply::ThresholdApplied { previous: AutonomyThreshold::Unlimited, new, .. }
            if new == limit("50")
    ));
    let snapshot = rig.desk.snapshot().await.unwrap();
    assert_eq!(snapshot.threshold.current, limit("50"));
    assert!(matches!(
        snapshot.threshold.source,
        ThresholdSource::Dashboard { .. }
    ));

    let recorded = changes(&rig);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["previous"], "unlimited");
    assert_eq!(recorded[0]["new"], "50");
    assert_eq!(recorded[0]["initiator"], "Operator");
    assert_eq!(recorded[0]["session"], "1f2e3d4c5b6a7988");
    assert_eq!(recorded[0]["confirmed"], false);

    // Lower again: still no confirmation.
    change(&rig, limit("40"), None).await.unwrap();
    assert_eq!(changes(&rig).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn the_same_value_records_nothing() {
    let rig = GatedRig::start(Some(limit("50")));
    let reply = change(&rig, limit("50"), None).await.unwrap();
    assert!(matches!(reply, DeskReply::ThresholdUnchanged { .. }));
    assert!(changes(&rig).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_raise_waits_for_its_confirmation_and_the_text_is_the_servers() {
    let rig = GatedRig::start(Some(limit("50")));
    let reply = change(&rig, limit("500"), None).await.unwrap();
    let DeskReply::ConfirmationRequired {
        previous,
        new,
        text,
        confirm_token,
    } = reply
    else {
        panic!("a raise must ask first");
    };
    assert_eq!((previous, new), (limit("50"), limit("500")));
    assert_eq!(
        text,
        "Entries with an order value up to 500 USDT will be placed without asking you after they \
         pass the Policy Engine; today only entries up to 50 USDT are. The largest single loss is \
         still bounded by this Instance's risk limits."
    );
    assert!(!confirm_token.is_empty());
    // Dismissing is sending nothing: the threshold and the trail are as before.
    assert_eq!(
        rig.desk.snapshot().await.unwrap().threshold.current,
        limit("50")
    );
    assert!(changes(&rig).is_empty());

    // Confirming applies it, recorded as confirmed.
    let reply = change(&rig, limit("500"), Some(&confirm_token))
        .await
        .unwrap();
    assert!(matches!(reply, DeskReply::ThresholdApplied { .. }));
    let recorded = changes(&rig);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["confirmed"], true);
    assert_eq!(recorded[0]["previous"], "50");
    assert_eq!(recorded[0]["new"], "500");
}

#[tokio::test(start_paused = true)]
async fn a_raise_to_unlimited_says_every_entry_will_be_placed() {
    let rig = GatedRig::start(Some(limit("50")));
    let DeskReply::ConfirmationRequired { text, .. } =
        change(&rig, AutonomyThreshold::Unlimited, None)
            .await
            .unwrap()
    else {
        panic!("a raise to unlimited must ask first");
    };
    assert_eq!(
        text,
        "Every entry will be placed without asking you. The largest single loss is still bounded \
         by this Instance's risk limits."
    );
}

#[tokio::test(start_paused = true)]
async fn a_token_works_once() {
    let rig = GatedRig::start(Some(limit("50")));
    let token = token_for(&rig, limit("500")).await;
    change(&rig, limit("500"), Some(&token)).await.unwrap();
    // Lower and try to raise again with the used token.
    change(&rig, limit("50"), None).await.unwrap();
    assert_eq!(
        change(&rig, limit("500"), Some(&token)).await,
        Err(DeskError::ConfirmationStale)
    );
    assert_eq!(
        rig.desk.snapshot().await.unwrap().threshold.current,
        limit("50")
    );
}

#[tokio::test(start_paused = true)]
async fn a_token_expires_after_five_minutes() {
    let rig = GatedRig::start(Some(limit("50")));
    let token = token_for(&rig, limit("500")).await;
    rig.clock
        .advance((RAISE_TOKEN_VALIDITY).unsigned_abs() + std::time::Duration::from_secs(1));
    assert_eq!(
        change(&rig, limit("500"), Some(&token)).await,
        Err(DeskError::ConfirmationStale)
    );
    assert!(changes(&rig).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_token_is_bound_to_its_two_values_and_unknown_tokens_do_nothing() {
    let rig = GatedRig::start(Some(limit("50")));
    let token = token_for(&rig, limit("500")).await;
    assert_eq!(
        change(&rig, limit("900"), Some(&token)).await,
        Err(DeskError::ConfirmationStale)
    );
    assert_eq!(
        change(&rig, limit("500"), Some("not-a-token")).await,
        Err(DeskError::ConfirmationStale)
    );
    assert!(changes(&rig).is_empty());
    assert_eq!(
        rig.desk.snapshot().await.unwrap().threshold.current,
        limit("50")
    );
}

#[tokio::test(start_paused = true)]
async fn a_token_is_void_when_the_threshold_changed_since() {
    let rig = GatedRig::start(Some(limit("50")));
    let token = token_for(&rig, limit("500")).await;
    change(&rig, limit("40"), None).await.unwrap();
    assert_eq!(
        change(&rig, limit("500"), Some(&token)).await,
        Err(DeskError::ConfirmationStale)
    );
    assert_eq!(
        rig.desk.snapshot().await.unwrap().threshold.current,
        limit("40")
    );
}

#[tokio::test(start_paused = true)]
async fn a_threshold_change_never_touches_a_pending_request() {
    let mut rig = GatedRig::start(Some(limit("50")));
    rig.script(entry_of_quantity("1"));
    rig.close(1).await;
    let before = rig.desk.snapshot().await.unwrap().pending.expect("parked");

    // Lower, then raise (confirmed), then to unlimited: the request is as it was.
    change(&rig, limit("10"), None).await.unwrap();
    let token = token_for(&rig, AutonomyThreshold::Unlimited).await;
    change(&rig, AutonomyThreshold::Unlimited, Some(&token))
        .await
        .unwrap();
    let after = rig.desk.snapshot().await.unwrap().pending.expect("kept");
    assert_eq!(before, after);
    assert_eq!(after.threshold_at_creation, limit("50"));
}

#[tokio::test(start_paused = true)]
async fn a_change_that_cannot_be_recorded_is_not_made() {
    let rig = GatedRig::start(Some(limit("50")));
    rig.failing.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        change(&rig, limit("40"), None).await,
        Err(DeskError::NotRecorded)
    );
    assert_eq!(
        rig.desk.snapshot().await.unwrap().threshold.current,
        limit("50")
    );
}

#[test]
fn invalid_values_say_why_and_what_stays_in_force() {
    assert_eq!(
        AutonomyThreshold::parse_with_precision("-1", Some(2)),
        Err(ThresholdError::Negative)
    );
    assert_eq!(
        AutonomyThreshold::parse_with_precision("abc", Some(2)),
        Err(ThresholdError::NotANumber)
    );
    assert_eq!(
        AutonomyThreshold::parse_with_precision("1.234", Some(2)),
        Err(ThresholdError::TooManyDecimals { allowed: 2 })
    );
    assert_eq!(
        AutonomyThreshold::parse_with_precision("50", None),
        Err(ThresholdError::RulesNotLoaded)
    );
    assert_eq!(
        AutonomyThreshold::parse_with_precision("unlimited", None),
        Ok(AutonomyThreshold::Unlimited)
    );
    let message = ThresholdError::Negative.message(limit("50"));
    assert!(message.contains("Nothing changed"), "{message}");
    assert!(message.contains("50"), "{message}");
}
