//! The Recovery Summary model, its four-line printed form and part 2.
//!
//! The summary is read from typed fields only; it carries no credential and no balance beyond the
//! Instance's allocation (data-model.md §9).

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use serde_json::Value;
use time::OffsetDateTime;
use time::macros::format_description;

use crate::audit::record::{
    OfflinePeriod, OfflineReason, RECOVERY_KIND, RecoveryEntry, RecoveryEvent, RecoverySummary,
};

/// The width of a label and the gap after it (`action needed:  none`).
const LABEL_WIDTH: usize = 16;

fn line(label: &str, value: &str) -> String {
    format!("{label:<width$} {value}", width = LABEL_WIDTH - 1)
}

/// `2026-12-30 09:00:15 UTC`.
pub fn utc_text(at: OffsetDateTime) -> String {
    utc(at)
}

fn utc(at: OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    at.format(&format_description!(
        "[year]-[month]-[day] [hour]:[minute]:[second] UTC"
    ))
    .expect("a time formats")
}

/// `09:03:41 UTC` when on the same UTC day as `since`, else the full date.
fn utc_until(since: OffsetDateTime, until: OffsetDateTime) -> String {
    let until = until.to_offset(time::UtcOffset::UTC);
    if since.to_offset(time::UtcOffset::UTC).date() == until.date() {
        until
            .format(&format_description!("[hour]:[minute]:[second] UTC"))
            .expect("a time formats")
    } else {
        utc(until)
    }
}

/// `3m 26s`: from the largest non-zero unit down to seconds.
fn duration_text(seconds: u64) -> String {
    let (d, h, m, s) = (
        seconds / 86_400,
        seconds % 86_400 / 3_600,
        seconds % 3_600 / 60,
        seconds % 60,
    );
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, _) => format!("{m}m {s}s"),
        (0, _, _) => format!("{h}h {m}m {s}s"),
        _ => format!("{d}d {h}h {m}m {s}s"),
    }
}

/// The reason of an offline period in words, for the banner and `status`.
pub fn reason_phrase(reason: OfflineReason) -> &'static str {
    reason_text(reason)
}

fn reason_text(reason: OfflineReason) -> &'static str {
    match reason {
        OfflineReason::InstanceNotRunning => "Instance was not running",
        OfflineReason::AsleepOrSuspended => "computer asleep or suspended",
        OfflineReason::NoConnectivity => "no connectivity",
        OfflineReason::StoppedNormally => "Instance was stopped normally",
    }
}

fn offline_line(offline: Option<&OfflinePeriod>) -> String {
    match offline {
        Some(period) => line(
            "offline:",
            &format!(
                "{} \u{2192} {} ({}), {}",
                utc(period.since),
                utc_until(period.since, period.until),
                duration_text(period.duration_s),
                reason_text(period.reason)
            ),
        ),
        None => line("offline:", "none recorded"),
    }
}

/// The four fixed first lines of the printed summary (SC-012): `offline:`, `position:`, `state:`,
/// `action needed:`, in this order.
pub fn four_lines(summary: &RecoverySummary, offline: Option<&OfflinePeriod>) -> [String; 4] {
    let state = if summary.state_reason.is_empty() {
        summary.state_reached.as_str().to_owned()
    } else {
        format!(
            "{} \u{2014} {}",
            summary.state_reached.as_str(),
            summary.state_reason
        )
    };
    [
        offline_line(offline),
        line("position:", &summary.position_change),
        line("state:", &state),
        line(
            "action needed:",
            summary.action_needed.as_deref().unwrap_or("none"),
        ),
    ]
}

/// The printed summary: [`four_lines`], then the detail lines (fills found, protection, orders,
/// approvals, skipped cycles, settings, discarded records, pending items).
pub fn render(summary: &RecoverySummary, offline: Option<&OfflinePeriod>) -> String {
    let mut lines: Vec<String> = four_lines(summary, offline).into();
    lines.push(line("how stopped:", &summary.how_stopped));
    for fill in &summary.fills_found {
        lines.push(line(
            "fill found:",
            &format!(
                "{} at {} ({}), candle closed {}",
                fill.quantity,
                fill.price,
                fill.client_id,
                utc(fill.close_time)
            ),
        ));
    }
    if let Some(protection) = &summary.protection {
        lines.push(line(
            "protection:",
            &format!(
                "{} ({})",
                format!("{:?}", protection.action).to_lowercase(),
                protection.client_id
            ),
        ));
    }
    for order in &summary.orders {
        lines.push(line("order:", order));
    }
    if !summary.approvals.expired.is_empty() {
        lines.push(line(
            "approvals:",
            &format!("expired: {}", summary.approvals.expired.join(", ")),
        ));
    }
    if !summary.approvals.cancelled.is_empty() {
        lines.push(line(
            "approvals:",
            &format!("cancelled: {}", summary.approvals.cancelled.join(", ")),
        ));
    }
    let skipped = &summary.skipped;
    if skipped.total > 0 {
        let mut text = format!("{} skipped", skipped.total);
        if let (Some(first), Some(last)) = (skipped.first, skipped.last) {
            text.push_str(&format!(", first {}, last {}", utc(first), utc(last)));
        }
        if skipped.individually_recorded < skipped.total {
            text.push_str(&format!(
                "; {} recorded individually, the rest as one aggregate",
                skipped.individually_recorded
            ));
        }
        lines.push(line("skipped cycles:", &text));
    }
    if summary.settings.resumed {
        lines.push(line("settings:", "resumed as they were"));
    }
    for setting in &summary.settings.not_applied {
        lines.push(line(
            "not applied:",
            &format!(
                "{} requested {}, in force {}",
                setting.field, setting.requested, setting.in_force
            ),
        ));
    }
    if summary.reset_while_down {
        lines.push(line("daily reset:", "applied while the Instance was down"));
    }
    for partial in &summary.partial_records {
        lines.push(line("partial record:", &format!("discarded, {partial}")));
    }
    for difference in &summary.unreconciled {
        lines.push(line("unreconciled:", difference));
    }
    for pending in &summary.pending {
        lines.push(line("pending:", pending));
    }
    if summary.part == 2 {
        lines.push(line("part:", "2 (the pending reconciliation finished)"));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// The newest `recovery/summary` of the trail at `trail`, with the offline period it refers to.
/// "Newest" is the last one appended, so a part 2 follows its part 1. Lines that are not recovery
/// entries, or that cannot be read as one, are skipped: `verify` is where they are judged. A
/// missing trail holds no summary.
pub fn latest(trail: &Path) -> io::Result<Option<(RecoverySummary, Option<OfflinePeriod>)>> {
    let (summary, mut periods) = scan(trail)?;
    Ok(summary.map(|summary| {
        let period = summary
            .offline_period_ref
            .and_then(|reference| periods.iter().position(|p| p.period_id == reference))
            .map(|at| periods.swap_remove(at));
        (summary, period)
    }))
}

/// Every `recovery/offline_period` of the trail at `trail`, oldest first.
pub fn offline_periods(trail: &Path) -> io::Result<Vec<OfflinePeriod>> {
    scan(trail).map(|(_, periods)| periods)
}

/// The last summary and every offline period of the trail, read once, front to back.
fn scan(trail: &Path) -> io::Result<(Option<RecoverySummary>, Vec<OfflinePeriod>)> {
    let file = match File::open(trail) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((None, Vec::new())),
        Err(e) => return Err(e),
    };
    let mut reader = BufReader::new(file);
    let mut summary = None;
    let mut periods: Vec<OfflinePeriod> = Vec::new();
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        if !mentions_recovery(&bytes) {
            continue;
        }
        let Ok(envelope) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if envelope.get("kind").and_then(Value::as_str) != Some(RECOVERY_KIND) {
            continue;
        }
        let Some(body) = envelope.get("entry") else {
            continue;
        };
        let Ok(entry) = RecoveryEntry::from_json(&body.to_string()) else {
            continue;
        };
        match entry.event {
            RecoveryEvent::Summary(found) => summary = Some(found),
            RecoveryEvent::OfflinePeriod(period) => periods.push(period),
            _ => {}
        }
    }
    Ok((summary, periods))
}

/// A cheap test that skips the JSON parse of the (many) lines that are not recovery entries.
fn mentions_recovery(line: &[u8]) -> bool {
    const NEEDLE: &[u8] = b"\"recovery\"";
    line.windows(NEEDLE.len()).any(|window| window == NEEDLE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::record::{
        DetectedBy, OfflineFill, ProtectionAction, ProtectionOutcome, SettingNotApplied,
        SummaryApprovals, SummarySettings, SummarySkipped,
    };
    use crate::domain::state::InstanceState;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use rust_decimal::Decimal;
    use time::macros::datetime;

    fn period(ids: &SequenceIdGenerator) -> OfflinePeriod {
        OfflinePeriod {
            period_id: ids.next_id(),
            since: datetime!(2026-12-30 09:00:15 UTC),
            until: datetime!(2026-12-30 09:03:41 UTC),
            duration_s: 206,
            reason: OfflineReason::InstanceNotRunning,
            missed_cycles: 0,
            detected_by: DetectedBy::Start,
        }
    }

    fn summary(ids: &SequenceIdGenerator, period: Option<&OfflinePeriod>) -> RecoverySummary {
        RecoverySummary {
            summary_id: ids.next_id(),
            run_id: ids.next_id(),
            how_stopped: "stopped unexpectedly".into(),
            offline_period_ref: period.map(|p| p.period_id),
            state_reached: InstanceState::Running,
            state_reason: "recovery complete, nothing blocks entries".into(),
            position_change: "0.010 BTC open, stop 61,200 and target 64,800 confirmed (unchanged)"
                .into(),
            fills_found: vec![],
            protection: None,
            orders: vec![],
            approvals: SummaryApprovals {
                expired: vec![],
                cancelled: vec![],
            },
            skipped: SummarySkipped {
                total: 0,
                first: None,
                last: None,
                individually_recorded: 0,
            },
            settings: SummarySettings {
                resumed: false,
                not_applied: vec![],
            },
            reset_while_down: false,
            partial_records: vec![],
            unreconciled: vec![],
            pending: vec![],
            action_needed: None,
            part: 1,
        }
    }

    #[test]
    fn the_four_lines_match_the_contract_exactly() {
        let ids = SequenceIdGenerator::new();
        let period = period(&ids);
        let lines = four_lines(&summary(&ids, Some(&period)), Some(&period));
        assert_eq!(
            lines,
            [
                "offline:        2026-12-30 09:00:15 UTC \u{2192} 09:03:41 UTC (3m 26s), Instance was not running",
                "position:       0.010 BTC open, stop 61,200 and target 64,800 confirmed (unchanged)",
                "state:          Running \u{2014} recovery complete, nothing blocks entries",
                "action needed:  none",
            ]
        );
    }

    #[test]
    fn the_render_starts_with_the_four_lines_in_order_then_details() {
        let ids = SequenceIdGenerator::new();
        let period = period(&ids);
        let text = render(&summary(&ids, Some(&period)), Some(&period));
        let labels: Vec<&str> = text
            .lines()
            .take(5)
            .map(|l| l.split(':').next().unwrap())
            .collect();
        assert_eq!(
            labels,
            [
                "offline",
                "position",
                "state",
                "action needed",
                "how stopped"
            ]
        );
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn action_needed_prints_the_stored_text_or_none() {
        let ids = SequenceIdGenerator::new();
        let mut s = summary(&ids, None);
        assert_eq!(four_lines(&s, None)[3], "action needed:  none");
        s.action_needed = Some("run `actrader reconcile X`".into());
        assert_eq!(
            four_lines(&s, None)[3],
            "action needed:  run `actrader reconcile X`"
        );
    }

    #[test]
    fn a_missing_period_and_a_multi_day_outage_read_plainly() {
        let ids = SequenceIdGenerator::new();
        let s = summary(&ids, None);
        assert_eq!(four_lines(&s, None)[0], "offline:        none recorded");
        let mut long = period(&ids);
        long.until = datetime!(2027-01-06 09:00:15 UTC);
        long.duration_s = 7 * 86_400;
        long.reason = OfflineReason::AsleepOrSuspended;
        assert_eq!(
            four_lines(&s, Some(&long))[0],
            "offline:        2026-12-30 09:00:15 UTC \u{2192} 2027-01-06 09:00:15 UTC (7d 0h 0m 0s), computer asleep or suspended"
        );
    }

    #[test]
    fn detail_lines_come_from_typed_fields() {
        let ids = SequenceIdGenerator::new();
        let mut s = summary(&ids, None);
        s.fills_found = vec![OfflineFill {
            client_id: "act-2".into(),
            close_time: datetime!(2026-12-30 09:01:00 UTC),
            quantity: Decimal::new(5, 1),
            price: Decimal::from(100),
        }];
        s.protection = Some(ProtectionOutcome {
            action: ProtectionAction::Placed,
            client_id: "act-3".into(),
        });
        s.orders = vec!["act-4 cancelled".into()];
        s.approvals = SummaryApprovals {
            expired: vec!["req-1".into()],
            cancelled: vec!["req-2".into()],
        };
        s.skipped = SummarySkipped {
            total: 400,
            first: Some(datetime!(2026-12-29 09:00:00 UTC)),
            last: Some(datetime!(2026-12-30 09:00:00 UTC)),
            individually_recorded: 288,
        };
        s.settings = SummarySettings {
            resumed: true,
            not_applied: vec![SettingNotApplied {
                field: "allocation".into(),
                requested: "500".into(),
                in_force: "1000".into(),
            }],
        };
        s.reset_while_down = true;
        s.partial_records = vec!["trail, 31 bytes".into()];
        s.unreconciled = vec!["quantity: records 1, venue 0.5".into()];
        s.pending = vec!["reconciliation pending, no connectivity".into()];
        s.part = 2;
        let text = render(&s, None);
        for expected in [
            "fill found:     0.5 at 100 (act-2), candle closed 2026-12-30 09:01:00 UTC",
            "protection:     placed (act-3)",
            "order:          act-4 cancelled",
            "approvals:      expired: req-1",
            "approvals:      cancelled: req-2",
            "skipped cycles: 400 skipped, first 2026-12-29 09:00:00 UTC, last 2026-12-30 09:00:00 UTC; 288 recorded individually, the rest as one aggregate",
            "settings:       resumed as they were",
            "not applied:    allocation requested 500, in force 1000",
            "daily reset:    applied while the Instance was down",
            "partial record: discarded, trail, 31 bytes",
            "unreconciled:   quantity: records 1, venue 0.5",
            "pending:        reconciliation pending, no connectivity",
            "part:           2 (the pending reconciliation finished)",
        ] {
            assert!(
                text.lines().any(|l| l == expected),
                "missing {expected:?} in\n{text}"
            );
        }
    }

    #[test]
    fn the_printed_summary_holds_no_secret_text() {
        let ids = SequenceIdGenerator::new();
        let period = period(&ids);
        let text = render(&summary(&ids, Some(&period)), Some(&period)).to_lowercase();
        for word in [
            "api_key", "apikey", "secret", "token", "password", "balance",
        ] {
            assert!(!text.contains(word), "{word} in {text}");
        }
    }

    fn envelope(seq: u64, entry: &RecoveryEntry) -> String {
        format!(
            "{{\"v\":10,\"seq\":{seq},\"kind\":\"recovery\",\"prev\":\"x\",\"entry\":{},\"hash\":\"y\"}}\n",
            entry.to_json().unwrap()
        )
    }

    #[test]
    fn latest_reads_the_last_summary_and_its_period_and_skips_other_lines() {
        let ids = SequenceIdGenerator::new();
        let at = datetime!(2026-12-30 09:04:00 UTC);
        let period = period(&ids);
        let mut first = summary(&ids, Some(&period));
        first.pending = vec!["reconciliation pending".into()];
        let mut second = first.clone();
        second.part = 2;
        second.pending = vec![];
        let mut text = String::from("{\"v\":1,\"seq\":1,\"kind\":\"decision\",\"entry\":{}}\n");
        let entry = |event| RecoveryEntry::new(ids.next_id(), ids.next_id(), at, event);
        text += &envelope(2, &entry(RecoveryEvent::OfflinePeriod(period.clone())));
        text += &envelope(3, &entry(RecoveryEvent::Summary(first)));
        text += "not json at all\n";
        text += &envelope(4, &entry(RecoveryEvent::Summary(second.clone())));
        text += "{\"v\":10,\"seq\":5,\"kind\":\"recovery\",\"entry\":{\"torn\"";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trail.jsonl");
        std::fs::write(&path, text).unwrap();

        let (found, found_period) = latest(&path).unwrap().expect("a summary");
        assert_eq!(found, second);
        assert_eq!(found_period, Some(period.clone()));
        assert_eq!(offline_periods(&path).unwrap(), vec![period]);
    }

    #[test]
    fn latest_is_none_without_a_trail_or_a_summary() {
        let dir = tempfile::tempdir().unwrap();
        assert!(latest(&dir.path().join("missing.jsonl")).unwrap().is_none());
        let path = dir.path().join("trail.jsonl");
        std::fs::write(&path, "{\"kind\":\"decision\"}\n").unwrap();
        assert!(latest(&path).unwrap().is_none());
    }
}
