//! Placeholder dashboard (contracts/dashboard.md): one read-only page, rendered from the shared
//! Instance record on every request. No scripts, no external resources, no state-changing routes.

use std::fmt::Write as _;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::any;

use crate::audit::cycle::{AuditHead, SharedAudit};
use crate::config::limits::LimitKey;
use crate::market::driver::SharedMarket;
use crate::market::snapshot::{FeedStateView, MarketView};
use crate::output::{stale_reason, warm_up_row};
use crate::store::{Record, SharedRecord};

const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'";

#[derive(Clone)]
struct Page {
    record: SharedRecord,
    market: SharedMarket,
    audit: SharedAudit,
}

/// Router for `/`; every other path is a plain-text 404. The market header is rendered from the
/// in-process view in `market`, not from the snapshot file.
pub fn router(record: SharedRecord, market: SharedMarket, audit: SharedAudit) -> Router {
    Router::new()
        .route("/", any(root))
        .fallback(not_found)
        .with_state(Page {
            record,
            market,
            audit,
        })
}

async fn root(State(page): State<Page>, method: Method) -> Response {
    match method {
        Method::GET | Method::HEAD => {
            let market = page
                .market
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let audit = page.audit.read().unwrap_or_else(|e| e.into_inner()).clone();
            let html = render_with_audit(
                &page.record.read().expect("record lock poisoned"),
                market.as_ref(),
                Some(&audit),
            );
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

/// `fresh` or `STALE: <reasons joined by "; ">`.
fn data_state(view: &MarketView) -> String {
    if view.stale.stale {
        let reasons: Vec<_> = view
            .stale
            .reasons
            .iter()
            .map(|r| stale_reason(*r))
            .collect();
        format!("STALE: {}", reasons.join("; "))
    } else {
        "fresh".to_owned()
    }
}

fn feed_text(view: &MarketView) -> &'static str {
    match view.feed.state {
        FeedStateView::Live => "live",
        FeedStateView::ReconnectingPolling => "reconnecting, polling",
        FeedStateView::PollingOnly => "polling only",
    }
}

fn clock_text(view: &MarketView) -> String {
    match (view.clock.offset_ms, view.clock.blocking) {
        (None, _) => "clock offset unknown (entries will be blocked)".to_owned(),
        (Some(ms), false) => format!("clock offset {ms:+} ms (ok)"),
        (Some(ms), true) => format!("clock offset {ms:+} ms (entries will be blocked)"),
    }
}

/// The `<header class="market">` (contracts/dashboard.md). Nothing here names an exchange symbol,
/// URL, or error code.
fn market_header(record: &Record, market: Option<&MarketView>) -> String {
    let mut out = String::new();
    let class = match market {
        Some(view) if !view.stale.stale => "fresh",
        _ => "stale",
    };
    let _ = writeln!(out, "<header class=\"market {class}\">\n<table>");
    let pair = format!("{} on {}", record.pair, record.exchange.as_str());
    row(&mut out, "Market", "pair", &pair);
    match market {
        Some(view) => {
            let last = [
                view.last_received.bid_ask,
                view.last_received.candles,
                view.last_received.volume,
            ]
            .into_iter()
            .flatten()
            .max()
            .map_or("no data yet".to_owned(), crate::clock::format_rfc3339);
            row(&mut out, "Last received", "last-received", &last);
            row(&mut out, "Data", "data-state", &data_state(view));
            row(&mut out, "Feed", "feed", feed_text(view));
            row(&mut out, "Clock", "clock", &clock_text(view));
            row(&mut out, "Warm-up", "warm-up", &warm_up_text(view));
        }
        None => {
            row(&mut out, "Last received", "last-received", "no data yet");
            row(&mut out, "Data", "data-state", "STALE: no data yet");
            row(&mut out, "Feed", "feed", "polling only");
            row(
                &mut out,
                "Clock",
                "clock",
                "clock offset unknown (entries will be blocked)",
            );
            row(&mut out, "Warm-up", "warm-up", "warm-up not started");
        }
    }
    out.push_str("</table>\n</header>\n");
    out
}

fn warm_up_text(view: &MarketView) -> String {
    if view.warm_up.complete {
        "warm-up complete".to_owned()
    } else {
        format!("warm-up: {}", warm_up_row(&view.warm_up))
    }
}

/// The full HTML page for the record's current state and the market, when there is one.
pub fn render(record: &Record, market: Option<&MarketView>) -> String {
    render_with_audit(record, market, None)
}

/// [`render`] plus the **Audit** line from the running writer's in-memory chain head
/// (contracts/dashboard.md): `Audit trail: <entries> entries · last <local time (zone)>`.
pub fn render_with_audit(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditHead>,
) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta http-equiv=\"refresh\" content=\"5\">\n\
         <title>actrader — {} {} ({})</title>\n<style>\n\
         body{{font-family:sans-serif;margin:2rem;max-width:60rem}}\n\
         table{{border-collapse:collapse}}\n\
         th,td{{text-align:left;padding:.25rem .75rem;border-bottom:1px solid #ccc}}\n\
         header.market.stale{{border-left:.4rem solid #b00;padding-left:.5rem}}\n\
         header.market.fresh{{border-left:.4rem solid #080;padding-left:.5rem}}\n\
         p.halted{{border-left:.4rem solid #b00;padding-left:.5rem}}\n\
         </style>\n</head>\n<body>\n",
        esc(&record.pair.to_string()),
        esc(record.interval.as_str()),
        esc(record.state.as_str()),
    );
    out.push_str(&market_header(record, market));
    if record.state == crate::domain::state::InstanceState::Halted {
        // The reason comes from the in-memory record, so it shows even when the lifecycle file
        // could not be written (FR-024).
        let _ = writeln!(
            out,
            "<p class=\"halted\" data-field=\"halted\"><strong>Halted.</strong> {}</p>",
            esc(&record.state_reason)
        );
    }
    if let Some(audit) = audit {
        let last = audit
            .last_written_at
            .map_or_else(|| "none yet".to_owned(), crate::clock::local::format_system);
        let _ = writeln!(
            out,
            "<p id=\"audit\">Audit trail: {} entries \u{b7} last {}</p>",
            audit.entries,
            esc(&last)
        );
    }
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

    /// A field of the 001 Instance table (after the market header).
    fn field(html: &str, name: &str) -> String {
        let body = &html[html.find("</header>").expect("market header")..];
        text_of(body, name)
    }

    /// A field of the market header.
    fn header_field(html: &str, name: &str) -> String {
        let end = html.find("</header>").expect("market header");
        text_of(&html[..end], name)
    }

    fn text_of(html: &str, name: &str) -> String {
        let marker = format!("data-field=\"{name}\">");
        let start = html.find(&marker).unwrap_or_else(|| panic!("no {name}")) + marker.len();
        let end = html[start..].find("</td>").unwrap() + start;
        html[start..end].to_owned()
    }

    fn market_view() -> MarketView {
        use crate::exchange::{FeeSchedule, FeeSource, TradingRules};
        use crate::market::driver::{DriverConfig, build_view};
        use rust_decimal::Decimal;
        let at = time::macros::datetime!(2026-12-20 16:31:07 UTC);
        let pair: crate::domain::pair::Pair = "BTC/USDT".parse().unwrap();
        let rules = TradingRules {
            pair: pair.clone(),
            price_increment: Decimal::new(1, 2),
            quantity_increment: Decimal::new(1, 5),
            min_order_size: Decimal::new(1, 5),
            max_order_size: Decimal::from(9000),
            min_order_value: Decimal::from(5),
            fees: FeeSchedule {
                maker: Decimal::new(1, 3),
                taker: Decimal::new(1, 3),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: at,
        };
        let config = DriverConfig::new(
            crate::domain::mode::Exchange::Binance,
            pair,
            Interval::H1,
            "unused".into(),
        );
        build_view(&config, &rules, at)
    }

    #[test]
    fn the_market_header_carries_every_contract_field_and_refreshes_the_page() {
        let html = render(&record(), None);
        assert!(html.contains("<meta http-equiv=\"refresh\" content=\"5\">"));
        assert!(html.contains("<header class=\"market stale\">"));
        assert_eq!(header_field(&html, "pair"), "BTC/USDT on binance");
        assert_eq!(header_field(&html, "last-received"), "no data yet");
        assert_eq!(header_field(&html, "data-state"), "STALE: no data yet");
        assert_eq!(header_field(&html, "feed"), "polling only");

        let mut view = market_view();
        let t = time::macros::datetime!(2026-12-20 16:31:06 UTC);
        view.last_received.bid_ask = Some(t - time::Duration::seconds(2));
        view.last_received.candles = Some(t);
        view.stale.stale = false;
        view.stale.reasons.clear();
        view.feed.state = FeedStateView::Live;
        let html = render(&record(), Some(&view));
        assert!(html.contains("<header class=\"market fresh\">"));
        assert_eq!(header_field(&html, "last-received"), "2026-12-20T16:31:06Z");
        assert_eq!(header_field(&html, "data-state"), "fresh");
        assert_eq!(header_field(&html, "feed"), "live");
        assert_eq!(
            header_field(&html, "warm-up"),
            "warm-up: 1h: 200 remaining, 4h: 200 remaining · entries possible in about 800h"
        );
        assert_eq!(
            header_field(&html, "clock"),
            "clock offset unknown (entries will be blocked)"
        );
        view.stale.stale = true;
        view.stale.reasons = vec![crate::market::snapshot::StaleReasonView::BidAskOlderThan10s];
        let html = render(&record(), Some(&view));
        assert_eq!(
            header_field(&html, "data-state"),
            "STALE: bid/ask older than 10 seconds"
        );
        assert!(!html.contains(&["BTC", "USDT"].concat()));
    }

    #[test]
    fn the_clock_field_reads_the_offset_and_what_it_blocks() {
        let mut view = market_view();
        let mut text = |offset_ms, blocking| {
            view.clock.offset_ms = offset_ms;
            view.clock.blocking = blocking;
            header_field(&render(&record(), Some(&view)), "clock")
        };
        assert_eq!(text(Some(42), false), "clock offset +42 ms (ok)");
        assert_eq!(
            text(Some(1500), true),
            "clock offset +1500 ms (entries will be blocked)"
        );
        assert_eq!(
            text(Some(-1_500), true),
            format!("clock offset {} ms (entries will be blocked)", -1_500)
        );
        assert_eq!(
            text(None, true),
            "clock offset unknown (entries will be blocked)"
        );
    }

    #[test]
    fn page_has_one_data_field_per_contract_row() {
        let html = render(&record(), None);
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
    fn a_halted_instance_shows_its_full_reason_and_keeps_the_audit_line() {
        let mut r = record();
        r.state = InstanceState::Halted;
        r.state_reason = "the audit trail could not be written: no space (/t). No further cycles ran and nothing was changed. No automatic resume in this version: stop this Instance, fix the cause, and start a new Instance.".to_owned();
        let head = AuditHead {
            entries: 4,
            last_written_at: None,
        };
        let html = render_with_audit(&r, None, Some(&head));
        assert!(html.contains("<title>actrader — BTC/USDT 1h (Halted)</title>"));
        assert_eq!(field(&html, "state"), "Halted");
        assert!(html.contains("data-field=\"halted\""));
        assert!(
            html.contains("No automatic resume in this version"),
            "{html}"
        );
        assert!(html.contains("Audit trail: 4 entries"));
        let running = render(&record(), None);
        assert!(!running.contains("data-field=\"halted\""));
    }

    #[test]
    fn title_follows_the_contract_and_states_placeholder() {
        let html = render(&record(), None);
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
        let html = render(&r, None);
        assert!(!html.contains("<script"));
        assert!(!html.contains("<b>"));
        assert!(html.contains("&lt;script&gt;alert(&#39;x&#39;)&amp;&quot;&lt;/script&gt;"));
    }

    #[test]
    fn page_has_no_scripts_or_external_resources() {
        let html = render(&record(), None);
        for banned in [
            "<script", "src=", "href=", "http://", "https://", "<link", "<img",
        ] {
            assert!(!html.contains(banned), "found {banned}");
        }
    }

    #[test]
    fn page_shows_the_audit_line_from_the_in_memory_chain_head() {
        let none = render_with_audit(&record(), None, Some(&AuditHead::default()));
        assert!(
            none.contains("Audit trail: 0 entries \u{b7} last none yet"),
            "{none}"
        );
        let head = AuditHead {
            entries: 7,
            last_written_at: Some(time::macros::datetime!(2026-12-20 16:05:00 UTC)),
        };
        let html = render_with_audit(&record(), None, Some(&head));
        assert!(
            html.contains("Audit trail: 7 entries \u{b7} last 2026-12-20 "),
            "{html}"
        );
        assert!(!render(&record(), None).contains("Audit trail"));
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
        let app = router(
            Arc::new(RwLock::new(record())),
            Arc::default(),
            Arc::default(),
        );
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
