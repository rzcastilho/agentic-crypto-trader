//! The hostile-request matrix (contracts/dashboard-http.md §1, SC-007, FR-027–FR-029): foreign
//! hosts, cross-origin state-changing requests and wrong tokens, against a live and a stored
//! dashboard. Every refusal is 421/403, changes nothing, returns no record content, and a
//! request that passes the guard is refused by the router (405), never executed. Hermetic.

mod common;

use std::net::SocketAddr;

use actrader::dashboard::guard::{Guard, SessionSecret};
use actrader::dashboard::source::{self, Liveness};
use common::dashboard::{FixedSecret, Fixture, aget, paper_file, request, start_live};

struct Target {
    name: &'static str,
    addr: SocketAddr,
    secret: String,
    fixture_home: std::path::PathBuf,
    instance_id: String,
    /// Keeps the fixture (and the live dashboard over it) alive for the test.
    _keep: Box<dyn std::any::Any>,
}

async fn stored_target() -> Target {
    let fixture = Fixture::new().with_paper_account(&paper_file("360", true));
    fixture.write_record("stopped", Some("2026-12-20T17:00:00Z"));
    let id = fixture.id.parse().expect("instance id");
    let record = actrader::store::read_record(&fixture.paths.record_file(&id)).expect("record");
    let now = time::macros::datetime!(2026-12-21 10:00:00 UTC);
    let source = source::stored(record, Liveness::NotAlive, fixture.records_dir(), now)
        .unwrap_or_else(|e| panic!("stored source: {}", e.render()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let secret = SessionSecret::generate(&FixedSecret);
    let hex = secret.expose_hex();
    let app = actrader::dashboard::router(source, Guard::new(addr.port(), secret));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Target {
        name: "stored",
        addr,
        secret: hex,
        fixture_home: fixture.home().to_owned(),
        instance_id: fixture.id.clone(),
        _keep: Box::new(fixture),
    }
}

async fn live_target() -> Target {
    let live = start_live(
        Fixture::new().with_paper_account(&paper_file("360", true)),
        None,
    )
    .await;
    Target {
        name: "live",
        addr: live.addr,
        secret: live.secret.clone(),
        fixture_home: live.fixture.home().to_owned(),
        instance_id: live.fixture.id.clone(),
        _keep: Box::new(live),
    }
}

async fn send(addr: SocketAddr, method: &str, headers: Vec<(String, String)>) -> common::Response {
    let method = method.to_owned();
    tokio::task::spawn_blocking(move || {
        let pairs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        request(addr, &method, "/", &pairs)
    })
    .await
    .expect("join")
}

fn h(name: &str, value: impl Into<String>) -> (String, String) {
    (name.to_owned(), value.into())
}

/// A refusal says so and shows nothing of the Instance or the secret.
fn assert_refused(target: &Target, what: &str, response: &common::Response, allowed: &[u16]) {
    assert!(
        allowed.contains(&response.status),
        "{} / {what}: status {} not in {allowed:?}",
        target.name,
        response.status
    );
    for leaked in [
        target.instance_id.as_str(),
        "BTC/USDT",
        target.secret.as_str(),
    ] {
        assert!(
            !response.body.contains(leaked) && !response.head.contains(leaked),
            "{} / {what}: the refusal leaks {leaked}",
            target.name
        );
    }
}

async fn run_matrix(target: Target) {
    let before = common::dashboard::hash_dir(&target.fixture_home);
    let port = target.addr.port();
    let mut sent = 0;

    // Foreign or malformed Host, on GET, HEAD and POST.
    let hosts = [
        "evil.com".to_owned(),
        "127.0.0.1".to_owned(),
        format!("10.0.0.1:{port}"),
        format!("localhost.evil:{port}"),
        format!("127.0.0.1:{}", port.wrapping_add(1)),
        format!("[::1]:{port}"),
    ];
    for host in &hosts {
        for method in ["GET", "HEAD", "POST"] {
            let mut headers = vec![h("Host", host.clone())];
            if method == "POST" {
                headers.push(h("Origin", format!("http://127.0.0.1:{port}")));
                headers.push(h("x-actrader-session", target.secret.clone()));
            }
            let response = send(target.addr, method, headers).await;
            assert_refused(
                &target,
                &format!("{method} Host: {host}"),
                &response,
                &[421],
            );
            sent += 1;
        }
    }

    // Cross-origin state-changing requests, each with and without a valid token.
    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let origins: [(&str, Vec<(String, String)>); 5] = [
            ("no Origin", vec![]),
            ("Origin: null", vec![h("Origin", "null")]),
            ("other origin", vec![h("Origin", "http://evil.example")]),
            (
                "other port",
                vec![h(
                    "Origin",
                    format!("http://127.0.0.1:{}", port.wrapping_add(1)),
                )],
            ),
            (
                "foreign Referer only",
                vec![h("Referer", "http://evil.example/page")],
            ),
        ];
        for (what, mut headers) in origins {
            headers.push(h("x-actrader-session", target.secret.clone()));
            let response = send(target.addr, method, headers).await;
            assert_refused(&target, &format!("{method} {what}"), &response, &[403]);
            sent += 1;
        }
        // The right origin without the token, and with a wrong one.
        let origin = h("Origin", format!("http://127.0.0.1:{port}"));
        let response = send(target.addr, method, vec![origin.clone()]).await;
        assert_refused(&target, &format!("{method} no token"), &response, &[403]);
        let response = send(
            target.addr,
            method,
            vec![origin.clone(), h("x-actrader-session", "0".repeat(64))],
        )
        .await;
        assert_refused(&target, &format!("{method} wrong token"), &response, &[403]);
        sent += 2;
        // Past the guard the router still refuses: there is no state-changing route.
        let response = send(
            target.addr,
            method,
            vec![origin, h("x-actrader-session", target.secret.clone())],
        )
        .await;
        assert_refused(
            &target,
            &format!("{method} past the guard"),
            &response,
            &[405],
        );
        sent += 1;
    }
    assert!(sent >= 20, "the matrix sent {sent} requests");

    // A request without any Host header (HTTP/1.0 allows it) is refused by the guard.
    let addr = target.addr;
    let raw = tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream.write_all(b"GET / HTTP/1.0\r\n\r\n").unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).unwrap();
        out
    })
    .await
    .unwrap();
    assert!(
        raw.lines().next().unwrap_or("").contains(" 421"),
        "{}: {raw}",
        target.name
    );

    // The listener answers on the loopback only.
    assert!(target.addr.ip().is_loopback());
    // Nothing was written, and a normal request still works.
    assert_eq!(
        common::dashboard::hash_dir(&target.fixture_home),
        before,
        "{}: the data directory changed",
        target.name
    );
    let page = aget(target.addr, "/").await;
    assert_eq!(page.status, 200, "{}", target.name);
    assert!(page.body.contains("BTC/USDT"));
}

#[tokio::test]
async fn the_hostile_request_matrix_is_refused_by_a_stored_dashboard() {
    let target = stored_target().await;
    run_matrix(target).await;
}

#[tokio::test]
async fn the_hostile_request_matrix_is_refused_by_a_live_dashboard() {
    let target = live_target().await;
    run_matrix(target).await;
}

// ---- Feature 007 polish: request logging says method and route template, nothing else ----

#[derive(Clone, Default)]
struct LogCapture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogCapture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
    type Writer = LogCapture;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Installs the process-wide capturing subscriber once (the server runs on other threads).
fn captured_logs() -> LogCapture {
    static CAPTURE: std::sync::OnceLock<LogCapture> = std::sync::OnceLock::new();
    CAPTURE
        .get_or_init(|| {
            let capture = LogCapture::default();
            tracing::subscriber::set_global_default(
                tracing_subscriber::fmt()
                    .with_env_filter(tracing_subscriber::EnvFilter::new("actrader=debug"))
                    .with_ansi(false)
                    .with_writer(capture.clone())
                    .finish(),
            )
            .expect("no other global subscriber in this test binary");
            capture
        })
        .clone()
}

fn logged(capture: &LogCapture) -> String {
    String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned()
}

#[tokio::test]
async fn a_hostile_run_logs_method_and_route_template_only() {
    let capture = captured_logs();
    let target = live_target().await;
    let (addr, secret, id) = (
        target.addr,
        target.secret.clone(),
        target.instance_id.clone(),
    );
    let hostile_path =
        "/records/018bcfe5-6832-7000-8000-000000000000?token=SECRETQUERY&x=%3Cscript%3E";
    let unmatched = "/no-such-route/HOSTILEPATH?session=SECRETQUERY";
    run_matrix(target).await;
    for path in [hostile_path, unmatched, "/?token=SECRETQUERY"] {
        let path = path.to_owned();
        let host_secret = secret.clone();
        tokio::task::spawn_blocking(move || {
            request(
                addr,
                "GET",
                &path,
                &[
                    ("Authorization", "Bearer SECRETBEARER"),
                    ("Cookie", "session=SECRETCOOKIE"),
                    ("x-actrader-session", host_secret.as_str()),
                ],
            )
        })
        .await
        .unwrap();
    }

    let text = logged(&capture);
    assert!(text.contains("dashboard request"), "{text}");
    assert!(text.contains("route=/records/{record_id}"), "{text}");
    assert!(text.contains("route=unmatched"), "{text}");
    assert!(
        text.contains("method=GET") && text.contains("method=POST"),
        "{text}"
    );
    for leaked in [
        "SECRETQUERY",
        "HOSTILEPATH",
        "SECRETBEARER",
        "SECRETCOOKIE",
        "018bcfe5",
        "script",
        "evil",
        secret.as_str(),
        id.as_str(),
        "BTC/USDT",
    ] {
        assert!(!text.contains(leaked), "the log leaks {leaked}:\n{text}");
    }
}

// ---------------------------------------------------------------------------------------------
// The state-changing routes of the approval gate (feature 009, contracts/dashboard-approval-http.md,
// research R10): behind the 007 guard, strict bodies, and a read-only answer from a stopped
// Instance. The effects of the routes belong to later stories; here: who is let in, and what an
// ill-formed or hostile request changes (nothing).
// ---------------------------------------------------------------------------------------------

use common::approval::DashboardClient;
use serde_json::{Value, json};

fn gate_routes() -> [(&'static str, Value); 3] {
    [
        ("/api/threshold", json!({"value": "50"})),
        (
            "/api/approval/018bcfe5-6801-7000-8000-000000000000/approve",
            json!({}),
        ),
        (
            "/api/approval/018bcfe5-6801-7000-8000-000000000000/reject",
            json!({"note": "no"}),
        ),
    ]
}

fn json_body(response: &common::Response) -> Value {
    serde_json::from_str(&response.body)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", response.body))
}

fn assert_uniform_error(body: &Value, code: &str) {
    assert_eq!(body["error"], code, "{body}");
    for key in ["what", "did", "next"] {
        assert!(
            body[key].as_str().is_some_and(|t| !t.is_empty()),
            "{key} in {body}"
        );
    }
}

#[tokio::test]
async fn the_guard_refuses_a_gate_route_without_the_token_or_from_a_foreign_origin() {
    let target = live_target().await;
    let client = DashboardClient::new(target.addr, target.secret.clone());
    let before = common::dashboard::hash_dir(&target.fixture_home);
    let port = target.addr.port();
    for (path, body) in gate_routes() {
        let legit = client.headers();
        let without = |name: &str| -> Vec<(String, String)> {
            legit
                .iter()
                .filter(|(n, _)| !n.eq_ignore_ascii_case(name))
                .cloned()
                .collect()
        };
        let swapped = |name: &str, value: String| -> Vec<(String, String)> {
            let mut headers = without(name);
            headers.push((name.to_owned(), value));
            headers
        };
        let cases = [
            ("no session token", without("x-actrader-session")),
            (
                "a wrong session token",
                swapped("x-actrader-session", "0".repeat(64)),
            ),
            ("no Origin", without("Origin")),
            (
                "a foreign Origin",
                swapped("Origin", "http://evil.example".to_owned()),
            ),
            (
                "a foreign port as Origin",
                swapped(
                    "Origin",
                    format!("http://127.0.0.1:{}", port.wrapping_add(1)),
                ),
            ),
            ("a foreign Host", swapped("Host", "evil.com".to_owned())),
        ];
        for (what, headers) in cases {
            let response = client.post_with(path, &body, headers).await;
            assert!(
                matches!(response.status, 403 | 421),
                "{path} / {what}: {}",
                response.status
            );
            assert_refused(&target, what, &response, &[403, 421]);
            assert!(
                !response.body.contains("not_implemented")
                    && !response.body.contains("instance_not_running"),
                "{path} / {what}: the handler ran: {}",
                response.body
            );
        }
    }
    assert_eq!(
        common::dashboard::hash_dir(&target.fixture_home),
        before,
        "a refused request changes nothing on disk"
    );
}

#[tokio::test]
async fn a_body_with_an_unknown_field_is_refused_with_that_field_named() {
    let target = live_target().await;
    let client = DashboardClient::new(target.addr, target.secret.clone());
    for (path, field, body) in [
        (
            "/api/threshold",
            "stop",
            json!({"value": "50", "stop": "1"}),
        ),
        (
            "/api/approval/018bcfe5-6801-7000-8000-000000000000/approve",
            "price",
            json!({"price": "21"}),
        ),
        (
            "/api/approval/018bcfe5-6801-7000-8000-000000000000/approve",
            "tolerance",
            json!({"quantity": "4", "tolerance": "0.5"}),
        ),
        (
            "/api/approval/018bcfe5-6801-7000-8000-000000000000/approve",
            "target",
            json!({"target": "30"}),
        ),
        (
            "/api/approval/018bcfe5-6801-7000-8000-000000000000/reject",
            "reference_price",
            json!({"reference_price": "21"}),
        ),
    ] {
        let response = client.post(path, &body).await;
        assert_eq!(response.status, 400, "{path}: {}", response.body);
        let body = json_body(&response);
        assert_uniform_error(&body, "unknown_field");
        assert_eq!(body["field"], field, "{body}");
    }
    // Not a field problem: still a refusal, with its own code.
    let response = client.post("/api/threshold", &json!({"value": 50})).await;
    assert_eq!(response.status, 400);
    assert_uniform_error(&json_body(&response), "invalid_body");
    let response = client.post("/api/threshold", &json!({})).await;
    assert_eq!(response.status, 400);
    assert_uniform_error(&json_body(&response), "invalid_body");
}

#[tokio::test]
async fn a_dashboard_without_a_running_desk_answers_instance_not_running() {
    let target = live_target().await;
    let client = DashboardClient::new(target.addr, target.secret.clone());
    for (path, body) in gate_routes() {
        let response = client.post(path, &body).await;
        assert_eq!(response.status, 409, "{path}: {}", response.body);
        assert_uniform_error(&json_body(&response), "instance_not_running");
    }
    // An id that is not an identifier is unknown, not a server error.
    let response = client
        .post("/api/approval/not-an-id/approve", &json!({}))
        .await;
    assert_eq!(response.status, 404);
    assert_uniform_error(&json_body(&response), "unknown_request");
    // Only these three routes change anything: GET on them is not a read.
    let response = client.get("/api/threshold").await;
    assert_eq!(response.status, 405);
}

#[tokio::test]
async fn a_read_only_dashboard_answers_every_gate_route_read_only() {
    let target = stored_target().await;
    let client = DashboardClient::new(target.addr, target.secret.clone());
    let before = common::dashboard::hash_dir(&target.fixture_home);
    for (path, body) in gate_routes() {
        let response = client.post(path, &body).await;
        assert_eq!(response.status, 409, "{path}: {}", response.body);
        assert_uniform_error(&json_body(&response), "read_only");
        assert_refused(&target, path, &response, &[409]);
    }
    // Read-only wins over a malformed body: there is nothing to act on either way.
    let response = client
        .post("/api/threshold", &json!({"value": "1", "stop": "2"}))
        .await;
    assert_eq!(response.status, 409);
    assert_eq!(common::dashboard::hash_dir(&target.fixture_home), before);
}
