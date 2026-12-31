//! The `trades` view: positions, their orders, and their fills, folded from the audit trail.
//!
//! The trail is the source of truth (feature 006, contracts/cli.md): nothing here reads the
//! `paper_account.json` sidecar. A line that cannot be decoded is skipped; `verify` reports it.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use rust_decimal::Decimal;
use serde_json::{Map, Value};
use time::OffsetDateTime;
use uuid::Uuid;

use super::envelope::EntryKind;
use super::execution_entry::{
    DecisionRef, ExecOrigin, ExecutionEvent, FillRecord, OrderRecord, PositionRecord,
};
use super::formats::{decode_envelope, decode_execution};

/// An order with the fills that executed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeOrder {
    /// As last seen on the trail: status and filled quantity are current.
    pub order: OrderRecord,
    pub fills: Vec<FillRecord>,
}

/// A position as last seen on the trail, with its orders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradePosition {
    pub position: PositionRecord,
    pub orders: Vec<TradeOrder>,
}

/// An action that changed nothing, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscardedAction {
    pub at: OffsetDateTime,
    pub action: String,
    pub reason: String,
    pub requested: Option<Decimal>,
    pub held: Option<Decimal>,
    pub cycle_id: Option<Uuid>,
}

/// Everything `trades` shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Trades {
    /// From `account_opened`; empty until the account was opened.
    pub quote_asset: String,
    pub base_asset: String,
    /// Newest first.
    pub positions: Vec<TradePosition>,
    pub discarded: Vec<DiscardedAction>,
}

/// An order on its way through the fold: which position it belongs to is learned later.
struct Folding {
    order: TradeOrder,
    position_id: Option<Uuid>,
}

/// Reads the trail at `path` and folds its `execution` entries; a missing trail has no trades.
pub fn fold_trail(path: &Path) -> io::Result<Trades> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Trades::default()),
        Err(e) => return Err(e),
    };
    let mut orders: BTreeMap<String, Folding> = BTreeMap::new();
    let mut positions: BTreeMap<Uuid, PositionRecord> = BTreeMap::new();
    let mut discarded = Vec::new();
    // The Decision Records that moved each position, in the order they acted (FR-027).
    let mut referenced: BTreeMap<Uuid, Vec<DecisionRef>> = BTreeMap::new();
    let (mut quote_asset, mut base_asset) = (String::new(), String::new());
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let Ok(envelope) = decode_envelope(line) else {
            continue;
        };
        if envelope.kind != EntryKind::Execution {
            continue;
        }
        let Ok(entry) = decode_execution(&envelope) else {
            continue;
        };
        if let (Some(position_id), Some(ExecOrigin::Decision(origin))) =
            (entry.position_id, &entry.origin)
        {
            let reference = DecisionRef {
                cycle_id: origin.cycle_id,
                record_seq: origin.record_seq,
            };
            let refs = referenced.entry(position_id).or_default();
            if !refs.contains(&reference) {
                refs.push(reference);
            }
        }
        match entry.event {
            ExecutionEvent::OrderRequest(request) => {
                orders
                    .entry(request.order.client_id.clone())
                    .or_insert_with(|| Folding {
                        order: TradeOrder {
                            order: request.order,
                            fills: Vec::new(),
                        },
                        position_id: entry.position_id,
                    });
            }
            ExecutionEvent::OrderUpdate(update) => {
                if let Some(folding) = orders.get_mut(&update.client_id) {
                    folding.order.order.status = update.status;
                }
            }
            ExecutionEvent::Fill(event) => {
                if let Some(folding) = orders.get_mut(&event.fill.client_id) {
                    folding.order.order.filled_quantity += event.fill.quantity;
                    folding.order.fills.push(event.fill);
                }
            }
            ExecutionEvent::PositionOpened(opened) => {
                positions.insert(opened.position.position_id, opened.position);
            }
            ExecutionEvent::PositionChanged(changed) => {
                if let Some(position) = entry.position_id.and_then(|id| positions.get_mut(&id)) {
                    position.quantity = changed.quantity;
                    position.stop_price = changed.stop_price;
                    position.target_price = changed.target_price;
                }
            }
            ExecutionEvent::PositionClosed(closed) => {
                if let Some(position) = entry.position_id.and_then(|id| positions.get_mut(&id)) {
                    position.status = super::execution_entry::PositionStatus::Closed;
                    position.quantity = Decimal::ZERO;
                    position.exit_type = Some(closed.exit_type);
                    position.gross_result = closed.gross_result;
                    position.fees_quote = closed.fees_quote;
                    position.net_result = closed.net_result;
                    position.gap_risk_quote = closed.gap_risk_quote;
                    position.dust_quantity = closed.dust_quantity;
                    position.closed_at = Some(closed.closed_at);
                }
            }
            ExecutionEvent::ActionRefused(refused) => discarded.push(DiscardedAction {
                at: entry.written_at,
                action: action_type(&refused.action),
                reason: refused.reason,
                requested: None,
                held: None,
                cycle_id: entry.cycle_id,
            }),
            ExecutionEvent::ActionDiscarded(dropped) => discarded.push(DiscardedAction {
                at: entry.written_at,
                action: action_type(&dropped.action),
                reason: dropped.reason,
                requested: dropped.requested,
                held: dropped.held,
                cycle_id: entry.cycle_id,
            }),
            ExecutionEvent::AccountOpened(opened) => {
                quote_asset = opened.quote_asset;
                base_asset = opened.base_asset;
            }
            ExecutionEvent::ProtectionCorrected(_)
            | ExecutionEvent::MonitoringStopped(_)
            | ExecutionEvent::Residual(_)
            | ExecutionEvent::FlattenAttempt(_)
            | ExecutionEvent::ProtectionRestored(_)
            | ExecutionEvent::OrderIntent(_)
            | ExecutionEvent::IntentResolved(_) => {}
        }
    }
    let mut folded: Vec<TradePosition> = positions
        .into_values()
        .map(|mut position| {
            for reference in referenced.remove(&position.position_id).unwrap_or_default() {
                if !position.decision_refs.contains(&reference) {
                    position.decision_refs.push(reference);
                }
            }
            let owned = orders
                .values()
                .filter(|f| {
                    f.position_id == Some(position.position_id)
                        || f.order.order.order_id == position.entry_order_id
                })
                .map(|f| f.order.clone())
                .collect();
            TradePosition {
                position,
                orders: owned,
            }
        })
        .collect();
    folded.sort_by_key(|a| std::cmp::Reverse(a.position.opened_at));
    Ok(Trades {
        quote_asset,
        base_asset,
        positions: folded,
        discarded,
    })
}

/// Which trade each cycle's AI spend belongs to (feature 012, data-model.md §4).
///
/// A trade is a position. Its cycles run from the cycle that produced the entry through the cycle
/// that closed it, both inclusive, in trail order; a position still open runs to the last cycle.
/// A cycle in no such span is "not attributed to a trade" and has no entry in the map. A trail
/// that is missing has no attribution.
pub fn attribute_cycles(path: &Path) -> io::Result<BTreeMap<Uuid, Uuid>> {
    attribute_cycles_visiting(path, |_, _| {})
}

/// [`attribute_cycles`] that also hands the id and the usage entries of each decision record to
/// `visit`, so a caller that needs the usage reads the trail once, not twice. A current-format
/// record is read for those two fields alone: the rest of its (large) body is skipped, not built.
pub fn attribute_cycles_visiting(
    path: &Path,
    mut visit: impl FnMut(Uuid, &[crate::gateway::usage::ModelUsage]),
) -> io::Result<BTreeMap<Uuid, Uuid>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e),
    };
    // Decision records in trail order: (record_seq, cycle id).
    let mut cycles: Vec<(u64, Uuid)> = Vec::new();
    // Per position: the record_seq of the cycle that opened it and, once closed, of its closer.
    let mut spans: BTreeMap<Uuid, (u64, Option<u64>)> = BTreeMap::new();
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let Ok(envelope) = decode_envelope(line) else {
            continue;
        };
        match envelope.kind {
            EntryKind::Decision => {
                #[derive(serde::Deserialize)]
                struct Usage {
                    record_id: crate::ids::InstanceId,
                    #[serde(default)]
                    usage: Vec<crate::gateway::usage::ModelUsage>,
                }
                let slim = (envelope.v >= 4)
                    .then(|| serde_json::from_str::<Usage>(envelope.entry_bytes()).ok())
                    .flatten();
                if let Some(slim) = slim {
                    let id = *slim.record_id.as_uuid();
                    cycles.push((envelope.seq, id));
                    visit(id, &slim.usage);
                } else if let Ok(record) = super::formats::decode_decision_v4(&envelope) {
                    let record = &record.base.base;
                    cycles.push((envelope.seq, *record.record_id.as_uuid()));
                    visit(*record.record_id.as_uuid(), &record.usage);
                }
            }
            EntryKind::Execution => {
                let Ok(entry) = decode_execution(&envelope) else {
                    continue;
                };
                let Some(ExecOrigin::Decision(origin)) = &entry.origin else {
                    continue;
                };
                match (&entry.event, entry.position_id) {
                    (ExecutionEvent::PositionOpened(opened), _) => {
                        spans
                            .entry(opened.position.position_id)
                            .or_insert((origin.record_seq, None));
                    }
                    (ExecutionEvent::PositionClosed(_), Some(id)) => {
                        if let Some(span) = spans.get_mut(&id) {
                            span.1.get_or_insert(origin.record_seq);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let mut attributed = BTreeMap::new();
    for (position_id, (opened, closed)) in spans {
        for (seq, cycle) in &cycles {
            if *seq >= opened && closed.is_none_or(|end| *seq <= end) {
                attributed.entry(*cycle).or_insert(position_id);
            }
        }
    }
    Ok(attributed)
}

/// What the costs page needs of the trades (feature 012, FR-021): the exchange fees of every
/// fill per UTC day and per trade, and the gross result of the closed positions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TradeCosts {
    /// Fees in the quote asset by the UTC day of the fill.
    pub fees_by_day: BTreeMap<time::Date, Decimal>,
    /// Fees in the quote asset by position.
    pub fees_by_trade: BTreeMap<Uuid, Decimal>,
    /// Every fee, in the quote asset.
    pub fees_total: Decimal,
    /// The gross result of the closed positions; `None` while no position has closed.
    pub gross_result: Option<Decimal>,
}

/// Fold the fills and closed positions of `trades` into their [`TradeCosts`].
pub fn trade_costs(trades: &Trades) -> TradeCosts {
    let mut costs = TradeCosts::default();
    for trade in &trades.positions {
        let position_id = trade.position.position_id;
        for fill in trade.orders.iter().flat_map(|order| &order.fills) {
            let day = fill.observed_at.to_offset(time::UtcOffset::UTC).date();
            *costs.fees_by_day.entry(day).or_default() += fill.fee_quote;
            *costs.fees_by_trade.entry(position_id).or_default() += fill.fee_quote;
            costs.fees_total += fill.fee_quote;
        }
        if trade.position.status == super::execution_entry::PositionStatus::Closed {
            *costs.gross_result.get_or_insert_default() += trade.position.gross_result;
        }
    }
    costs
}

fn action_type(action: &Value) -> String {
    action
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned()
}

impl TradeOrder {
    /// The order's own fields with its fills under `fills` (contracts/cli.md).
    pub fn to_value(&self) -> Value {
        let mut object = match serde_json::to_value(&self.order) {
            Ok(Value::Object(object)) => object,
            _ => Map::new(),
        };
        object.insert(
            "fills".into(),
            serde_json::to_value(&self.fills).unwrap_or(Value::Null),
        );
        Value::Object(object)
    }
}

impl TradePosition {
    /// The position's own fields with its orders under `orders`.
    pub fn to_value(&self) -> Value {
        let mut object = match serde_json::to_value(&self.position) {
            Ok(Value::Object(object)) => object,
            _ => Map::new(),
        };
        object.insert(
            "orders".into(),
            Value::Array(self.orders.iter().map(TradeOrder::to_value).collect()),
        );
        Value::Object(object)
    }
}
