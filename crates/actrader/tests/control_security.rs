//! Hostile requests against the control routes (feature 010, SC-011, NFR-7.1/7.2): twenty requests
//! with a bad Host, a foreign or missing Origin, a missing or wrong session token, replayed,
//! expired, mismatched or unknown confirm tokens, unknown fields and unknown actions. Every one is
//! refused, and afterwards nothing has changed: no Operator Action on the trail, no order requested,
//! no Instance state written. Hermetic: loopback only, manual clock.
mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration as StdDuration;

use actrader::approval::threshold::TokenSource;
use actrader::dashboard::control::ControlRoutes;
use actrader::dashboard::guard::{Guard, SessionSecret};
use actrader::market::driver::SharedMarket;
use common::approval::DashboardClient;
use common::control::{DeskRig, open_position};
use common::dashboard::{FixedSecret, Fixture, paper_file};
use common::execution::ExecRig;
use serde_json::{Value, json};

/// Tokens `t1`, `t2`, ... so a test can name them.
struct CountingTokens(AtomicU32);

impl TokenSource for CountingTokens {
    fn next_token(&self) -> String {
        format!("t{}", self.0.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

struct Served {
    rig: DeskRig,
    client: DashboardClient,
    addr: SocketAddr,
    _fixture: Fixture,
}

fn body(response: &common::Response) -> Value {
    serde_json::from_str(&response.body)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", response.body))
}

async fn serve() -> Served {
    let exec = ExecRig::start();
    open_position(&exec).await;
    let rig = DeskRig::start(exec, 0);
    let fixture = Fixture::new().with_paper_account(&paper_file("360", true));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let record = actrader::store::read_record(
        &fixture
            .paths
            .record_file(&fixture.id.parse().expect("instance id")),
    )
    .expect("record");
    let market: SharedMarket = Arc::new(RwLock::new(None));
    let (source, _task) = actrader::dashboard::source::live(
        Arc::new(RwLock::new(record)),
        market,
        Arc::default(),
        fixture.records_dir(),
        rig.rig.harness.clock.clone(),
        actrader::dashboard::activity::ActivityLog::new(),
    );
    let routes = ControlRoutes::new(
        rig.desk.clone(),
        Arc::new(CountingTokens(AtomicU32::new(0))),
        rig.rig.harness.ids.clone(),
        rig.rig.harness.clock.clone(),
    );
    let secret = SessionSecret::generate(&FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router_with_control(
        source,
        Guard::new(addr.port(), secret),
        Some(routes),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    Served {
        rig,
        client: DashboardClient::new(addr, hex),
        addr,
        _fixture: fixture,
    }
}

/// The legitimate headers with `name` removed.
fn without(served: &Served, name: &str) -> Vec<(String, String)> {
    served
        .client
        .headers()
        .into_iter()
        .filter(|(n, _)| !n.eq_ignore_ascii_case(name))
        .collect()
}

/// The legitimate headers with `name` set to `value`.
fn with(served: &Served, name: &str, value: &str) -> Vec<(String, String)> {
    let mut headers = without(served, name);
    headers.push((name.to_owned(), value.to_owned()));
    headers
}

async fn token_for(served: &Served, action: &str, params: &Value) -> String {
    let shown = served
        .client
        .post(&format!("/api/control/{action}/preview"), params)
        .await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    body(&shown)["confirm_token"].as_str().unwrap().to_owned()
}

fn confirmed(params: &Value, token: &str) -> Value {
    let mut sent = params.clone();
    sent["confirm_token"] = json!(token);
    sent
}

/// Everything a control could change: the whole trail, in order.
fn trail_text(served: &Served) -> String {
    std::fs::read_to_string(served.rig.rig.dir.path().join("trail.jsonl")).expect("trail")
}

#[tokio::test(start_paused = true)]
async fn twenty_hostile_requests_change_nothing() {
    let served = serve().await;
    let stop = json!({ "new_stop": "99" });
    let nothing = json!({});

    // Tokens issued up front: `t1` for close, `t2` for tighten-stop, then the expiry pair.
    let close_token = token_for(&served, "close", &nothing).await;
    let stop_token = token_for(&served, "tighten-stop", &stop).await;
    let expired_token = token_for(&served, "close", &nothing).await;
    let before = trail_text(&served);

    // The guard's refusals: a Host that is not this dashboard, then Origin and session token.
    let port = served.addr.port();
    let guarded = [
        ("a foreign Host", with(&served, "Host", "evil.example")),
        (
            "the loopback name on another port",
            with(
                &served,
                "Host",
                &format!("127.0.0.1:{}", port.wrapping_add(1)),
            ),
        ),
        (
            "a look-alike Host",
            with(&served, "Host", &format!("127.0.0.1.evil.example:{port}")),
        ),
        (
            "a foreign Origin",
            with(&served, "Origin", "http://evil.example"),
        ),
        ("a null Origin", with(&served, "Origin", "null")),
        (
            "the right host on another port as Origin",
            with(
                &served,
                "Origin",
                &format!("http://127.0.0.1:{}", port.wrapping_add(1)),
            ),
        ),
        ("no Origin and no Referer", without(&served, "Origin")),
        ("no session token", without(&served, "x-actrader-session")),
        (
            "a wrong session token",
            with(&served, "x-actrader-session", &"0".repeat(64)),
        ),
        (
            "an empty session token",
            with(&served, "x-actrader-session", ""),
        ),
        (
            "a truncated session token",
            with(&served, "x-actrader-session", &served.client.token[..32]),
        ),
    ];
    let mut sent = 0;
    for (what, headers) in guarded {
        let response = served
            .client
            .post_with(
                "/api/control/close",
                &confirmed(&nothing, &close_token),
                headers,
            )
            .await;
        assert!(
            matches!(response.status, 403 | 421),
            "{what}: {} {}",
            response.status,
            response.body
        );
        sent += 1;
    }

    // Confirm tokens that are not the right one for what is sent.
    let confirm = |action: &'static str, params: Value| {
        let served = &served;
        async move {
            served
                .client
                .post(&format!("/api/control/{action}"), &params)
                .await
        }
    };
    // A token issued for another action.
    let r = confirm("close", confirmed(&nothing, &stop_token)).await;
    assert_eq!(r.status, 409, "mismatched action: {}", r.body);
    // The spent token with the right action and parameters (a replay).
    let r = confirm("tighten-stop", confirmed(&stop, &stop_token)).await;
    assert_eq!(r.status, 409, "replayed: {}", r.body);
    // Parameters that differ from the previewed ones.
    let other = token_for(&served, "tighten-stop", &stop).await;
    let r = confirm(
        "tighten-stop",
        confirmed(&json!({ "new_stop": "99.5" }), &other),
    )
    .await;
    assert_eq!(r.status, 409, "mismatched parameters: {}", r.body);
    // A token nobody issued, and none at all.
    let r = confirm("close", confirmed(&nothing, "forged")).await;
    assert_eq!(r.status, 409, "unknown token: {}", r.body);
    let r = confirm("close", nothing.clone()).await;
    assert_eq!(r.status, 409, "no token: {}", r.body);
    // Past five minutes on the fake clock.
    served
        .rig
        .rig
        .harness
        .clock
        .advance(StdDuration::from_secs(5 * 60 + 1));
    let r = confirm("close", confirmed(&nothing, &expired_token)).await;
    assert_eq!(r.status, 409, "expired: {}", r.body);
    assert_eq!(body(&r)["error"], "confirmation_required");
    sent += 6;

    // Fields and actions the routes do not know.
    let r = confirm(
        "close",
        confirmed(&json!({ "also_flatten": true }), &close_token),
    )
    .await;
    assert_eq!(r.status, 400, "unknown field on confirm: {}", r.body);
    let r = confirm("close/preview", json!({ "origin": "cli" })).await;
    assert_eq!(r.status, 400, "unknown field on preview: {}", r.body);
    let r = confirm("explode/preview", nothing.clone()).await;
    assert_eq!(r.status, 404, "unknown action: {}", r.body);
    assert_eq!(sent + 3, 20, "twenty requests");

    // Nothing changed: the trail is byte for byte what it was, no order was asked for.
    assert_eq!(trail_text(&served), before, "the trail did not move");
    assert!(
        served
            .rig
            .trail_entries()
            .iter()
            .all(|(kind, _)| kind != "operator_action"),
        "no Operator Action"
    );
    assert_eq!(served.rig.order_requests("close"), 0, "no flatten order");
}
