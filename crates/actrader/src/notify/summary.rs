//! The daily summary (feature 013, US5, FR-021, research R11): one per account per UTC day, made
//! by the sender at `HH:05` UTC for the previous full UTC day. [`compute`] is pure: it folds facts
//! read from every Instance's stored trail, in exact decimals in the quote asset, and holds no
//! balance, no total equity and nothing an agent wrote. [`read_instances`] is the read-only side
//! that builds those facts from the data directory; nothing here writes to an Instance.

use std::path::Path;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::macros::format_description;
use time::{Date, Duration, OffsetDateTime, Time, UtcOffset};

use crate::alerts::fold::AccountState;
use crate::alerts::{AlertType, Scope, Severity};
use crate::audit::envelope::EntryKind;
use crate::audit::execution_entry::PositionStatus;
use crate::audit::formats::decode_envelope;
use crate::audit::record::RiskEventEntry;
use crate::audit::trades;
use crate::domain::mode::Mode;
use crate::paths::Paths;
use crate::policy::risk_state::RiskEventKind;
use crate::spend::ledger::SpendLedger;

/// The minute of the hour the summary is due at (the Operator changes the hour only).
pub const SUMMARY_MINUTE: u8 = 5;

/// A summary produced later than this after its scheduled time is marked late (FR-021).
pub const LATE_AFTER: Duration = Duration::minutes(15);

/// The summary's date as stored: `YYYY-MM-DD`.
pub fn date_text(date: Date) -> String {
    date.format(&format_description!("[year]-[month]-[day]"))
        .expect("a date formats")
}

pub fn parse_date(text: &str) -> Option<Date> {
    Date::parse(text, &format_description!("[year]-[month]-[day]")).ok()
}

/// One position of an Instance, reduced to what the summary needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeFact {
    pub opened_at: OffsetDateTime,
    pub closed_at: Option<OffsetDateTime>,
    /// Net of fees, in the quote asset; counted on the day the position closed.
    pub net_result: Decimal,
    pub fees: Decimal,
}

/// One AI usage entry; `None` is an unknown cost (counted, never zero-filled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostFact {
    pub at: OffsetDateTime,
    pub cost: Option<Decimal>,
}

/// A halt that tripped, from the Instance's `risk_event` entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HaltFact {
    pub at: OffsetDateTime,
    pub rule: String,
    pub reason: String,
}

/// What is still open or waiting for the Operator (current state, not the day's).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Pending {
    pub open_positions: u32,
    pub pending_approvals: u32,
    pub unacknowledged_action_required: u32,
    pub active_halts: u32,
}

impl Pending {
    fn any(&self) -> bool {
        self.open_positions
            + self.pending_approvals
            + self.unacknowledged_action_required
            + self.active_halts
            > 0
    }
}

/// Everything the summary needs to know of one Instance.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceTrail {
    pub instance_id: String,
    /// `{name, mode, pair}`.
    pub label: Value,
    pub quote_asset: String,
    pub trades: Vec<TradeFact>,
    pub costs: Vec<CostFact>,
    pub halts: Vec<HaltFact>,
    /// Change in the open position's unrealized result over the day, net of fees (zero when no
    /// position was carried).
    pub unrealized_change: Decimal,
    pub pending: Pending,
    /// The Instance was running for some of the day.
    pub ran_during_day: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaltDay {
    pub rule: String,
    pub reason: String,
}

/// One Instance's day (data-model.md §11). Every figure is an exact decimal in `quote_asset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceDay {
    pub instance_id: String,
    pub label: Value,
    pub quote_asset: String,
    pub realized: Decimal,
    pub unrealized_change: Decimal,
    pub equity_change: Decimal,
    pub ai_spend_known: Decimal,
    pub ai_unknown_count: u32,
    pub fees: Decimal,
    /// `equity_change − ai_spend_known`.
    pub result: Decimal,
    pub trades_opened: u32,
    pub trades_closed: u32,
    pub halts: Vec<HaltDay>,
    pub pending: Pending,
    pub no_activity: bool,
}

/// The per-account record of one UTC day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailySummary {
    /// `YYYY-MM-DD`, the day covered.
    pub date: String,
    /// Produced well after its scheduled time (the machine was off).
    pub late: bool,
    pub instances: Vec<InstanceDay>,
}

impl DailySummary {
    /// Nothing happened on any Instance (also true with no Instance listed).
    pub fn no_activity(&self) -> bool {
        self.instances.iter().all(|i| i.no_activity)
    }
}

fn day_bounds(date: Date) -> (OffsetDateTime, OffsetDateTime) {
    let start = date.with_time(Time::MIDNIGHT).assume_utc();
    (start, start + Duration::days(1))
}

fn within(at: OffsetDateTime, from: OffsetDateTime, to: OffsetDateTime) -> bool {
    at >= from && at < to
}

/// The summary of `date` from the Instances' facts. Instances with no process time, trade, halt,
/// cost or pending item that day are left out.
pub fn compute(date: Date, late: bool, trails: &[InstanceTrail]) -> DailySummary {
    let (from, to) = day_bounds(date);
    let mut instances = Vec::new();
    for trail in trails {
        let closed: Vec<&TradeFact> = trail
            .trades
            .iter()
            .filter(|t| t.closed_at.is_some_and(|at| within(at, from, to)))
            .collect();
        let trades_opened = trail
            .trades
            .iter()
            .filter(|t| within(t.opened_at, from, to))
            .count() as u32;
        let realized: Decimal = closed.iter().map(|t| t.net_result).sum();
        let fees: Decimal = closed.iter().map(|t| t.fees).sum();
        let costs: Vec<&CostFact> = trail
            .costs
            .iter()
            .filter(|c| within(c.at, from, to))
            .collect();
        let ai_spend_known: Decimal = costs.iter().filter_map(|c| c.cost).sum();
        let ai_unknown_count = costs.iter().filter(|c| c.cost.is_none()).count() as u32;
        let halts: Vec<HaltDay> = trail
            .halts
            .iter()
            .filter(|h| within(h.at, from, to))
            .map(|h| HaltDay {
                rule: h.rule.clone(),
                reason: h.reason.clone(),
            })
            .collect();
        let equity_change = realized + trail.unrealized_change;
        let no_activity = trades_opened == 0
            && closed.is_empty()
            && halts.is_empty()
            && costs.is_empty()
            && trail.unrealized_change.is_zero();
        if no_activity && !trail.ran_during_day && !trail.pending.any() {
            continue;
        }
        instances.push(InstanceDay {
            instance_id: trail.instance_id.clone(),
            label: trail.label.clone(),
            quote_asset: trail.quote_asset.clone(),
            realized,
            unrealized_change: trail.unrealized_change,
            equity_change,
            ai_spend_known,
            ai_unknown_count,
            fees,
            result: equity_change - ai_spend_known,
            trades_opened,
            trades_closed: closed.len() as u32,
            halts,
            pending: trail.pending,
            no_activity,
        });
    }
    instances.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
    DailySummary {
        date: date_text(date),
        late,
        instances,
    }
}

/// A summary that is owed now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Due {
    /// The UTC day to summarise.
    pub date: Date,
    pub late: bool,
}

/// Which day's summary is owed at `now`: the latest previous full UTC day whose `HH:05` has
/// passed, if none was produced for it or a later day. Several missed days make one late summary
/// (FR-021): the latest.
pub fn due(now: OffsetDateTime, hour: u8, last_produced: Option<&str>) -> Option<Due> {
    let now = now.to_offset(UtcOffset::UTC);
    let time = Time::from_hms(hour.min(23), SUMMARY_MINUTE, 0).ok()?;
    let today = now.date();
    let scheduled_today = today.with_time(time).assume_utc();
    let (date, scheduled) = if now >= scheduled_today {
        (today.previous_day()?, scheduled_today)
    } else {
        (
            today.previous_day()?.previous_day()?,
            scheduled_today - Duration::days(1),
        )
    };
    if last_produced
        .and_then(parse_date)
        .is_some_and(|last| last >= date)
    {
        return None;
    }
    Some(Due {
        date,
        late: now - scheduled > LATE_AFTER,
    })
}

/// How many of the account's Action-required alerts of `instance_id` are not acknowledged.
pub fn unacknowledged_action_required(state: &AccountState, instance_id: &str) -> u32 {
    state
        .alerts
        .values()
        .filter(|a| a.severity == Severity::ActionRequired)
        .filter(|a| a.is_active() && a.acknowledged_at.is_none())
        .filter(|a| match &a.key.scope {
            Scope::Instance(id) => id.to_string() == instance_id,
            _ => false,
        })
        .count() as u32
}

fn utc(text: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()
}

/// Reads the facts of every Instance of the data directory, read-only. A record or trail that
/// cannot be read leaves that Instance's figures out of what it could not give (the summary never
/// guesses); `verify` is what reports an unreadable trail.
pub fn read_instances(paths: &Paths, date: Date) -> Vec<InstanceTrail> {
    let (from, to) = day_bounds(date);
    let Ok(listing) = std::fs::read_dir(paths.instances_dir()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in listing.flatten() {
        let path = entry.path();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(name) = name else { continue };
        if !name.ends_with(".json")
            || name.ends_with(".market.json")
            || name.ends_with(".checkpoint.json")
            || name.ends_with(".resume.json")
            || name.starts_with('.')
        {
            continue;
        }
        let Ok(record) = crate::store::read_record(&path) else {
            continue;
        };
        let started = utc(&record.started_at);
        let stopped = record.stopped_at.as_deref().and_then(utc);
        // Started before the day ended, and not stopped before it began.
        let ran_during_day = started.is_some_and(|s| s < to) && stopped.is_none_or(|s| s >= from);
        let trail_path = paths.trail_file(&record.id);
        out.push(read_one(
            paths,
            &record.id,
            &trail_path,
            record.mode,
            serde_json::json!({
                "name": record.id.to_string(),
                "mode": record.mode.to_string(),
                "pair": record.pair.to_string(),
            }),
            ran_during_day,
            date,
        ));
    }
    out
}

fn read_one(
    paths: &Paths,
    id: &crate::ids::InstanceId,
    trail_path: &Path,
    mode: Mode,
    label: Value,
    ran_during_day: bool,
    date: Date,
) -> InstanceTrail {
    let folded = trades::fold_trail(trail_path).unwrap_or_default();
    let open_positions = folded
        .positions
        .iter()
        .filter(|p| p.position.status != PositionStatus::Closed)
        .count() as u32;
    let trades: Vec<TradeFact> = folded
        .positions
        .iter()
        .map(|p| TradeFact {
            opened_at: p.position.opened_at,
            closed_at: p.position.closed_at,
            net_result: p.position.net_result,
            fees: p.position.fees_quote,
        })
        .collect();
    let costs = SpendLedger::from_trail(trail_path)
        .map(|ledger| {
            ledger
                .entries()
                .iter()
                .map(|e| CostFact {
                    at: e.at,
                    cost: e.cost,
                })
                .collect()
        })
        .unwrap_or_default();
    let pending_approvals = crate::approval::fold::fold_trail(trail_path, mode)
        .map(|fold| u32::from(fold.pending().is_some()))
        .unwrap_or(0);
    let records_dir = paths.records_dir(id);
    let risk = crate::audit::risk_state_file::read(&records_dir)
        .ok()
        .flatten();
    let active_halts = risk.as_ref().map_or(0, |r| r.active_halts.len() as u32);
    // The unrealized result carried over the day's end is stored at the reset that ended it; it
    // is the day's change only when no position was carried in from before the day began.
    let (from, _) = day_bounds(date);
    let carried_in = trades
        .iter()
        .any(|t| t.opened_at < from && t.closed_at.is_none_or(|c| c >= from));
    let unrealized_change = match &risk {
        Some(r) if !carried_in && r.day == date.next_day().unwrap_or(date) => r.unrealized_at_reset,
        _ => Decimal::ZERO,
    };
    InstanceTrail {
        instance_id: id.to_string(),
        label,
        quote_asset: folded.quote_asset.clone(),
        trades,
        costs,
        halts: halts_from_trail(trail_path),
        unrealized_change,
        pending: Pending {
            open_positions,
            pending_approvals,
            unacknowledged_action_required: 0,
            active_halts,
        },
        ran_during_day,
    }
}

fn halts_from_trail(trail_path: &Path) -> Vec<HaltFact> {
    let Ok(bytes) = std::fs::read(trail_path) else {
        return Vec::new();
    };
    let mut halts = Vec::new();
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let Ok(envelope) = decode_envelope(line) else {
            continue;
        };
        if envelope.kind != EntryKind::RiskEvent {
            continue;
        }
        let Ok(event) = serde_json::from_str::<RiskEventEntry>(envelope.entry.get()) else {
            continue;
        };
        if event.event == RiskEventKind::HaltTripped {
            halts.push(HaltFact {
                at: event.at,
                rule: event
                    .rule
                    .map_or_else(String::new, |r| r.as_str().to_owned()),
                reason: event.reason,
            });
        }
    }
    halts
}

/// The alert the summary is raised as: an Info point event, account scope, subject the date.
pub fn alert_body(alert_id: crate::alerts::AlertId, summary: &DailySummary) -> Value {
    json!({
        "alert_id": alert_id,
        "alert_type": AlertType::DailySummary,
        "severity": AlertType::DailySummary.severity(),
        "scope": Scope::Account,
        "subject": summary.date,
        "description": crate::alerts::describe::DescriptionFields::DailySummary {
            date: summary.date.clone(),
        },
        "link": "/alerts",
    })
}
