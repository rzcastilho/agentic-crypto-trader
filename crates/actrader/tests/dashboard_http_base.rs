//! Common behaviour of every dashboard response (contracts/dashboard-http.md §1-§3, research
//! D11): the five security headers, cache rules, embedded assets under hashed names, 404 for
//! other paths, 405 for state-changing methods that pass the guard. Hermetic: loopback only.

mod common;

use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

use actrader::dashboard::guard::{Guard, SecretSource, SessionSecret};
use actrader::dashboard::router;
use actrader::dashboard::source::DashboardSource;
use actrader::domain::interval::Interval;
use actrader::ids::{IdGenerator, SequenceIdGenerator};
use actrader::store::{Record, SCHEMA_VERSION};
use actrader::{clock::FixedClock, config::ResolvedConfig, domain::state::InstanceState};
use common::Response;
use common::dashboard::request;

struct FixedSecret;

impl SecretSource for FixedSecret {
    fn bytes(&self) -> [u8; 32] {
        [0x5a; 32]
    }
}

fn record() -> Record {
    let config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1);
    Record {
        schema_version: SCHEMA_VERSION,
        id: SequenceIdGenerator::new().next_id(),
        exchange: config.exchange.value,
        pair: config.pair.value.clone(),
        interval: config.interval.value,
        mode: config.mode.value,
        allocation: config.allocation.value,
        settings: config.settings(),
        state: InstanceState::Running,
        state_reason: "startup complete".to_owned(),
        state_changed_at: "2026-12-21T09:00:00Z".to_owned(),
        transitions: Vec::new(),
        dashboard_address: Some("http://127.0.0.1:1/".to_owned()),
        pid: 1,
        started_at: "2026-12-21T09:00:00Z".to_owned(),
        stopped_at: None,
        settings_snapshot: None,
        superseded_by: None,
        orderly_stop: None,
        last_liveness_at: None,
        recovery: None,
    }
}

async fn serve() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let source = DashboardSource::Live {
        record: Arc::new(RwLock::new(record())),
        market: Arc::default(),
        audit: Arc::default(),
        records_dir: std::path::PathBuf::from("/nonexistent"),
        clock: Arc::new(FixedClock::new(
            time::macros::datetime!(2026-12-21 10:00:00 UTC),
        )),
        activity: actrader::dashboard::activity::ActivityLog::new(),
        state: tokio::sync::watch::channel(None).1,
        desk: None,
    };
    let guard = Guard::new(addr.port(), SessionSecret::generate(&FixedSecret));
    let app = router(source, guard);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

async fn send(
    addr: SocketAddr,
    method: &'static str,
    path: impl Into<String>,
    headers: Vec<(String, String)>,
) -> Response {
    let path = path.into();
    tokio::task::spawn_blocking(move || {
        let pairs: Vec<(&str, &str)> = headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        request(addr, method, &path, &pairs)
    })
    .await
    .unwrap()
}

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn assert_common_headers(r: &Response, what: &str) {
    assert_eq!(
        r.header("content-security-policy").as_deref(),
        Some(CSP),
        "{what}"
    );
    assert_eq!(
        r.header("x-content-type-options").as_deref(),
        Some("nosniff"),
        "{what}"
    );
    assert_eq!(
        r.header("x-frame-options").as_deref(),
        Some("DENY"),
        "{what}"
    );
    assert_eq!(
        r.header("referrer-policy").as_deref(),
        Some("no-referrer"),
        "{what}"
    );
    assert!(r.header("cache-control").is_some(), "{what}");
}

fn asset_paths(page: &str) -> (String, String) {
    let find = |key: &str, ext: &str| {
        let start = page
            .find(key)
            .unwrap_or_else(|| panic!("no {key} in the page"))
            + key.len();
        let end = page[start..].find('"').unwrap() + start;
        assert!(page[start..end].ends_with(ext), "{}", &page[start..end]);
        page[start..end].to_owned()
    };
    (
        find("src=\"/assets/", ".js"),
        find("href=\"/assets/", ".css"),
    )
}

#[tokio::test]
async fn every_response_carries_the_five_common_headers() {
    let addr = serve().await;
    let port = addr.port();
    let host = ("Host".to_owned(), format!("127.0.0.1:{port}"));
    let origin = ("Origin".to_owned(), format!("http://127.0.0.1:{port}"));
    let token = (
        "X-Actrader-Session".to_owned(),
        SessionSecret::generate(&FixedSecret).expose_hex(),
    );

    let ok = send(addr, "GET", "/", vec![host.clone()]).await;
    assert_eq!(ok.status, 200);
    assert_common_headers(&ok, "200");
    assert_eq!(ok.header("cache-control").as_deref(), Some("no-store"));

    let missing = send(addr, "GET", "/nope", vec![host.clone()]).await;
    assert_eq!(missing.status, 404);
    assert_common_headers(&missing, "404");
    assert_eq!(missing.header("cache-control").as_deref(), Some("no-store"));

    let method = send(
        addr,
        "PUT",
        "/",
        vec![host.clone(), origin.clone(), token.clone()],
    )
    .await;
    assert_eq!(method.status, 405);
    assert_common_headers(&method, "405");

    let cross = send(addr, "POST", "/", vec![host.clone()]).await;
    assert_eq!(cross.status, 403);
    assert_common_headers(&cross, "403");
    assert_eq!(cross.header("cache-control").as_deref(), Some("no-store"));

    let wrong_host = send(
        addr,
        "GET",
        "/",
        vec![("Host".to_owned(), "evil.com".to_owned())],
    )
    .await;
    assert_eq!(wrong_host.status, 421);
    assert_common_headers(&wrong_host, "421");
    assert_eq!(wrong_host.body, "refused: unknown host\n");
}

#[tokio::test]
async fn assets_are_served_under_their_hashed_names_and_cached_forever() {
    let addr = serve().await;
    let (js, css) = asset_names();
    let js_response = send(addr, "GET", js.clone(), vec![]).await;
    assert_eq!(js_response.status, 200);
    assert_eq!(
        js_response.header("content-type").as_deref(),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        js_response.header("cache-control").as_deref(),
        Some("public, max-age=31536000, immutable")
    );
    assert_common_headers(&js_response, "js");
    assert_eq!(
        js_response.body,
        include_str!("../src/dashboard/assets/app.js")
    );

    let css_response = send(addr, "GET", css.clone(), vec![]).await;
    assert_eq!(css_response.status, 200);
    assert_eq!(
        css_response.header("content-type").as_deref(),
        Some("text/css; charset=utf-8")
    );
    assert_eq!(
        css_response.header("cache-control").as_deref(),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(
        css_response.body,
        include_str!("../src/dashboard/assets/app.css")
    );

    let head = send(addr, "HEAD", js.clone(), vec![]).await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());

    for wrong in [
        "/assets/app-0000000000000000.js",
        "/assets/app-0000000000000000.css",
        "/assets/app.js",
        "/assets/other.css",
    ] {
        let r = send(addr, "GET", wrong, vec![]).await;
        assert_eq!(r.status, 404, "{wrong}");
        assert_eq!(r.body, "not found\n");
        assert_eq!(
            r.header("content-type").as_deref(),
            Some("text/plain; charset=utf-8")
        );
    }
    // The right hash with the other extension is a different file.
    let swapped = js.replace(".js", ".css");
    let r = send(addr, "GET", swapped, vec![]).await;
    assert_eq!(r.status, 404);
}

/// The hashed names the page shell links, read from a rendered shell.
fn asset_names() -> (String, String) {
    let html = actrader::dashboard::html::page(
        &actrader::dashboard::html::Shell {
            title: "t",
            mode: "live",
            version: 1,
            session: "s",
        },
        "",
    );
    let (js, css) = asset_paths(&html);
    (format!("/assets/{js}"), format!("/assets/{css}"))
}

#[tokio::test]
async fn unknown_paths_are_404_plain_text_and_state_changing_methods_are_405() {
    let addr = serve().await;
    let port = addr.port();
    let host = ("Host".to_owned(), format!("127.0.0.1:{port}"));
    for path in ["/nothing", "/a/b", "/index.html", "/assets/"] {
        let r = send(addr, "GET", path, vec![host.clone()]).await;
        assert_eq!(r.status, 404, "{path}");
        assert_eq!(r.body, "not found\n");
        assert_eq!(
            r.header("content-type").as_deref(),
            Some("text/plain; charset=utf-8")
        );
    }
    let origin = ("Origin".to_owned(), format!("http://127.0.0.1:{port}"));
    let token = (
        "X-Actrader-Session".to_owned(),
        SessionSecret::generate(&FixedSecret).expose_hex(),
    );
    for method in ["PUT", "PATCH", "DELETE", "POST"] {
        let r = send(
            addr,
            method,
            "/",
            vec![host.clone(), origin.clone(), token.clone()],
        )
        .await;
        assert_eq!(r.status, 405, "{method}");
    }
}
