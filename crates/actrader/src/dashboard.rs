//! Placeholder dashboard (contracts/dashboard.md): one read-only page, rendered from the shared
//! Instance record on every request. No scripts, no external resources, no state-changing routes.

use std::fmt::Write as _;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::any;

use crate::config::limits::LimitKey;
use crate::store::{Record, SharedRecord};

const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'";

/// Router for `/`; every other path is a plain-text 404.
pub fn router(record: SharedRecord) -> Router {
    Router::new()
        .route("/", any(root))
        .fallback(not_found)
        .with_state(record)
}

async fn root(State(record): State<SharedRecord>, method: Method) -> Response {
    match method {
        Method::GET | Method::HEAD => {
            let html = render(&record.read().expect("record lock poisoned"));
            let body = if method == Method::HEAD {
                String::new()
            } else {
                html
            };
            reply(StatusCode::OK, "text/html; charset=utf-8", body)
        }
        _ => reply(
            StatusCode::METHOD_NOT_ALLOWED,
            "text/plain; charset=utf-8",
            "method not allowed\n".to_owned(),
        ),
    }
}

async fn not_found() -> Response {
    reply(
        StatusCode::NOT_FOUND,
        "text/plain; charset=utf-8",
        "not found\n".to_owned(),
    )
}

fn reply(status: StatusCode, content_type: &'static str, body: String) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, content_type),
        (header::CACHE_CONTROL, "no-store"),
        (header::CONTENT_SECURITY_POLICY, CSP),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn row(out: &mut String, label: &str, field: &str, value: &str) {
    let _ = writeln!(
        out,
        "<tr><th scope=\"row\">{}</th><td data-field=\"{}\">{}</td></tr>",
        esc(label),
        esc(field),
        esc(value)
    );
}

/// The full HTML page for the record's current state.
pub fn render(record: &Record) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <title>actrader — {} {} ({})</title>\n<style>\n\
         body{{font-family:sans-serif;margin:2rem;max-width:60rem}}\n\
         table{{border-collapse:collapse}}\n\
         th,td{{text-align:left;padding:.25rem .75rem;border-bottom:1px solid #ccc}}\n\
         </style>\n</head>\n<body>\n",
        esc(&record.pair.to_string()),
        esc(record.interval.as_str()),
        esc(record.state.as_str()),
    );
    let _ = writeln!(
        out,
        "<h1>actrader — {} {}</h1>\n\
         <p>This is a placeholder page. Nothing trades in this version.</p>",
        esc(&record.pair.to_string()),
        esc(record.interval.as_str()),
    );
    out.push_str("<h2>Instance</h2>\n<table>\n");
    row(&mut out, "Instance id", "id", &record.id.to_string());
    row(&mut out, "Exchange", "exchange", record.exchange.as_str());
    row(&mut out, "Pair", "pair", &record.pair.to_string());
    row(&mut out, "Interval", "interval", record.interval.as_str());
    row(&mut out, "Mode", "mode", record.mode.as_str());
    row(
        &mut out,
        "Allocation",
        "allocation",
        &format!("{} {}", record.allocation, record.pair.quote()),
    );
    row(&mut out, "State", "state", record.state.as_str());
    row(
        &mut out,
        "State reason",
        "state-reason",
        &record.state_reason,
    );
    row(
        &mut out,
        "State changed at",
        "state-changed-at",
        &record.state_changed_at,
    );
    out.push_str("</table>\n<h2>Limits</h2>\n<table>\n");
    for setting in &record.settings {
        if LimitKey::from_key(&setting.key).is_some() {
            row(
                &mut out,
                &setting.label,
                &format!("limit-{}", setting.key),
                &format!("{} ({})", setting.value, setting.source.label()),
            );
        }
    }
    out.push_str("</table>\n</body>\n</html>\n");
    out
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::sync::{Arc, RwLock};

    use super::*;
    use crate::config::{ResolvedConfig, Source};
    use crate::domain::interval::Interval;
    use crate::domain::state::InstanceState;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use crate::store::SCHEMA_VERSION;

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
            state_changed_at: "2026-12-20T12:00:00Z".to_owned(),
            transitions: Vec::new(),
            dashboard_address: Some("http://127.0.0.1:1/".to_owned()),
            pid: 1,
            started_at: "2026-12-20T12:00:00Z".to_owned(),
            stopped_at: None,
        }
    }

    fn field(html: &str, name: &str) -> String {
        let marker = format!("data-field=\"{name}\">");
        let start = html.find(&marker).unwrap_or_else(|| panic!("no {name}")) + marker.len();
        let end = html[start..].find("</td>").unwrap() + start;
        html[start..end].to_owned()
    }

    #[test]
    fn page_has_one_data_field_per_contract_row() {
        let html = render(&record());
        assert_eq!(field(&html, "pair"), "BTC/USDT");
        assert_eq!(field(&html, "interval"), "1h");
        assert_eq!(field(&html, "mode"), "paper");
        assert_eq!(field(&html, "exchange"), "binance");
        assert_eq!(field(&html, "allocation"), "1000 USDT");
        assert_eq!(field(&html, "state"), "Running");
        assert_eq!(field(&html, "state-reason"), "startup complete");
        assert_eq!(field(&html, "state-changed-at"), "2026-12-20T12:00:00Z");
        assert!(!field(&html, "id").is_empty());
        for key in LimitKey::ALL {
            let value = field(&html, &format!("limit-{}", key.key()));
            assert!(value.ends_with("(default)"), "{key:?}: {value}");
        }
        assert_eq!(html.matches("data-field=\"limit-").count(), 13);
    }

    #[test]
    fn title_follows_the_contract_and_states_placeholder() {
        let html = render(&record());
        assert!(html.contains("<title>actrader — BTC/USDT 1h (Running)</title>"));
        assert!(html.contains("placeholder"));
        assert!(html.contains("Nothing trades"));
    }

    #[test]
    fn every_dynamic_value_is_escaped() {
        let mut r = record();
        r.state_reason = "<script>alert('x')&\"</script>".to_owned();
        r.settings[0].label = "<b>".to_owned();
        r.settings[6].source = Source::Default;
        let html = render(&r);
        assert!(!html.contains("<script"));
        assert!(!html.contains("<b>"));
        assert!(html.contains("&lt;script&gt;alert(&#39;x&#39;)&amp;&quot;&lt;/script&gt;"));
    }

    #[test]
    fn page_has_no_scripts_or_external_resources() {
        let html = render(&record());
        for banned in [
            "<script", "src=", "href=", "http://", "https://", "<link", "<img",
        ] {
            assert!(!html.contains(banned), "found {banned}");
        }
    }

    fn http(addr: SocketAddr, request: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    async fn serve() -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(Arc::new(RwLock::new(record())));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    async fn request(addr: SocketAddr, method: &str, path: &str) -> String {
        let req = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        tokio::task::spawn_blocking(move || http(addr, &req))
            .await
            .unwrap()
    }

    fn lower(s: &str) -> String {
        s.to_ascii_lowercase()
    }

    #[tokio::test]
    async fn get_root_is_html_with_security_headers() {
        let addr = serve().await;
        let resp = request(addr, "GET", "/").await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
        let l = lower(&resp);
        assert!(l.contains("content-type: text/html; charset=utf-8"));
        assert!(l.contains("cache-control: no-store"));
        assert!(l.contains(&lower(&format!("content-security-policy: {CSP}"))));
        assert!(l.contains("x-content-type-options: nosniff"));
        assert!(l.contains("referrer-policy: no-referrer"));
        assert!(resp.contains("data-field=\"state\">Running<"));
    }

    #[tokio::test]
    async fn head_root_has_headers_and_no_body() {
        let addr = serve().await;
        let resp = request(addr, "HEAD", "/").await;
        assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
        assert!(lower(&resp).contains("cache-control: no-store"));
        let body = resp.split("\r\n\r\n").nth(1).unwrap_or("");
        assert!(body.is_empty(), "{body}");
    }

    #[tokio::test]
    async fn other_methods_get_405_and_other_paths_404_as_plain_text() {
        let addr = serve().await;
        for method in ["POST", "PUT", "DELETE", "PATCH"] {
            let resp = request(addr, method, "/").await;
            assert!(resp.starts_with("HTTP/1.1 405"), "{method}: {resp}");
            assert!(lower(&resp).contains("content-type: text/plain"));
        }
        for path in ["/other", "/index.html", "/a/b"] {
            let resp = request(addr, "GET", path).await;
            assert!(resp.starts_with("HTTP/1.1 404"), "{path}: {resp}");
            assert!(lower(&resp).contains("content-type: text/plain"));
            assert!(lower(&resp).contains("x-content-type-options: nosniff"));
        }
    }
}
