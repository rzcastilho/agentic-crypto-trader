//! The Instance dashboard (contracts/dashboard-http.md). Every route sits behind the request
//! guard and the common response headers. Until the Instance view replaces it, `/` is the 001
//! placeholder page rendered from the shared Instance record on every request. No
//! state-changing routes: after the guard, `POST`/`PUT`/`PATCH`/`DELETE` get `405`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{MatchedPath, Path, Query, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{any, get};

use crate::audit::cycle::AuditHead;
use crate::audit::records::{RecordIndex, RecordsError};
use crate::config::limits::LimitKey;
use crate::market::snapshot::{FeedStateView, MarketView};
use crate::output::{stale_reason, warm_up_row};
use crate::store::Record;
use guard::Guard;
use html::esc;
use source::DashboardSource;

pub mod activity;
pub mod chart;
pub mod glossary;
pub mod guard;
pub mod html;
mod instance_page;
mod record_view;
pub mod risk_panel;
pub mod source;
mod sse;
pub mod view;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
                   connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const ASSET_CACHE: &str = "public, max-age=31536000, immutable";

/// The embedded script and stylesheet, served under names carrying a prefix of their SHA-256
/// (research D11): the name changes exactly when the bytes do, so they cache forever.
mod assets {
    use std::sync::OnceLock;

    use sha2::{Digest, Sha256};

    const JS: &str = include_str!("assets/app.js");
    const CSS: &str = include_str!("assets/app.css");

    fn prefix(content: &str) -> String {
        Sha256::digest(content.as_bytes()).iter().take(8).fold(
            String::with_capacity(16),
            |mut out, b| {
                use std::fmt::Write as _;
                let _ = write!(out, "{b:02x}");
                out
            },
        )
    }

    fn js_prefix() -> &'static str {
        static HASH: OnceLock<String> = OnceLock::new();
        HASH.get_or_init(|| prefix(JS))
    }

    fn css_prefix() -> &'static str {
        static HASH: OnceLock<String> = OnceLock::new();
        HASH.get_or_init(|| prefix(CSS))
    }

    pub fn js_path() -> String {
        format!("/assets/app-{}.js", js_prefix())
    }

    pub fn css_path() -> String {
        format!("/assets/app-{}.css", css_prefix())
    }

    /// `(content type, bytes)` of the asset called `file` (the last path segment), if it exists
    /// under exactly its current hashed name.
    pub fn lookup(file: &str) -> Option<(&'static str, &'static str)> {
        let stem = file.strip_prefix("app-")?;
        if let Some(hash) = stem.strip_suffix(".js") {
            return (hash == js_prefix()).then_some(("text/javascript; charset=utf-8", JS));
        }
        let hash = stem.strip_suffix(".css")?;
        (hash == css_prefix()).then_some(("text/css; charset=utf-8", CSS))
    }
}

/// Router for the dashboard. The guard runs first, the response-header layer wraps everything,
/// so refusals and 404s carry the same headers as pages.
pub fn router(source: DashboardSource, guard: Guard) -> Router {
    let app = App {
        source,
        session: Arc::from(guard.secret().expose_hex()),
    };
    Router::new()
        .route("/", any(root))
        .route("/records/latest", any(records_latest))
        .route("/records/{record_id}", any(record_page))
        .route("/api/state", get(api_state))
        .route("/api/records/{record_id}/live", get(record_live))
        .route("/events", get(events))
        .route("/assets/{file}", get(asset))
        .fallback(not_found)
        .with_state(app)
        .layer(middleware::from_fn_with_state(
            Arc::new(guard),
            guard::enforce,
        ))
        .layer(middleware::from_fn(common_headers))
        .layer(middleware::from_fn(log_request))
}

/// What every handler reads: where the data comes from and the session secret for the page meta.
#[derive(Clone)]
struct App {
    source: DashboardSource,
    session: Arc<str>,
}

/// `?trades_page=<n>`; anything but a positive number is page 1.
fn trades_page(query: &HashMap<String, String>) -> usize {
    query
        .get("trades_page")
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(1)
}

/// The state for `page`: the refresher's for page 1, a fresh read for another page.
fn view_for(source: &DashboardSource, page: usize) -> Option<Arc<view::InstanceViewState>> {
    let (record, market, records_dir, clock, state) = match source {
        DashboardSource::Live {
            record,
            market,
            records_dir,
            clock,
            state,
            ..
        } => (record, market, records_dir, clock, state),
        DashboardSource::Stored {
            record,
            state,
            records_dir,
            as_of,
            ..
        } => {
            // A stored view never changes; another page of trades is read from the same files.
            return Some(if page == 1 {
                Arc::clone(state)
            } else {
                Arc::new(source::Gatherer::default().gather_as(
                    record,
                    None,
                    records_dir,
                    *as_of,
                    page,
                    Some(state),
                    "final",
                ))
            });
        }
    };
    let published = state.borrow().clone()?;
    let record = record.read().unwrap_or_else(|e| e.into_inner()).clone();
    // The refresher is up to 250 ms behind; a lifecycle change (Starting → Running, a halt) is
    // never shown late, so a page built right after one is read fresh.
    let behind = published.header.state != record.state.as_str()
        || published.header.state_reason != record.state_reason;
    if page == 1 && !behind {
        return Some(published);
    }
    let market = market.read().unwrap_or_else(|e| e.into_inner()).clone();
    Some(Arc::new(source::Gatherer::default().gather(
        &record,
        market.as_ref(),
        records_dir,
        clock.now(),
        page,
        Some(&published),
    )))
}

async fn api_state(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !app.source.is_live() {
        return not_found().await;
    }
    match view_for(&app.source, trades_page(&query)) {
        Some(state) => reply(
            StatusCode::OK,
            "application/json",
            serde_json::to_string(&*state).expect("view state serialises"),
        ),
        None => reply(
            StatusCode::SERVICE_UNAVAILABLE,
            "text/plain; charset=utf-8",
            "the Instance has not published its state yet; retry in a moment\n".to_owned(),
        ),
    }
}

/// The index over the Instance's trail: built fresh for a live source (the trail grows), the
/// stored one for a stopped Instance.
fn record_index(source: &DashboardSource) -> Result<RecordIndex, RecordsError> {
    match source {
        DashboardSource::Live { records_dir, .. } => {
            RecordIndex::build(&records_dir.join("trail.jsonl"))
        }
        DashboardSource::Stored { records, .. } => Ok((**records).clone()),
    }
}

fn record_shell<'a>(app: &'a App, title: &'a str, version: u64) -> html::Shell<'a> {
    html::Shell {
        title,
        mode: app.source.mode_label(),
        version,
        session: &app.session,
    }
}

fn html_reply(method: &Method, status: StatusCode, html: String) -> Response {
    let body = if *method == Method::HEAD {
        String::new()
    } else {
        html
    };
    reply(status, "text/html; charset=utf-8", body)
}

fn method_not_allowed() -> Response {
    reply(
        StatusCode::METHOD_NOT_ALLOWED,
        "text/plain; charset=utf-8",
        "method not allowed\n".to_owned(),
    )
}

fn record_error(
    app: &App,
    method: &Method,
    status: StatusCode,
    what: &str,
    todo: &str,
) -> Response {
    let shell = record_shell(app, "Decision Record", 0);
    html_reply(method, status, html::error_page(&shell, what, todo))
}

/// `/records/latest`: a redirect to the newest Decision Record, or a page saying there is none.
async fn records_latest(State(app): State<App>, method: Method) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return method_not_allowed();
    }
    let index = match record_index(&app.source) {
        Ok(index) => index,
        Err(e) => {
            return record_error(
                &app,
                &method,
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("The Decision Records could not be read: {e}."),
                "Check that the Instance's data directory is readable, then reload.",
            );
        }
    };
    match index.latest() {
        Some(id) => {
            let mut response = reply(
                StatusCode::SEE_OTHER,
                "text/plain; charset=utf-8",
                String::new(),
            );
            if let Ok(location) = HeaderValue::from_str(&format!("/records/{id}")) {
                response.headers_mut().insert(header::LOCATION, location);
            }
            response
        }
        None => {
            let record = app.source.record();
            let shell = record_shell(&app, "No Decision Record yet", 0);
            let body = format!(
                "<main>\n<h1>No Decision Record yet</h1>\n\
                 <p data-field=\"no-record\">There is no Decision Record yet. The Instance \
                 ({} {}) writes one at the end of every cycle; the first appears when its first \
                 cycle ends.</p>\n<p><a href=\"/\">Back to the Instance</a></p>\n</main>\n",
                esc(&record.pair.to_string()),
                esc(record.interval.as_str()),
            );
            html_reply(&method, StatusCode::OK, html::page(&shell, &body))
        }
    }
}

/// `/records/{record_id}`: the Decision Record as a story (contracts/dashboard-http.md §5).
async fn record_page(
    State(app): State<App>,
    method: Method,
    Path(record_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return method_not_allowed();
    }
    let id = match RecordIndex::parse_id(&record_id) {
        Ok(id) => id,
        Err(_) => {
            return record_error(
                &app,
                &method,
                StatusCode::BAD_REQUEST,
                "That is not a Decision Record identifier.",
                "Open a record from a chart marker or the trades list.",
            );
        }
    };
    let index = match record_index(&app.source) {
        Ok(index) => index,
        Err(e) => {
            return record_error(
                &app,
                &method,
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("The Decision Records could not be read: {e}."),
                "Check that the Instance's data directory is readable, then reload.",
            );
        }
    };
    if index.get(&id).is_err() {
        if index.knows_cycle(id.as_uuid()) {
            let shell = record_shell(&app, "Record not finished", 0);
            let body = "<main>\n<h1>Record not finished</h1>\n\
                 <p data-field=\"not-finished\">This cycle has not finished writing its Decision \
                 Record. Follow the live feed on the Instance page.</p>\n\
                 <p><a href=\"/\">Back to the Instance</a></p>\n</main>\n";
            return html_reply(&method, StatusCode::OK, html::page(&shell, body));
        }
        return record_error(
            &app,
            &method,
            StatusCode::NOT_FOUND,
            "There is no Decision Record with that identifier.",
            "Open a record from a chart marker or the trades list.",
        );
    }
    let loaded = match index.load(Some(&id)) {
        Ok(loaded) => loaded,
        Err(e) => {
            return record_error(
                &app,
                &method,
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("The Decision Record could not be read: {e}."),
                "Check that the Instance's data directory is readable, then reload.",
            );
        }
    };
    let trades = crate::audit::trades::fold_trail(index.path()).unwrap_or_default();
    let live = view_for(&app.source, 1);
    let live_unrealized = live
        .as_ref()
        .filter(|_| app.source.is_live())
        .and_then(|state| match &state.position {
            view::PositionPanel::Open { unrealized, .. } => Some(unrealized.clone()),
            view::PositionPanel::None { .. } => None,
        });
    let highlight = (query.get("highlight").map(String::as_str) == Some("exit"))
        .then(|| query.get("rule").cloned().unwrap_or_default());
    let page = record_view::build(
        &loaded,
        &record_view::Context {
            trades: Some(&trades),
            index: Some(&index),
            live_unrealized: live_unrealized.as_deref(),
            highlight_exit: highlight.as_deref(),
        },
    );
    let shell = record_shell(
        &app,
        "Decision Record",
        live.as_ref().map_or(0, |s| s.version),
    );
    let mut html = record_view::render(&shell, &page);
    // A halt in force and a failed integrity check are said on the record page too (FR-013,
    // FR-032); the record itself is still shown.
    if let Some(state) = live.as_ref() {
        let mut banners = instance_page::integrity_warning(&state.integrity);
        if !state.halts.is_empty() {
            banners.push_str(&instance_page::halts(&state.halts));
        }
        if !banners.is_empty() {
            html = html.replacen("<main>\n", &format!("<main>\n{banners}"), 1);
        }
    }
    html_reply(&method, StatusCode::OK, html)
}

/// `/api/records/{record_id}/live` (live only): the unrealized figure of the record's position.
async fn record_live(State(app): State<App>, Path(record_id): Path<String>) -> Response {
    if !app.source.is_live() {
        return not_found().await;
    }
    let Ok(id) = RecordIndex::parse_id(&record_id) else {
        return reply(
            StatusCode::BAD_REQUEST,
            "text/plain; charset=utf-8",
            "bad request: not a record identifier\n".to_owned(),
        );
    };
    let Ok(index) = record_index(&app.source) else {
        return reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            "text/plain; charset=utf-8",
            "the Decision Records could not be read\n".to_owned(),
        );
    };
    if index.get(&id).is_err() {
        return not_found().await;
    }
    let trades = crate::audit::trades::fold_trail(index.path()).unwrap_or_default();
    let Some(state) = view_for(&app.source, 1) else {
        return reply(
            StatusCode::SERVICE_UNAVAILABLE,
            "text/plain; charset=utf-8",
            "the Instance has not published its state yet; retry in a moment\n".to_owned(),
        );
    };
    let open = trades
        .positions
        .iter()
        .find(|t| {
            t.orders.iter().any(|o| {
                matches!(&o.order.origin, crate::audit::execution_entry::ExecOrigin::Decision(d)
                if d.cycle_id == *id.as_uuid())
            }) || t
                .position
                .decision_refs
                .iter()
                .any(|r| r.cycle_id == *id.as_uuid())
        })
        .map(|t| t.position.status);
    let (status, unrealized) = match (open, &state.position) {
        (
            Some(crate::audit::execution_entry::PositionStatus::Open),
            view::PositionPanel::Open { unrealized, .. },
        ) => ("open", unrealized.clone()),
        _ => ("closed", String::new()),
    };
    reply(
        StatusCode::OK,
        "application/json",
        serde_json::json!({
            "unrealized": unrealized,
            "status": status,
            "version": state.version,
        })
        .to_string(),
    )
}

async fn events(State(app): State<App>) -> Response {
    match sse::events(app.source) {
        Some(stream) => axum::response::IntoResponse::into_response(stream),
        None => not_found().await,
    }
}

/// One debug line per request: method, route template and status. Never the URI, query string,
/// headers, tokens, agent text or the session secret; a request no route matched logs
/// `unmatched`, not the path the caller sent.
async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_owned(), |p| p.as_str().to_owned());
    let response = next.run(request).await;
    tracing::debug!(
        target: "actrader::dashboard",
        %method,
        route = %route,
        status = response.status().as_u16(),
        "dashboard request"
    );
    response
}

/// The five common headers of contracts/dashboard-http.md §2 on every response;
/// `Cache-Control: no-store` unless the handler chose its own (assets).
async fn common_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, CSP),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

async fn asset(Path(file): Path<String>) -> Response {
    match assets::lookup(&file) {
        Some((content_type, body)) => {
            let mut response = reply(StatusCode::OK, content_type, body.to_owned());
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static(ASSET_CACHE));
            response
        }
        None => not_found().await,
    }
}

async fn root(
    State(app): State<App>,
    method: Method,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match method {
        Method::GET | Method::HEAD => {
            let html = match &app.source {
                DashboardSource::Live { .. } | DashboardSource::Stored { .. } => {
                    match view_for(&app.source, trades_page(&query)) {
                        Some(state) => {
                            let record = app.source.record();
                            let (market, audit) = match &app.source {
                                DashboardSource::Live { market, audit, .. } => (
                                    market.read().unwrap_or_else(|e| e.into_inner()).clone(),
                                    audit.read().unwrap_or_else(|e| e.into_inner()).clone(),
                                ),
                                DashboardSource::Stored { .. } => (None, Default::default()),
                            };
                            let legacy =
                                legacy_sections(&record, market.as_ref(), Some(&audit), false);
                            instance_page::render(&state, &app.session, &legacy)
                        }
                        None => {
                            let record = app.source.record();
                            instance_page::loading(
                                "live",
                                &app.session,
                                &format!(
                                    "actrader — {} {} ({})",
                                    record.pair,
                                    record.interval.as_str(),
                                    record.state.as_str()
                                ),
                                record.state.as_str(),
                            )
                        }
                    }
                }
            };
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
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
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
    out.push_str(&legacy_sections(record, market, audit, true));
    out.push_str("</body>\n</html>\n");
    out
}

/// The 001-004 status sections: market header, halt reason, audit line, Instance table and
/// limits. The Instance view keeps them above its own panels until the risk and market panels of
/// later stories replace them.
pub(crate) fn legacy_sections(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditHead>,
    placeholder: bool,
) -> String {
    let mut out = String::new();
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
    if placeholder {
        let _ = writeln!(
            out,
            "<h1>actrader — {} {}</h1>\n\
             <p>This is a placeholder page. Nothing trades in this version.</p>",
            esc(&record.pair.to_string()),
            esc(record.interval.as_str()),
        );
    }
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
    out.push_str("</table>\n");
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

    struct Fixed;

    impl guard::SecretSource for Fixed {
        fn bytes(&self) -> [u8; 32] {
            [7; 32]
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
            clock: Arc::new(crate::clock::FixedClock::new(time::macros::datetime!(
                2026-12-21 10:00:00 UTC
            ))),
            activity: activity::ActivityLog::new(),
            state: tokio::sync::watch::channel(None).1,
        };
        let guard = Guard::new(addr.port(), guard::SessionSecret::generate(&Fixed));
        let app = router(source, guard);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    async fn request(addr: SocketAddr, method: &str, path: &str) -> String {
        // Origin and token so that state-changing methods pass the guard and reach the router.
        let token = guard::SessionSecret::generate(&Fixed).expose_hex();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n\
             X-Actrader-Session: {token}\r\nConnection: close\r\n\r\n"
        );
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
