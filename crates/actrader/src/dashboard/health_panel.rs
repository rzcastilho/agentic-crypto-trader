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
use super::recovery_view::RecoveryView;
use crate::alerts::OperatorError;
use crate::clock::format_rfc3339;
use crate::health::{HealthItem, HealthReading, HealthReport, HealthStatus};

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

/// `report` with the reconciliation item taken from the Instance's last recovery (feature 014):
/// after a recovery whose summary has no unresolved part the item is healthy and shows when
/// reconciliation last succeeded. A reading that already failed, and a store with no recovery,
/// are left as measured.
pub fn with_recovery(mut report: HealthReport, recovery: &RecoveryView) -> HealthReport {
    // An open offline period is a warning until the reconciliation that closes it succeeds.
    if let Some((since, reason)) = recovery.open
        && let Some(reading) = report
            .items
            .iter_mut()
            .find(|r| r.item == HealthItem::Reconciliation)
    {
        *reading = HealthReading {
            item: HealthItem::Reconciliation,
            status: HealthStatus::Degraded,
            figure: format!(
                "offline since {} ({}), entries held",
                format_rfc3339(since),
                crate::recovery::summary::reason_phrase(reason)
            ),
            measured_at: reading.measured_at,
            guidance: Some(crate::health::Guidance {
                happening: "The Instance is offline; its reconciliation has not run yet."
                    .to_owned(),
                system_doing: "No new entry is placed; a stop already resting stays. It \
                               reconciles as soon as the exchange answers."
                    .to_owned(),
                operator_should: "Nothing, unless the connection stays down.".to_owned(),
            }),
        };
        return report;
    }
    // A recovery that could not explain the state needs the Operator (FR-022).
    if let Some(summary) = recovery.summary()
        && !summary.unreconciled.is_empty()
        && !recovery.reconciled_since_summary
        && let Some(reading) = report
            .items
            .iter_mut()
            .find(|r| r.item == HealthItem::Reconciliation)
    {
        let first = summary.unreconciled.first().cloned().unwrap_or_default();
        *reading = HealthReading {
            item: HealthItem::Reconciliation,
            status: HealthStatus::Failed,
            figure: "action required".to_owned(),
            measured_at: reading.measured_at,
            guidance: Some(crate::health::Guidance {
                happening: format!("Recovery could not explain the state: {first}."),
                system_doing: "No new entry is placed; a stop already resting stays, and the \
                               Instance is Halted."
                    .to_owned(),
                operator_should: "Fix the cause, then run `actrader reconcile` for this \
                                  Instance, or use the Re-run reconciliation button."
                    .to_owned(),
            }),
        };
        return report;
    }
    if let Some(at) = recovery.last_reconciled_at()
        && let Some(reading) = report
            .items
            .iter_mut()
            .find(|r| r.item == HealthItem::Reconciliation)
        && reading.status != HealthStatus::Failed
    {
        *reading = HealthReading {
            item: HealthItem::Reconciliation,
            status: HealthStatus::Healthy,
            figure: format!("reconciled at {}", format_rfc3339(at)),
            measured_at: Some(at),
            guidance: None,
        };
    }
    report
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
    let report = with_recovery(
        report,
        &RecoveryView::read(super::records_dir_of(&app.source)),
    );
    let mut body = report.to_json();
    body["instance_id"] = json!(app.source.record().id.to_string());
    json_reply(StatusCode::OK, &body)
}
