//! Human output (contracts/cli.md): plain text, no colour, no escape codes.

use std::fmt::Write as _;

use serde::Serialize;

use crate::config::limits::LimitKey;
use crate::config::{Allocation, SettingView};
use crate::domain::interval::Interval;
use crate::domain::mode::{Exchange, Mode};
use crate::domain::pair::Pair;
use crate::domain::state::InstanceState;
use crate::ids::InstanceId;
use crate::store::{Record, RecordError};

/// Pad each column to its widest cell; the last column is not padded.
fn table<const N: usize>(header: [&str; N], rows: &[[String; N]]) -> String {
    let mut widths = header.map(|h| h.chars().count());
    for r in rows {
        for (w, cell) in widths.iter_mut().zip(r) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: [&str; N]| {
        let mut out = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == N {
                out.push_str(cell);
            } else {
                let _ = write!(out, "{cell:<w$}  ", w = widths[i]);
            }
        }
        out.push('\n');
        out
    };
    let mut out = line(header);
    for r in rows {
        out.push_str(&line(std::array::from_fn(|i| r[i].as_str())));
    }
    out
}

/// The settings table and the limits table, each row with its source.
fn settings_tables(record: &Record) -> String {
    let mut settings = Vec::new();
    let mut limits = Vec::new();
    for s in &record.settings {
        let mut value = s.value.clone();
        if s.key == "allocation" {
            value = format!("{value} {}", record.pair.quote());
        }
        let cells = [s.label.clone(), value, s.source.label()];
        if LimitKey::from_key(&s.key).is_some() {
            limits.push(cells);
        } else {
            settings.push(cells);
        }
    }
    let mut out = table(["Setting", "Value", "Source"], &settings);
    out.push('\n');
    out.push_str(&table(["Limit", "Value", "Source"], &limits));
    out
}

/// The startup summary printed once the Instance is Running.
pub fn startup_summary(record: &Record) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Instance {} is {} ({})",
        record.id, record.state, record.state_reason
    );
    let _ = writeln!(
        out,
        "Dashboard: {}\n",
        record.dashboard_address.as_deref().unwrap_or("-")
    );
    out.push_str(&settings_tables(record));
    let _ = write!(
        out,
        "\nLimits are shown and validated only; nothing trades in this version.\n\
         Press Ctrl-C or run `actrader stop {}` to stop.\n",
        record.id
    );
    out
}

/// The line printed when an Instance finishes stopping.
pub fn stop_line(record: &Record) -> String {
    format!(
        "Instance {} is {} ({}). No open positions or orders remain.\n",
        record.id, record.state, record.state_reason
    )
}

/// The line printed when `stop` finds the Instance already Stopped.
pub fn already_stopped_line(record: &Record) -> String {
    format!("Instance {} is already stopped.\n", record.id)
}

/// The line printed when `stop` finds the Instance not running (Failed).
pub fn not_running_line(record: &Record) -> String {
    format!(
        "Instance {} is not running: {} ({}).\n",
        record.id, record.state, record.state_reason
    )
}

/// One stderr warning for a record `list` could not read.
pub fn record_error_line(error: &RecordError) -> String {
    format!(
        "warning: cannot read {}: {}\n",
        error.path.display(),
        error.message
    )
}

fn dashboard_cell(record: &Record) -> String {
    record
        .dashboard_address
        .clone()
        .unwrap_or_else(|| "-".to_owned())
}

/// `list` human output; `No Instances.` when there is nothing to show.
pub fn list_table(records: &[Record]) -> String {
    if records.is_empty() {
        return "No Instances.\n".to_owned();
    }
    let rows: Vec<[String; 6]> = records
        .iter()
        .map(|r| {
            [
                r.id.to_string(),
                r.pair.to_string(),
                r.interval.to_string(),
                r.mode.to_string(),
                r.state.to_string(),
                dashboard_cell(r),
            ]
        })
        .collect();
    table(
        ["ID", "PAIR", "INTERVAL", "MODE", "STATE", "DASHBOARD"],
        &rows,
    )
}

/// `status` human output.
pub fn status_text(record: &Record) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Instance {}", record.id);
    let _ = writeln!(
        out,
        "State:     {} ({}) since {}",
        record.state, record.state_reason, record.state_changed_at
    );
    let _ = writeln!(out, "Started:   {}", record.started_at);
    let _ = writeln!(
        out,
        "Stopped:   {}",
        record.stopped_at.as_deref().unwrap_or("-")
    );
    let _ = writeln!(out, "Dashboard: {}\n", dashboard_cell(record));
    out.push_str(&settings_tables(record));
    out
}

#[derive(Serialize)]
struct InstanceSummary<'a> {
    id: InstanceId,
    pair: &'a Pair,
    interval: Interval,
    mode: Mode,
    state: InstanceState,
    dashboard_address: Option<&'a str>,
}

impl<'a> InstanceSummary<'a> {
    fn of(r: &'a Record) -> Self {
        Self {
            id: r.id,
            pair: &r.pair,
            interval: r.interval,
            mode: r.mode,
            state: r.state,
            dashboard_address: r.dashboard_address.as_deref(),
        }
    }
}

#[derive(Serialize)]
struct InstanceStatus<'a> {
    #[serde(flatten)]
    summary: InstanceSummary<'a>,
    exchange: Exchange,
    allocation: &'a Allocation,
    state_reason: &'a str,
    state_changed_at: &'a str,
    started_at: &'a str,
    stopped_at: Option<&'a str>,
    settings: &'a [SettingView],
}

#[derive(Serialize)]
struct ListOutput<'a> {
    instances: Vec<InstanceSummary<'a>>,
    errors: Vec<RecordErrorView>,
}

#[derive(Serialize)]
struct RecordErrorView {
    path: String,
    message: String,
}

#[derive(Serialize)]
struct StatusOutput<'a> {
    instance: InstanceStatus<'a>,
}

fn document<T: Serialize>(value: &T) -> String {
    let mut text = serde_json::to_string_pretty(value).expect("views always serialise");
    text.push('\n');
    text
}

/// `list --json`: the single document on stdout (`ListOutput`).
pub fn list_json(records: &[Record], errors: &[RecordError]) -> String {
    document(&ListOutput {
        instances: records.iter().map(InstanceSummary::of).collect(),
        errors: errors
            .iter()
            .map(|e| RecordErrorView {
                path: e.path.display().to_string(),
                message: e.message.clone(),
            })
            .collect(),
    })
}

/// `status --json`: the single document on stdout (`StatusOutput`).
pub fn status_json(record: &Record) -> String {
    document(&StatusOutput {
        instance: InstanceStatus {
            summary: InstanceSummary::of(record),
            exchange: record.exchange,
            allocation: &record.allocation,
            state_reason: &record.state_reason,
            state_changed_at: &record.state_changed_at,
            started_at: &record.started_at,
            stopped_at: record.stopped_at.as_deref(),
            settings: &record.settings,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ResolvedConfig;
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
            dashboard_address: Some("http://127.0.0.1:53817/".to_owned()),
            pid: 1,
            started_at: "2026-12-20T12:00:00Z".to_owned(),
            stopped_at: None,
        }
    }

    #[test]
    fn summary_follows_the_contract() {
        let r = record();
        let text = startup_summary(&r);
        assert!(text.starts_with(&format!(
            "Instance {} is Running (startup complete)\nDashboard: http://127.0.0.1:53817/\n\n",
            r.id
        )));
        for label in [
            "exchange",
            "mode",
            "allocation",
            "port",
            "risk per trade",
            "position value cap",
            "minimum reward-to-risk",
            "liquidity fraction",
            "pair exposure",
            "placement window",
            "entries per day",
            "Instance daily loss",
            "Instance drawdown",
            "account daily loss",
            "account drawdown",
            "spread limit",
            "approval expiry",
        ] {
            assert!(
                text.lines()
                    .any(|l| l.starts_with(label) && l.ends_with("default")),
                "no default row for {label}"
            );
        }
        for label in ["pair", "interval"] {
            assert!(
                text.lines()
                    .any(|l| l.starts_with(label) && l.ends_with("command line")),
                "no command-line row for {label}"
            );
        }
        assert!(text.contains("1000 USDT"));
        assert!(text.contains("\nSetting"));
        assert!(text.contains("\nLimit "));
        assert!(
            text.contains("Limits are shown and validated only; nothing trades in this version.")
        );
        assert!(text.contains(&format!(
            "Press Ctrl-C or run `actrader stop {}` to stop.",
            r.id
        )));
    }

    #[test]
    fn summary_has_no_escape_codes() {
        assert!(!startup_summary(&record()).contains('\u{1b}'));
    }

    #[test]
    fn stop_line_states_nothing_remains_open() {
        let mut r = record();
        r.state = InstanceState::Stopped;
        r.state_reason = "stopped by operator".to_owned();
        assert_eq!(
            stop_line(&r),
            format!(
                "Instance {} is Stopped (stopped by operator). No open positions or orders remain.\n",
                r.id
            )
        );
    }

    fn with_state(mut r: Record, state: InstanceState, reason: &str) -> Record {
        r.state = state;
        r.state_reason = reason.to_owned();
        if state.is_terminal() {
            r.dashboard_address = None;
            r.stopped_at = Some("2026-12-20T13:00:00Z".to_owned());
        }
        r
    }

    #[test]
    fn list_table_has_the_contract_header_rows_and_dash_for_terminal_states() {
        let running = record();
        let failed = with_state(
            record(),
            InstanceState::Failed,
            "process exited without a clean stop",
        );
        let text = list_table(&[running.clone(), failed.clone()]);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(
            lines[0].split_whitespace().collect::<Vec<_>>(),
            ["ID", "PAIR", "INTERVAL", "MODE", "STATE", "DASHBOARD"]
        );
        assert_eq!(
            lines[1].split_whitespace().collect::<Vec<_>>(),
            [
                running.id.to_string().as_str(),
                "BTC/USDT",
                "1h",
                "paper",
                "Running",
                "http://127.0.0.1:53817/"
            ]
        );
        assert!(lines[2].ends_with("Failed   -"), "{text}");
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn list_table_for_no_instances_says_so() {
        assert_eq!(list_table(&[]), "No Instances.\n");
    }

    #[test]
    fn status_view_shows_state_times_address_and_every_setting_with_source() {
        let text = status_text(&record());
        assert!(text.contains("Running (startup complete)"), "{text}");
        assert!(text.contains("2026-12-20T12:00:00Z"), "{text}");
        assert!(
            text.contains("Dashboard: http://127.0.0.1:53817/"),
            "{text}"
        );
        assert!(text.contains("Stopped:   -"), "{text}");
        assert!(
            text.lines()
                .any(|l| l.starts_with("allocation") && l.contains("1000 USDT"))
        );
        assert!(
            text.lines()
                .any(|l| l.starts_with("risk per trade") && l.ends_with("default"))
        );
        assert!(!text.contains('\u{1b}'));
        let done = status_text(&with_state(
            record(),
            InstanceState::Stopped,
            "stopped by operator",
        ));
        assert!(done.contains("Dashboard: -"), "{done}");
        assert!(done.contains("Stopped:   2026-12-20T13:00:00Z"), "{done}");
    }

    #[test]
    fn list_json_matches_the_schema_shape() {
        let failed = with_state(record(), InstanceState::Failed, "boom");
        let errors = [RecordError {
            path: "/x/bad.json".into(),
            message: "not json".to_owned(),
        }];
        let out = list_json(&[record(), failed], &errors);
        assert!(out.ends_with('\n') && !out.contains('\u{1b}'));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 2);
        let first = v["instances"][0].as_object().unwrap();
        let mut keys: Vec<_> = first.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "dashboard_address",
                "id",
                "interval",
                "mode",
                "pair",
                "state"
            ]
        );
        assert_eq!(first["dashboard_address"], "http://127.0.0.1:53817/");
        assert_eq!(first["state"], "Running");
        assert_eq!(
            v["instances"][1]["dashboard_address"],
            serde_json::Value::Null
        );
        assert_eq!(v["errors"][0]["path"], "/x/bad.json");
        assert_eq!(v["errors"][0]["message"], "not json");
    }

    #[test]
    fn status_json_matches_the_schema_shape_with_exact_decimals() {
        let out = status_json(&record());
        assert!(out.ends_with('\n') && !out.contains('\u{1b}'));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 1);
        let i = v["instance"].as_object().unwrap();
        let mut keys: Vec<_> = i.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "allocation",
                "dashboard_address",
                "exchange",
                "id",
                "interval",
                "mode",
                "pair",
                "settings",
                "started_at",
                "state",
                "state_changed_at",
                "state_reason",
                "stopped_at"
            ]
        );
        assert_eq!(i["allocation"], "1000");
        assert_eq!(i["exchange"], "binance");
        assert_eq!(i["stopped_at"], serde_json::Value::Null);
        let settings = i["settings"].as_array().unwrap();
        assert_eq!(settings.len(), 19);
        for s in settings {
            assert_eq!(s.as_object().unwrap().len(), 4);
            assert!(s["value"].is_string());
            assert!(s["source"]["kind"].is_string());
        }
    }

    #[test]
    fn one_line_outcomes_follow_the_contract() {
        let failed = with_state(record(), InstanceState::Failed, "boom");
        assert_eq!(
            not_running_line(&failed),
            format!("Instance {} is not running: Failed (boom).\n", failed.id)
        );
        assert_eq!(
            already_stopped_line(&failed),
            format!("Instance {} is already stopped.\n", failed.id)
        );
    }
}
