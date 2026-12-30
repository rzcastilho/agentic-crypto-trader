//! Message composition from typed fields only (FR-025, FR-027). Plain text, at most
//! [`MESSAGE_MAX_CHARS`] characters; a longer one is cut and ends with the dashboard link.

use time::OffsetDateTime;

use crate::alerts::describe::{DescriptionFields, describe};
use crate::alerts::fold::{Alert, ClearReason};
use crate::alerts::thresholds::MESSAGE_MAX_CHARS;
use crate::alerts::{AlertType, Severity};
use crate::notify::summary::DailySummary;

/// Builds messages; knows only the dashboard link base (research R17).
#[derive(Debug, Clone)]
pub struct Composer {
    base: String,
}

fn utc(at: OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// `1 h 02 min`, `4 min`, `30 s`.
pub fn duration_text(d: time::Duration) -> String {
    let s = d.whole_seconds().max(0);
    if s >= 3600 {
        format!("{} h {:02} min", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

impl Composer {
    pub fn new(base: impl Into<String>) -> Self {
        Self { base: base.into() }
    }

    fn link(&self, path: &str) -> String {
        format!("{}{path}", self.base.trim_end_matches('/'))
    }

    fn headline(&self, alert: &Alert) -> String {
        let fields: Option<DescriptionFields> =
            serde_json::from_value(alert.description.clone()).ok();
        let text = fields
            .as_ref()
            .map_or_else(|| alert.key.alert_type.name().replace('_', " "), describe);
        format!(
            "[{} {}] {}",
            alert.severity.symbol(),
            alert.severity.text(),
            text
        )
    }

    fn instance_line(&self, alert: &Alert) -> Option<String> {
        let label = alert.instance_label.as_ref()?;
        let field = |k: &str| label.get(k).and_then(|v| v.as_str()).map(str::to_owned);
        let mut parts = Vec::new();
        parts.extend(field("name"));
        parts.extend(field("mode"));
        parts.extend(field("pair"));
        (!parts.is_empty()).then(|| format!("Instance: {}", parts.join(" · ")))
    }

    /// The first notification of an alert, or its reminder (`[Reminder]` prefix).
    pub fn alert(&self, alert: &Alert, reminder: bool, at: OffsetDateTime) -> String {
        let mut lines = vec![format!(
            "{}{}",
            if reminder { "[Reminder] " } else { "" },
            self.headline(alert)
        )];
        lines.extend(self.instance_line(alert));
        lines.push(format!(
            "Time: {}",
            utc(if reminder { at } else { alert.raised_at })
        ));
        if alert.key.alert_type == AlertType::ApprovalPending
            && let Some(pair) = alert
                .instance_label
                .as_ref()
                .and_then(|l| l.get("pair"))
                .and_then(|p| p.as_str())
        {
            lines.push(format!(
                "Proposal: entry on {pair}, waiting for your decision"
            ));
        }
        lines.push(format!("Open: {}", self.link(&alert.link)));
        if alert.severity == Severity::ActionRequired
            && alert.key.alert_type == AlertType::ApprovalPending
        {
            lines.push("(Approve or reject only in the dashboard.)".to_owned());
        }
        self.cut(lines.join("\n"), &alert.link)
    }

    /// `[Recovered]`, sent when a notified condition clears.
    pub fn recovery(&self, alert: &Alert) -> String {
        let cleared = alert.cleared_at.unwrap_or(alert.last_seen_at);
        let mut lines = vec![format!("[Recovered] {}", self.headline(alert))];
        lines.extend(self.instance_line(alert));
        lines.push(format!(
            "Cleared after {} (at {})",
            duration_text(cleared - alert.raised_at),
            utc(cleared)
        ));
        // A stop ends the measurement, not the problem: the notice says which it was.
        match alert.clear_reason {
            Some(ClearReason::InstanceStopped) => {
                lines.push(
                    "Cleared because the Instance stopped; it is no longer measured.".to_owned(),
                );
            }
            Some(ClearReason::NoInstanceRunning) => {
                lines.push(
                    "Cleared because no Instance is running; it is no longer measured.".to_owned(),
                );
            }
            _ => {}
        }
        lines.push(format!("Open: {}", self.link(&alert.link)));
        self.cut(lines.join("\n"), &alert.link)
    }

    /// Sent first once the channel works again after an outage.
    pub fn channel_recovery(
        &self,
        outage_start: OffsetDateTime,
        outage: time::Duration,
        delayed: usize,
        withdrawn: usize,
        not_delivered: usize,
    ) -> String {
        self.cut(
            format!(
                "[Recovered] Notification channel works again\nOutage started: {}\nOutage lasted: {}\nDelayed: {delayed} · Withdrawn: {withdrawn} · Not delivered: {not_delivered}\nOpen: {}",
                utc(outage_start),
                duration_text(outage),
                self.link("/alerts")
            ),
            "/alerts",
        )
    }

    /// One message for the notifications that exceeded the per-minute allowance.
    pub fn combined(&self, headlines: &[String]) -> String {
        let mut text = format!("[Combined] {} more alerts:", headlines.len());
        for h in headlines {
            text.push_str("\n- ");
            text.push_str(h);
        }
        text.push_str(&format!("\nOpen: {}", self.link("/alerts")));
        self.cut(text, "/alerts")
    }

    /// The daily summary: one block per Instance, exact figures in the quote asset, and no total
    /// balance (FR-021). Built only from the typed [`DailySummary`].
    pub fn summary(&self, summary: &DailySummary) -> String {
        let mut lines = vec![format!(
            "[{} {}] Daily summary for {} (UTC){}",
            Severity::Info.symbol(),
            Severity::Info.text(),
            summary.date,
            if summary.late {
                " - late: produced after the scheduled time"
            } else {
                ""
            }
        )];
        if summary.instances.is_empty() || summary.no_activity() {
            lines.push("No activity on any Instance.".to_owned());
        }
        for day in &summary.instances {
            let field = |k: &str| {
                day.label
                    .get(k)
                    .and_then(|v| v.as_str())
                    .map(crate::alerts::describe::escape)
            };
            let parts: Vec<String> = ["name", "mode", "pair"]
                .iter()
                .filter_map(|k| field(k))
                .collect();
            lines.push(format!("Instance: {}", parts.join(" · ")));
            if day.no_activity {
                lines.push("  No trades, halts or costs.".to_owned());
            }
            let q = crate::alerts::describe::escape(&day.quote_asset);
            lines.push(format!(
                "  Result: {} {q} (change {} {q} less AI spend {} {q}{})",
                day.result,
                day.equity_change,
                day.ai_spend_known,
                if day.ai_unknown_count > 0 {
                    format!("; {} AI costs unknown", day.ai_unknown_count)
                } else {
                    String::new()
                }
            ));
            lines.push(format!(
                "  Trades: {} opened, {} closed; fees {} {q}",
                day.trades_opened, day.trades_closed, day.fees
            ));
            for halt in &day.halts {
                lines.push(format!(
                    "  Halt: {} ({})",
                    crate::alerts::describe::escape(&halt.rule),
                    crate::alerts::describe::escape(&halt.reason)
                ));
            }
            lines.push(format!(
                "  Pending: {} open positions, {} approvals, {} unacknowledged action-required alerts, {} active halts",
                day.pending.open_positions,
                day.pending.pending_approvals,
                day.pending.unacknowledged_action_required,
                day.pending.active_halts
            ));
        }
        lines.push(format!("Open: {}", self.link("/alerts")));
        self.cut(lines.join("\n"), "/alerts")
    }

    /// The test message carries no Instance data (US3).
    pub fn test(&self, at: OffsetDateTime) -> String {
        format!("[TEST] actrader test notification\nTime: {}", utc(at))
    }

    /// Headline only, for combined messages.
    pub fn short(&self, alert: &Alert) -> String {
        self.headline(alert)
    }

    fn cut(&self, text: String, link_path: &str) -> String {
        if text.chars().count() <= MESSAGE_MAX_CHARS {
            return text;
        }
        let suffix = format!("… see dashboard: {}", self.link(link_path));
        let keep = MESSAGE_MAX_CHARS.saturating_sub(suffix.chars().count());
        let mut cut: String = text.chars().take(keep).collect();
        cut.push_str(&suffix);
        cut
    }
}
