//! US5 (013): the daily summary (quickstart #21, SC-008, US5 1-4, FR-021). One Info summary per
//! UTC day per account at HH:05 UTC, exact decimals equal to the hand-computed values, a day with
//! no activity still produced, one late summary after downtime, no balance and no credential, and
//! the Operator's `notify.summary_hour` setting (an account Operator Action, guarded, bounded,
//! persisted, applied by the sender within 30 s).
//! Hermetic: manual clock, scripted channel, stored facts handed to the sender.

#[path = "common/alerts_dash.rs"]
mod alerts_dash;
mod common;
#[path = "common/notify_wire_rig.rs"]
mod rig;

use std::sync::Arc;

use actrader::alerts::fold::{NotificationKind, NotificationState};
use actrader::alerts::store::{AccountStore, EntryKind, NewEntry};
use actrader::alerts::{AlertType, Scope, Severity};
use actrader::clock::Clock;
use actrader::notify::guard;
use actrader::notify::sender::SummarySource;
use actrader::notify::summary::{
    CostFact, HaltFact, InstanceTrail, Pending, TradeFact, compute, due,
};
use common::approval::DashboardClient;
use rig::Rig;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use time::macros::{date, datetime};

fn dec(text: &str) -> Decimal {
    text.parse().expect("a decimal")
}

/// The scripted day of the Independent Test: two trades, one halt, known AI and fee costs, one
/// cost of unknown amount and a pending approval.
fn scripted_day() -> InstanceTrail {
    InstanceTrail {
        instance_id: "alpha-1".into(),
        label: json!({"name": "alpha", "mode": "paper", "pair": "BTC/USDT"}),
        quote_asset: "USDT".into(),
        trades: vec![
            TradeFact {
                opened_at: datetime!(2026-12-29 10:00:00 UTC),
                closed_at: Some(datetime!(2026-12-29 12:00:00 UTC)),
                net_result: dec("12.50"),
                fees: dec("0.40"),
            },
            TradeFact {
                opened_at: datetime!(2026-12-29 14:00:00 UTC),
                closed_at: Some(datetime!(2026-12-29 15:30:00 UTC)),
                net_result: dec("-3.25"),
                fees: dec("0.30"),
            },
            // Closed the day before and opened the day after: neither belongs to the day.
            TradeFact {
                opened_at: datetime!(2026-12-28 09:00:00 UTC),
                closed_at: Some(datetime!(2026-12-28 23:59:59 UTC)),
                net_result: dec("100"),
                fees: dec("9"),
            },
            TradeFact {
                opened_at: datetime!(2026-12-30 00:00:00 UTC),
                closed_at: None,
                net_result: dec("0"),
                fees: dec("0"),
            },
        ],
        costs: vec![
            CostFact {
                at: datetime!(2026-12-29 09:00:00 UTC),
                cost: Some(dec("1.10")),
            },
            CostFact {
                at: datetime!(2026-12-29 13:00:00 UTC),
                cost: Some(dec("0.90")),
            },
            CostFact {
                at: datetime!(2026-12-29 16:00:00 UTC),
                cost: None,
            },
            CostFact {
                at: datetime!(2026-12-30 00:00:01 UTC),
                cost: Some(dec("50")),
            },
        ],
        halts: vec![
            HaltFact {
                at: datetime!(2026-12-29 15:31:00 UTC),
                rule: "instance-daily-loss".into(),
                reason: "the day's loss reached the limit".into(),
            },
            HaltFact {
                at: datetime!(2026-12-28 15:31:00 UTC),
                rule: "instance-drawdown".into(),
                reason: "the day before".into(),
            },
        ],
        unrealized_change: dec("0.75"),
        pending: Pending {
            open_positions: 1,
            pending_approvals: 1,
            unacknowledged_action_required: 1,
            active_halts: 1,
        },
        ran_during_day: true,
    }
}

fn source_of(trails: Vec<InstanceTrail>) -> SummarySource {
    Arc::new(move |_| trails.clone())
}

fn seed_summary(rig: &Rig, date: &str) {
    rig.store
        .transact(&rig.instance, |_| {
            vec![NewEntry::new(
                EntryKind::SummaryProduced,
                json!({"date": date, "late": false, "summary": {"date": date, "late": false, "instances": []}}),
            )]
        })
        .expect("seed a summary");
}

#[test]
fn the_figures_equal_the_hand_computed_values_in_exact_decimals() {
    let summary = compute(date!(2026 - 12 - 29), false, &[scripted_day()]);
    assert_eq!(summary.date, "2026-12-29");
    assert!(!summary.late && !summary.no_activity());
    assert_eq!(summary.instances.len(), 1);
    let day = &summary.instances[0];
    // realized 12.50 - 3.25 = 9.25; plus unrealized change 0.75 = 10.00 equity change;
    // known AI spend 1.10 + 0.90 = 2.00; result = 10.00 - 2.00 = 8.00.
    assert_eq!(day.realized, dec("9.25"));
    assert_eq!(day.unrealized_change, dec("0.75"));
    assert_eq!(day.equity_change, dec("10.00"));
    assert_eq!(day.ai_spend_known, dec("2.00"));
    assert_eq!(
        day.ai_unknown_count, 1,
        "an unknown cost is counted, never zero-filled"
    );
    assert_eq!(day.fees, dec("0.70"));
    assert_eq!(day.result, day.equity_change - day.ai_spend_known);
    assert_eq!(day.result, dec("8.00"));
    assert_eq!((day.trades_opened, day.trades_closed), (2, 2));
    assert_eq!(day.halts.len(), 1);
    assert_eq!(day.halts[0].rule, "instance-daily-loss");
    assert_eq!(
        day.pending,
        Pending {
            open_positions: 1,
            pending_approvals: 1,
            unacknowledged_action_required: 1,
            active_halts: 1
        }
    );
    assert_eq!(day.quote_asset, "USDT");
    assert!(!day.no_activity);
    // 0.1 + 0.2 style sums stay exact.
    let mut tenths = scripted_day();
    tenths.trades.truncate(2);
    tenths.trades[0].net_result = dec("0.1");
    tenths.trades[1].net_result = dec("0.2");
    tenths.unrealized_change = Decimal::ZERO;
    tenths.costs.clear();
    let exact = compute(date!(2026 - 12 - 29), false, &[tenths]);
    assert_eq!(exact.instances[0].result, dec("0.3"));
}

#[test]
fn an_instance_with_nothing_that_day_is_left_out_and_an_empty_day_says_so() {
    let mut quiet = scripted_day();
    quiet.trades.clear();
    quiet.costs.clear();
    quiet.halts.clear();
    quiet.unrealized_change = Decimal::ZERO;
    quiet.pending = Pending::default();
    quiet.ran_during_day = false;
    let none = compute(date!(2026 - 12 - 29), false, &[quiet.clone()]);
    assert!(none.instances.is_empty() && none.no_activity());
    // Process time alone lists the Instance, as a day with no activity.
    quiet.ran_during_day = true;
    let ran = compute(date!(2026 - 12 - 29), false, &[quiet]);
    assert_eq!(ran.instances.len(), 1);
    assert!(ran.instances[0].no_activity && ran.no_activity());
    assert_eq!(ran.instances[0].result, Decimal::ZERO);
}

#[test]
fn the_summary_is_due_at_five_past_the_hour_for_the_previous_day() {
    let at = |h: u8, m: u8| {
        datetime!(2026-12-30 00:00:00 UTC)
            + time::Duration::hours(i64::from(h))
            + time::Duration::minutes(i64::from(m))
    };
    // Hour 0: before 00:05 the day before yesterday is the latest owed; after it, yesterday.
    assert_eq!(due(at(0, 4), 0, Some("2026-12-28")), None);
    let d = due(at(0, 5), 0, Some("2026-12-28")).expect("due");
    assert_eq!((d.date, d.late), (date!(2026 - 12 - 29), false));
    assert_eq!(due(at(0, 5), 0, Some("2026-12-29")), None, "once per day");
    // A changed hour keeps minute 5.
    assert_eq!(due(at(2, 4), 3, Some("2026-12-28")), None);
    let d = due(at(3, 5), 3, Some("2026-12-28")).expect("due at 03:05");
    assert_eq!(d.date, date!(2026 - 12 - 29));
    // Long after the schedule: late, and only the latest day.
    let d = due(at(10, 0), 0, Some("2026-12-20")).expect("due");
    assert_eq!((d.date, d.late), (date!(2026 - 12 - 29), true));
}

#[tokio::test]
async fn the_sender_records_the_summary_once_raises_an_info_alert_and_sends_the_exact_figures() {
    let rig = Rig::new();
    rig.set_min_severity("info");
    // The pending approval of the day is an Action-required alert of this Instance.
    rig.raise_approval("req-1", "BTC/USDT");
    let mut day = scripted_day();
    day.instance_id = rig.instance.to_string();
    let mut sender = rig
        .sender()
        .with_summary_source(source_of(vec![day.clone()]));
    seed_summary(&rig, "2026-12-28");

    // 00:04: not yet.
    rig.secs(4 * 60);
    sender.tick().await.expect("tick");
    assert!(!rig.state().summaries.contains_key("2026-12-29"));

    // 00:05:10: the day before is summarised, on time.
    rig.secs(70);
    sender.tick().await.expect("tick");
    let state = rig.state();
    let (late, summary) = state.summaries.get("2026-12-29").expect("produced");
    assert!(!late);
    assert_eq!(summary["instances"][0]["result"], "8.00");
    assert_eq!(summary["instances"][0]["equity_change"], "10.00");
    assert_eq!(summary["instances"][0]["ai_spend_known"], "2.00");
    assert_eq!(summary["instances"][0]["fees"], "0.70");
    assert_eq!(state.last_summary_date.as_deref(), Some("2026-12-29"));

    // One Info alert in the alert centre, account scope, a point event.
    let alerts: Vec<_> = state
        .alerts_in_order()
        .into_iter()
        .filter(|a| a.key.alert_type == AlertType::DailySummary)
        .collect();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].severity, Severity::Info);
    assert_eq!(alerts[0].key.scope, Scope::Account);
    assert_eq!(alerts[0].key.subject, "2026-12-29");

    // One message, with the figures, delivered.
    let sent: Vec<String> = rig
        .channel
        .sent()
        .into_iter()
        .filter(|m| m.contains("Daily summary"))
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let text = &sent[0];
    for expected in [
        "Daily summary for 2026-12-29",
        "Instance: alpha · paper · BTC/USDT",
        "Result: 8.00 USDT (change 10.00 USDT less AI spend 2.00 USDT; 1 AI costs unknown)",
        "Trades: 2 opened, 2 closed; fees 0.70 USDT",
        "Halt: instance-daily-loss",
        "Pending: 1 open positions, 1 approvals, 1 unacknowledged action-required alerts, 1 active halts",
    ] {
        assert!(text.contains(expected), "{expected}\n---\n{text}");
    }
    let notes = rig.notifications_of(NotificationKind::Summary);
    assert_eq!(notes.len(), 1);
    assert!(matches!(
        notes[0].state,
        NotificationState::Delivered { .. }
    ));
    assert_eq!(notes[0].severity, Severity::Info);

    // Ticking on, and a fresh sender over the same log, never repeat it.
    rig.secs(60);
    sender.tick().await.expect("tick");
    let mut successor = rig
        .other_sender(rig.account.instances()[0])
        .with_summary_source(source_of(vec![day]));
    successor.tick().await.expect("tick");
    assert_eq!(rig.account.account_entries("summary_produced").len(), 2);
    let summaries = |rig: &Rig| {
        rig.channel
            .sent()
            .iter()
            .filter(|m| m.contains("Daily summary"))
            .count()
    };
    assert_eq!(summaries(&rig), 1);

    // The next day's summary comes at the next 00:05.
    rig.secs(24 * 3600);
    sender.tick().await.expect("tick");
    assert!(rig.state().summaries.contains_key("2026-12-30"));
    assert_eq!(rig.account.account_entries("summary_produced").len(), 3);
}

#[tokio::test]
async fn a_day_without_activity_still_yields_a_summary_that_says_so() {
    let rig = Rig::new();
    rig.set_min_severity("info");
    let mut sender = rig.sender().with_summary_source(source_of(Vec::new()));
    seed_summary(&rig, "2026-12-28");
    rig.secs(5 * 60 + 5);
    sender.tick().await.expect("tick");
    let state = rig.state();
    let (late, summary) = state.summaries.get("2026-12-29").expect("produced");
    assert!(!late);
    assert_eq!(summary["instances"], json!([]));
    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("No activity"), "{}", sent[0]);
    // Even at the default minimum severity the alert centre has it; only the message is held.
    let rig = Rig::new();
    let mut sender = rig.sender().with_summary_source(source_of(Vec::new()));
    seed_summary(&rig, "2026-12-28");
    rig.secs(5 * 60 + 5);
    sender.tick().await.expect("tick");
    assert_eq!(
        rig.state()
            .alerts_in_order()
            .iter()
            .filter(|a| a.key.alert_type == AlertType::DailySummary)
            .count(),
        1
    );
    assert!(
        rig.channel.sent().is_empty(),
        "Info is below the default minimum"
    );
}

#[tokio::test]
async fn after_downtime_one_late_summary_is_produced_for_the_latest_day() {
    let rig = Rig::new();
    rig.set_min_severity("info");
    let mut sender = rig
        .sender()
        .with_summary_source(source_of(vec![scripted_day()]));
    // Last summary: three days before; the machine was off since.
    seed_summary(&rig, "2026-12-26");
    rig.secs(10 * 3600);
    sender.tick().await.expect("tick");
    rig.secs(30);
    sender.tick().await.expect("tick");
    rig.secs(3600);
    sender.tick().await.expect("tick");

    let produced = rig.account.account_entries("summary_produced");
    assert_eq!(
        produced.len(),
        2,
        "the seed and exactly one more: {produced:?}"
    );
    assert_eq!(produced[1]["body"]["date"], "2026-12-29");
    assert_eq!(produced[1]["body"]["late"], true);
    let sent = rig.channel.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("late"), "{}", sent[0]);
}

#[tokio::test]
async fn the_summary_holds_no_balance_and_no_credential() {
    let rig = Rig::new();
    rig.set_min_severity("info");
    let mut sender = rig
        .sender()
        .with_summary_source(source_of(vec![scripted_day()]));
    seed_summary(&rig, "2026-12-28");
    rig.secs(5 * 60 + 5);
    sender.tick().await.expect("tick");
    let text = rig.channel.sent().remove(0);
    assert_eq!(
        guard::check(&text, Some("https://hooks.example.test/x/SECRET")),
        Ok(())
    );
    let lower = text.to_lowercase();
    for word in ["balance", "total equity", "credential", "token", "api key"] {
        assert!(!lower.contains(word), "{word} in {text}");
    }
    let log = serde_json::to_string(&rig.account.account_entries("summary_produced")).unwrap();
    for word in ["balance", "total_equity", "free", "allocation"] {
        assert!(!log.to_lowercase().contains(word), "{word} in {log}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_summary_hour_route_records_an_operator_action_and_refuses_bad_requests() {
    let dash = alerts_dash::live().await;
    let client = DashboardClient::new(dash.addr, dash.secret.clone());
    let path = "/api/settings/notify.summary_hour";
    assert_eq!(dash.store.snapshot().unwrap().settings.summary_hour, 0);

    let ok = client.post(path, &json!({"value": 3})).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    let body: Value = serde_json::from_str(&ok.body).expect("JSON");
    assert_eq!(
        (body["previous"].as_u64(), body["new"].as_u64()),
        (Some(0), Some(3))
    );
    assert!(body["at"].is_string());
    assert_eq!(dash.store.snapshot().unwrap().settings.summary_hour, 3);
    let actions = dash.account.account_entries("operator_action");
    assert_eq!(actions.len(), 1, "{actions:?}");
    let action = &actions[0]["body"];
    assert_eq!(action["action"], "notification_setting_changed");
    assert_eq!(action["key"], "notify.summary_hour");
    assert_eq!(
        (action["previous"].as_u64(), action["new"].as_u64()),
        (Some(0), Some(3))
    );
    assert_eq!(action["outcome"], "recorded");
    assert!(action["action_id"].is_string() && action["dashboard_instance_id"].is_string());

    // Out of range and malformed values: 400 in three parts, nothing recorded.
    let before = dash.account.read_account_log().len();
    for bad in [
        json!({"value": 24}),
        json!({"value": -1}),
        json!({"value": "3"}),
        json!({"value": 1.5}),
        json!({}),
        json!({"value": 3, "extra": 1}),
    ] {
        let response = client.post(path, &bad).await;
        assert_eq!(response.status, 400, "{bad}: {}", response.body);
        let body: Value = serde_json::from_str(&response.body).expect("JSON error");
        for part in ["what_happened", "what_system_did", "what_to_do"] {
            assert!(body[part].as_str().is_some_and(|t| !t.is_empty()), "{body}");
        }
    }
    assert_eq!(dash.account.read_account_log().len(), before);

    // The request guard: no token, a foreign origin: no change.
    let mut no_token = client.headers();
    no_token.retain(|(name, _)| !name.eq_ignore_ascii_case("x-actrader-session"));
    let refused = client.post_with(path, &json!({"value": 7}), no_token).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    let mut foreign = client.headers();
    foreign.retain(|(name, _)| !name.eq_ignore_ascii_case("origin"));
    foreign.push(("Origin".into(), "http://evil.example".into()));
    let refused = client.post_with(path, &json!({"value": 7}), foreign).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(dash.store.snapshot().unwrap().settings.summary_hour, 3);

    // Kept across a restart: a new handle on the same log reads the same value.
    let clock: Arc<dyn Clock> = dash.account.clock.clone();
    let reopened = AccountStore::open(&dash.account.paths, clock).expect("reopen");
    assert_eq!(reopened.snapshot().unwrap().settings.summary_hour, 3);

    // A reopened stopped Instance cannot change it.
    let stopped = alerts_dash::stopped().await;
    let client = DashboardClient::new(stopped.addr, stopped.secret.clone());
    let response = client.post(path, &json!({"value": 5})).await;
    assert_eq!(response.status, 409, "{}", response.body);
    assert!(
        stopped
            .account
            .account_entries("operator_action")
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_hour_is_applied_by_the_sender_within_thirty_seconds() {
    let dash = alerts_dash::live().await;
    let client = DashboardClient::new(dash.addr, dash.secret.clone());
    let channel = actrader::notify::channel::FakeChannel::new();
    let clock: Arc<dyn Clock> = dash.account.clock.clone();
    let ids: Arc<dyn actrader::ids::IdGenerator> = dash.account.ids.clone();
    let mut sender = actrader::notify::sender::Sender::new(
        dash.store.clone(),
        clock,
        ids,
        dash.writer,
        Arc::new(actrader::notify::channel::FixedChannelSource::with_channel(
            Arc::new(channel.clone()),
        )),
        dash.account.paths.clone(),
        "http://127.0.0.1:7777",
    )
    .with_summary_source(source_of(Vec::new()));
    dash.store
        .transact(&dash.writer, |_| {
            vec![NewEntry::new(
                EntryKind::SummaryProduced,
                json!({"date": "2026-12-28", "late": false, "summary": {}}),
            )]
        })
        .unwrap();

    let ok = client
        .post("/api/settings/notify.summary_hour", &json!({"value": 3}))
        .await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    // 00:10 is past 00:05, but the Operator moved the summary to 03:05.
    dash.account
        .advance(std::time::Duration::from_secs(10 * 60));
    sender.tick().await.expect("tick");
    assert!(
        !dash
            .store
            .snapshot()
            .unwrap()
            .summaries
            .contains_key("2026-12-29")
    );
    dash.account
        .advance(std::time::Duration::from_secs(2 * 3600 + 56 * 60));
    sender.tick().await.expect("tick");
    assert!(
        dash.store
            .snapshot()
            .unwrap()
            .summaries
            .contains_key("2026-12-29")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_alert_centre_lists_the_summary_and_its_detail_shows_the_stored_figures() {
    let dash = alerts_dash::live().await;
    let computed = compute(date!(2026 - 12 - 29), false, &[scripted_day()]);
    let alert_id = actrader::alerts::AlertId::generate(&*dash.account.ids);
    dash.store
        .transact(&dash.writer, |_| {
            vec![
                NewEntry::new(
                    EntryKind::SummaryProduced,
                    json!({"date": computed.date, "late": false, "summary": computed}),
                ),
                NewEntry::new(
                    EntryKind::AlertRaised,
                    actrader::notify::summary::alert_body(alert_id, &computed),
                ),
            ]
        })
        .expect("seed the summary");

    let list = dash.api_alerts("").await;
    let found = list["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["alert_id"] == alert_id.to_string())
        .expect("the summary is in the alert centre");
    assert_eq!(found["severity"], "info");
    assert_eq!(found["type"], "daily_summary");

    let page = dash.get(&format!("/alerts/{alert_id}")).await;
    assert_eq!(page.status, 200, "{}", page.body);
    for expected in [
        "Daily summary for 2026-12-29",
        "8.00 USDT (change 10.00 USDT less AI spend 2.00 USDT; 1 AI costs unknown)",
        "2 opened, 2 closed; fees 0.70 USDT",
        "instance-daily-loss",
    ] {
        assert!(page.body.contains(expected), "{expected}\n{}", page.body);
    }
    assert!(!page.body.to_lowercase().contains("balance"));
}
