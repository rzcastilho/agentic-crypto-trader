//! The costs report (feature 012, FR-021, FR-022): what an Instance spent on fees and on AI, per
//! day, role and trade, against the caps. One report serves `/costs`, `/api/costs` and
//! `status --json`, so the three show the same figures. Everything is worked out from the trail
//! and the lifecycle record, never from a clock of its own: the caller passes `now`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::Value;
use time::{Date, OffsetDateTime, UtcOffset};
use uuid::Uuid;

use super::ledger::{SpendEntry, SpendLedger};
use super::{HALT_PCT, WARN_PCT};
use crate::agents::roles::ModelTier;
use crate::audit::trades::{self, TradeCosts};
use crate::gateway::usage::{PriceTable, TierPrice};
use crate::store::Record;

/// The spend settings a record and its trail hold: the cap in force and how far it is enforced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendSettings {
    /// The cap and where it came from; `None` while no cap is in force.
    pub cap: Option<(Decimal, String)>,
    /// `full`, `partial` or `not_enforced`.
    pub enforcement: &'static str,
    pub unpriced: Vec<String>,
    pub prices: PriceTable,
    pub tiers: Vec<ModelTier>,
}

impl SpendSettings {
    /// Read the spend settings of `record` (its settings snapshot) and of the trail at `trail`
    /// (the cap, from the Operator's changes and the events of the start).
    pub fn read(record: &Record, trail: &Path) -> Self {
        let rows: BTreeMap<&str, &str> = record
            .settings_snapshot
            .iter()
            .flat_map(|s| &s.in_force)
            .map(|row| (row.key.as_str(), row.value.as_str()))
            .collect();
        let mut tiers: Vec<ModelTier> = rows
            .iter()
            .filter(|(key, _)| key.starts_with("tier."))
            .filter_map(|(_, value)| ModelTier::ALL.into_iter().find(|t| t.as_str() == *value))
            .collect();
        tiers.sort();
        tiers.dedup();
        if tiers.is_empty() {
            tiers = ModelTier::ALL.to_vec();
        }
        let price = |tier: ModelTier, kind: &str| {
            rows.get(format!("price.{tier}.{kind}").as_str())
                .and_then(|value| value.parse::<Decimal>().ok())
        };
        let table = |tier| TierPrice {
            input_per_mtok: price(tier, "input"),
            output_per_mtok: price(tier, "output"),
        };
        let prices = PriceTable {
            standard: table(ModelTier::Standard),
            advanced: table(ModelTier::Advanced),
        };
        let unpriced: Vec<String> = super::unpriced_tiers(&prices, &tiers)
            .iter()
            .map(ToString::to_string)
            .collect();
        // Without a snapshot the prices are not known: nothing is claimed about enforcement.
        let enforcement = if record.settings_snapshot.is_none() {
            "full"
        } else {
            super::enforcement_label(&prices, tiers.iter().copied())
        };
        Self {
            cap: cap_in_force(trail),
            enforcement,
            unpriced,
            prices,
            tiers,
        }
    }
}

/// The cap in force according to the trail: the Operator's latest change that came into force,
/// else the latest cap an `ai_spend_event` states (the start, or the proposal put in force).
fn cap_in_force(trail: &Path) -> Option<(Decimal, String)> {
    use crate::audit::envelope::EntryKind;
    use crate::audit::formats::{decode_ai_spend_event, decode_envelope};
    use crate::audit::spend_entry::SpendEventKind;

    let mut from_events = None;
    if let Ok(bytes) = std::fs::read(trail) {
        for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let Ok(envelope) = decode_envelope(line) else {
                continue;
            };
            if envelope.kind != EntryKind::AiSpendEvent {
                continue;
            }
            let Ok(event) = decode_ai_spend_event(&envelope) else {
                continue;
            };
            if !matches!(
                event.event,
                SpendEventKind::SettingsAtStart | SpendEventKind::ProposedCapInForce
            ) {
                continue;
            }
            let cap = event
                .figures
                .get("cap")
                .and_then(Value::as_str)
                .and_then(|text| text.parse::<Decimal>().ok());
            if let Some(cap) = cap {
                let source = event
                    .figures
                    .get("cap_source")
                    .and_then(Value::as_str)
                    .unwrap_or("start")
                    .to_owned();
                from_events = Some((cap, source));
            }
        }
    }
    let changed = crate::control::fold::fold_trail(trail)
        .ok()
        .and_then(|fold| {
            fold.history
                .iter()
                .rev()
                .filter(|e| e.outcome == crate::control::request::Outcome::Done)
                .filter(|e| fold.in_force_from(e.action_id).is_some())
                .filter_map(|e| e.settings.as_ref())
                .find(|change| change.setting == "daily_spend_cap")
                .and_then(|change| change.new.parse::<Decimal>().ok())
        });
    match changed {
        Some(cap) => Some((cap, "Operator, dashboard".to_owned())),
        None => from_events,
    }
}

/// One scope's spend: the known sum, the requests and those of unknown cost.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Figure {
    pub spend: String,
    pub requests: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TodayFigure {
    pub spend: String,
    pub requests: u64,
    pub unknown: u64,
    pub cap: Option<String>,
    pub cap_source: Option<String>,
    pub pct_of_cap: Option<String>,
    /// The day's spend is above its cap: position management goes on and entries are paused.
    pub position_management: bool,
    pub resets_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RollingFigure {
    pub spend: String,
    pub requests: u64,
    pub unknown: u64,
    pub pct: String,
    pub warning_pct: String,
    pub halt_pct: String,
    pub allocation: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DayRow {
    pub day: String,
    pub fees: String,
    pub ai_spend: String,
    pub requests: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoleRow {
    pub role: String,
    pub spend: String,
    pub requests: u64,
    pub unknown: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TradeRow {
    pub trade_id: String,
    pub ai_spend: String,
    pub fees: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NotAttributed {
    pub spend: String,
    pub requests: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TotalCost {
    pub amount: String,
    pub pct_allocation: String,
    pub pct_gross: Option<String>,
    pub gross_note: Option<String>,
}

/// The report: the contract's `/api/costs` document (`contracts/dashboard-costs-http.md`).
#[derive(Debug, Clone, Serialize)]
pub struct CostsReport {
    pub mode: String,
    pub quote: String,
    pub enforcement: &'static str,
    pub unpriced_tiers: Vec<String>,
    pub today: TodayFigure,
    pub rolling_30d: RollingFigure,
    pub since_start: Figure,
    pub days: Vec<DayRow>,
    pub roles: Vec<RoleRow>,
    pub trades: Vec<TradeRow>,
    pub not_attributed: NotAttributed,
    pub total_cost: TotalCost,
    pub halts: Vec<String>,
    pub warning: bool,
    /// The expected spend, for `status` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<Value>,
}

/// What a report is worked out from.
pub struct ReportInputs<'a> {
    pub trail: &'a Path,
    pub now: OffsetDateTime,
    pub mode: String,
    pub quote: String,
    pub allocation: Decimal,
    pub settings: &'a SpendSettings,
    /// The halts in force, by rule id (`ai-spend-daily-cap`, `ai-spend-30-day`).
    pub halts: Vec<String>,
    pub warning: bool,
}

fn text(value: Decimal) -> String {
    value.normalize().to_string()
}

#[derive(Default)]
struct Sum {
    spend: Decimal,
    requests: u64,
    unknown: u64,
}

impl Sum {
    fn add(&mut self, entry: &SpendEntry) {
        self.requests += 1;
        match entry.cost {
            Some(cost) => self.spend += cost,
            None => self.unknown += 1,
        }
    }
}

impl CostsReport {
    /// Work the report out. A trail that cannot be read gives an empty one: the page and `status`
    /// say what they know, and `verify` reports the trail.
    pub fn build(inputs: &ReportInputs<'_>) -> Self {
        let now = inputs.now;
        let ledger = SpendLedger::from_trail(inputs.trail).unwrap_or_default();
        let trade_costs = crate::audit::trades::fold_trail(inputs.trail)
            .map(|folded| trades::trade_costs(&folded))
            .unwrap_or_default();
        let figure = |f: super::ledger::SpendFigure| Figure {
            spend: text(f.known_sum),
            requests: f.requests,
            unknown: f.unknown,
        };

        let today = ledger.day(now);
        let cap = inputs.settings.cap.clone();
        let pct_of_cap = cap
            .as_ref()
            .filter(|(cap, _)| *cap > Decimal::ZERO)
            .map(|(cap, _)| {
                format!(
                    "{:.2}",
                    (today.known_sum * Decimal::from(100) / cap).round_dp(2)
                )
            });
        let rolling = ledger.rolling_30d(now);

        let mut by_day: BTreeMap<Date, Sum> = BTreeMap::new();
        let mut by_trade: BTreeMap<Uuid, Decimal> = BTreeMap::new();
        let mut unattributed = Sum::default();
        for entry in ledger.entries().iter().filter(|e| e.at <= now) {
            by_day
                .entry(entry.at.to_offset(UtcOffset::UTC).date())
                .or_default()
                .add(entry);
            match entry.trade_id {
                Some(id) => *by_trade.entry(id).or_default() += entry.cost.unwrap_or_default(),
                None => unattributed.add(entry),
            }
        }
        let day_keys: BTreeSet<Date> = by_day
            .keys()
            .chain(trade_costs.fees_by_day.keys())
            .copied()
            .collect();
        let days = day_keys
            .into_iter()
            .rev()
            .map(|day| {
                let sum = by_day.get(&day);
                DayRow {
                    day: day.to_string(),
                    fees: text(
                        trade_costs
                            .fees_by_day
                            .get(&day)
                            .copied()
                            .unwrap_or_default(),
                    ),
                    ai_spend: text(sum.map_or(Decimal::ZERO, |s| s.spend)),
                    requests: sum.map_or(0, |s| s.requests),
                    unknown: sum.map_or(0, |s| s.unknown),
                }
            })
            .collect();
        let roles = ledger
            .per_role(now)
            .into_iter()
            .map(|(role, f)| RoleRow {
                role: role.as_str().to_owned(),
                spend: text(f.known_sum),
                requests: f.requests,
                unknown: f.unknown,
            })
            .collect();
        let trade_ids: BTreeSet<Uuid> = by_trade
            .keys()
            .chain(trade_costs.fees_by_trade.keys())
            .copied()
            .collect();
        let trades = trade_ids
            .into_iter()
            .map(|id| TradeRow {
                trade_id: id.to_string(),
                ai_spend: text(by_trade.get(&id).copied().unwrap_or_default()),
                fees: text(
                    trade_costs
                        .fees_by_trade
                        .get(&id)
                        .copied()
                        .unwrap_or_default(),
                ),
            })
            .collect();
        let since = ledger.since_start(now);

        Self {
            mode: inputs.mode.clone(),
            quote: inputs.quote.clone(),
            enforcement: inputs.settings.enforcement,
            unpriced_tiers: inputs.settings.unpriced.clone(),
            today: TodayFigure {
                spend: text(today.known_sum),
                requests: today.requests,
                unknown: today.unknown,
                cap: cap.as_ref().map(|(cap, _)| text(*cap)),
                cap_source: cap.as_ref().map(|(_, source)| source.clone()),
                pct_of_cap,
                position_management: cap.as_ref().is_some_and(|(cap, _)| today.known_sum > *cap),
                resets_at: crate::clock::format_rfc3339(super::guard::next_reset(now)),
            },
            rolling_30d: RollingFigure {
                spend: text(rolling.known_sum),
                requests: rolling.requests,
                unknown: rolling.unknown,
                pct: super::percent_of(rolling.known_sum, inputs.allocation),
                warning_pct: WARN_PCT.to_string(),
                halt_pct: HALT_PCT.to_string(),
                allocation: text(inputs.allocation),
            },
            since_start: figure(since),
            days,
            roles,
            trades,
            not_attributed: NotAttributed {
                spend: text(unattributed.spend),
                requests: unattributed.requests,
            },
            total_cost: total_cost(since.known_sum, &trade_costs, inputs.allocation),
            halts: inputs.halts.clone(),
            warning: inputs.warning,
            estimate: None,
        }
    }

    /// The report as the `/api/costs` document.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Fees plus known AI spend, against the allocation and against the gross result (FR-021).
fn total_cost(ai_spend: Decimal, costs: &TradeCosts, allocation: Decimal) -> TotalCost {
    let amount = costs.fees_total + ai_spend;
    let (pct_gross, gross_note) = match costs.gross_result {
        None => (None, Some("no position has closed yet".to_owned())),
        Some(gross) if gross <= Decimal::ZERO => (
            None,
            Some("the gross result of the closed positions is not positive".to_owned()),
        ),
        Some(gross) => (Some(super::percent_of(amount, gross)), None),
    };
    TotalCost {
        amount: text(amount),
        pct_allocation: super::percent_of(amount, allocation),
        pct_gross,
        gross_note,
    }
}

/// The expected AI spend of `status` (`ai_spend.estimate`), from the prices of the snapshot and
/// the full cycles the trail holds; `None` when no tier in use is priced.
pub fn estimate_view(settings: &SpendSettings, record: &Record, trail: &Path) -> Option<Value> {
    let samples = super::estimate::samples_from_trail(trail);
    let estimate = super::estimate::estimate(
        &settings.prices,
        &settings.tiers,
        record.interval,
        record.allocation.get(),
        &samples,
    )?;
    Some(serde_json::json!({
        "basis": estimate.basis.label(),
        "full_cycle_cost": text(estimate.full_cycle_cost),
        "cycles_per_day": text(estimate.cycles_per_day),
        "expected_daily": text(estimate.expected_daily),
        "proposal": text(estimate.proposal),
        "halt_amount": text(estimate.halt_amount),
        "exceeds_halt": estimate.exceeds_halt,
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A record whose snapshot carries `rows` as `(key, value)` pairs.
    fn record(rows: &[(&str, &str)]) -> Record {
        let in_force: Vec<Value> = rows
            .iter()
            .map(|(key, value)| json!({"key": key, "value": value, "source": {"kind": "default"}}))
            .collect();
        serde_json::from_value(json!({
            "schema_version": 1,
            "id": "01a2c6ce-27e4-7682-9d16-5de7d9de9a20",
            "exchange": "binance",
            "pair": "BTC/USDT",
            "interval": "1h",
            "mode": "paper",
            "allocation": "1000",
            "settings": [],
            "state": "Running",
            "state_reason": "startup complete",
            "state_changed_at": "2026-12-30T11:55:31Z",
            "transitions": [],
            "dashboard_address": null,
            "pid": 1,
            "started_at": "2026-12-30T11:55:29Z",
            "stopped_at": null,
            "settings_snapshot": {
                "in_force_from": "2026-12-30T11:55:29Z",
                "in_force": in_force,
                "pending": [],
                "promote_at": null,
            },
        }))
        .expect("a valid Instance record")
    }

    #[test]
    fn prices_in_the_snapshot_are_read_under_their_form_keys() {
        let record = record(&[
            ("tier.market_analyst", "standard"),
            ("tier.strategist", "advanced"),
            ("price.standard.input", "3"),
            ("price.standard.output", "15"),
            ("price.advanced.input", "5"),
            ("price.advanced.output", "25"),
        ]);
        let settings = SpendSettings::read(&record, Path::new("/nonexistent/trail.jsonl"));
        assert_eq!(settings.enforcement, "full");
        assert!(settings.unpriced.is_empty());
    }

    #[test]
    fn a_tier_without_prices_is_reported_unpriced() {
        let record = record(&[
            ("tier.market_analyst", "standard"),
            ("tier.strategist", "advanced"),
            ("price.standard.input", "3"),
            ("price.standard.output", "15"),
        ]);
        let settings = SpendSettings::read(&record, Path::new("/nonexistent/trail.jsonl"));
        assert_eq!(settings.enforcement, "partial");
        assert_eq!(settings.unpriced, ["advanced"]);
    }
}
