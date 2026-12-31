//! The notification channel as the dashboard and `status` show it (feature 013, FR-015, FR-016,
//! FR-019, FR-028): `GET /api/notifications/status`, `POST /api/settings/notify.min_severity`
//! and the "Notifications" and "Dependencies" sections of the settings page.
//!
//! The channel state comes from the [`ChannelSource`] the dashboard was given (the same source
//! the sender re-reads at every tick); the delivery figures come from the account fold. Nothing
//! here ever holds the destination: the source hands out the masked form (`…abcd`) and a
//! fingerprint, and a problem text that names the file and key to edit.

use std::path::Path as FsPath;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::App;
use super::alerts_page::{
    AlertsHandle, json_reply, store_failed, three_part, time_tag, unavailable,
};
use super::html::esc;
use crate::alerts::Severity;
use crate::alerts::fold::{AccountState, AttemptOutcome, LastTest, NotificationState};
use crate::clock::format_rfc3339;
use crate::notify::channel::{ChannelStatus, SendFailure};
use crate::notify::{self, MIN_SEVERITY_KEY, SUMMARY_HOUR_KEY};
use crate::secrets::{NOTIFICATION_DESTINATION_ENV_VAR, NOTIFICATION_DESTINATION_KEY};

/// What the notification channel is sent, for the dependency listing (NFR-3.10, FR-028).
pub const CHANNEL_RECEIVES: &str =
    "severity, type, description, Instance label, time, dashboard link, approval proposal summary";

/// What the Operator does about a failing channel (spec "What is shown for a delivery failure").
pub const FAILURE_TODO: &str =
    "Check the destination address and that the service is reachable; send a test notification.";

/// The channel failing now: the run of failed attempts since the last accepted one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub reason: String,
    pub first_attempt_at: OffsetDateTime,
    pub last_attempt_at: OffsetDateTime,
    pub attempts: usize,
    pub next_retry_at: Option<OffsetDateTime>,
}

/// The channel and its delivery figures, as one value for the page, the API and `status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationSummary {
    pub channel: ChannelStatus,
    pub min_severity: Severity,
    /// UTC hour of the daily summary (`HH:05`).
    pub summary_hour: u8,
    pub sender_instance: Option<String>,
    pub last_success_at: Option<OffsetDateTime>,
    pub failure: Option<Failure>,
    pub last_test: Option<LastTest>,
    pub pending: usize,
    pub not_delivered: usize,
    pub dropped: usize,
}

fn failure_text(outcome: AttemptOutcome) -> Option<String> {
    Some(match outcome {
        AttemptOutcome::Accepted => return None,
        AttemptOutcome::CouldNotConnect => SendFailure::CouldNotConnect.text(),
        AttemptOutcome::TimedOut => SendFailure::TimedOut.text(),
        AttemptOutcome::Refused { http } => SendFailure::Refused { http }.text(),
        AttemptOutcome::RateLimited => SendFailure::RateLimited.text(),
    })
}

impl NotificationSummary {
    pub fn of(state: &AccountState, channel: ChannelStatus) -> Self {
        let delivered = state.notifications.values().filter_map(|n| match n.state {
            NotificationState::Delivered { at } => Some(at),
            _ => None,
        });
        let count = |f: fn(&NotificationState) -> bool| {
            state.notifications.values().filter(|n| f(&n.state)).count()
        };
        let failure = notify::queue::unreachable_since(state)
            .filter(|_| channel.is_configured())
            .and_then(|since| {
                let mut failed: Vec<_> = state
                    .notifications
                    .values()
                    .flat_map(|n| &n.attempts)
                    .filter(|a| a.finished_at.is_some_and(|f| f >= since))
                    .filter_map(|a| Some((a, failure_text(a.outcome?)?)))
                    .collect();
                failed.sort_by_key(|(a, _)| a.finished_at);
                let (last, reason) = failed.last()?.clone();
                Some(Failure {
                    reason,
                    first_attempt_at: failed.iter().map(|(a, _)| a.started_at).min()?,
                    last_attempt_at: last.finished_at.unwrap_or(last.started_at),
                    attempts: failed.len(),
                    next_retry_at: state
                        .notifications
                        .values()
                        .filter(|n| n.state.is_open())
                        .filter_map(|n| n.next_attempt_at)
                        .min(),
                })
            });
        Self {
            channel,
            min_severity: state.settings.min_severity,
            summary_hour: state.settings.summary_hour,
            sender_instance: state.sender.as_ref().map(|s| s.instance_id.clone()),
            last_success_at: delivered.max(),
            failure,
            last_test: state.last_test.clone(),
            pending: count(NotificationState::is_open),
            not_delivered: count(|s| matches!(s, NotificationState::NotDelivered { .. })),
            dropped: count(|s| matches!(s, NotificationState::Dropped)),
        }
    }

    fn failure_json(&self) -> Value {
        self.failure.as_ref().map_or(Value::Null, |f| {
            json!({
                "reason": f.reason,
                "first_attempt_at": format_rfc3339(f.first_attempt_at),
                "last_attempt_at": format_rfc3339(f.last_attempt_at),
                "attempts": f.attempts,
                "next_retry_at": f.next_retry_at.map(format_rfc3339),
                "what_to_do": FAILURE_TODO,
            })
        })
    }

    /// The channel as `{configured, masked?, problem?}`.
    fn channel_json(&self) -> serde_json::Map<String, Value> {
        let mut out = serde_json::Map::new();
        match &self.channel {
            ChannelStatus::Configured { masked, .. } => {
                out.insert("configured".into(), true.into());
                out.insert("masked".into(), masked.clone().into());
            }
            ChannelStatus::Invalid(problem) => {
                out.insert("configured".into(), false.into());
                out.insert("problem".into(), problem.clone().into());
            }
            ChannelStatus::NotConfigured => {
                out.insert("configured".into(), false.into());
            }
        }
        out
    }

    /// The body of `GET /api/notifications/status` (contracts/dashboard-alerts-http.md).
    pub fn json(&self) -> Value {
        let mut out = self.channel_json();
        out.insert(
            "min_severity".into(),
            severity_name(self.min_severity).into(),
        );
        out.insert("summary_hour".into(), self.summary_hour.into());
        if let Some(sender) = &self.sender_instance {
            out.insert("sender_instance".into(), sender.clone().into());
        }
        if let Some(at) = self.last_success_at {
            out.insert("last_success_at".into(), format_rfc3339(at).into());
        }
        out.insert("failure".into(), self.failure_json());
        out.insert(
            "last_test".into(),
            self.last_test.as_ref().map_or(Value::Null, |t| {
                json!({
                    "at": format_rfc3339(t.at),
                    "result": t.result,
                    "attempts": t.attempts,
                    "reasons": t.reasons,
                })
            }),
        );
        out.insert("pending".into(), self.pending.into());
        out.insert("not_delivered".into(), self.not_delivered.into());
        out.insert("dropped".into(), self.dropped.into());
        Value::Object(out)
    }

    /// The `notifications` object of `status --json` (contracts/cli.md).
    pub fn cli_json(&self) -> Value {
        let mut out = self.channel_json();
        out.insert(
            "sender_instance".into(),
            self.sender_instance
                .clone()
                .map_or(Value::Null, Value::from),
        );
        out.insert("pending".into(), self.pending.into());
        out.insert("failure".into(), self.failure_json());
        Value::Object(out)
    }

    /// One line for `status`: the channel, when it last sent and which process sends.
    pub fn line(&self) -> String {
        let channel = match &self.channel {
            ChannelStatus::Configured { masked, .. } => format!("configured ({masked})"),
            ChannelStatus::Invalid(problem) => problem.clone(),
            ChannelStatus::NotConfigured => {
                "No channel configured; alerts are shown in the dashboard only".to_owned()
            }
        };
        let mut line = format!("Notifications: {channel}");
        if self.channel.is_configured() {
            match self.last_success_at {
                Some(at) => {
                    let _ = std::fmt::Write::write_fmt(
                        &mut line,
                        format_args!(", last sent {}", utc_text(at)),
                    );
                }
                None => line.push_str(", nothing sent yet"),
            }
            if let Some(sender) = &self.sender_instance {
                let _ = std::fmt::Write::write_fmt(&mut line, format_args!(", sender: {sender}"));
            }
            if self.pending > 0 {
                let _ = std::fmt::Write::write_fmt(
                    &mut line,
                    format_args!(", {} waiting to be sent", self.pending),
                );
            }
        }
        line.push('\n');
        if let Some(f) = &self.failure {
            let next = f
                .next_retry_at
                .map_or_else(String::new, |at| format!(", next retry {}", utc_text(at)));
            let _ = std::fmt::Write::write_fmt(
                &mut line,
                format_args!(
                    "  Delivery failing: {} ({} attempts, first {}, last {}{next}). {FAILURE_TODO}\n",
                    f.reason,
                    f.attempts,
                    utc_text(f.first_attempt_at),
                    utc_text(f.last_attempt_at),
                ),
            );
        }
        line
    }
}

/// `2026-12-30 10:00:05 UTC`.
fn utc_text(at: OffsetDateTime) -> String {
    format_rfc3339(at).replace('T', " ").replace('Z', " UTC")
}

pub(super) fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::ActionRequired => "action_required",
    }
}

impl AlertsHandle {
    /// The channel and its delivery figures now; `None` when the account log cannot be read.
    pub fn notification_summary(&self) -> Option<NotificationSummary> {
        let state = self.store().snapshot().ok()?;
        Some(NotificationSummary::of(&state, self.channel_status()))
    }
}

/// `GET /api/notifications/status`.
pub(super) async fn api_status(State(app): State<App>) -> Response {
    let Some(handle) = &app.alerts else {
        return unavailable();
    };
    match handle.store().snapshot() {
        Ok(state) => json_reply(
            StatusCode::OK,
            &NotificationSummary::of(&state, handle.channel_status()).json(),
        ),
        Err(error) => store_failed(&error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MinSeverityBody {
    value: String,
}

fn bad_value(what: &str) -> Response {
    three_part(
        StatusCode::BAD_REQUEST,
        "invalid_value",
        what,
        "Nothing was changed.",
        "Choose info, warning or action_required.",
    )
}

/// `POST /api/settings/notify.min_severity`: `{"value": "info" | "warning" | "action_required"}`.
/// The change is an account Operator Action; the sender uses it at its next pass.
pub(super) async fn set_min_severity(State(app): State<App>, body: Bytes) -> Response {
    if !app.source.is_live() {
        return three_part(
            StatusCode::CONFLICT,
            "read_only",
            "This dashboard shows a stopped Instance, so it cannot change anything.",
            "Nothing was changed.",
            "Start the Instance again with `actrader start` to change the minimum severity.",
        );
    }
    let Some(handle) = &app.alerts else {
        return unavailable();
    };
    let parsed: MinSeverityBody = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return bad_value(
                "The request must be a JSON object with one field, value, naming the minimum severity.",
            );
        }
    };
    let Some(new) = notify::parse_min_severity(&parsed.value) else {
        return bad_value(&format!(
            "The minimum severity \"{}\" is not one of info, warning, action_required.",
            parsed.value.chars().take(40).collect::<String>()
        ));
    };
    match handle.set_min_severity(new) {
        Ok((previous, new, at)) => json_reply(
            StatusCode::OK,
            &json!({
                "key": MIN_SEVERITY_KEY,
                "previous": severity_name(previous),
                "new": severity_name(new),
                "at": format_rfc3339(at),
            }),
        ),
        Err(error) => store_failed(&error),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryHourBody {
    value: u64,
}

/// `POST /api/settings/notify.summary_hour`: `{"value": 0..=23}`, the UTC hour of the daily
/// summary (minute 05). The change is an account Operator Action; the sender uses it at its next
/// pass, well within 30 seconds (FR-021).
pub(super) async fn set_summary_hour(State(app): State<App>, body: Bytes) -> Response {
    if !app.source.is_live() {
        return three_part(
            StatusCode::CONFLICT,
            "read_only",
            "This dashboard shows a stopped Instance, so it cannot change anything.",
            "Nothing was changed.",
            "Start the Instance again with `actrader start` to change the summary hour.",
        );
    }
    let Some(handle) = &app.alerts else {
        return unavailable();
    };
    let bad_hour = |what: &str| {
        three_part(
            StatusCode::BAD_REQUEST,
            "invalid_value",
            what,
            "Nothing was changed.",
            "Send a whole hour from 0 to 23 (UTC); the summary is made at that hour and 05 minutes.",
        )
    };
    let parsed: SummaryHourBody = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return bad_hour(
                "The request must be a JSON object with one field, value, naming a whole hour from 0 to 23.",
            );
        }
    };
    let Some(new) = u8::try_from(parsed.value).ok().filter(|h| *h < 24) else {
        return bad_hour(&format!(
            "The summary hour {} is not between 0 and 23.",
            parsed.value
        ));
    };
    match handle.set_summary_hour(new) {
        Ok((previous, new, at)) => json_reply(
            StatusCode::OK,
            &json!({
                "key": SUMMARY_HOUR_KEY,
                "previous": previous,
                "new": new,
                "at": format_rfc3339(at),
            }),
        ),
        Err(error) => store_failed(&error),
    }
}

/// `POST /api/notifications/test`: send one test message now and answer with the result within 15
/// seconds (FR-022): `{result:"delivered", at}` or `{result:"failed"|"still_trying", reason,
/// system_did, what_to_do, at}`. The result is recorded as an Operator Action; no alert and no
/// queued notification is created.
pub(super) async fn send_test(State(app): State<App>) -> Response {
    if !app.source.is_live() {
        return three_part(
            StatusCode::CONFLICT,
            "read_only",
            "This dashboard shows a stopped Instance, so it cannot send a test notification.",
            "Nothing was sent.",
            "Start the Instance again with `actrader start` to send a test notification.",
        );
    }
    let Some(handle) = &app.alerts else {
        return unavailable();
    };
    // The destination is read again for every test (FR-022).
    let view = handle.channel_view();
    let outcome =
        notify::test_send::send_test_with(&view, handle.store().now(), handle.test_timing()).await;
    let at = match handle.record_test(&outcome) {
        Ok(at) => at,
        Err(error) => return store_failed(&error),
    };
    let mut body = outcome.result.json();
    if let Some(object) = body.as_object_mut() {
        object.insert("at".into(), format_rfc3339(at).into());
    }
    json_reply(StatusCode::OK, &body)
}

// ---------------------------------------------------------------------------------------------
// The settings page sections.
// ---------------------------------------------------------------------------------------------

fn channel_paragraph(summary: &NotificationSummary, secrets_file: Option<&FsPath>) -> String {
    match &summary.channel {
        ChannelStatus::Configured { masked, .. } => format!(
            "<p data-field=\"notify-channel\">Channel: configured (<span data-field=\"notify-masked\">{}</span>). \
             To change it, edit <code>{NOTIFICATION_DESTINATION_KEY}</code> in the secret store or set \
             <code>{NOTIFICATION_DESTINATION_ENV_VAR}</code>; it is read again at the next send and never shown in full.</p>\n",
            esc(masked)
        ),
        ChannelStatus::Invalid(problem) => format!(
            "<p data-field=\"notify-channel\">Channel: <span data-field=\"notify-problem\">{}</span></p>\n",
            esc(problem)
        ),
        ChannelStatus::NotConfigured => {
            let file = secrets_file.map_or_else(
                || "the secret store".to_owned(),
                |f| esc(&f.display().to_string()),
            );
            format!(
                "<p data-field=\"notify-channel\">Channel: not configured. Alerts are shown in the dashboard only. \
                 To send them out, add <code>{NOTIFICATION_DESTINATION_KEY}</code> (an https:// address) to <code>{file}</code>, \
                 or set <code>{NOTIFICATION_DESTINATION_ENV_VAR}</code>.</p>\n"
            )
        }
    }
}

/// The "Send test notification" button (a running Instance) and the last result beside it.
fn test_paragraph(summary: &NotificationSummary, controls: bool) -> String {
    let last = summary.last_test.as_ref().map_or_else(
        || "No test has been sent yet.".to_owned(),
        |t| {
            let reason = t
                .reasons
                .last()
                .map_or_else(String::new, |r| format!(": {}", esc(r)));
            format!(
                "Last test: {}{reason} ({} attempt(s), {})",
                esc(&t.result.replace('_', " ")),
                t.attempts,
                time_tag(t.at)
            )
        },
    );
    let button = if controls && summary.channel.is_configured() {
        "<button type=\"button\" id=\"notify-test-send\">Send test notification</button> "
    } else if controls {
        "<button type=\"button\" id=\"notify-test-send\">Send test notification</button> (no usable channel: the test will say why) "
    } else {
        ""
    };
    format!(
        "<p data-field=\"notify-test\">{button}<span id=\"notify-test-result\" role=\"status\"></span></p>\n\
         <p data-field=\"notify-test-last\">{last}</p>\n"
    )
}

fn failure_paragraph(summary: &NotificationSummary) -> String {
    let Some(f) = &summary.failure else {
        return String::new();
    };
    let next = f
        .next_retry_at
        .map_or_else(String::new, |at| format!("; next retry {}", time_tag(at)));
    format!(
        "<p data-field=\"notify-failure\" role=\"alert\">Delivery is failing: {} ({} attempts, first {}, last {}{next}). \
         Trading is not affected; delivery is retried. {}</p>\n",
        esc(&f.reason),
        f.attempts,
        time_tag(f.first_attempt_at),
        time_tag(f.last_attempt_at),
        esc(FAILURE_TODO),
    )
}

/// The "Notifications (account-wide)" and "Dependencies" sections. `controls` is whether the
/// Operator may change the minimum severity from this page (a running Instance).
pub(super) fn sections(app: &App, controls: bool) -> String {
    let handle = app.alerts.as_ref();
    let summary = handle.and_then(AlertsHandle::notification_summary);
    let secrets_file = handle.and_then(AlertsHandle::secrets_file);
    let mut out =
        String::from("<section id=\"notifications\">\n<h2>Notifications (account-wide)</h2>\n");
    let Some(summary) = summary else {
        out.push_str(
            "<p data-field=\"notify-unavailable\">The account alert log cannot be read, so the notification settings are not shown.</p>\n</section>\n",
        );
        out.push_str(&dependencies(None));
        return out;
    };
    out.push_str(&channel_paragraph(&summary, secrets_file));
    out.push_str(&format!(
        "<p>Minimum severity sent: <strong data-field=\"notify-min-severity\">{}</strong> (default Warning)</p>\n",
        esc(summary.min_severity.text())
    ));
    if controls {
        out.push_str("<p><label for=\"notify-min-severity\">Change the minimum severity</label> <select id=\"notify-min-severity\">");
        for option in [Severity::Info, Severity::Warning, Severity::ActionRequired] {
            out.push_str(&format!(
                "<option value=\"{}\"{}>{}</option>",
                severity_name(option),
                if option == summary.min_severity {
                    " selected"
                } else {
                    ""
                },
                esc(option.text())
            ));
        }
        out.push_str(
            "</select> <button type=\"button\" id=\"notify-min-severity-save\">Change</button> \
             <span id=\"notify-result\" role=\"status\"></span></p>\n",
        );
    }
    out.push_str(&format!(
        "<p>Daily summary made at: <strong data-field=\"notify-summary-hour\">{:02}:05 UTC</strong> (default 00:05)</p>\n",
        summary.summary_hour
    ));
    if controls {
        out.push_str("<p><label for=\"notify-summary-hour\">Change the summary hour (UTC)</label> <select id=\"notify-summary-hour\">");
        for hour in 0..24u8 {
            out.push_str(&format!(
                "<option value=\"{hour}\"{}>{hour:02}:05</option>",
                if hour == summary.summary_hour {
                    " selected"
                } else {
                    ""
                }
            ));
        }
        out.push_str(
            "</select> <button type=\"button\" id=\"notify-summary-hour-save\">Change</button></p>\n",
        );
    }
    out.push_str(&test_paragraph(&summary, controls));
    out.push_str(&format!(
        "<p data-field=\"notify-sender\">Sending process: {}</p>\n",
        summary
            .sender_instance
            .as_deref()
            .map_or_else(|| "none yet".to_owned(), esc)
    ));
    out.push_str(&format!(
        "<p data-field=\"notify-last-success\">Last accepted by the destination: {}</p>\n",
        summary
            .last_success_at
            .map_or_else(|| "never".to_owned(), time_tag)
    ));
    out.push_str(&format!(
        "<p data-field=\"notify-counts\">Waiting to be sent: {}; not delivered: {}; dropped: {}</p>\n",
        summary.pending, summary.not_delivered, summary.dropped
    ));
    out.push_str(&failure_paragraph(&summary));
    out.push_str("</section>\n");
    out.push_str(&dependencies(Some(&summary)));
    out
}

/// The dependencies the product talks to that this feature adds (NFR-3.10, FR-028).
fn dependencies(summary: Option<&NotificationSummary>) -> String {
    let state = match summary.map(|s| &s.channel) {
        Some(ChannelStatus::Configured { masked, .. }) => format!("configured ({})", esc(masked)),
        Some(ChannelStatus::Invalid(_)) => "not usable until its address is corrected".to_owned(),
        _ => "not configured".to_owned(),
    };
    format!(
        "<section id=\"dependencies\">\n<h2>Dependencies</h2>\n<ul>\n\
         <li data-dependency=\"notification-channel\">notification channel ({state}) — receives: {}. \
         It receives no credential, balance, equity, allocation, order identifier or agent text, and nothing is read back from it.</li>\n\
         </ul>\n</section>\n",
        esc(CHANNEL_RECEIVES)
    )
}
