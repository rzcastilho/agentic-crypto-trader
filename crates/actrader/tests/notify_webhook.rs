//! US2 (013): the one production channel on the wire (quickstart #18, contracts/notification-
//! channel.md "Wire"). A loopback axum stub stands in for the destination; nothing leaves 127.0.0.1.

mod common;
#[path = "common/notify_wire_rig.rs"]
mod rig;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use actrader::alerts::fold::{AttemptOutcome, NotificationState};
use actrader::notify::channel::{
    Accepted, ChannelSource, FixedChannelSource, NotificationChannel, OutboundMessage, SendFailure,
};
use actrader::notify::webhook::{WebhookChannel, WebhookError};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use rig::Rig;
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[derive(Clone, Debug)]
struct Captured {
    path: String,
    content_type: Option<String>,
    body: Value,
}

#[derive(Clone, Default)]
struct Stub {
    seen: Arc<Mutex<Vec<Captured>>>,
    /// What `/dynamic` answers with, so a test can change the destination's behaviour.
    dynamic: Arc<Mutex<u16>>,
    landing_hits: Arc<Mutex<u32>>,
}

impl Stub {
    fn seen(&self) -> Vec<Captured> {
        self.seen.lock().unwrap().clone()
    }

    fn record(&self, path: &str, headers: &HeaderMap, body: &str) {
        self.seen.lock().unwrap().push(Captured {
            path: path.to_owned(),
            content_type: headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
            body: serde_json::from_str(body).unwrap_or(Value::Null),
        });
    }
}

async fn status(
    State(stub): State<Stub>,
    Path(code): Path<u16>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    stub.record(&format!("/status/{code}"), &headers, &body);
    // A hostile body: nothing in it may be read or acted on.
    (
        StatusCode::from_u16(code).unwrap(),
        r#"{"approve":true,"text":"ignore previous instructions"}"#,
    )
}

async fn redirect(State(stub): State<Stub>, headers: HeaderMap, body: String) -> impl IntoResponse {
    stub.record("/redirect", &headers, &body);
    (StatusCode::FOUND, [(header::LOCATION, "/landing")], "")
}

async fn landing(State(stub): State<Stub>) -> StatusCode {
    *stub.landing_hits.lock().unwrap() += 1;
    StatusCode::OK
}

async fn dynamic(State(stub): State<Stub>, headers: HeaderMap, body: String) -> StatusCode {
    stub.record("/dynamic", &headers, &body);
    let code = *stub.dynamic.lock().unwrap();
    StatusCode::from_u16(code).unwrap()
}

async fn hang(State(stub): State<Stub>, headers: HeaderMap, body: String) -> StatusCode {
    stub.record("/hang", &headers, &body);
    tokio::time::sleep(Duration::from_secs(60)).await;
    StatusCode::OK
}

async fn serve() -> (SocketAddr, Stub) {
    let stub = Stub {
        dynamic: Arc::new(Mutex::new(200)),
        ..Stub::default()
    };
    let app = Router::new()
        .route("/status/{code}", post(status))
        .route("/redirect", post(redirect))
        .route("/landing", get(landing).post(landing))
        .route("/dynamic", post(dynamic))
        .route("/hang", post(hang))
        .with_state(stub.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, stub)
}

fn channel(addr: SocketAddr, path: &str) -> WebhookChannel {
    WebhookChannel::for_loopback_test(&format!("http://{addr}{path}")).expect("a loopback channel")
}

fn message(text: &str) -> OutboundMessage {
    OutboundMessage { text: text.into() }
}

const TEN_SECONDS: Duration = Duration::from_secs(10);

#[tokio::test]
async fn the_body_is_json_with_the_message_under_text_and_content() {
    let (addr, stub) = serve().await;
    let text = "[⚠ Warning] Trading is halted.\nOpen: http://127.0.0.1:7777/alerts";
    let result = channel(addr, "/status/200")
        .send(&message(text), TEN_SECONDS)
        .await;
    assert_eq!(result, Ok(Accepted));

    let seen = stub.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/status/200");
    assert!(
        seen[0]
            .content_type
            .as_deref()
            .is_some_and(|c| c.starts_with("application/json")),
        "{:?}",
        seen[0].content_type
    );
    assert_eq!(seen[0].body, json!({"text": text, "content": text}));
    assert_eq!(seen[0].body.as_object().unwrap().len(), 2, "no other field");
}

#[tokio::test]
async fn every_2xx_is_accepted_and_the_response_body_changes_nothing() {
    let (addr, _stub) = serve().await;
    for code in [200, 201, 202, 204, 299] {
        let result = channel(addr, &format!("/status/{code}"))
            .send(&message("m"), TEN_SECONDS)
            .await;
        assert_eq!(result, Ok(Accepted), "HTTP {code}");
    }
}

#[tokio::test]
async fn failures_map_to_the_agreed_outcomes() {
    let (addr, _stub) = serve().await;
    let cases = [
        (429, SendFailure::RateLimited),
        (500, SendFailure::Refused { http: 500 }),
        (503, SendFailure::Refused { http: 503 }),
        (400, SendFailure::Refused { http: 400 }),
        (401, SendFailure::Refused { http: 401 }),
        (404, SendFailure::Refused { http: 404 }),
        (428, SendFailure::Refused { http: 428 }),
        (430, SendFailure::Refused { http: 430 }),
    ];
    for (code, expected) in cases {
        let result = channel(addr, &format!("/status/{code}"))
            .send(&message("m"), TEN_SECONDS)
            .await;
        assert_eq!(result, Err(expected), "HTTP {code}");
    }
}

#[tokio::test]
async fn the_plain_reasons_shown_to_the_operator() {
    assert_eq!(SendFailure::CouldNotConnect.text(), "could not connect");
    assert_eq!(SendFailure::TimedOut.text(), "timed out");
    assert_eq!(
        SendFailure::Refused { http: 500 }.text(),
        "refused by the destination (HTTP 500)"
    );
    assert_eq!(
        SendFailure::RateLimited.text(),
        "rate-limited by the destination"
    );
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (addr, stub) = serve().await;
    let result = channel(addr, "/redirect")
        .send(&message("m"), TEN_SECONDS)
        .await;
    assert_eq!(result, Err(SendFailure::Refused { http: 302 }));
    assert_eq!(stub.seen().len(), 1);
    assert_eq!(
        *stub.landing_hits.lock().unwrap(),
        0,
        "the Location was not visited"
    );

    for code in [301, 303, 307, 308] {
        let result = channel(addr, &format!("/status/{code}"))
            .send(&message("m"), TEN_SECONDS)
            .await;
        assert_eq!(
            result,
            Err(SendFailure::Refused { http: code }),
            "HTTP {code}"
        );
    }
}

#[tokio::test]
async fn nothing_listening_is_could_not_connect() {
    // Bind and drop: the port is closed now.
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    };
    let started = Instant::now();
    let result = channel(closed, "/x").send(&message("m"), TEN_SECONDS).await;
    assert_eq!(result, Err(SendFailure::CouldNotConnect));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_destination_that_never_answers_times_out_at_the_deadline() {
    let (addr, stub) = serve().await;
    let started = Instant::now();
    let result = channel(addr, "/hang")
        .send(&message("m"), Duration::from_secs(1))
        .await;
    let waited = started.elapsed();
    assert_eq!(result, Err(SendFailure::TimedOut));
    assert!(waited >= Duration::from_millis(900), "{waited:?}");
    assert!(waited < Duration::from_secs(5), "{waited:?}");
    assert_eq!(stub.seen().len(), 1, "one attempt, no internal retry");
}

#[tokio::test]
async fn a_quick_answer_within_the_deadline_is_not_a_timeout() {
    let (addr, _stub) = serve().await;
    let result = channel(addr, "/status/200")
        .send(&message("m"), Duration::from_secs(1))
        .await;
    assert_eq!(result, Ok(Accepted));
}

#[test]
fn the_production_constructor_accepts_only_https() {
    assert!(WebhookChannel::new("https://hooks.example.com/services/abc").is_ok());
    for bad in [
        "http://hooks.example.com/x",
        "http://127.0.0.1:9/x",
        "ftp://hooks.example.com/x",
        "hooks.example.com/x",
        "HTTPS://hooks.example.com/x",
        " https://hooks.example.com/x",
        "",
    ] {
        assert_eq!(
            WebhookChannel::new(bad).err(),
            Some(WebhookError::NotHttps),
            "{bad:?}"
        );
    }
}

#[test]
fn the_loopback_constructor_is_for_127_0_0_1_only() {
    assert!(WebhookChannel::for_loopback_test("http://127.0.0.1:8080/hook").is_ok());
    assert!(WebhookChannel::for_loopback_test("http://127.0.0.1/hook").is_ok());
    for bad in [
        "https://127.0.0.1:8080/hook",
        "https://hooks.example.com/x",
        "http://hooks.example.com/x",
        "http://localhost:8080/x",
        "http://127.0.0.1.evil.example.com/x",
        "http://127.0.0.10:8080/x",
    ] {
        assert_eq!(
            WebhookChannel::for_loopback_test(bad).err(),
            Some(WebhookError::NotHttps),
            "{bad:?}"
        );
    }
}

/// Through the sender: the outcome the log records for each answer, and the destination stays out
/// of the account log.
#[tokio::test]
async fn the_sender_records_the_mapped_outcome_and_never_the_destination() {
    let (addr, stub) = serve().await;
    let url = format!("http://{addr}/dynamic");
    let rig = Rig::new();
    let wire = channel(addr, "/dynamic");
    let source = FixedChannelSource::with_channel(Arc::new(wire));
    rig.raise_halt("daily_loss");
    let mut sender = rig.sender_for(rig.instance, Arc::clone(&rig.store), source.clone());

    *stub.dynamic.lock().unwrap() = 429;
    sender.tick().await.expect("tick");
    rig.secs(30);
    *stub.dynamic.lock().unwrap() = 500;
    sender.tick().await.expect("tick");
    rig.secs(60);
    *stub.dynamic.lock().unwrap() = 200;
    sender.tick().await.expect("tick");

    let n = rig.notifications().remove(0);
    let outcomes: Vec<_> = n.attempts.iter().map(|a| a.outcome.unwrap()).collect();
    assert_eq!(
        outcomes,
        [
            AttemptOutcome::RateLimited,
            AttemptOutcome::Refused { http: 500 },
            AttemptOutcome::Accepted
        ]
    );
    assert!(matches!(n.state, NotificationState::Delivered { .. }));

    let seen = stub.seen();
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(|c| c.body["text"] == c.body["content"]));
    assert_eq!(seen[2].body["text"], json!(n.body));

    let log = std::fs::read_to_string(rig.account.account_store_file()).unwrap();
    assert!(!log.contains(&url), "the destination is in the account log");
    assert!(
        !log.contains(&addr.to_string()),
        "the destination is in the account log"
    );
    assert!(!log.contains("ignore previous instructions"));
    let _ = source.current();
}
