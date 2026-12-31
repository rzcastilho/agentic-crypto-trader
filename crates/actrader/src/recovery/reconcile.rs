//! The five-step reconciliation against the venue log (research R8, FR-011).
//!
//! Step 1 (intent resolution) belongs to user story 2. Steps 2–5 run in the executor, which owns
//! the simulated venue: it replays the offline candles through the Position Monitor at each
//! candle's close time (so a stop, a target, an entry fill, a stop placement and a partial-fill
//! amendment all go through the executor's own intent → venue → outcome path, never through
//! `PaperVenue` directly) and appends what it did to the trail. This module turns what the
//! executor reports into the entries recovery appends. Every effect is keyed by values stored
//! before recovery began — the resting order's client id and the candle's close time — never by
//! the `run_id`, so a rerun finds the effect already recorded and does nothing (FR-015).

use crate::audit::execution_entry::IntentOutcome;
use crate::audit::record::{
    OfflineFill, ProtectionOutcome, Reconciliation, ReconciliationDifference, ReconciliationStatus,
    ResolvedIntent,
};
use crate::execution::task::ReplayedFill;
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::Path;

use time::OffsetDateTime;

use crate::domain::interval::Interval;
use crate::domain::pair::Pair;
use crate::exchange::ExchangeAdapter;
use crate::exchange::types::{Candle, CandleRange};
use crate::ids::InstanceId;

/// Klines asked for per page when the offline period is backfilled (the venue's page size).
const BACKFILL_PAGE: u32 = 1000;

/// The closed candles of `interval` that closed after `since` and up to `until`, oldest first,
/// fetched page by page through the exchange adapter (research R8, R13). `None` when the venue
/// cannot be reached: the caller then goes on with the reconciliation pending.
pub async fn offline_candles<E: ExchangeAdapter>(
    exchange: &E,
    pair: &Pair,
    interval: Interval,
    since: OffsetDateTime,
    until: OffsetDateTime,
) -> Option<Vec<Candle>> {
    let mut found: Vec<Candle> = Vec::new();
    let mut start = since;
    // 7 days of 5 m candles are 3 pages: the loop ends well before this bound.
    for _ in 0..64 {
        let page = exchange
            .candles(
                pair,
                interval,
                CandleRange::From {
                    start,
                    count: BACKFILL_PAGE,
                },
            )
            .await
            .ok()?;
        let newest = page.candles.iter().map(|c| c.close_time).max();
        found.extend(
            page.candles
                .into_iter()
                .filter(|c| c.closed && c.close_time > since && c.close_time <= until),
        );
        match newest {
            Some(newest) if newest < until && newest > start => start = newest,
            _ => break,
        }
    }
    found.sort_by_key(|c| c.close_time);
    found.dedup_by_key(|c| c.close_time);
    Some(found)
}

/// What a trail already holds that recovery would otherwise write again: the `record_id` of every
/// entry, and how many reconciliations ran. A rerun skips what is there (FR-015).
#[derive(Debug, Default)]
pub struct StoredRecords {
    pub record_ids: HashSet<String>,
    pub reconciliations: u32,
    pub last_entry_time: Option<OffsetDateTime>,
}

/// Scan `trail` once. A line that does not parse is ignored here (the writer verified the chain
/// when it opened).
pub fn scan_trail(trail: &Path) -> StoredRecords {
    let mut stored = StoredRecords::default();
    let Ok(file) = std::fs::File::open(trail) else {
        return stored;
    };
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        // An envelope carries its entry as `entry`; its `kind` is on the envelope.
        let body = value.get("entry").unwrap_or(&value);
        if let Some(id) = body.get("record_id").and_then(|v| v.as_str()) {
            stored.record_ids.insert(id.to_owned());
        }
        if value.get("kind").and_then(|v| v.as_str()) == Some("recovery")
            && body.get("event").and_then(|v| v.as_str()) == Some("reconciliation")
        {
            stored.reconciliations += 1;
        }
        let at = ["at", "written_at", "cycle_time"]
            .iter()
            .find_map(|key| body.get(key).and_then(|v| v.as_str()))
            .and_then(|text| {
                OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()
            });
        if at.is_some() {
            stored.last_entry_time = at;
        }
    }
    stored
}

/// The fills the replay found, as the trail names them.
pub fn offline_fills(replayed: &[ReplayedFill]) -> Vec<OfflineFill> {
    replayed
        .iter()
        .map(|fill| OfflineFill {
            client_id: fill.client_id.clone(),
            close_time: fill.close_time,
            quantity: fill.quantity,
            price: fill.price,
        })
        .collect()
}

/// The position the records and the executor each show: quantity and protective stop.
pub type HeldPosition = (rust_decimal::Decimal, rust_decimal::Decimal);

/// The position as the trail fold shows it (`position` of the rebuilt paper account), `None` when
/// flat or when the figures cannot be read.
pub fn recorded_position(position: Option<&serde_json::Value>) -> Option<HeldPosition> {
    let figure = |name: &str| -> Option<rust_decimal::Decimal> {
        position?.get(name)?.as_str()?.parse().ok()
    };
    let quantity = figure("quantity")?;
    (quantity > rust_decimal::Decimal::ZERO)
        .then(|| (quantity, figure("stop_price").unwrap_or_default()))
}

/// What the records and the executor disagree on after the replay (data-model.md §8): a position
/// one shows and the other does not, a quantity apart by more than `increment`, a different stop.
/// Anything a recorded fill explains is already in the records, so what is left is unexplained.
pub fn position_differences(
    records: Option<HeldPosition>,
    held: Option<HeldPosition>,
    increment: rust_decimal::Decimal,
) -> Vec<ReconciliationDifference> {
    let show = |position: Option<HeldPosition>| match position {
        Some((quantity, _)) => quantity.normalize().to_string(),
        None => "flat".to_owned(),
    };
    match (records, held) {
        (None, None) => Vec::new(),
        (Some((quantity, stop)), Some((held_quantity, held_stop))) => {
            let mut found = Vec::new();
            if (quantity - held_quantity).abs() > increment {
                found.push(ReconciliationDifference {
                    field: "position.quantity".to_owned(),
                    records: show(records),
                    venue: show(held),
                });
            }
            if stop != held_stop {
                found.push(ReconciliationDifference {
                    field: "position.stop_price".to_owned(),
                    records: stop.normalize().to_string(),
                    venue: held_stop.normalize().to_string(),
                });
            }
            found
        }
        _ => vec![ReconciliationDifference {
            field: "position".to_owned(),
            records: show(records),
            venue: show(held),
        }],
    }
}

/// What recovery found, before it is written as `recovery/reconciliation`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Findings {
    /// Intents the stop left open and step 1 settled from the venue log.
    pub resolved_intents: Vec<ResolvedIntent>,
    pub offline_fills: Vec<OfflineFill>,
    /// What was done about the position's stop; `None` when flat.
    pub protection: Option<ProtectionOutcome>,
    /// Client ids of the entries cancelled as orphans.
    pub cancelled_orphans: Vec<String>,
    /// Figures the records and the venue disagree on that no recorded fill explains.
    pub differences: Vec<ReconciliationDifference>,
}

impl Findings {
    /// `corrected` when recovery changed anything the records show (an offline fill was
    /// recorded, a stop placed or amended, an orphan cancelled), `unexplained` when a
    /// difference remains, otherwise `consistent`.
    pub fn status(&self) -> ReconciliationStatus {
        if !self.differences.is_empty() {
            ReconciliationStatus::Unexplained
        } else if !self.offline_fills.is_empty()
            || !self.resolved_intents.is_empty()
            || !self.cancelled_orphans.is_empty()
            || self
                .protection
                .as_ref()
                .is_some_and(|p| p.action != crate::audit::record::ProtectionAction::Confirmed)
        {
            ReconciliationStatus::Corrected
        } else {
            ReconciliationStatus::Consistent
        }
    }
}

/// The summary's `orders:` line for an intent step 1 settled: what became of the order the
/// interrupted operation was to send. A `not_placed` operation is said to be neither retried nor
/// sent (FR-006).
pub fn order_line(intent: &ResolvedIntent) -> String {
    let what = match intent.outcome {
        IntentOutcome::NotPlaced => "not placed before the stop; not retried",
        IntentOutcome::Placed => "placed; outcome recorded from the venue",
        IntentOutcome::Filled => "filled; outcome recorded from the venue",
        IntentOutcome::Cancelled => "cancelled; outcome recorded from the venue",
        IntentOutcome::Rejected => "rejected; outcome recorded from the venue",
    };
    format!("{} {what}", intent.client_id)
}

/// The `recovery/reconciliation` entry of one attempt (data-model.md §8).
pub fn result(run_id: InstanceId, attempt: u32, findings: Findings) -> Reconciliation {
    Reconciliation {
        run_id,
        attempt,
        status: findings.status(),
        resolved_intents: findings.resolved_intents,
        offline_fills: findings.offline_fills,
        protection: findings.protection,
        cancelled_orphans: findings.cancelled_orphans,
        corrections: Vec::new(),
        differences: findings.differences,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use rust_decimal::Decimal;
    use time::macros::datetime;

    fn fill() -> OfflineFill {
        OfflineFill {
            client_id: "act-1".into(),
            close_time: datetime!(2026-12-30 08:05:00 UTC),
            quantity: Decimal::ONE,
            price: Decimal::from(100),
        }
    }

    #[test]
    fn a_settled_intent_is_a_correction_and_a_not_placed_one_says_it_is_not_retried() {
        let ids = SequenceIdGenerator::new();
        let intent = |outcome| ResolvedIntent {
            intent_id: ids.next_id(),
            client_id: "act-1".into(),
            outcome,
        };
        let findings = Findings {
            resolved_intents: vec![intent(IntentOutcome::NotPlaced)],
            ..Findings::default()
        };
        assert_eq!(findings.status(), ReconciliationStatus::Corrected);
        assert!(order_line(&intent(IntentOutcome::NotPlaced)).contains("not retried"));
        assert!(order_line(&intent(IntentOutcome::Placed)).contains("from the venue"));
    }

    #[test]
    fn nothing_found_is_consistent() {
        assert_eq!(
            Findings::default().status(),
            ReconciliationStatus::Consistent
        );
    }

    #[test]
    fn a_recorded_offline_fill_is_a_correction() {
        let findings = Findings {
            offline_fills: vec![fill()],
            differences: Vec::new(),
            ..Findings::default()
        };
        assert_eq!(findings.status(), ReconciliationStatus::Corrected);
    }

    #[test]
    fn a_difference_no_fill_explains_stays_unexplained() {
        let ids = SequenceIdGenerator::new();
        let findings = Findings {
            offline_fills: vec![fill()],
            differences: vec![ReconciliationDifference {
                field: "position.quantity".into(),
                records: "1".into(),
                venue: "2".into(),
            }],
            ..Findings::default()
        };
        let entry = result(ids.next_id(), 1, findings);
        assert_eq!(entry.status, ReconciliationStatus::Unexplained);
        assert_eq!(entry.attempt, 1);
    }

    #[test]
    fn a_position_one_side_does_not_show_is_a_difference_and_equal_figures_are_not() {
        let d = |text: &str| text.parse::<Decimal>().unwrap();
        let some = |q: &str, s: &str| Some((d(q), d(s)));
        let inc = d("0.001");
        assert!(position_differences(None, None, inc).is_empty());
        assert!(position_differences(some("1.5", "98"), some("1.5", "98"), inc).is_empty());
        // Within one increment is not a difference.
        assert!(position_differences(some("1.5", "98"), some("1.5005", "98"), inc).is_empty());
        let found = position_differences(some("1.5", "98"), some("1.2", "97"), inc);
        let fields: Vec<_> = found.iter().map(|f| f.field.as_str()).collect();
        assert_eq!(fields, ["position.quantity", "position.stop_price"]);
        assert_eq!(
            (found[0].records.as_str(), found[0].venue.as_str()),
            ("1.5", "1.2")
        );
        let found = position_differences(some("1.5", "98"), None, inc);
        assert_eq!(found[0].field, "position");
        assert_eq!(
            (found[0].records.as_str(), found[0].venue.as_str()),
            ("1.5", "flat")
        );
    }

    #[test]
    fn a_folded_position_reads_its_quantity_and_stop_and_a_closed_one_is_flat() {
        let open = serde_json::json!({"quantity": "4.173", "stop_price": "98"});
        assert_eq!(
            recorded_position(Some(&open)),
            Some(("4.173".parse().unwrap(), "98".parse().unwrap()))
        );
        let closed = serde_json::json!({"quantity": "0", "stop_price": "98"});
        assert_eq!(recorded_position(Some(&closed)), None);
        assert_eq!(recorded_position(None), None);
    }

    #[test]
    fn a_stop_placed_or_an_orphan_cancelled_is_a_correction_a_confirmed_stop_is_not() {
        use crate::audit::record::ProtectionAction;
        let protection = |action| ProtectionOutcome {
            action,
            client_id: "act-stop".into(),
        };
        let confirmed = Findings {
            protection: Some(protection(ProtectionAction::Confirmed)),
            ..Findings::default()
        };
        assert_eq!(confirmed.status(), ReconciliationStatus::Consistent);
        for action in [ProtectionAction::Placed, ProtectionAction::Amended] {
            let findings = Findings {
                protection: Some(protection(action)),
                ..Findings::default()
            };
            assert_eq!(findings.status(), ReconciliationStatus::Corrected);
        }
        let orphan = Findings {
            cancelled_orphans: vec!["act-entry".into()],
            ..Findings::default()
        };
        assert_eq!(orphan.status(), ReconciliationStatus::Corrected);
        let entry = result(SequenceIdGenerator::new().next_id(), 2, orphan);
        assert_eq!(entry.cancelled_orphans, ["act-entry"]);
    }
}
