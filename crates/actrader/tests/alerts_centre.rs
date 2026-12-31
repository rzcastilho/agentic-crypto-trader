//! US1 (013): the alert centre (quickstart #2-#3, FR-011-FR-013). Hermetic: loopback only, a
//! manual clock, alerts seeded into the account log the way the evaluator writes them.

#[path = "common/alerts_dash.rs"]
mod alerts_dash;
mod common;

use alerts_dash::{approval, entry, halt};
use serde_json::Value;
use std::time::Duration;

fn ids(view: &Value) -> Vec<String> {
    view["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["alert_id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_approval_is_one_action_required_alert_with_its_link() {
    let dash = alerts_dash::live().await;
    let id = dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "req-1",
        approval("BTC/USDT"),
        "/approval/req-1",
    );

    let view = dash.api_alerts("").await;
    assert_eq!(view["counts"]["action_required"], 1);
    assert_eq!(view["counts"]["warning"], 0);
    let alert = &view["alerts"][0];
    assert_eq!(alert["alert_id"], id.to_string());
    assert_eq!(alert["severity"], "action_required");
    assert_eq!(alert["symbol"], "‼");
    assert_eq!(alert["type"], "approval_pending");
    assert_eq!(alert["state"], "active");
    assert_eq!(alert["link"], "/approval/req-1");
    assert_eq!(alert["stored"], false);
    assert!(alert["description"].as_str().unwrap().contains("BTC/USDT"));
    assert_eq!(alert["instance_label"]["name"], "alpha");

    let page = dash.get("/alerts").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("data-controls=\"true\""));
    assert!(page.body.contains("id=\"needs-attention\""));
    // Severity is a symbol and text, never colour alone.
    assert!(page.body.contains("‼"));
    assert!(page.body.contains("Action required"));
    assert!(page.body.contains("href=\"/approval/req-1\""));
    assert!(page.body.contains(&format!("href=\"/alerts/{id}\"")));
    assert!(page.body.contains("data-action=\"acknowledge\""));
    assert!(!page.body.contains("data-action=\"dismiss\""));

    let detail = dash.get(&format!("/alerts/{id}")).await;
    assert_eq!(detail.status, 200);
    assert!(detail.body.contains("href=\"/approval/req-1\""));
    assert_eq!(dash.get("/alerts/not-an-id").await.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn acknowledging_is_an_account_operator_action_and_is_idempotent() {
    let dash = alerts_dash::live().await;
    let id = dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "req-1",
        approval("BTC/USDT"),
        "/approval/req-1",
    );
    dash.account.advance(Duration::from_secs(30));

    let ack = dash.post(&format!("/api/alerts/{id}/acknowledge")).await;
    assert_eq!(ack.status, 200, "{}", ack.body);
    let body: Value = serde_json::from_str(&ack.body).unwrap();
    assert_eq!(body["state"], "acknowledged");
    assert_eq!(body["at"], "2026-12-30T00:00:30Z");

    let actions = dash.account.account_entries("operator_action");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["body"]["action"], "alert_acknowledged");
    assert_eq!(actions[0]["body"]["alert_id"], id.to_string());
    assert_eq!(
        actions[0]["body"]["dashboard_instance_id"],
        dash.writer.to_string()
    );

    // Acknowledging does not clear the condition: it stays active, counted, no longer pinned.
    let view = dash.api_alerts("").await;
    assert_eq!(view["alerts"][0]["state"], "acknowledged");
    assert!(view["alerts"][0]["acknowledged_at"].is_string());
    assert_eq!(view["counts"]["action_required"], 1);

    let again = dash.post(&format!("/api/alerts/{id}/acknowledge")).await;
    assert_eq!(again.status, 200);
    let body: Value = serde_json::from_str(&again.body).unwrap();
    assert_eq!(body["state"], "already_acknowledged");
    assert!(body["message"].is_string());
    assert_eq!(dash.account.account_entries("operator_action").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_alert_resolved_before_the_operator_acts_says_so() {
    let dash = alerts_dash::live().await;
    let id = dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "req-1",
        approval("BTC/USDT"),
        "/approval/req-1",
    );
    dash.clear(id);

    let view = dash.api_alerts("").await;
    assert_eq!(view["alerts"][0]["state"], "resolved");
    assert!(view["alerts"][0]["cleared_at"].is_string());
    assert_eq!(view["counts"]["action_required"], 0);

    let ack = dash.post(&format!("/api/alerts/{id}/acknowledge")).await;
    assert_eq!(ack.status, 200);
    let body: Value = serde_json::from_str(&ack.body).unwrap();
    assert_eq!(body["state"], "already_resolved");
}

#[tokio::test(flavor = "multi_thread")]
async fn acknowledge_needs_action_required_and_dismiss_needs_the_others() {
    let dash = alerts_dash::live().await;
    let ar = dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "req-1",
        approval("BTC/USDT"),
        "/approval/req-1",
    );
    let warning = dash.raise(
        dash.writer,
        "halt",
        "warning",
        "daily-loss",
        halt("daily-loss"),
        "/",
    );

    let refused = dash
        .post(&format!("/api/alerts/{warning}/acknowledge"))
        .await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    let body: Value = serde_json::from_str(&refused.body).unwrap();
    for part in ["what_happened", "what_system_did", "what_to_do"] {
        assert!(body[part].as_str().is_some_and(|t| !t.is_empty()), "{part}");
    }
    let refused = dash.post(&format!("/api/alerts/{ar}/dismiss")).await;
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(dash.account.account_entries("operator_action").is_empty());

    // A Warning is dismissed: it leaves the default list, shows under the filter and still counts.
    let dismissed = dash.post(&format!("/api/alerts/{warning}/dismiss")).await;
    assert_eq!(dismissed.status, 200, "{}", dismissed.body);
    let body: Value = serde_json::from_str(&dismissed.body).unwrap();
    assert_eq!(body["state"], "dismissed");
    let default = dash.api_alerts("").await;
    assert_eq!(ids(&default), vec![ar.to_string()]);
    assert_eq!(default["counts"]["warning"], 1);
    let only = dash.api_alerts("?state=dismissed").await;
    assert_eq!(ids(&only), vec![warning.to_string()]);
    assert!(only["alerts"][0]["dismissed_at"].is_string());

    let again = dash.post(&format!("/api/alerts/{warning}/dismiss")).await;
    let body: Value = serde_json::from_str(&again.body).unwrap();
    assert_eq!(body["state"], "already_dismissed");

    let missing = dash
        .post("/api/alerts/00000000-0000-7000-8000-000000000000/acknowledge")
        .await;
    assert_eq!(missing.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn filters_and_counts_span_instances() {
    let mut dash = alerts_dash::live().await;
    // The fixture's own Instance id comes from the same sequence as the harness's first one.
    let first = dash.account.add_instance();
    let other = dash.account.add_instance();
    assert_ne!(other, dash.writer);
    assert_ne!(first, other);
    let a = dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "r1",
        approval("BTC/USDT"),
        "/approval/r1",
    );
    let b = dash.raise(
        other,
        "halt",
        "warning",
        "daily-loss",
        halt("daily-loss"),
        "/",
    );
    let c = dash.raise(other, "entry", "info", "t1", entry("ETH/USDT"), "/trade/t1");
    dash.clear(c);

    let all = dash.api_alerts("").await;
    assert_eq!(all["alerts"].as_array().unwrap().len(), 3);
    assert_eq!(all["counts"]["action_required"], 1);
    assert_eq!(all["counts"]["warning"], 1);
    assert_eq!(all["counts"]["info"], 0, "the cleared Info is not active");
    // Pinned first: the unacknowledged Action-required alert.
    assert_eq!(ids(&all)[0], a.to_string());

    let by_instance = dash.api_alerts(&format!("?instance={other}")).await;
    assert_eq!(ids(&by_instance), vec![b.to_string(), c.to_string()]);
    assert_eq!(by_instance["counts"]["action_required"], 0);
    let by_severity = dash.api_alerts("?severity=warning").await;
    assert_eq!(ids(&by_severity), vec![b.to_string()]);
    let by_state = dash.api_alerts("?state=resolved").await;
    assert_eq!(ids(&by_state), vec![c.to_string()]);
    let both = dash
        .api_alerts(&format!("?instance={other}&state=active"))
        .await;
    assert_eq!(ids(&both), vec![b.to_string()]);

    let bad = dash.get("/api/alerts?severity=loud").await;
    assert_eq!(bad.status, 400);
    let body: Value = serde_json::from_str(&bad.body).unwrap();
    assert!(body["what_to_do"].is_string());
    assert_eq!(dash.get("/alerts?state=nope").await.status, 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn since_last_visit_counts_alerts_raised_after_the_previous_opening() {
    let dash = alerts_dash::live().await;
    dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "r1",
        approval("BTC/USDT"),
        "/approval/r1",
    );
    // First opening: nothing was seen before, so everything is new; the opening is recorded.
    let first = dash.get("/alerts").await;
    assert!(first.body.contains("data-field=\"since-last-visit\">1<"));
    assert_eq!(dash.account.account_entries("last_visit").len(), 1);

    dash.account.advance(Duration::from_secs(120));
    dash.raise(
        dash.writer,
        "halt",
        "warning",
        "daily-loss",
        halt("daily-loss"),
        "/",
    );
    // The JSON view counts from the last recorded visit and records nothing.
    let view = dash.api_alerts("").await;
    assert_eq!(view["since_last_visit"], 1);
    assert_eq!(dash.account.account_entries("last_visit").len(), 1);

    let second = dash.get("/alerts").await;
    assert!(second.body.contains("data-field=\"since-last-visit\">1<"));
    assert_eq!(dash.account.account_entries("last_visit").len(), 2);

    // Reopened within a minute: counts from the previous opening, appends nothing.
    dash.account.advance(Duration::from_secs(10));
    let third = dash.get("/alerts").await;
    assert!(third.body.contains("data-field=\"since-last-visit\">0<"));
    assert_eq!(dash.account.account_entries("last_visit").len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_instance_page_shows_active_counts_and_the_link_live_and_stopped() {
    for dash in [alerts_dash::live().await, alerts_dash::stopped().await] {
        dash.raise(
            dash.writer,
            "approval_pending",
            "action_required",
            "r1",
            approval("BTC/USDT"),
            "/approval/r1",
        );
        dash.raise(
            dash.writer,
            "halt",
            "warning",
            "daily-loss",
            halt("daily-loss"),
            "/",
        );
        dash.raise(
            dash.writer,
            "halt",
            "warning",
            "weekly-loss",
            halt("weekly-loss"),
            "/",
        );
        // The live page may still be loading its first state.
        let mut body = String::new();
        for _ in 0..40 {
            body = dash.get("/").await.body;
            if body.contains("id=\"alerts-link\"") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(body.contains("id=\"alerts-link\""), "{body}");
        assert!(body.contains("data-field=\"alerts-action-required\">1<"));
        assert!(body.contains("data-field=\"alerts-warning\">2<"));
        assert!(body.contains("href=\"/alerts\""));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_stopped_instance_reads_the_centre_without_controls() {
    let dash = alerts_dash::stopped().await;
    let id = dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "r1",
        approval("BTC/USDT"),
        "/approval/r1",
    );
    let page = dash.get("/alerts").await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("data-controls=\"false\""));
    assert!(!page.body.contains("data-action="));
    assert!(page.body.contains("Action required"));
    // Reading it appends nothing.
    assert!(dash.account.account_entries("last_visit").is_empty());
    let view = dash.api_alerts("").await;
    assert_eq!(view["alerts"][0]["stored"], true);

    let refused = dash.post(&format!("/api/alerts/{id}/acknowledge")).await;
    assert_eq!(refused.status, 409);
    assert!(dash.account.account_entries("operator_action").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn external_text_is_escaped() {
    let dash = alerts_dash::live().await;
    dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "r1",
        approval("<script>alert(1)</script>"),
        "/approval/r1",
    );
    let page = dash.get("/alerts").await;
    assert!(!page.body.contains("<script>alert(1)"));
    assert!(page.body.contains("&lt;script&gt;"));
    let detail_id = dash.api_alerts("").await["alerts"][0]["alert_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let detail = dash.get(&format!("/alerts/{detail_id}")).await;
    assert!(!detail.body.contains("<script>alert(1)"));
}
