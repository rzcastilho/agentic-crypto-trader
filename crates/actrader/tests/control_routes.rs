//! The guarded control routes (feature 010, contracts/dashboard-control-http.md): all twelve
//! preview/action routes are reachable; a confirm token is single-use, expires after five minutes
//! on the fake clock and is refused when the action, its parameters or the text differ; status
//! codes 200/400/403/409/503 carry NFR-7.4 error bodies. Hermetic: loopback only, manual clock.
mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration as StdDuration;

use actrader::approval::threshold::TokenSource;
use actrader::dashboard::control::{ACTIONS, ControlRoutes};
use actrader::dashboard::guard::{Guard, SessionSecret};
use actrader::market::driver::SharedMarket;
use common::approval::DashboardClient;
use common::control::{DeskRig, open_position};
use common::dashboard::{FixedSecret, Fixture, paper_file};
use common::execution::ExecRig;
use serde_json::{Value, json};
use uuid::Uuid;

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
    _fixture: Fixture,
}

fn body(response: &common::Response) -> Value {
    serde_json::from_str(&response.body)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", response.body))
}

async fn serve(text: Option<Arc<dyn Fn() -> String + Send + Sync>>, controls: bool) -> Served {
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
    // The desk of the rig answers the routes' requests.
    let desk = rig.desk.clone();
    let mut routes = ControlRoutes::new(
        desk,
        Arc::new(CountingTokens(AtomicU32::new(0))),
        rig.rig.harness.ids.clone(),
        rig.rig.harness.clock.clone(),
    );
    if let Some(text) = text {
        routes = routes.with_text(Arc::new(move |_| text()));
    }
    let secret = SessionSecret::generate(&FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router_with_control(
        source,
        Guard::new(addr.port(), secret),
        controls.then_some(routes),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    Served {
        rig,
        client: DashboardClient::new(addr, hex),
        _fixture: fixture,
    }
}

fn parameters(action: &str) -> Value {
    match action {
        "kill" => json!({ "choice": "keep_positions" }),
        "resume" => json!({ "kind": "killed" }),
        "cancel-entry" => json!({ "order_id": Uuid::now_v7() }),
        "tighten-stop" => json!({ "new_stop": "99" }),
        _ => json!({}),
    }
}

async fn preview(served: &Served, action: &str, params: &Value) -> common::Response {
    served
        .client
        .post(&format!("/api/control/{action}/preview"), params)
        .await
}

async fn act(served: &Served, action: &str, token: &str, params: &Value) -> common::Response {
    let mut sent = params.clone();
    sent["confirm_token"] = json!(token);
    served
        .client
        .post(&format!("/api/control/{action}"), &sent)
        .await
}

#[tokio::test(start_paused = true)]
async fn all_twelve_routes_are_reachable() {
    for action in ACTIONS {
        let served = serve(None, true).await;
        let params = parameters(action);
        let shown = preview(&served, action, &params).await;
        assert_eq!(shown.status, 200, "{action} preview: {}", shown.body);
        let shown = body(&shown);
        assert!(
            shown["text"].as_str().is_some_and(|t| !t.is_empty()),
            "{action}"
        );
        assert!(shown["figures"].is_object());
        assert_eq!(shown["stale_warning"], true, "no market view yet");
        let token = shown["confirm_token"].as_str().unwrap().to_owned();
        let done = act(&served, action, &token, &params).await;
        assert_eq!(done.status, 200, "{action}: {}", done.body);
        let answer = body(&done);
        assert!(
            ["done", "no_change", "refused"].contains(&answer["outcome"].as_str().unwrap()),
            "{action}: {answer}"
        );
        assert!(answer["status"]["state"].is_string());
    }
}

#[tokio::test(start_paused = true)]
async fn a_confirm_token_is_single_use() {
    let served = serve(None, true).await;
    let params = parameters("tighten-stop");
    let token = body(&preview(&served, "tighten-stop", &params).await)["confirm_token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        act(&served, "tighten-stop", &token, &params).await.status,
        200
    );
    let again = act(&served, "tighten-stop", &token, &params).await;
    assert_eq!(again.status, 409, "{}", again.body);
    assert_eq!(
        served
            .rig
            .trail_entries()
            .iter()
            .filter(|(kind, _)| kind == "operator_action")
            .count(),
        1,
        "acted once"
    );
}

#[tokio::test(start_paused = true)]
async fn a_token_expires_after_five_minutes_on_the_fake_clock() {
    let served = serve(None, true).await;
    let params = parameters("close");
    let fresh = body(&preview(&served, "close", &params).await)["confirm_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let stale = body(&preview(&served, "close", &params).await)["confirm_token"]
        .as_str()
        .unwrap()
        .to_owned();
    served
        .rig
        .rig
        .harness
        .clock
        .advance(StdDuration::from_secs(5 * 60));
    // Exactly five minutes: still valid. One second more: expired.
    assert_eq!(act(&served, "close", &fresh, &params).await.status, 200);
    served
        .rig
        .rig
        .harness
        .clock
        .advance(StdDuration::from_secs(1));
    let late = act(&served, "close", &stale, &params).await;
    assert_eq!(late.status, 409, "{}", late.body);
    assert_eq!(body(&late)["error"], "confirmation_required");
}

#[tokio::test(start_paused = true)]
async fn a_token_is_refused_when_the_action_or_its_parameters_differ() {
    let served = serve(None, true).await;
    let params = parameters("tighten-stop");
    let token = || async {
        body(&preview(&served, "tighten-stop", &params).await)["confirm_token"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // Another action.
    let t = token().await;
    assert_eq!(act(&served, "close", &t, &json!({})).await.status, 409);
    // Other parameters.
    let t = token().await;
    let other = json!({ "new_stop": "99.5" });
    assert_eq!(act(&served, "tighten-stop", &t, &other).await.status, 409);
    // The refused token is spent: the right parameters no longer work with it.
    assert_eq!(act(&served, "tighten-stop", &t, &params).await.status, 409);
    // An unknown token and no token.
    assert_eq!(
        act(&served, "tighten-stop", "nope", &params).await.status,
        409
    );
    let no_token = served
        .client
        .post("/api/control/tighten-stop", &params)
        .await;
    assert_eq!(no_token.status, 409, "{}", no_token.body);
    assert_eq!(
        served
            .rig
            .trail_entries()
            .iter()
            .filter(|(kind, _)| kind == "operator_action")
            .count(),
        0,
        "nothing was recorded"
    );
}

#[tokio::test(start_paused = true)]
async fn a_token_is_refused_when_the_text_differs() {
    let shown = Arc::new(AtomicU32::new(0));
    let text: Arc<dyn Fn() -> String + Send + Sync> = {
        let shown = Arc::clone(&shown);
        Arc::new(move || {
            format!(
                "Sells the position (state {})",
                shown.load(Ordering::SeqCst)
            )
        })
    };
    let served = serve(Some(text), true).await;
    let params = parameters("close");
    let first = preview(&served, "close", &params).await;
    assert_eq!(body(&first)["text"], "Sells the position (state 0)");
    let token = body(&first)["confirm_token"].as_str().unwrap().to_owned();
    // The state the text describes moves on between the preview and the confirm.
    shown.store(1, Ordering::SeqCst);
    let late = act(&served, "close", &token, &params).await;
    assert_eq!(late.status, 409, "{}", late.body);
}

#[tokio::test(start_paused = true)]
async fn status_codes_and_error_bodies() {
    let served = serve(None, true).await;
    // 400: an unknown field, a bad decimal, an unknown action's body.
    for (path, sent) in [
        ("/api/control/close/preview", json!({ "extra": 1 })),
        (
            "/api/control/kill/preview",
            json!({ "choice": "sell_half" }),
        ),
        (
            "/api/control/tighten-stop/preview",
            json!({ "new_stop": "ninety" }),
        ),
        ("/api/control/tighten-stop/preview", json!({})),
    ] {
        let response = served.client.post(path, &sent).await;
        assert_eq!(response.status, 400, "{path}: {}", response.body);
        let error = body(&response);
        for field in ["what", "did", "next"] {
            assert!(
                error[field].as_str().is_some_and(|t| !t.is_empty()),
                "{path}: {error}"
            );
        }
    }
    let unknown = served
        .client
        .post("/api/control/explode/preview", &json!({}))
        .await;
    assert_eq!(unknown.status, 404);
    // 403: the guard refuses a request without the session token; it is not an Operator Action.
    let headers: Vec<(String, String)> = served
        .client
        .headers()
        .into_iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("x-actrader-session"))
        .collect();
    let refused = served
        .client
        .post_with("/api/control/close/preview", &json!({}), headers)
        .await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    // 200: a refusal is a recorded outcome, not a transport error.
    let params = json!({ "new_stop": "97" });
    let token = body(&preview(&served, "tighten-stop", &params).await)["confirm_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let answer = act(&served, "tighten-stop", &token, &params).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(body(&answer)["outcome"], "refused");
    assert_eq!(
        served
            .rig
            .trail_entries()
            .iter()
            .filter(|(kind, _)| kind == "operator_action")
            .count(),
        1,
        "the refusal is recorded, the guard refusal is not"
    );
}

#[tokio::test(start_paused = true)]
async fn a_dashboard_without_controls_answers_503() {
    let served = serve(None, false).await;
    for path in ["/api/control/close/preview", "/api/control/close"] {
        let response = served.client.post(path, &json!({})).await;
        assert_eq!(response.status, 503, "{path}: {}", response.body);
        let error = body(&response);
        for field in ["what", "did", "next"] {
            assert!(error[field].is_string(), "{error}");
        }
    }
}
