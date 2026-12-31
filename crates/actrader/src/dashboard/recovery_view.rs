//! What the Instance page and `GET /api/state` say about restart and recovery (feature 014,
//! contracts/dashboard-recovery-http.md): the latest recovery summary and whether the Operator
//! dismissed it, the closed offline periods and the Instance's last liveness time. Read from the
//! Instance's trail and liveness log on every request; nothing is stored here.

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::audit::envelope::EntryKind;
use crate::audit::formats::{decode_envelope, decode_recovery, decode_recovery_action};
use crate::audit::operator_action::RecoveryAction;
use crate::audit::record::{OfflinePeriod, RecoveryEvent, RecoverySummary};
use crate::clock::format_rfc3339;
use crate::ids::InstanceId;
use crate::recovery::{liveness, summary};

/// The recovery facts of one Instance, as of one read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryView {
    /// The newest summary and the offline period it refers to.
    pub latest: Option<(RecoverySummary, Option<OfflinePeriod>)>,
    /// When the newest summary was written: the time reconciliation last succeeded.
    pub latest_at: Option<OffsetDateTime>,
    /// Every summary the Operator dismissed.
    pub dismissed: Vec<InstanceId>,
    /// The closed offline periods, oldest first.
    pub periods: Vec<OfflinePeriod>,
    /// The newest liveness time, if the Instance wrote a liveness log.
    pub last_liveness: Option<OffsetDateTime>,
    /// An Operator reconcile found the state consistent after the newest summary was written:
    /// its unreconciled part is resolved (feature 014, FR-022).
    pub reconciled_since_summary: bool,
    /// An offline period that has begun and is not closed (FR-017): since when, and why.
    pub open: Option<(OffsetDateTime, crate::audit::record::OfflineReason)>,
}

impl RecoveryView {
    /// Read the Instance's record store `records_dir`. A store that cannot be read has nothing to
    /// show: the page still renders.
    pub fn read(records_dir: &Path) -> Self {
        let trail = records_dir.join("trail.jsonl");
        let mut view = Self {
            open: read_open_offline(&records_dir.join("offline_open.json")),
            latest: summary::latest(&trail).ok().flatten(),
            last_liveness: liveness::read_tail(&records_dir.join("liveness"))
                .ok()
                .flatten()
                .and_then(|line| line.at_time().ok()),
            ..Self::default()
        };
        let _ = view.scan(&trail);
        view
    }

    /// One pass over the trail for what `summary::latest` does not return.
    fn scan(&mut self, trail: &Path) -> io::Result<()> {
        let file = match File::open(trail) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let mut reader = BufReader::new(file);
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            if reader.read_until(b'\n', &mut bytes)? == 0 {
                return Ok(());
            }
            // A reconcile that found the state consistent resolves the unreconciled part of the
            // summary before it.
            if contains(&bytes, b"rerun_reconciliation")
                && let Ok(line) = serde_json::from_slice::<Value>(bytes.trim_ascii_end())
                && line["kind"] == "operator_action"
                && line["entry"]["action_type"] == "rerun_reconciliation"
                && line["entry"]["outcome"] == "done"
            {
                self.reconciled_since_summary = true;
            }
            // The trail is mostly other entries: skip them before decoding.
            if !contains(&bytes, b"recovery") {
                continue;
            }
            let Ok(envelope) = decode_envelope(bytes.trim_ascii_end()) else {
                continue;
            };
            match envelope.kind {
                EntryKind::Recovery => {
                    let Ok(entry) = decode_recovery(&envelope) else {
                        continue;
                    };
                    match entry.event {
                        RecoveryEvent::OfflinePeriod(period) => self.periods.push(period),
                        RecoveryEvent::Summary(_) => {
                            self.latest_at = Some(entry.at);
                            self.reconciled_since_summary = false;
                        }
                        _ => {}
                    }
                }
                EntryKind::OperatorAction => {
                    if let Ok(entry) = decode_recovery_action(&envelope)
                        && let RecoveryAction::DismissRecoverySummary { summary_id } = entry.action
                    {
                        self.dismissed.push(summary_id);
                    }
                }
                _ => {}
            }
        }
    }

    /// The newest summary, if there is one.
    pub fn summary(&self) -> Option<&RecoverySummary> {
        self.latest.as_ref().map(|(summary, _)| summary)
    }

    /// Whether the Operator dismissed the newest summary.
    pub fn is_dismissed(&self) -> bool {
        self.summary()
            .is_some_and(|s| self.dismissed.contains(&s.summary_id))
    }

    /// The parts of the newest summary that are not resolved: unreconciled differences and
    /// pending reconciliation. While any exists the summary cannot be dismissed.
    pub fn unresolved(&self) -> Vec<&str> {
        let resolved = self.reconciled_since_summary;
        self.summary().map_or_else(Vec::new, |s| {
            s.unreconciled
                .iter()
                .filter(|_| !resolved)
                .chain(&s.pending)
                .map(String::as_str)
                .collect()
        })
    }

    /// When reconciliation last succeeded, if the newest summary reports no unresolved part.
    pub fn last_reconciled_at(&self) -> Option<OffsetDateTime> {
        if self.summary().is_none() || !self.unresolved().is_empty() {
            return None;
        }
        self.latest
            .as_ref()
            .and_then(|(_, period)| period.as_ref().map(|p| p.until))
            .or(self.latest_at)
    }

    /// The `liveness`, `offline`, `offline_periods` and `recovery` blocks of `status --json`
    /// (contracts/cli.md). `offline` is `null`: an open offline period is held in memory by the
    /// running Instance and is not stored until it closes.
    pub fn json_blocks(&self) -> Map<String, Value> {
        let periods: Vec<Value> = self
            .periods
            .iter()
            .map(|p| {
                json!({
                    "since": format_rfc3339(p.since),
                    "until": format_rfc3339(p.until),
                    "duration_s": p.duration_s,
                    "reason": p.reason,
                    "missed_cycles": p.missed_cycles,
                })
            })
            .collect();
        let recovery = self.summary().map_or(Value::Null, |s| {
            json!({
                "summary_id": s.summary_id.to_string(),
                "state_reached": s.state_reached.as_str(),
                "action_needed": s.action_needed,
                "pending": s.pending,
                "unreconciled": s.unreconciled,
                "dismissed": self.is_dismissed(),
            })
        });
        let mut blocks = Map::new();
        blocks.insert(
            "liveness".to_owned(),
            json!({
                "last_at": self.last_liveness.map(format_rfc3339),
                "derived_failed": false,
            }),
        );
        blocks.insert(
            "offline".to_owned(),
            self.open.map_or(Value::Null, |(since, reason)| {
                json!({"since": format_rfc3339(since), "reason": reason, "entries_held": true})
            }),
        );
        blocks.insert("offline_periods".to_owned(), Value::Array(periods));
        blocks.insert("recovery".to_owned(), recovery);
        blocks
    }
}

/// The open offline period the running Instance wrote (`offline_open.json`), if there is one.
pub fn read_open_offline(
    path: &Path,
) -> Option<(OffsetDateTime, crate::audit::record::OfflineReason)> {
    let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let since = crate::clock::parse_rfc3339(value["since"].as_str()?).ok()?;
    let reason = serde_json::from_value(value["reason"].clone()).ok()?;
    Some((since, reason))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
