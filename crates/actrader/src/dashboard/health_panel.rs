//! The health panel (feature 013, US6): one section on the Instance page, `GET /api/health`, and
//! the payload of the `health` SSE event. Every item shows a symbol and text (never colour alone),
//! the figure, the time it was measured, and, when it is not healthy, what is happening, what the
//! system is doing and what the Operator should do (FR-029, NFR-7.2).

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use super::App;
use super::alerts_page::{json_reply, unavailable};
use super::html::esc;
use crate::alerts::OperatorError;
use crate::clock::format_rfc3339;
use crate::health::{HealthItem, HealthReading, HealthReport};

/// The element id other pages link to, e.g. `health-clock-offset`.
pub fn anchor(item: HealthItem) -> String {
    format!("health-{}", item.key().replace('_', "-"))
}

fn item_html(reading: &HealthReading) -> String {
    let when = reading.measured_at.map_or_else(
        || "never measured".to_owned(),
        |t| format!("measured {}", format_rfc3339(t)),
    );
    let guidance = reading.guidance.as_ref().map_or_else(String::new, |g| {
        let g = OperatorError::from(g);
        format!(
            "<dl class=\"health-guidance\"><dt>What is happening</dt><dd>{}</dd>\
             <dt>What the system is doing</dt><dd>{}</dd>\
             <dt>What you should do</dt><dd>{}</dd></dl>",
            esc(&g.what_happened),
            esc(&g.what_system_did),
            esc(&g.what_to_do)
        )
    });
    format!(
        "<li id=\"{}\" data-health-item=\"{}\" data-status=\"{}\">\
         <span class=\"health-symbol\" aria-hidden=\"true\">{}</span> \
         <strong>{}</strong>: <span data-field=\"health-status\">{}</span> \
         <span data-field=\"health-figure\">{}</span> \
         <small data-field=\"health-time\">{}</small>{guidance}</li>\n",
        anchor(reading.item),
        reading.item.key(),
        serde_json::to_value(reading.status)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        reading.status.symbol(),
        esc(reading.item.label()),
        reading.status.text(),
        esc(&reading.figure),
        esc(&when),
    )
}

/// The panel as a section of the Instance page. Without a report (no health source) it says so.
pub fn section(report: Option<&HealthReport>) -> String {
    let Some(report) = report else {
        return "<section id=\"health\"><h2>Health</h2>\
                <p>Health is not available for this Instance.</p></section>\n"
            .to_owned();
    };
    let items: String = report.items.iter().map(item_html).collect();
    format!(
        "<section id=\"health\" data-computed-at=\"{}\"><h2>Health</h2><ul>\n{items}</ul></section>\n",
        format_rfc3339(report.computed_at)
    )
}

/// `GET /api/health`: `{instance_id, items, computed_at}`.
pub(super) async fn api_health(State(app): State<App>) -> Response {
    let Some(report) = app.alerts.as_ref().and_then(|a| a.health_report()) else {
        return unavailable();
    };
    let mut body = report.to_json();
    body["instance_id"] = json!(app.source.record().id.to_string());
    json_reply(StatusCode::OK, &body)
}
