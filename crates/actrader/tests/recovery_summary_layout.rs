//! The printed recovery summary (quickstart; SC-012, FR-019): the first four lines are always
//! `offline:`, `position:`, `state:`, `action needed:`, in this order, and the text holds no
//! credential and no balance beyond the allocation. Later phases add their scenarios here.
mod common;

use actrader::audit::execution_entry::IntentOutcome;
use actrader::audit::record::{
    DetectedBy, OfflineFill, OfflinePeriod, OfflineReason, ProtectionAction, ProtectionOutcome,
    RecoverySummary, ResolvedIntent, SettingNotApplied, SummaryApprovals, SummarySettings,
    SummarySkipped,
};
use actrader::control::flatten::verify_sale;
use actrader::domain::state::InstanceState;
use actrader::ids::{IdGenerator, SequenceIdGenerator};
use actrader::recovery::reconcile::order_line;
use actrader::recovery::summary::render;
use common::recovery::first_four_lines;
use rust_decimal::Decimal;
use time::macros::datetime;

fn period(
    ids: &SequenceIdGenerator,
    reason: OfflineReason,
    since: time::OffsetDateTime,
    until: time::OffsetDateTime,
) -> OfflinePeriod {
    OfflinePeriod {
        period_id: ids.next_id(),
        since,
        until,
        duration_s: u64::try_from((until - since).whole_seconds()).unwrap(),
        reason,
        missed_cycles: 0,
        detected_by: DetectedBy::Start,
    }
}

fn summary(
    ids: &SequenceIdGenerator,
    period: &OfflinePeriod,
    how_stopped: &str,
    position: &str,
    state: InstanceState,
    reason: &str,
) -> RecoverySummary {
    RecoverySummary {
        summary_id: ids.next_id(),
        run_id: ids.next_id(),
        how_stopped: how_stopped.to_owned(),
        offline_period_ref: Some(period.period_id),
        state_reached: state,
        state_reason: reason.to_owned(),
        position_change: position.to_owned(),
        fills_found: vec![],
        protection: None,
        orders: vec![],
        approvals: SummaryApprovals {
            expired: vec![],
            cancelled: vec![],
        },
        skipped: SummarySkipped {
            total: 0,
            first: None,
            last: None,
            individually_recorded: 0,
        },
        settings: SummarySettings {
            resumed: true,
            not_applied: vec![],
        },
        reset_while_down: false,
        partial_records: vec![],
        unreconciled: vec![],
        pending: vec![],
        action_needed: None,
        part: 1,
    }
}

/// The labels of the first four lines, which must not depend on the scenario.
const LABELS: [&str; 4] = ["offline:", "position:", "state:", "action needed:"];

fn assert_layout(summary: &RecoverySummary, period: &OfflinePeriod) -> String {
    let text = render(summary, Some(period));
    let lines = first_four_lines(&text);
    for (line, label) in lines.iter().zip(LABELS) {
        assert!(
            line.starts_with(label),
            "{label} is not first in its place: {text}"
        );
        assert!(line[label.len()..].starts_with(' '), "{line:?}");
    }
    let lower = text.to_lowercase();
    for word in [
        "api_key", "apikey", "secret", "password", "sk-ant", "bearer", "balance", "equity",
    ] {
        assert!(!lower.contains(word), "{word} in {text}");
    }
    text
}

#[test]
fn a_crash_and_restart_reads_as_the_contract_example() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::InstanceNotRunning,
        datetime!(2026-12-30 09:00:15 UTC),
        datetime!(2026-12-30 09:03:41 UTC),
    );
    let mut s = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "0.010 BTC open, stop 61,200 and target 64,800 confirmed (unchanged)",
        InstanceState::Running,
        "recovery complete, nothing blocks entries",
    );
    s.protection = Some(ProtectionOutcome {
        action: ProtectionAction::Confirmed,
        client_id: "act-stop-1".into(),
    });
    let text = assert_layout(&s, &period);
    assert_eq!(
        first_four_lines(&text),
        [
            "offline:        2026-12-30 09:00:15 UTC \u{2192} 09:03:41 UTC (3m 26s), Instance was not running",
            "position:       0.010 BTC open, stop 61,200 and target 64,800 confirmed (unchanged)",
            "state:          Running \u{2014} recovery complete, nothing blocks entries",
            "action needed:  none",
        ]
    );
    assert!(
        text.contains("how stopped:    stopped unexpectedly"),
        "{text}"
    );
    assert!(
        text.contains("protection:     confirmed (act-stop-1)"),
        "{text}"
    );
}

#[test]
fn a_normal_stop_says_so_and_needs_no_action() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::StoppedNormally,
        datetime!(2026-12-30 09:00:00 UTC),
        datetime!(2026-12-30 09:10:00 UTC),
    );
    let s = summary(
        &ids,
        &period,
        "stopped normally",
        "no open position",
        InstanceState::Running,
        "recovery complete, nothing blocks entries",
    );
    let text = assert_layout(&s, &period);
    let lines = first_four_lines(&text);
    assert!(lines[0].ends_with("(10m 0s), Instance was stopped normally"));
    assert_eq!(lines[3], "action needed:  none");
    assert!(text.contains("how stopped:    stopped normally"), "{text}");
}

#[test]
fn a_long_outage_gives_the_exact_skipped_total_and_the_aggregate_note() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::InstanceNotRunning,
        datetime!(2026-12-23 09:00:00 UTC),
        datetime!(2026-12-30 09:00:00 UTC),
    );
    let mut s = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "no open position",
        InstanceState::Running,
        "recovery complete, nothing blocks entries",
    );
    s.skipped = SummarySkipped {
        total: 2016,
        first: Some(datetime!(2026-12-23 09:05:00 UTC)),
        last: Some(datetime!(2026-12-30 09:00:00 UTC)),
        individually_recorded: 288,
    };
    s.fills_found = vec![OfflineFill {
        client_id: "act-t-1".into(),
        close_time: datetime!(2026-12-24 10:00:00 UTC),
        quantity: Decimal::new(10, 3),
        price: Decimal::from(64_800),
    }];
    let text = assert_layout(&s, &period);
    let lines = first_four_lines(&text);
    assert!(
        lines[0].contains("2026-12-23 09:00:00 UTC \u{2192} 2026-12-30 09:00:00 UTC (7d 0h 0m 0s)"),
        "{}",
        lines[0]
    );
    assert!(
        text.contains("2016 skipped, first 2026-12-23 09:05:00 UTC, last 2026-12-30 09:00:00 UTC; 288 recorded individually, the rest as one aggregate"),
        "{text}"
    );
    assert!(text.contains("fill found:"), "{text}");
}

#[test]
fn a_daily_reset_while_down_and_unapplied_settings_are_detail_lines() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::AsleepOrSuspended,
        datetime!(2026-12-29 22:00:00 UTC),
        datetime!(2026-12-30 07:00:00 UTC),
    );
    let mut s = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "no open position",
        InstanceState::Running,
        "recovery complete, nothing blocks entries",
    );
    s.reset_while_down = true;
    s.settings = SummarySettings {
        resumed: true,
        not_applied: vec![SettingNotApplied {
            field: "allocation".into(),
            requested: "500".into(),
            in_force: "1000".into(),
        }],
    };
    let text = assert_layout(&s, &period);
    assert!(
        text.contains("daily reset:    applied while the Instance was down"),
        "{text}"
    );
    assert!(
        text.contains("not applied:    allocation requested 500, in force 1000"),
        "{text}"
    );
    assert!(first_four_lines(&text)[0].ends_with("computer asleep or suspended"));
}

#[test]
fn a_halted_state_names_the_action_needed() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::InstanceNotRunning,
        datetime!(2026-12-30 09:00:15 UTC),
        datetime!(2026-12-30 09:03:41 UTC),
    );
    let mut s = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "0.010 BTC open, protection could not be confirmed",
        InstanceState::Halted,
        "records and venue differ; entries blocked",
    );
    s.unreconciled = vec!["quantity: records 0.010, venue 0.005".into()];
    s.pending = vec!["reconciliation pending, no connectivity".into()];
    s.action_needed = Some("run `actrader reconcile <ID>` after fixing the cause".into());
    let text = assert_layout(&s, &period);
    let lines = first_four_lines(&text);
    assert_eq!(
        lines[2],
        "state:          Halted \u{2014} records and venue differ; entries blocked"
    );
    assert_eq!(
        lines[3],
        "action needed:  run `actrader reconcile <ID>` after fixing the cause"
    );
    assert!(
        text.contains("unreconciled:   quantity: records 0.010, venue 0.005"),
        "{text}"
    );
    assert!(
        text.contains("pending:        reconciliation pending, no connectivity"),
        "{text}"
    );
}

// ---- user story 2: what became of the orders the stop interrupted ----------------------------

/// A summary of a crash that left order intents open, with `orders` the lines step 1 produced.
fn after_interrupted_orders(orders: Vec<String>) -> (RecoverySummary, OfflinePeriod) {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::InstanceNotRunning,
        datetime!(2026-12-30 09:00:15 UTC),
        datetime!(2026-12-30 09:03:41 UTC),
    );
    let mut s = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "4.173 BTC open (stop 98)",
        InstanceState::Running,
        "reconciled",
    );
    s.orders = orders;
    (s, period)
}

fn resolved(client_id: &str, outcome: IntentOutcome) -> ResolvedIntent {
    ResolvedIntent {
        intent_id: SequenceIdGenerator::new().next_id(),
        client_id: client_id.to_owned(),
        outcome,
    }
}

#[test]
fn an_entry_not_placed_before_the_stop_is_said_to_be_not_retried() {
    let line = order_line(&resolved("act-entry", IntentOutcome::NotPlaced));
    let (s, period) = after_interrupted_orders(vec![line]);
    let text = assert_layout(&s, &period);
    assert!(
        text.contains("order:          act-entry not placed before the stop; not retried"),
        "{text}"
    );
}

#[test]
fn an_outcome_read_from_the_venue_is_said_to_come_from_the_venue() {
    let (s, period) = after_interrupted_orders(vec![
        order_line(&resolved("act-stop", IntentOutcome::Placed)),
        order_line(&resolved("act-exit", IntentOutcome::Filled)),
    ]);
    let text = assert_layout(&s, &period);
    for want in [
        "order:          act-stop placed; outcome recorded from the venue",
        "order:          act-exit filled; outcome recorded from the venue",
    ] {
        assert!(text.contains(want), "{want} not in {text}");
    }
}

#[test]
fn an_interrupted_flatten_says_the_sale_was_looked_up_and_stays_unconfirmed() {
    let (s, period) = after_interrupted_orders(vec![
        format!("act-kill {}", verify_sale(IntentOutcome::Placed).describe()),
        format!(
            "act-close {}",
            verify_sale(IntentOutcome::NotPlaced).describe()
        ),
    ]);
    let text = assert_layout(&s, &period);
    assert!(
        text.contains("act-kill sale resting; found on the venue, not repeated"),
        "{text}"
    );
    assert!(
        text.contains("act-close sale not sent before the stop; the flatten goes on, unconfirmed"),
        "{text}"
    );
    // The four fixed lines come first whatever follows.
    assert_eq!(first_four_lines(&text).len(), 4);
}

// ---- user story 3: when the system is unsure it says what failed and waits -------------------

#[test]
fn an_unsure_state_names_the_failed_check_and_leaves_an_unresolved_part_for_every_cause() {
    use actrader::policy::risk_state::UnreconciledCause;
    use actrader::recovery::unsure::Unsure;
    for cause in UnreconciledCause::ALL {
        let found = Unsure::new(
            cause,
            "verifying the audit trail's chain",
            "audit trail entry 12",
            "the stored hash does not match",
        );
        let (mut s, period) = after_interrupted_orders(vec![]);
        s.state_reached = InstanceState::Halted;
        s.state_reason = found.message("INST");
        s.unreconciled = vec![found.unresolved_line()];
        s.action_needed = Some(found.action_needed("INST"));
        let text = assert_layout(&s, &period);
        let lines = first_four_lines(&text);
        assert!(lines[2].starts_with("state:          Halted"), "{lines:?}");
        assert!(
            lines[3].starts_with("action needed:  verifying the audit trail's chain"),
            "{lines:?}"
        );
        assert!(lines[3].contains("actrader reconcile INST"), "{lines:?}");
        assert!(
            text.contains(&format!("unreconciled:   {}", cause.as_str())),
            "{text}"
        );
        assert!(text.contains("audit trail entry 12"), "{text}");
    }
}

/// US4 (FR-017, FR-010): the sleep gap, lost connectivity, and a start with no connectivity whose
/// part 2 follows keep the four fixed lines and carry no credential or balance.
#[test]
fn a_sleep_gap_reads_as_asleep_with_the_four_fixed_lines() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::AsleepOrSuspended,
        datetime!(2026-12-30 09:00:15 UTC),
        datetime!(2026-12-30 09:10:30 UTC),
    );
    let mut s = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "unchanged: 0.010 BTC open (stop 61200)",
        InstanceState::Running,
        "reconciled",
    );
    s.skipped = SummarySkipped {
        total: 2,
        first: Some(datetime!(2026-12-30 09:05:00 UTC)),
        last: Some(datetime!(2026-12-30 09:10:00 UTC)),
        individually_recorded: 2,
    };
    let text = assert_layout(&s, &period);
    let lines = first_four_lines(&text);
    assert!(
        lines[0].ends_with("computer asleep or suspended"),
        "{lines:?}"
    );
    assert!(text.contains("skipped cycles:  2 skipped") || text.contains("2 skipped"));
}

#[test]
fn lost_connectivity_reads_as_no_connectivity_with_the_four_fixed_lines() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::NoConnectivity,
        datetime!(2026-12-30 09:00:15 UTC),
        datetime!(2026-12-30 09:04:00 UTC),
    );
    let s = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "flat",
        InstanceState::Running,
        "reconciled",
    );
    let text = assert_layout(&s, &period);
    assert!(first_four_lines(&text)[0].ends_with("no connectivity"));
}

#[test]
fn a_start_with_no_connectivity_is_pending_and_part_two_says_it_finished() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::InstanceNotRunning,
        datetime!(2026-12-30 09:00:15 UTC),
        datetime!(2026-12-30 09:03:41 UTC),
    );
    let mut part1 = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "unchanged: 0.010 BTC open (stop 61200)",
        InstanceState::Running,
        "reconciliation pending, no connectivity",
    );
    part1.offline_period_ref = None;
    part1.pending = vec![
        "reconciliation pending, no connectivity; entries are held and it is retried every 15 s"
            .to_owned(),
    ];
    let text = assert_layout(&part1, &period);
    let lines = first_four_lines(&text);
    assert!(
        lines[2].contains("reconciliation pending, no connectivity"),
        "{lines:?}"
    );
    assert!(text.contains("pending:"), "{text}");
    assert!(!text.contains("part:"), "{text}");

    let mut part2 = summary(
        &ids,
        &period,
        "stopped unexpectedly",
        "unchanged: 0.010 BTC open (stop 61200)",
        InstanceState::Running,
        "reconciled",
    );
    part2.part = 2;
    let text = assert_layout(&part2, &period);
    assert!(
        text.contains("part:") && text.contains("the pending reconciliation finished"),
        "{text}"
    );
    assert!(!text.contains("pending:"), "{text}");
}

#[test]
fn a_resume_with_previous_settings_lists_the_requested_values_not_applied() {
    let ids = SequenceIdGenerator::new();
    let period = period(
        &ids,
        OfflineReason::InstanceNotRunning,
        datetime!(2026-12-30 09:00:15 UTC),
        datetime!(2026-12-30 09:03:41 UTC),
    );
    let mut s = summary(
        &ids,
        &period,
        "stopped normally",
        "unchanged: flat",
        InstanceState::Running,
        "reconciled",
    );
    s.settings = SummarySettings {
        resumed: true,
        not_applied: vec![
            SettingNotApplied {
                field: "allocation".into(),
                requested: "500 USDT".into(),
                in_force: "1000 USDT".into(),
            },
            SettingNotApplied {
                field: "strategy_profile".into(),
                requested: "breakout".into(),
                in_force: "trend_following".into(),
            },
        ],
    };
    let text = assert_layout(&s, &period);
    assert!(text.contains("resumed as they were"), "{text}");
    assert!(
        text.contains("allocation requested 500 USDT, in force 1000 USDT"),
        "{text}"
    );
    assert!(
        text.contains("strategy_profile requested breakout, in force trend_following"),
        "{text}"
    );
    // The not-applied lines come after the four fixed ones.
    assert!(text.find("not applied:").unwrap() > text.find("action needed:").unwrap());
}

#[test]
fn a_fresh_start_says_what_it_left_behind_without_balances() {
    use actrader::audit::record::AbandonedByFreshStart;
    use actrader::recovery::fresh::LeftBehind;
    let ids = SequenceIdGenerator::new();
    let prior = ids.next_id();
    let left = LeftBehind {
        prior,
        abandoned: Some(AbandonedByFreshStart {
            position_id: uuid::Uuid::from_u128(3),
            quantity: Decimal::new(10, 3),
            avg_entry: Decimal::from(62_000),
            last_price_display: "not available".into(),
        }),
        base: "BTC".into(),
    };
    let line = left.line();
    assert_eq!(
        line,
        format!(
            "Earlier Instance {prior} superseded; open simulated position 0.01 BTC left behind \
             (abandoned by fresh start, not closed, not counted)."
        )
    );
    let lower = line.to_lowercase();
    for word in [
        "api_key", "secret", "password", "bearer", "balance", "equity", "62000",
    ] {
        assert!(!lower.contains(word), "{word} in {line}");
    }
    let flat = LeftBehind {
        abandoned: None,
        ..left
    };
    assert!(flat.line().contains("its records stay readable"));
}
