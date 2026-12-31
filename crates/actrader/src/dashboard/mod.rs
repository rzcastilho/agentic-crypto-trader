//! The Instance dashboard (contracts/dashboard-http.md). Every route sits behind the request
//! guard and the common response headers. Until the Instance view replaces it, `/` is the 001
//! placeholder page rendered from the shared Instance record on every request. The only
//! state-changing routes are the three approval-gate `POST`s (feature 009); after the guard,
//! every other `POST`/`PUT`/`PATCH`/`DELETE` gets `405`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{MatchedPath, Path, Query, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{any, get, post};

use crate::approval::desk::{DeskError, DeskReply};
use crate::approval::threshold::{AutonomyThreshold, ThresholdError};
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
pub mod alerts_page;
pub mod approval_view;
pub mod chart;
pub mod control;
pub mod costs_page;
pub mod glossary;
pub mod guard;
pub mod health_panel;
pub mod html;
pub mod instance_page;
pub mod notifications;
mod record_view;
pub mod recovery_view;
pub mod risk_panel;
pub mod settings_page;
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
    router_with_control(source, guard, None)
}

/// [`router`] with the Operator control routes (feature 010) served by `control`; without it they
/// answer `503`.
pub fn router_with_control(
    source: DashboardSource,
    guard: Guard,
    control: Option<control::ControlRoutes>,
) -> Router {
    router_with_alerts(source, guard, control, None)
}

/// [`router_with_control`] with the account alert log (feature 013) behind the alert centre; without
/// it the alert routes answer `503` and the Instance page shows no counts.
pub fn router_with_alerts(
    source: DashboardSource,
    guard: Guard,
    control: Option<control::ControlRoutes>,
    alerts: Option<alerts_page::AlertsHandle>,
) -> Router {
    let secret = guard.secret().expose_hex();
    let app = App {
        control,
        alerts,
        source,
        session_id: Arc::from(session_id(&secret)),
        session: Arc::from(secret),
    };
    Router::new()
        .route("/", any(root))
        .route("/records/latest", any(records_latest))
        .route("/records/{record_id}", any(record_page))
        .route("/api/state", get(api_state))
        .route(
            "/instances/{id}/reconcile",
            post(control::reconcile_instance),
        )
        .route(
            "/instances/{id}/recovery/dismiss",
            post(control::dismiss_recovery),
        )
        .route("/api/threshold", post(api_threshold))
        .route("/api/approval/{request_id}/approve", post(api_approve))
        .route("/api/approval/{request_id}/reject", post(api_reject))
        .route("/api/control/{action}/preview", post(control::preview))
        .route("/api/control/{action}", post(control::act))
        .route("/alerts", get(alerts_page::alerts))
        .route("/alerts/{alert_id}", get(alerts_page::alert_detail))
        .route("/api/alerts", get(alerts_page::api_alerts))
        .route("/api/health", get(health_panel::api_health))
        .route(
            "/api/alerts/{alert_id}/acknowledge",
            post(alerts_page::acknowledge),
        )
        .route("/api/alerts/{alert_id}/dismiss", post(alerts_page::dismiss))
        .route("/api/notifications/status", get(notifications::api_status))
        .route("/api/notifications/test", post(notifications::send_test))
        .route(
            "/api/settings/notify.min_severity",
            post(notifications::set_min_severity),
        )
        .route(
            "/api/settings/notify.summary_hour",
            post(notifications::set_summary_hour),
        )
        .route("/costs", any(costs_page::costs))
        .route("/api/costs", get(costs_page::api_costs))
        .route("/settings", any(settings_page::settings))
        .route("/api/settings", get(settings_page::api_settings))
        .route("/api/settings/{key}/preview", post(settings_page::preview))
        .route("/api/settings/{key}", post(settings_page::change))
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
    /// The Operator control routes; `None` where no Instance runs behind the dashboard.
    control: Option<control::ControlRoutes>,
    /// The account alert log behind the alert centre (feature 013); `None` where there is none.
    alerts: Option<alerts_page::AlertsHandle>,
    source: DashboardSource,
    session: Arc<str>,
    /// The opaque id of this dashboard session recorded with Operator actions: a prefix of the
    /// SHA-256 of the secret, never the secret (FR-023, research R10).
    session_id: Arc<str>,
}

/// The id an Operator action is recorded under: the first 16 hex digits of the SHA-256 of the
/// session secret's hex form. It identifies a session without revealing the secret.
pub fn session_id(secret_hex: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(secret_hex.as_bytes()).iter().take(8).fold(
        String::with_capacity(16),
        |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        },
    )
}

// ---------------------------------------------------------------------------------------------
// The state-changing routes of the approval gate (contracts/dashboard-approval-http.md). They sit
// behind the guard like every route; here they only take the shape of the contract. Their
// effects arrive with the stories that own them: until then a request that is well formed and
// reaches a running desk is answered `501 not_implemented`.
// ---------------------------------------------------------------------------------------------

/// `POST /api/threshold`: `{"value": "50" | "unlimited", "confirm_token": "<hex>"?}`.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ThresholdBody {
    value: String,
    #[serde(default)]
    confirm_token: Option<String>,
}

/// `POST /api/approval/{request_id}/approve`: `{}` or `{"quantity": "4"}`. Nothing else: a body
/// naming a price, stop, target or tolerance is refused (FR-015).
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ApproveBody {
    #[serde(default)]
    quantity: Option<String>,
}

/// `POST /api/approval/{request_id}/reject`: `{"note": "…"?}`.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RejectBody {
    #[serde(default)]
    note: Option<String>,
}

/// The uniform error body: `{error, what, did, next}` plus any `extra` fields (NFR-7.4).
fn api_error(
    status: StatusCode,
    code: &str,
    what: &str,
    did: &str,
    next: &str,
    extra: serde_json::Value,
) -> Response {
    let mut body = serde_json::json!({ "error": code, "what": what, "did": did, "next": next });
    if let (Some(object), serde_json::Value::Object(more)) = (body.as_object_mut(), extra) {
        object.extend(more);
    }
    reply(status, "application/json", body.to_string())
}

/// The read-only dashboard has no Instance to act on: every state-changing route says so.
fn read_only() -> Response {
    api_error(
        StatusCode::CONFLICT,
        "read_only",
        "This dashboard shows a stopped Instance, so it cannot change anything.",
        "Nothing was changed.",
        "Start the Instance again with `actrader start` to act on it.",
        serde_json::json!({}),
    )
}

/// Parse a JSON body strictly. An empty body is `{}`. An unknown field is `400 unknown_field`
/// naming it; any other mistake is `400 invalid_body`.
#[allow(clippy::result_large_err)]
fn parse_body<T: serde::de::DeserializeOwned>(body: &Bytes) -> Result<T, Response> {
    let text: &[u8] = if body.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        body
    };
    serde_json::from_slice(text).map_err(|error| {
        let message = error.to_string();
        let field = message
            .strip_prefix("unknown field `")
            .and_then(|rest| rest.split('`').next());
        match field {
            Some(field) => api_error(
                StatusCode::BAD_REQUEST,
                "unknown_field",
                &format!("The request names a field this action does not accept: {field}."),
                "Nothing was changed.",
                "Send only the fields the control sends; prices, stops, targets and tolerances cannot be changed here.",
                serde_json::json!({ "field": field }),
            ),
            None => api_error(
                StatusCode::BAD_REQUEST,
                "invalid_body",
                &format!("The request body is not valid: {message}."),
                "Nothing was changed.",
                "Use the controls on the Instance page.",
                serde_json::json!({}),
            ),
        }
    })
}

/// What every approval route answers once its request is well formed, until its story is built.
fn not_yet(app: &App, route: &str) -> Response {
    if app.source.desk().is_none() {
        return api_error(
            StatusCode::CONFLICT,
            "instance_not_running",
            "The Instance is not running, so there is nothing to act on.",
            "Nothing was changed.",
            "Start the Instance with `actrader start`.",
            serde_json::json!({}),
        );
    }
    api_error(
        StatusCode::NOT_IMPLEMENTED,
        "not_implemented",
        &format!("{route} is not available yet."),
        "Nothing was changed.",
        "Wait for a version of actrader that supports it.",
        serde_json::json!({}),
    )
}

async fn api_threshold(State(app): State<App>, body: Bytes) -> Response {
    if !app.source.is_live() {
        return read_only();
    }
    let parsed = match parse_body::<ThresholdBody>(&body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let Some(desk) = app.source.desk() else {
        return not_yet(&app, "Changing the threshold");
    };
    if app.source.record().state != crate::domain::state::InstanceState::Running {
        return not_running();
    }
    let in_force = match desk.snapshot().await {
        Ok(snapshot) => snapshot.threshold.current,
        Err(error) => return desk_error(error),
    };
    let (quote, precision) = app.source.quote_context();
    let value = match AutonomyThreshold::parse_with_precision(&parsed.value, precision) {
        Ok(value) => value,
        Err(error) => return threshold_error(error, in_force, precision),
    };
    let session = app.session_id.to_string();
    match desk
        .change_threshold(value, parsed.confirm_token, session, quote)
        .await
    {
        Ok(DeskReply::ThresholdUnchanged { threshold }) => reply(
            StatusCode::OK,
            "application/json",
            serde_json::json!({ "applied": false, "threshold": threshold.as_text() }).to_string(),
        ),
        Ok(DeskReply::ThresholdApplied { previous, new, at }) => reply(
            StatusCode::OK,
            "application/json",
            serde_json::json!({
                "applied": true,
                "threshold": new.as_text(),
                "previous": previous.as_text(),
                "at": crate::clock::format_rfc3339(at),
            })
            .to_string(),
        ),
        Ok(DeskReply::ConfirmationRequired {
            previous,
            new,
            text,
            confirm_token,
        }) => api_error(
            StatusCode::CONFLICT,
            "confirmation_required",
            "Raising the threshold needs your confirmation.",
            "Nothing changed: the threshold stays as it was until you confirm.",
            "Read the text and confirm, or dismiss to keep the current threshold.",
            serde_json::json!({
                "previous": previous.as_text(),
                "new": new.as_text(),
                "text": text,
                "confirm_token": confirm_token,
            }),
        ),
        Ok(_) => not_yet(&app, "Changing the threshold"),
        Err(error) => desk_error(error),
    }
}

fn not_running() -> Response {
    api_error(
        StatusCode::CONFLICT,
        "instance_not_running",
        "The Instance is not running, so there is nothing to act on.",
        "Nothing was changed.",
        "Start the Instance with `actrader start`.",
        serde_json::json!({}),
    )
}

/// A threshold the Operator typed that cannot be used, with the value in force (NFR-7.4).
fn threshold_error(
    error: ThresholdError,
    in_force: AutonomyThreshold,
    precision: Option<u32>,
) -> Response {
    let message = error.message(in_force);
    if error == ThresholdError::RulesNotLoaded {
        return api_error(
            StatusCode::CONFLICT,
            "data_unavailable",
            &message,
            "Nothing was changed.",
            "Try again once market data is flowing.",
            serde_json::json!({ "in_force": in_force.as_text() }),
        );
    }
    api_error(
        StatusCode::BAD_REQUEST,
        "invalid_threshold",
        &message,
        "Nothing was changed.",
        "Enter a valid value and save again.",
        serde_json::json!({
            "reason": error.reason(),
            "allowed_decimals": precision,
            "in_force": in_force.as_text(),
        }),
    )
}

/// An unparsable id is as unknown as an id nobody issued (`404`).
#[allow(clippy::result_large_err)]
fn request_id_of(text: &str) -> Result<crate::approval::request::RequestId, Response> {
    text.parse().map_err(|_| {
        api_error(
            StatusCode::NOT_FOUND,
            "unknown_request",
            "No Approval Request has that identifier.",
            "Nothing was changed.",
            "Reload the Instance page and use the request shown there.",
            serde_json::json!({}),
        )
    })
}

async fn api_approve(
    State(app): State<App>,
    Path(request_id): Path<String>,
    body: Bytes,
) -> Response {
    if !app.source.is_live() {
        return read_only();
    }
    let parsed = match parse_body::<ApproveBody>(&body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let request_id = match request_id_of(&request_id) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let decision = match parsed.quantity.as_deref() {
        None => crate::approval::decision::OperatorDecision::Approve,
        Some(text) => match text.trim().parse::<rust_decimal::Decimal>() {
            Ok(quantity) => {
                crate::approval::decision::OperatorDecision::ApproveReduced { quantity }
            }
            Err(_) => return not_a_quantity(),
        },
    };
    let Some(desk) = app.source.desk() else {
        return not_yet(&app, "Approving a request");
    };
    let action = crate::approval::decision::OperatorAction {
        decision,
        session: app.session_id.to_string(),
        received_at: app.source.now(),
    };
    match desk.decide(request_id, action).await {
        Ok(DeskReply::Approved {
            evaluation_id,
            at,
            approved_quantity,
            ..
        }) => reply(
            StatusCode::OK,
            "application/json",
            serde_json::json!({
                "status": if approved_quantity.is_some() { "approved_reduced" } else { "approved" },
                "approved_quantity": approved_quantity.map(|q| q.normalize().to_string()),
                "evaluation_id": evaluation_id,
                "at": crate::clock::format_rfc3339(at),
            })
            .to_string(),
        ),
        Ok(DeskReply::ReCheckFailed {
            evaluation_id,
            failures,
            ..
        }) => reply(
            StatusCode::OK,
            "application/json",
            serde_json::json!({
                "status": "cancelled",
                "evaluation_id": evaluation_id,
                "failed_rules": failures
                    .iter()
                    .map(|f| serde_json::json!({
                        "rule": f.rule,
                        "measured": f.measured,
                        "limit": f.limit,
                        "explanation": f.explanation,
                    }))
                    .collect::<Vec<_>>(),
                "did": "cancelled, nothing placed",
                "next": "wait for the next proposal",
            })
            .to_string(),
        ),
        Ok(_) => not_yet(&app, "Approving a request"),
        Err(error) => desk_error(error),
    }
}

/// The answer to a reduced quantity that is not a number.
fn not_a_quantity() -> Response {
    api_error(
        StatusCode::BAD_REQUEST,
        "invalid_quantity",
        "The quantity is not a number.",
        "Nothing was changed; the request is still waiting.",
        "Enter a positive quantity below the proposed one.",
        serde_json::json!({ "reason": "not_a_number" }),
    )
}

/// The answer to a decision refused before anything was recorded.
fn invalid_decision(error: crate::approval::decision::DecisionError) -> Response {
    use crate::approval::decision::DecisionError;
    match error {
        DecisionError::Quantity(quantity) => {
            let range = quantity.allowed_range;
            api_error(
                StatusCode::BAD_REQUEST,
                "invalid_quantity",
                "The quantity cannot be approved.",
                "Nothing was changed; the request is still waiting.",
                "Enter a quantity inside the allowed range, or approve the proposed one.",
                serde_json::json!({
                    "reason": quantity.reason.as_str(),
                    "allowed": {
                        "min": range.min.to_string(),
                        "max_exclusive": range.max_exclusive.to_string(),
                        "increment": range.increment.to_string(),
                    },
                }),
            )
        }
        DecisionError::NoteTooLong => api_error(
            StatusCode::BAD_REQUEST,
            "note_too_long",
            "The note is too long.",
            "Nothing was changed; the request is still waiting.",
            "Shorten the note and try again.",
            serde_json::json!({ "max": crate::approval::request::NOTE_MAX_CHARS }),
        ),
    }
}

/// The answer to an action on a request another action already resolved: the recorded outcome,
/// with the opaque id of the winning session and never its secret (FR-023).
fn already_resolved(resolution: &crate::approval::desk::Resolution) -> Response {
    use crate::audit::approval_entry::OperatorActionKind;
    let action = match resolution.action {
        OperatorActionKind::Approve => "approve",
        OperatorActionKind::ApproveReduced => "approve_reduced",
        OperatorActionKind::Reject => "reject",
    };
    api_error(
        StatusCode::CONFLICT,
        "already_resolved",
        &format!(
            "The Approval Request was already {} at {}.",
            resolution.status.as_str(),
            clock_time(resolution.at)
        ),
        "Nothing further was done.",
        "Reload the Instance page to see the outcome.",
        serde_json::json!({
            "status": resolution.status.as_str(),
            "at": clock_time(resolution.at),
            "action": action,
            "session": resolution.session,
        }),
    )
}

/// A time of day as the Operator reads it, `10:15:03 UTC`.
fn clock_time(at: time::OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    format!("{:02}:{:02}:{:02} UTC", at.hour(), at.minute(), at.second())
}

/// The answer to a desk command that was not carried out.
fn desk_error(error: DeskError) -> Response {
    match error {
        DeskError::Invalid(error) => invalid_decision(error),
        DeskError::Expired { expired_at } => api_error(
            StatusCode::CONFLICT,
            "expired",
            "The Approval Request expired before it was decided.",
            "Nothing was placed; the expiry is recorded.",
            "Wait for the next proposal.",
            serde_json::json!({ "expired_at": crate::clock::format_rfc3339(expired_at) }),
        ),
        DeskError::AlreadyResolved(resolution) => already_resolved(&resolution),
        DeskError::UnknownRequest => api_error(
            StatusCode::NOT_FOUND,
            "unknown_request",
            "No Approval Request with that identifier is waiting.",
            "Nothing was changed.",
            "Reload the Instance page and use the request shown there.",
            serde_json::json!({}),
        ),
        DeskError::Killed => api_error(
            StatusCode::CONFLICT,
            "killed",
            "The Instance is killed, so no Approval Request is taken.",
            "Nothing was changed.",
            "Resume the Instance to take approvals again.",
            serde_json::json!({}),
        ),
        DeskError::NotRecorded => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_recorded",
            "The decision could not be recorded.",
            "Nothing was placed.",
            "Try again in a moment; if it keeps failing, check the Instance's records.",
            serde_json::json!({}),
        ),
        DeskError::NotImplemented(what) => api_error(
            StatusCode::NOT_IMPLEMENTED,
            "not_implemented",
            &format!("{what} is not available yet."),
            "Nothing was changed.",
            "Wait for a version of actrader that supports it.",
            serde_json::json!({}),
        ),
        DeskError::ConfirmationStale => api_error(
            StatusCode::CONFLICT,
            "confirmation_stale",
            "The confirmation is no longer valid: it was used, expired, belongs to another value, or the threshold changed since.",
            "Nothing was changed.",
            "Choose the value again and confirm the new text.",
            serde_json::json!({}),
        ),
        DeskError::Stopped | DeskError::AlreadyPending => api_error(
            StatusCode::CONFLICT,
            "instance_not_running",
            "The Instance is not running, so there is nothing to act on.",
            "Nothing was changed.",
            "Start the Instance with `actrader start`.",
            serde_json::json!({}),
        ),
    }
}

async fn api_reject(
    State(app): State<App>,
    Path(request_id): Path<String>,
    body: Bytes,
) -> Response {
    if !app.source.is_live() {
        return read_only();
    }
    let parsed = match parse_body::<RejectBody>(&body) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal,
    };
    let request_id = match request_id_of(&request_id) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let Some(desk) = app.source.desk() else {
        return not_yet(&app, "Rejecting a request");
    };
    let action = crate::approval::decision::OperatorAction {
        decision: crate::approval::decision::OperatorDecision::Reject { note: parsed.note },
        session: app.session_id.to_string(),
        received_at: app.source.now(),
    };
    match desk.decide(request_id, action).await {
        Ok(DeskReply::Rejected { at, note }) => reply(
            StatusCode::OK,
            "application/json",
            serde_json::json!({
                "status": "rejected",
                "at": crate::clock::format_rfc3339(at),
                "note": note,
            })
            .to_string(),
        ),
        Ok(_) => not_yet(&app, "Rejecting a request"),
        Err(error) => desk_error(error),
    }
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
        Some(state) => {
            // The restart and recovery blocks (feature 014) are read from the trail beside the
            // view state, so they are always as current as the trail.
            let mut body = serde_json::to_value(&*state).expect("view state serialises");
            if let Some(object) = body.as_object_mut() {
                object.extend(
                    recovery_view::RecoveryView::read(records_dir_of(&app.source)).json_blocks(),
                );
            }
            reply(StatusCode::OK, "application/json", body.to_string())
        }
        None => reply(
            StatusCode::SERVICE_UNAVAILABLE,
            "text/plain; charset=utf-8",
            "the Instance has not published its state yet; retry in a moment\n".to_owned(),
        ),
    }
}

/// The Instance's record store, `state/records/<id>`.
fn records_dir_of(source: &DashboardSource) -> &std::path::Path {
    match source {
        DashboardSource::Live { records_dir, .. } | DashboardSource::Stored { records_dir, .. } => {
            records_dir
        }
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
    let approvals =
        crate::approval::fold::fold_trail(index.path(), crate::domain::mode::Mode::Paper)
            .unwrap_or_else(|_| {
                crate::approval::fold::ApprovalFold::new(crate::domain::mode::Mode::Paper)
            });
    let approval = approvals
        .outcomes
        .iter()
        .find(|o| &o.request.decision_record_id == id.as_uuid());
    let highlight = (query.get("highlight").map(String::as_str) == Some("exit"))
        .then(|| query.get("rule").cloned().unwrap_or_default());
    let page = record_view::build(
        &loaded,
        &record_view::Context {
            trades: Some(&trades),
            index: Some(&index),
            live_unrealized: live_unrealized.as_deref(),
            highlight_exit: highlight.as_deref(),
            approval,
            running: app.source.is_live(),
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
    let settings = app.control.as_ref().map(|c| c.settings_events());
    match sse::events(app.source, settings, app.alerts) {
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
                            let recovery =
                                recovery_view::RecoveryView::read(records_dir_of(&app.source));
                            let report = app
                                .alerts
                                .as_ref()
                                .and_then(|a| a.health_report())
                                .map(|report| health_panel::with_recovery(report, &recovery));
                            instance_page::render(
                                &state,
                                &app.session,
                                &legacy,
                                &format!(
                                    "{}{}{}{}",
                                    alerts_page::summary_line(
                                        app.alerts.as_ref().and_then(|a| a.counts()),
                                    ),
                                    instance_page::recovery_panel(
                                        &recovery,
                                        app.source.is_live(),
                                        &record.id.to_string(),
                                    ),
                                    instance_page::offline_history(&recovery),
                                    health_panel::section(report.as_ref()),
                                ),
                            )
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

    #[test]
    fn the_session_id_is_a_short_digest_that_never_holds_the_secret() {
        let secret = guard::SessionSecret::generate(&Fixed).expose_hex();
        let id = session_id(&secret);
        assert_eq!(id.len(), 16);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(!secret.contains(&id) && !id.contains(&secret));
        assert_eq!(id, session_id(&secret), "stable for one session");
        assert_ne!(id, session_id(&"0".repeat(64)), "differs between sessions");
        // SHA-256("") starts e3b0c44298fc1c14: the digest, not the input, is what is kept.
        assert_eq!(session_id(""), "e3b0c44298fc1c14");
    }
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
            settings_snapshot: None,
            superseded_by: None,
            orderly_stop: None,
            last_liveness_at: None,
            recovery: None,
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
            desk: None,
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
