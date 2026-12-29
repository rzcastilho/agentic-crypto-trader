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
            | ExecutionEvent::ProtectionRestored(_) => {}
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
