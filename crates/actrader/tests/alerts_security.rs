//! US1 (013): the alert routes sit behind the request guard (quickstart #27, FR-012, NFR-3.3):
//! no session token, no Origin or a foreign one, a foreign Host, all refuse and change nothing;
//! a reopened stopped Instance has no controls. Hermetic: loopback only.

#[path = "common/alerts_dash.rs"]
mod alerts_dash;
mod common;

use alerts_dash::{AlertsDash, approval, halt};
use common::dashboard::request;

async fn send(dash: &AlertsDash, method: &str, path: &str, headers: Vec<(String, String)>) -> u16 {
    let (addr, method, path) = (dash.addr, method.to_owned(), path.to_owned());
    tokio::task::spawn_blocking(move || {
        let pairs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        request(addr, &method, &path, &pairs).status
    })
    .await
    .unwrap()
}

fn h(name: &str, value: impl Into<String>) -> (String, String) {
    (name.to_owned(), value.into())
}

async fn matrix(dash: AlertsDash, past_the_guard: u16) {
    let ar = dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "r1",
        approval("BTC/USDT"),
        "/approval/r1",
    );
    let warning = dash.raise(dash.writer, "halt", "warning", "d", halt("d"), "/");
    let port = dash.addr.port();
    let origin = h("Origin", format!("http://127.0.0.1:{port}"));
    let token = h("x-actrader-session", dash.secret.clone());
    let before = dash.account.read_account_log().len();
    let routes = [
        format!("/api/alerts/{ar}/acknowledge"),
        format!("/api/alerts/{warning}/dismiss"),
        "/api/notifications/test".to_owned(),
        "/api/settings/notify.min_severity".to_owned(),
    ];
    for path in &routes {
        let cases = [
            ("no origin", vec![token.clone()]),
            ("null origin", vec![h("Origin", "null"), token.clone()]),
            (
                "foreign origin",
                vec![h("Origin", "http://evil.example"), token.clone()],
            ),
            (
                "foreign referer",
                vec![h("Referer", "http://evil.example/x"), token.clone()],
            ),
            ("no token", vec![origin.clone()]),
            (
                "wrong token",
                vec![origin.clone(), h("x-actrader-session", "0".repeat(64))],
            ),
            (
                "foreign host",
                vec![h("Host", "evil.com"), origin.clone(), token.clone()],
            ),
        ];
        for (what, headers) in cases {
            let status = send(&dash, "POST", path, headers).await;
            assert!(
                status == 403 || status == 421,
                "{path} / {what}: status {status}"
            );
        }
    }
    assert_eq!(
        dash.account.read_account_log().len(),
        before,
        "nothing changed"
    );
    // The right origin and token get through to the handler.
    let ok = send(
        &dash,
        "POST",
        &format!("/api/alerts/{ar}/acknowledge"),
        vec![origin, token],
    )
    .await;
    assert_eq!(ok, past_the_guard);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_alert_actions_refuse_unguarded_requests_on_a_live_dashboard() {
    matrix(alerts_dash::live().await, 200).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_alert_actions_refuse_unguarded_requests_on_a_stopped_dashboard() {
    matrix(alerts_dash::stopped().await, 409).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_alert_pages_refuse_a_foreign_host_and_show_no_controls_when_stopped() {
    let dash = alerts_dash::stopped().await;
    dash.raise(
        dash.writer,
        "approval_pending",
        "action_required",
        "r1",
        approval("BTC/USDT"),
        "/approval/r1",
    );
    for path in ["/alerts", "/api/alerts"] {
        let status = send(&dash, "GET", path, vec![h("Host", "evil.com")]).await;
        assert_eq!(status, 421, "{path}");
    }
    let page = dash.get("/alerts").await;
    assert!(!page.body.contains("<button"));
}
