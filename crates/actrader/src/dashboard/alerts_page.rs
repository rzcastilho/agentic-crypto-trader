//! The alert centre and its routes (feature 013, contracts/dashboard-alerts-http.md):
//! `GET /alerts`, `GET /alerts/{alert_id}`, `GET /api/alerts` and the two state-changing
//! `POST /api/alerts/{alert_id}/acknowledge|dismiss`.
//!
//! Everything is read from the account store's fold ([`AccountState`]); the only writes are the
//! Operator's acknowledgement and dismissal (account Operator Actions) and the `last_visit` entry
//! that opening the page appends. A reopened stopped Instance has no controls and writes nothing.
//! Severity is a symbol and text, times are UTC, and every string from the log is escaped.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde::Serialize;
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::html::{self, esc};
use super::{App, html_reply, reply};
use crate::alerts::describe::{DescriptionFields, describe, error_parts as describe_error};
use crate::alerts::fold::{
    AccountState, Alert, AlertState, AttemptOutcome, Notification, NotificationKind,
    NotificationState,
};
use crate::alerts::store::{AccountStore, ActionOutcome, StoreError};
use crate::alerts::{AlertId, OperatorError, Scope, Severity};
use crate::clock::format_rfc3339;
use crate::ids::IdGenerator;
use crate::notify::channel::{ChannelSource, ChannelStatus, ChannelView};
use crate::notify::{DeliveryStatus, delivery_status};
use crate::paths::Paths;

/// What the dashboard needs of the account: the store, the id generator Operator Actions draw
/// from and the id of the Instance this dashboard belongs to (the writer of its entries).
#[derive(Clone)]
pub struct AlertsHandle {
    store: Arc<AccountStore>,
    ids: Arc<dyn IdGenerator>,
    writer: Arc<str>,
    channel: Option<ChannelHandle>,
    test_timing: crate::notify::test_send::Timing,
    health: Option<Arc<crate::health::collect::HealthCollector>>,
}

/// Where the dashboard learns what the notification channel is (feature 013): the source the
/// sender re-reads at every tick, and the secret file the Operator edits to configure it.
#[derive(Clone)]
struct ChannelHandle {
    source: Arc<dyn ChannelSource>,
    secrets_file: PathBuf,
}

impl AlertsHandle {
    pub fn new(
        store: Arc<AccountStore>,
        ids: Arc<dyn IdGenerator>,
        writer: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            store,
            ids,
            writer: writer.into(),
            channel: None,
            test_timing: crate::notify::test_send::Timing::default(),
            health: None,
        }
    }

    /// Give the dashboard the health collector of the Instance (the health panel, `/api/health`
    /// and the `health` event).
    #[must_use]
    pub fn with_health(mut self, health: Arc<crate::health::collect::HealthCollector>) -> Self {
        self.health = Some(health);
        self
    }

    /// The health report now; `None` without a collector.
    pub fn health_report(&self) -> Option<crate::health::HealthReport> {
        self.health.as_ref().map(|h| h.report())
    }

    /// Pace the test notification differently from production (tests only; production keeps the
    /// 3 x 4 s, 1 s apart, 15 s pacing of FR-022).
    #[must_use]
    pub fn with_test_timing(mut self, timing: crate::notify::test_send::Timing) -> Self {
        self.test_timing = timing;
        self
    }

    pub(super) fn test_timing(&self) -> crate::notify::test_send::Timing {
        self.test_timing
    }

    /// Give the dashboard the notification channel's state (the settings page, the status route
    /// and `GET /api/notifications/status`). Without it the channel shows as not configured.
    #[must_use]
    pub fn with_channel(mut self, source: Arc<dyn ChannelSource>, paths: &Paths) -> Self {
        self.channel = Some(ChannelHandle {
            source,
            secrets_file: paths.secrets_file(),
        });
        self
    }

    pub(super) fn store(&self) -> &AccountStore {
        &self.store
    }

    /// The channel as the secret store and the environment describe it right now.
    pub(super) fn channel_status(&self) -> ChannelStatus {
        self.channel
            .as_ref()
            .map_or(ChannelStatus::NotConfigured, |c| c.source.current().status)
    }

    /// The channel as it is now, re-read from the secret store and the environment: what a test
    /// notification is sent with. Without a channel source it is not configured.
    pub(super) fn channel_view(&self) -> ChannelView {
        self.channel.as_ref().map_or_else(
            || ChannelView {
                status: ChannelStatus::NotConfigured,
                channel: None,
                secret: None,
            },
            |c| c.source.current(),
        )
    }

    /// Record the result of a test notification as an account Operator Action; returns the time.
    pub(super) fn record_test(
        &self,
        outcome: &crate::notify::test_send::TestOutcome,
    ) -> Result<OffsetDateTime, StoreError> {
        let writer: &str = &self.writer;
        self.store.record_test_notification(
            &writer,
            &*self.ids,
            outcome.result.name(),
            outcome.attempts,
            &outcome.reasons,
        )
    }

    /// The file the Operator edits to configure the channel, when the dashboard knows it.
    pub(super) fn secrets_file(&self) -> Option<&std::path::Path> {
        self.channel.as_ref().map(|c| c.secrets_file.as_path())
    }

    /// Record the Operator's new minimum severity as an account Operator Action.
    pub(super) fn set_min_severity(
        &self,
        new: Severity,
    ) -> Result<(Severity, Severity, OffsetDateTime), StoreError> {
        let writer: &str = &self.writer;
        self.store.set_min_severity_at(&writer, &*self.ids, new)
    }

    /// Record the Operator's new daily-summary hour as an account Operator Action.
    pub(super) fn set_summary_hour(&self, new: u8) -> Result<(u8, u8, OffsetDateTime), StoreError> {
        let writer: &str = &self.writer;
        self.store.set_summary_hour_at(&writer, &*self.ids, new)
    }

    /// Active alerts of the whole account per severity; `None` when the log cannot be read.
    pub fn counts(&self) -> Option<Counts> {
        let state = self.store.snapshot().ok()?;
        Some(Counts::of(state.alerts.values()))
    }
}

/// Active (not yet resolved) alerts per severity. Acknowledged and dismissed ones still count:
/// their condition has not gone away (FR-012a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Counts {
    pub action_required: usize,
    pub warning: usize,
    pub info: usize,
}

impl Counts {
    fn of<'a>(alerts: impl IntoIterator<Item = &'a Alert>) -> Self {
        let mut counts = Self::default();
        for alert in alerts.into_iter().filter(|a| a.is_active()) {
            match alert.severity {
                Severity::ActionRequired => counts.action_required += 1,
                Severity::Warning => counts.warning += 1,
                Severity::Info => counts.info += 1,
            }
        }
        counts
    }
}

// ---------------------------------------------------------------------------------------------
// The view: filters, ordering, AlertView.
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
struct Filter {
    instance: Option<String>,
    severity: Option<Severity>,
    state: Option<AlertState>,
}

fn state_name(state: AlertState) -> &'static str {
    match state {
        AlertState::Active => "active",
        AlertState::Acknowledged => "acknowledged",
        AlertState::Dismissed => "dismissed",
        AlertState::Resolved => "resolved",
    }
}

fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::ActionRequired => "action_required",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
}

impl Filter {
    fn parse(query: &HashMap<String, String>) -> Result<Self, String> {
        let get = |key: &str| query.get(key).map(String::as_str).filter(|v| !v.is_empty());
        let severity = match get("severity") {
            None => None,
            Some("action_required") => Some(Severity::ActionRequired),
            Some("warning") => Some(Severity::Warning),
            Some("info") => Some(Severity::Info),
            Some(other) => {
                return Err(format!(
                    "severity \"{other}\" is not one of action_required, warning, info"
                ));
            }
        };
        let state = match get("state") {
            None => None,
            Some("active") => Some(AlertState::Active),
            Some("acknowledged") => Some(AlertState::Acknowledged),
            Some("resolved") => Some(AlertState::Resolved),
            Some("dismissed") => Some(AlertState::Dismissed),
            Some(other) => {
                return Err(format!(
                    "state \"{other}\" is not one of active, acknowledged, resolved, dismissed"
                ));
            }
        };
        Ok(Self {
            instance: get("instance").map(str::to_owned),
            severity,
            state,
        })
    }

    fn instance_matches(&self, alert: &Alert) -> bool {
        self.instance
            .as_deref()
            .is_none_or(|wanted| scope_text(&alert.key.scope) == wanted)
    }

    /// The default list hides dismissed alerts; the "dismissed" filter shows them.
    fn matches(&self, alert: &Alert) -> bool {
        self.instance_matches(alert)
            && self.severity.is_none_or(|s| alert.severity == s)
            && match self.state {
                Some(wanted) => alert.state() == wanted,
                None => alert.state() != AlertState::Dismissed,
            }
    }

    /// This filter as a query string, with one key replaced (`None` removes it).
    fn href(&self, key: &str, value: Option<&str>) -> String {
        let mut pairs: Vec<(&str, String)> = Vec::new();
        let current = [
            ("instance", self.instance.clone()),
            (
                "severity",
                self.severity.map(|s| severity_name(s).to_owned()),
            ),
            ("state", self.state.map(|s| state_name(s).to_owned())),
        ];
        for (name, v) in current {
            let v = if name == key {
                value.map(str::to_owned)
            } else {
                v
            };
            if let Some(v) = v {
                pairs.push((name, v));
            }
        }
        if pairs.is_empty() {
            return "/alerts".to_owned();
        }
        let query: Vec<String> = pairs
            .iter()
            .map(|(k, v)| format!("{k}={}", percent(v)))
            .collect();
        format!("/alerts?{}", query.join("&"))
    }
}

fn percent(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn scope_text(scope: &Scope) -> String {
    match scope {
        Scope::Instance(id) => id.to_string(),
        Scope::Account => "account".to_owned(),
    }
}

/// The alert's description, rendered (and escaped) from its stored typed fields.
fn description(alert: &Alert) -> String {
    match serde_json::from_value::<DescriptionFields>(alert.description.clone()) {
        Ok(fields) => describe(&fields),
        Err(_) => esc(alert.key.alert_type.name()),
    }
}

/// The three-part text of an alert that reports a problem (FR-033).
fn error_parts(alert: &Alert) -> Option<OperatorError> {
    serde_json::from_value::<DescriptionFields>(alert.description.clone())
        .ok()
        .and_then(|fields| describe_error(&fields))
}

/// Shown on an alert the log has not taken yet (FR-034).
const NOT_STORED_NOTICE: &str = "Not yet stored: the account alert log cannot be written, so this alert is kept in memory and is written when the log can be written again.";

fn duration_text(d: time::Duration) -> String {
    let s = d.whole_seconds().max(0);
    match (s / 3600, (s % 3600) / 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, s) => format!("{h}h {m}m {s}s"),
    }
}

fn delivery_text(state: &NotificationState) -> &'static str {
    match state {
        NotificationState::Queued => "queued",
        NotificationState::InFlight => "sending",
        NotificationState::Delivered { .. } => "delivered",
        NotificationState::NotDelivered { .. } => "not_delivered",
        NotificationState::Withdrawn { .. } => "withdrawn",
        NotificationState::Dropped => "dropped",
        NotificationState::Blocked => "blocked",
    }
}

/// The alert's own notification (kind `Alert`), with its attempts.
fn own_notification<'a>(state: &'a AccountState, alert: &Alert) -> Option<&'a Notification> {
    state
        .notifications
        .values()
        .find(|n| n.alert_id == Some(alert.alert_id) && n.kind == NotificationKind::Alert)
}

fn delivery_name(status: &DeliveryStatus) -> &'static str {
    match status {
        DeliveryStatus::NotApplicable => "not_applicable",
        DeliveryStatus::Pending { .. } => "pending",
        DeliveryStatus::Delivered { .. } => "delivered",
        DeliveryStatus::NotDelivered { .. } => "not_delivered",
        DeliveryStatus::Withdrawn => "withdrawn",
        DeliveryStatus::Blocked => "blocked",
    }
}

/// `AlertView.delivery`: the status (data-model.md section 6), its plain text, the number of
/// attempts, and when the next one is due or the notification was delivered.
fn delivery_json(state: &AccountState, alert: &Alert) -> Value {
    let status = delivery_status(state, alert);
    let attempts = own_notification(state, alert).map_or(0, |n| n.attempts.len());
    let mut view = json!({
        "status": delivery_name(&status),
        "text": status.text(),
        "attempts": attempts,
    });
    if let Some(object) = view.as_object_mut() {
        match &status {
            DeliveryStatus::Pending { next_at, .. } => {
                object.insert("next_attempt_at".to_owned(), opt_time(*next_at));
            }
            DeliveryStatus::Delivered { at } => {
                object.insert("delivered_at".to_owned(), opt_time(Some(*at)));
            }
            DeliveryStatus::NotDelivered { reason } => {
                object.insert("reason".to_owned(), Value::String(reason.clone()));
            }
            _ => {}
        }
    }
    view
}

/// The delivery line of the alert centre and the detail page.
fn delivery_line(state: &AccountState, alert: &Alert) -> String {
    let status = delivery_status(state, alert);
    let attempts = own_notification(state, alert).map_or(0, |n| n.attempts.len());
    let mut text = esc(&status.text());
    match &status {
        DeliveryStatus::Pending {
            next_at: Some(at), ..
        } => {
            let _ = write!(text, ", next attempt {}", time_tag(*at));
        }
        DeliveryStatus::Delivered { at } => {
            let _ = write!(text, " {}", time_tag(*at));
        }
        _ => {}
    }
    if attempts > 0 && !matches!(status, DeliveryStatus::Pending { .. }) {
        let _ = write!(text, " ({attempts} attempts)");
    }
    format!(
        "<span data-field=\"delivery\" data-delivery=\"{}\">{text}</span>",
        delivery_name(&status)
    )
}

/// Unacknowledged Action-required alerts whose condition still holds: pinned on top.
fn needs_attention(alert: &Alert) -> bool {
    alert.severity == Severity::ActionRequired && alert.state() == AlertState::Active
}

fn opt_time(t: Option<OffsetDateTime>) -> Value {
    t.map_or(Value::Null, |t| Value::String(format_rfc3339(t)))
}

fn alert_view(state: &AccountState, alert: &Alert, stored: bool) -> Value {
    let mut view = json!({
        "alert_id": alert.alert_id.to_string(),
        "seq": alert.seq,
        "severity": severity_name(alert.severity),
        "symbol": alert.severity.symbol(),
        "type": alert.key.alert_type.name(),
        "description": description(alert),
        "instance_id": scope_text(&alert.key.scope),
        "state": state_name(alert.state()),
        "raised_at": format_rfc3339(alert.raised_at),
        "last_seen_at": format_rfc3339(alert.last_seen_at),
        "seen_count": alert.seen_count,
        "acknowledged_at": opt_time(alert.acknowledged_at),
        "dismissed_at": opt_time(alert.dismissed_at),
        "cleared_at": opt_time(alert.cleared_at),
        "duration": alert.duration().map(duration_text),
        "link": alert.link,
        "delivery": delivery_json(state, alert),
        "stored": stored,
        "persisted": alert.stored,
    });
    if let Some(error) = error_parts(alert) {
        view["what_system_did"] = json!(error.what_system_did);
        view["what_to_do"] = json!(error.what_to_do);
    }
    if !alert.stored {
        view["notice"] = json!(NOT_STORED_NOTICE);
    }
    if let (Some(label), Some(object)) = (&alert.instance_label, view.as_object_mut()) {
        object.insert("instance_label".to_owned(), label.clone());
    }
    view
}

struct Report<'a> {
    counts: Counts,
    since_last_visit: usize,
    /// The alerts that pass the filters, pinned first, then severity, then newest first.
    alerts: Vec<&'a Alert>,
}

fn report<'a>(
    state: &'a AccountState,
    filter: &Filter,
    last_visit: Option<OffsetDateTime>,
) -> Report<'a> {
    let in_scope = || state.alerts.values().filter(|a| filter.instance_matches(a));
    let mut alerts: Vec<&Alert> = state
        .alerts
        .values()
        .filter(|a| filter.matches(a))
        .collect();
    alerts.sort_by_key(|a| {
        (
            !needs_attention(a),
            std::cmp::Reverse(a.severity),
            std::cmp::Reverse(a.raised_at),
            std::cmp::Reverse(a.seq),
        )
    });
    Report {
        counts: Counts::of(in_scope()),
        since_last_visit: in_scope()
            .filter(|a| last_visit.is_none_or(|seen| a.raised_at > seen))
            .count(),
        alerts,
    }
}

// ---------------------------------------------------------------------------------------------
// Replies.
// ---------------------------------------------------------------------------------------------

/// The three-part error body (NFR-7.4): what happened, what the system did, what to do.
pub(super) fn three_part(
    status: StatusCode,
    code: &str,
    what_happened: &str,
    what_system_did: &str,
    what_to_do: &str,
) -> Response {
    let error = OperatorError::new(what_happened, what_system_did, what_to_do);
    reply(status, "application/json", error.json(code).to_string())
}

pub(super) fn json_reply(status: StatusCode, body: &Value) -> Response {
    reply(status, "application/json", body.to_string())
}

pub(super) fn store_failed(error: &StoreError) -> Response {
    let error = OperatorError::from(error);
    three_part(
        StatusCode::INTERNAL_SERVER_ERROR,
        "alert_store_unavailable",
        &error.what_happened,
        &error.what_system_did,
        &error.what_to_do,
    )
}

pub(super) fn unavailable() -> Response {
    three_part(
        StatusCode::SERVICE_UNAVAILABLE,
        "alerts_unavailable",
        "This dashboard has no account alert log to read.",
        "Nothing was changed.",
        "Restart the Instance with `actrader start`.",
    )
}

fn bad_filter(message: &str) -> Response {
    three_part(
        StatusCode::BAD_REQUEST,
        "invalid_filter",
        &format!("The filter is not valid: {message}."),
        "Nothing was changed and nothing was filtered.",
        "Use the filter links on the alert centre, or pass instance, severity (action_required, warning, info) and state (active, acknowledged, resolved, dismissed).",
    )
}

fn page_shell<'a>(app: &'a App, title: &'a str) -> html::Shell<'a> {
    html::Shell {
        title,
        mode: app.source.mode_label(),
        version: 0,
        session: &app.session,
    }
}

fn page_error(app: &App, method: &Method, status: StatusCode, what: &str, todo: &str) -> Response {
    html_reply(
        method,
        status,
        html::error_page(&page_shell(app, "actrader — alerts"), what, todo),
    )
}

// ---------------------------------------------------------------------------------------------
// GET /api/alerts, GET /alerts, GET /alerts/{id}.
// ---------------------------------------------------------------------------------------------

/// `GET /api/alerts`. Reads only: the visit is recorded by the page, not the data route.
pub(super) async fn api_alerts(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(handle) = &app.alerts else {
        return unavailable();
    };
    let filter = match Filter::parse(&query) {
        Ok(filter) => filter,
        Err(message) => return bad_filter(&message),
    };
    let state = match handle.store.snapshot() {
        Ok(state) => state,
        Err(error) => return store_failed(&error),
    };
    let stored = !app.source.is_live();
    let view = report(&state, &filter, state.settings.last_visit_at);
    json_reply(
        StatusCode::OK,
        &json!({
            "counts": view.counts,
            "since_last_visit": view.since_last_visit,
            "alerts": view.alerts.iter().map(|a| alert_view(&state, a, stored)).collect::<Vec<_>>(),
        }),
    )
}

/// `GET /alerts`: opening it records the visit (at most once a minute) on a live Instance.
pub(super) async fn alerts(
    State(app): State<App>,
    method: Method,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(handle) = &app.alerts else {
        return page_error(
            &app,
            &method,
            StatusCode::SERVICE_UNAVAILABLE,
            "This dashboard has no account alert log to read.",
            "Restart the Instance with `actrader start`.",
        );
    };
    let filter = match Filter::parse(&query) {
        Ok(filter) => filter,
        Err(message) => {
            return page_error(
                &app,
                &method,
                StatusCode::BAD_REQUEST,
                &format!("The filter is not valid: {message}."),
                "Use the filter links on the alert centre.",
            );
        }
    };
    let live = app.source.is_live();
    let writer: &str = &handle.writer;
    let previous = if live && method == Method::GET {
        handle.store.record_last_visit(&writer)
    } else {
        handle
            .store
            .snapshot()
            .map(|state| state.settings.last_visit_at)
    };
    let previous = match previous {
        Ok(previous) => previous,
        Err(error) => return store_error_page(&app, &method, &error),
    };
    let state = match handle.store.snapshot() {
        Ok(state) => state,
        Err(error) => return store_error_page(&app, &method, &error),
    };
    let record = app.source.record();
    let title = format!(
        "actrader — alerts — {} {}",
        record.pair,
        record.interval.as_str()
    );
    let view = report(&state, &filter, previous);
    let body = render_centre(&state, &view, &filter, live);
    html_reply(
        &method,
        StatusCode::OK,
        html::page(&page_shell(&app, &title), &body),
    )
}

fn store_error_page(app: &App, method: &Method, error: &StoreError) -> Response {
    let error = OperatorError::from(error);
    page_error(
        app,
        method,
        StatusCode::INTERNAL_SERVER_ERROR,
        &error.what_happened,
        &error.what_to_do,
    )
}

/// `GET /alerts/{alert_id}`.
pub(super) async fn alert_detail(
    State(app): State<App>,
    method: Method,
    Path(alert_id): Path<String>,
) -> Response {
    let Some(handle) = &app.alerts else {
        return page_error(
            &app,
            &method,
            StatusCode::SERVICE_UNAVAILABLE,
            "This dashboard has no account alert log to read.",
            "Restart the Instance with `actrader start`.",
        );
    };
    let state = match handle.store.snapshot() {
        Ok(state) => state,
        Err(error) => return store_error_page(&app, &method, &error),
    };
    let found = alert_id
        .parse::<AlertId>()
        .ok()
        .and_then(|id| state.alerts.get(&id));
    let Some(alert) = found else {
        return page_error(
            &app,
            &method,
            StatusCode::NOT_FOUND,
            "There is no alert with this identifier.",
            "Open the alert centre and pick the alert from the list.",
        );
    };
    let title = format!("actrader — alert — {}", alert.key.alert_type.name());
    let body = render_detail(&state, alert, app.source.is_live());
    html_reply(
        &method,
        StatusCode::OK,
        html::page(&page_shell(&app, &title), &body),
    )
}

// ---------------------------------------------------------------------------------------------
// POST /api/alerts/{id}/acknowledge|dismiss.
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Acknowledge,
    Dismiss,
}

pub(super) async fn acknowledge(State(app): State<App>, Path(alert_id): Path<String>) -> Response {
    act(&app, &alert_id, Act::Acknowledge)
}

pub(super) async fn dismiss(State(app): State<App>, Path(alert_id): Path<String>) -> Response {
    act(&app, &alert_id, Act::Dismiss)
}

fn act(app: &App, alert_id: &str, act: Act) -> Response {
    if !app.source.is_live() {
        return three_part(
            StatusCode::CONFLICT,
            "read_only",
            "This dashboard shows a stopped Instance, so it cannot change anything.",
            "Nothing was changed.",
            "Start the Instance again with `actrader start` to act on its alerts.",
        );
    }
    let Some(handle) = &app.alerts else {
        return unavailable();
    };
    let Ok(id) = alert_id.parse::<AlertId>() else {
        return not_found();
    };
    let writer: &str = &handle.writer;
    let (verb, done, again) = match act {
        Act::Acknowledge => ("acknowledge", "acknowledged", "already_acknowledged"),
        Act::Dismiss => ("dismiss", "dismissed", "already_dismissed"),
    };
    let outcome = match act {
        Act::Acknowledge => handle.store.acknowledge(&writer, &*handle.ids, id),
        Act::Dismiss => handle.store.dismiss(&writer, &*handle.ids, id),
    };
    match outcome {
        Err(error) => store_failed(&error),
        Ok(ActionOutcome::NotFound) => not_found(),
        Ok(ActionOutcome::Done { at }) => json_reply(
            StatusCode::OK,
            &json!({ "state": done, "at": format_rfc3339(at) }),
        ),
        Ok(ActionOutcome::AlreadyDone) => json_reply(
            StatusCode::OK,
            &json!({ "state": again, "message": format!("This alert was already {done}; nothing new was recorded.") }),
        ),
        Ok(ActionOutcome::AlreadyResolved { at }) => json_reply(
            StatusCode::OK,
            &json!({
                "state": "already_resolved",
                "at": format_rfc3339(at),
                "message": format!("The condition resolved before you could {verb} it; your action was recorded and nothing else changed."),
            }),
        ),
        Ok(ActionOutcome::NotApplicable { severity }) => {
            let (what, todo) = match act {
                Act::Acknowledge => (
                    format!(
                        "Only Action-required alerts are acknowledged; this one is {}.",
                        severity.text()
                    ),
                    "Dismiss it instead if you do not want to see it in the default list.",
                ),
                Act::Dismiss => (
                    "Action-required alerts cannot be dismissed; they stay until you acknowledge them or the condition resolves.".to_owned(),
                    "Acknowledge the alert instead, and resolve the condition behind it.",
                ),
            };
            three_part(
                StatusCode::CONFLICT,
                "not_applicable",
                &what,
                "Nothing was changed.",
                todo,
            )
        }
    }
}

fn not_found() -> Response {
    three_part(
        StatusCode::NOT_FOUND,
        "alert_not_found",
        "There is no alert with this identifier.",
        "Nothing was changed.",
        "Reload the alert centre and pick the alert from the list.",
    )
}

// ---------------------------------------------------------------------------------------------
// Markup.
// ---------------------------------------------------------------------------------------------

/// `2026-12-30 00:00:30 UTC` for people, `datetime` for machines.
pub(super) fn time_tag(at: OffsetDateTime) -> String {
    let rfc = format_rfc3339(at);
    let shown = rfc.replace('T', " ").replace('Z', " UTC");
    format!("<time datetime=\"{}\">{}</time>", esc(&rfc), esc(&shown))
}

fn severity_tag(severity: Severity) -> String {
    format!(
        "<span class=\"severity\" data-severity=\"{}\"><span aria-hidden=\"true\">{}</span> {}</span>",
        severity_name(severity),
        severity.symbol(),
        esc(severity.text())
    )
}

fn state_label(state: AlertState) -> &'static str {
    match state {
        AlertState::Active => "Active",
        AlertState::Acknowledged => "Acknowledged",
        AlertState::Dismissed => "Dismissed",
        AlertState::Resolved => "Resolved",
    }
}

fn label_text(alert: &Alert) -> String {
    let field = |name: &str| {
        alert
            .instance_label
            .as_ref()
            .and_then(|l| l.get(name))
            .and_then(Value::as_str)
            .map(esc)
    };
    match (field("name"), field("mode"), field("pair")) {
        (Some(name), Some(mode), Some(pair)) => format!("{name} ({mode}, {pair})"),
        (Some(name), _, _) => name,
        _ => match &alert.key.scope {
            Scope::Instance(id) => esc(&id.to_string()),
            Scope::Account => "account".to_owned(),
        },
    }
}

/// Only local links: a stored link is never followed off the dashboard.
fn local_link(link: &str) -> Option<&str> {
    (link.starts_with('/') && !link.starts_with("//")).then_some(link)
}

fn controls(alert: &Alert, enabled: bool) -> String {
    if !enabled || !alert.is_active() {
        return String::new();
    }
    let (action, label) = match alert.severity {
        Severity::ActionRequired if alert.acknowledged_at.is_none() => {
            ("acknowledge", "Acknowledge")
        }
        Severity::ActionRequired => return String::new(),
        _ if alert.dismissed_at.is_none() => ("dismiss", "Dismiss"),
        _ => return String::new(),
    };
    format!(
        " <button type=\"button\" data-action=\"{action}\" data-alert-id=\"{}\">{label}</button>",
        alert.alert_id
    )
}

fn row(state: &AccountState, alert: &Alert, enabled: bool) -> String {
    let record = local_link(&alert.link)
        .map(|l| format!(" <a href=\"{}\">Open the record</a>", esc(l)))
        .unwrap_or_default();
    format!(
        "<li class=\"alert\" data-alert-id=\"{id}\" data-severity=\"{sev}\" data-state=\"{state}\">\
         {tag} <a href=\"/alerts/{id}\">{desc}</a> \
         <span data-field=\"instance\">{label}</span> \
         <span data-field=\"state\">{state_label}</span> {raised} {delivery}{record}{unstored}{controls}</li>\n",
        id = alert.alert_id,
        sev = severity_name(alert.severity),
        state = state_name(alert.state()),
        tag = severity_tag(alert.severity),
        desc = description(alert),
        label = label_text(alert),
        state_label = state_label(alert.state()),
        raised = time_tag(alert.raised_at),
        delivery = delivery_line(state, alert),
        unstored = unstored_notice(alert),
        controls = controls(alert, enabled),
    )
}

/// The "not yet stored" notice of an alert held in memory (FR-034); empty for a stored one.
fn unstored_notice(alert: &Alert) -> String {
    if alert.stored {
        String::new()
    } else {
        format!(
            " <em data-field=\"not-stored\">{}</em>",
            esc(NOT_STORED_NOTICE)
        )
    }
}

fn filter_links(label: &str, key: &str, options: &[(String, String)], filter: &Filter) -> String {
    let current = match key {
        "instance" => filter.instance.clone(),
        "severity" => filter.severity.map(|s| severity_name(s).to_owned()),
        _ => filter.state.map(|s| state_name(s).to_owned()),
    };
    let mut out = format!("<li>{}: ", esc(label));
    let link = |text: &str, value: Option<&str>, selected: bool| {
        format!(
            "<a href=\"{}\"{}>{}</a> ",
            esc(&filter.href(key, value)),
            if selected {
                " aria-current=\"true\""
            } else {
                ""
            },
            esc(text)
        )
    };
    out.push_str(&link("All", None, current.is_none()));
    for (value, text) in options {
        out.push_str(&link(text, Some(value), current.as_deref() == Some(value)));
    }
    out.push_str("</li>\n");
    out
}

fn render_centre(state: &AccountState, view: &Report<'_>, filter: &Filter, live: bool) -> String {
    let mut out = format!(
        "<main class=\"alerts\" data-controls=\"{live}\">\n<h1>Alerts</h1>\n\
         <p><a href=\"/\">Back to the Instance</a></p>\n"
    );
    if !live {
        out.push_str("<p data-field=\"read-only\">This Instance has stopped; its alerts are shown as they were and nothing here can be changed.</p>\n");
    }
    out.push_str("<p id=\"alert-result\" role=\"status\"></p>\n");
    let c = view.counts;
    let _ = write!(
        out,
        "<section id=\"alert-counts\">\n<h2>Active alerts</h2>\n<ul>\n\
         <li>{} <strong data-field=\"count-action-required\">{}</strong></li>\n\
         <li>{} <strong data-field=\"count-warning\">{}</strong></li>\n\
         <li>{} <strong data-field=\"count-info\">{}</strong></li>\n</ul>\n\
         <p>Raised since you last opened this page: <strong data-field=\"since-last-visit\">{}</strong></p>\n</section>\n",
        severity_tag(Severity::ActionRequired),
        c.action_required,
        severity_tag(Severity::Warning),
        c.warning,
        severity_tag(Severity::Info),
        c.info,
        view.since_last_visit,
    );

    // Filters are links: the page's policy forbids form submission.
    let mut instances: Vec<(String, String)> = state
        .alerts
        .values()
        .filter_map(|a| match &a.key.scope {
            Scope::Instance(id) => Some((id.to_string(), label_text(a))),
            Scope::Account => None,
        })
        .collect();
    instances.sort();
    instances.dedup_by(|a, b| a.0 == b.0);
    let severities: Vec<(String, String)> =
        [Severity::ActionRequired, Severity::Warning, Severity::Info]
            .iter()
            .map(|s| {
                (
                    severity_name(*s).to_owned(),
                    format!("{} {}", s.symbol(), s.text()),
                )
            })
            .collect();
    let states: Vec<(String, String)> = [
        AlertState::Active,
        AlertState::Acknowledged,
        AlertState::Resolved,
        AlertState::Dismissed,
    ]
    .iter()
    .map(|s| (state_name(*s).to_owned(), state_label(*s).to_owned()))
    .collect();
    out.push_str("<nav id=\"alert-filters\" aria-label=\"Filters\">\n<ul>\n");
    out.push_str(&filter_links("Instance", "instance", &instances, filter));
    out.push_str(&filter_links("Severity", "severity", &severities, filter));
    out.push_str(&filter_links("State", "state", &states, filter));
    out.push_str("</ul>\n</nav>\n");

    let (pinned, rest): (Vec<&Alert>, Vec<&Alert>) = view
        .alerts
        .iter()
        .copied()
        .partition(|a| needs_attention(a));
    out.push_str("<section id=\"needs-attention\">\n<h2>Needs attention</h2>\n");
    if pinned.is_empty() {
        out.push_str(
            "<p data-field=\"nothing-needs-attention\">Nothing needs your attention.</p>\n",
        );
    } else {
        out.push_str("<ul>\n");
        for alert in pinned {
            out.push_str(&row(state, alert, live));
        }
        out.push_str("</ul>\n");
    }
    out.push_str("</section>\n<section id=\"alert-list\">\n<h2>Alerts</h2>\n");
    if rest.is_empty() {
        out.push_str("<p data-field=\"no-alerts\">No alerts match.</p>\n");
    } else {
        out.push_str("<ul>\n");
        for alert in rest {
            out.push_str(&row(state, alert, live));
        }
        out.push_str("</ul>\n");
    }
    out.push_str("</section>\n</main>\n");
    out
}

fn outcome_text(outcome: AttemptOutcome) -> String {
    match outcome {
        AttemptOutcome::Accepted => "accepted".to_owned(),
        AttemptOutcome::CouldNotConnect => "could not connect".to_owned(),
        AttemptOutcome::TimedOut => "timed out".to_owned(),
        AttemptOutcome::Refused { http } => format!("refused (HTTP {http})"),
        AttemptOutcome::RateLimited => "rate limited".to_owned(),
    }
}

fn notification_item(n: &Notification) -> String {
    let mut out = format!(
        "<li data-notification=\"{}\">{} — {} — {}",
        n.notification_id,
        esc(&format!("{:?}", n.kind).to_lowercase()),
        esc(delivery_text(&n.state)),
        time_tag(n.created_at)
    );
    if n.attempts.is_empty() {
        out.push_str(" — no attempts yet");
    } else {
        out.push_str("<ul>");
        for attempt in &n.attempts {
            let result = attempt
                .outcome
                .map_or_else(|| "in flight".to_owned(), outcome_text);
            let _ = write!(
                out,
                "<li>Attempt {}: {} — {}</li>",
                attempt.attempt_no,
                esc(&result),
                time_tag(attempt.started_at)
            );
        }
        out.push_str("</ul>");
    }
    out.push_str("</li>\n");
    out
}

fn render_detail(state: &AccountState, alert: &Alert, live: bool) -> String {
    let mut out = format!(
        "<main class=\"alert-detail\" data-controls=\"{live}\">\n<h1>Alert</h1>\n\
         <p><a href=\"/alerts\">Back to the alert centre</a></p>\n<p id=\"alert-result\" role=\"status\"></p>\n\
         <div data-alert-id=\"{id}\" data-severity=\"{sev}\" data-state=\"{st}\">\n\
         <p data-field=\"severity\">{tag}</p>\n<p data-field=\"description\">{desc}</p>\n</div>\n\
         <dl>\n<dt>Type</dt><dd data-field=\"type\">{ty}</dd>\n\
         <dt>Instance</dt><dd data-field=\"instance\">{label}</dd>\n\
         <dt>State</dt><dd data-field=\"state\">{state_label}</dd>\n\
         <dt>Raised</dt><dd>{raised}</dd>\n<dt>Last seen</dt><dd>{seen}</dd>\n\
         <dt>Seen</dt><dd data-field=\"seen-count\">{count}</dd>\n\
         <dt>Notification</dt><dd>{delivery}</dd>\n",
        id = alert.alert_id,
        sev = severity_name(alert.severity),
        st = state_name(alert.state()),
        tag = severity_tag(alert.severity),
        desc = description(alert),
        ty = esc(alert.key.alert_type.name()),
        label = label_text(alert),
        state_label = state_label(alert.state()),
        raised = time_tag(alert.raised_at),
        seen = time_tag(alert.last_seen_at),
        count = alert.seen_count,
        delivery = delivery_line(state, alert),
    );
    for (label, at) in [
        ("Acknowledged", alert.acknowledged_at),
        ("Dismissed", alert.dismissed_at),
        ("Resolved", alert.cleared_at),
    ] {
        if let Some(at) = at {
            let _ = writeln!(out, "<dt>{label}</dt><dd>{}</dd>", time_tag(at));
        }
    }
    if let Some(d) = alert.duration() {
        let _ = writeln!(
            out,
            "<dt>Lasted</dt><dd data-field=\"duration\">{}</dd>",
            esc(&duration_text(d))
        );
    }
    out.push_str("</dl>\n");
    if !alert.stored {
        let _ = writeln!(out, "<p>{}</p>", unstored_notice(alert).trim_start());
    }
    if let Some(error) = error_parts(alert) {
        let _ = writeln!(
            out,
            "<dl class=\"alert-guidance\"><dt>What the system did</dt><dd data-field=\"what-system-did\">{}</dd>\n\
             <dt>What you should do</dt><dd data-field=\"what-to-do\">{}</dd></dl>",
            error.what_system_did, error.what_to_do
        );
    }
    if let Some(link) = local_link(&alert.link) {
        let _ = writeln!(
            out,
            "<p><a data-field=\"record-link\" href=\"{}\">Open the record</a></p>",
            esc(link)
        );
    }
    if let Some(at) = alert.cleared_at {
        let reason = alert
            .clear_reason
            .and_then(|r| serde_json::to_value(r).ok())
            .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "<p data-field=\"recovery\">This condition resolved at {} ({}).</p>",
            time_tag(at),
            esc(&reason)
        );
    }
    out.push_str(&summary_section(state, alert));
    let controls = controls(alert, live);
    if !controls.is_empty() {
        let _ = writeln!(out, "<p>{controls}</p>");
    }
    out.push_str("<section id=\"notifications\">\n<h2>Notifications</h2>\n");
    let notes: Vec<&Notification> = state
        .notifications
        .values()
        .filter(|n| n.alert_id == Some(alert.alert_id))
        .collect();
    if notes.is_empty() {
        out.push_str(
            "<p data-field=\"no-notifications\">No notification was queued for this alert.</p>\n",
        );
    } else {
        out.push_str("<ul>\n");
        for n in notes {
            out.push_str(&notification_item(n));
        }
        out.push_str("</ul>\n");
    }
    out.push_str("</section>\n</main>\n");
    out
}

/// The daily summary's figures, read back from the stored `summary_produced` entry of the day the
/// alert is about (US5): per Instance, the result with its two parts, trades, fees, halts and
/// pending items, exact decimals in the quote asset. Empty for any other alert.
fn summary_section(state: &AccountState, alert: &Alert) -> String {
    if alert.key.alert_type != crate::alerts::AlertType::DailySummary {
        return String::new();
    }
    let Some((late, summary)) = state.summaries.get(&alert.key.subject) else {
        return String::new();
    };
    let text = |v: &serde_json::Value, key: &str| {
        esc(v
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?"))
    };
    let count = |v: &serde_json::Value, key: &str| {
        v.get(key).and_then(serde_json::Value::as_u64).unwrap_or(0)
    };
    let mut out = format!(
        "<section id=\"daily-summary\" data-date=\"{}\">\n<h2>Daily summary for {} (UTC)</h2>\n",
        esc(&alert.key.subject),
        esc(&alert.key.subject)
    );
    if *late {
        out.push_str("<p data-field=\"summary-late\">Produced late: the machine was off at the scheduled time.</p>\n");
    }
    let days = summary
        .get("instances")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    if days.is_empty() {
        out.push_str("<p data-field=\"summary-no-activity\">No activity on any Instance.</p>\n");
    }
    for day in &days {
        let label = day.get("label");
        let part = |k: &str| {
            label
                .and_then(|l| l.get(k))
                .and_then(serde_json::Value::as_str)
                .map(esc)
        };
        let name: Vec<String> = ["name", "mode", "pair"]
            .iter()
            .filter_map(|k| part(k))
            .collect();
        let q = text(day, "quote_asset");
        let _ = writeln!(
            out,
            "<h3>{}</h3>\n<dl data-field=\"summary-instance\">\n\
             <dt>Result</dt><dd data-field=\"summary-result\">{} {q} (change {} {q} less AI spend {} {q}{})</dd>\n\
             <dt>Trades</dt><dd>{} opened, {} closed; fees {} {q}</dd>\n\
             <dt>Pending</dt><dd>{} open positions, {} approvals, {} unacknowledged action-required alerts, {} active halts</dd>",
            name.join(" · "),
            text(day, "result"),
            text(day, "equity_change"),
            text(day, "ai_spend_known"),
            match count(day, "ai_unknown_count") {
                0 => String::new(),
                n => format!("; {n} AI costs unknown"),
            },
            count(day, "trades_opened"),
            count(day, "trades_closed"),
            text(day, "fees"),
            count(&day["pending"], "open_positions"),
            count(&day["pending"], "pending_approvals"),
            count(&day["pending"], "unacknowledged_action_required"),
            count(&day["pending"], "active_halts"),
        );
        for halt in day
            .get("halts")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let _ = writeln!(
                out,
                "<dt>Halt</dt><dd>{} ({})</dd>",
                text(halt, "rule"),
                text(halt, "reason")
            );
        }
        out.push_str("</dl>\n");
    }
    out.push_str("</section>\n");
    out
}

/// The line on the Instance page: active Action-required and Warning counts and the link to the
/// alert centre (FR-013). Without a readable account log the link still shows.
pub fn summary_line(counts: Option<Counts>) -> String {
    let counts_text = counts.map_or_else(String::new, |c| {
        format!(
            ": {} <strong data-field=\"alerts-action-required\">{}</strong>, {} <strong data-field=\"alerts-warning\">{}</strong>",
            severity_tag(Severity::ActionRequired),
            c.action_required,
            severity_tag(Severity::Warning),
            c.warning
        )
    });
    format!("<p id=\"alerts-link\"><a href=\"/alerts\">Alerts</a>{counts_text}</p>\n")
}
