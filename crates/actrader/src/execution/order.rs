//! Orders, fills, and the order state machine (data-model.md §2–§3).
//!
//! Pure: ids and times arrive as values. Money is `Decimal`, serialized as strings; times are UTC.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use super::client_id::ClientOrderId;
use crate::policy::input::OrderMethod;
use crate::policy::input::decimal;
use crate::policy::input::decimal_opt;

/// Why an order exists (data-model.md `Order.purpose`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderPurpose {
    Entry,
    ProtectiveStop,
    ProfitTarget,
    Exit,
    ForcedExit,
}

impl OrderPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::ProtectiveStop => "protective_stop",
            Self::ProfitTarget => "profit_target",
            Self::Exit => "exit",
            Self::ForcedExit => "forced_exit",
        }
    }
}

/// Buy for entries; every other purpose sells (data-model.md `Order.side`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Buy,
    Sell,
}

/// The order type (data-model.md `Order.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderKind {
    Limit,
    StopMarket,
    Market,
}

/// Where an order is in its life (data-model.md §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    PendingSubmission,
    Open,
    PartiallyFilled,
    Filled,
    Cancelled,
    Rejected,
    /// The outcome could not be recorded; resolved by a lookup on the client id, never re-sent.
    Unknown,
}

impl OrderStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PendingSubmission => "pending_submission",
            Self::Open => "open",
            Self::PartiallyFilled => "partially_filled",
            Self::Filled => "filled",
            Self::Cancelled => "cancelled",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Filled | Self::Cancelled | Self::Rejected)
    }

    /// Whether the order still rests on the venue.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Open | Self::PartiallyFilled)
    }

    /// The transition function of data-model.md §2.1. A fill that leaves an order partially filled
    /// is not a change and does not pass through here.
    pub fn can_become(self, next: Self) -> bool {
        use OrderStatus::*;
        matches!(
            (self, next),
            (PendingSubmission, Open | Rejected | Unknown)
                | (Open, PartiallyFilled | Filled | Cancelled)
                | (PartiallyFilled, Filled | Cancelled)
                | (
                    Unknown,
                    Open | PartiallyFilled | Filled | Cancelled | Rejected
                )
        )
    }
}

/// A transition the state machine does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("illegal order transition {from:?} -> {to:?}")]
pub struct IllegalTransition {
    pub from: OrderStatus,
    pub to: OrderStatus,
}

/// What caused an order (data-model.md `Order.origin`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Decision {
        cycle_id: Uuid,
        record_seq: u64,
        record_hash: Option<String>,
        evaluation_id: Option<String>,
    },
    SystemRule {
        rule: String,
        entry_order_id: Uuid,
    },
}

/// A simulated order (data-model.md §2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    pub order_id: Uuid,
    pub client_id: ClientOrderId,
    pub purpose: OrderPurpose,
    pub side: Side,
    pub kind: OrderKind,
    pub entry_method: Option<OrderMethod>,
    #[serde(with = "decimal_opt")]
    pub limit_price: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub bound_price: Option<Decimal>,
    #[serde(with = "decimal_opt")]
    pub stop_price: Option<Decimal>,
    #[serde(with = "decimal")]
    pub reference_price: Decimal,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub filled_quantity: Decimal,
    pub status: OrderStatus,
    #[serde(with = "history")]
    pub status_history: Vec<(OrderStatus, OffsetDateTime)>,
    pub origin: Origin,
    pub oco_group: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub window_ends_at: Option<OffsetDateTime>,
    #[serde(with = "volume_cursor")]
    pub last_seen_volume: Option<(OffsetDateTime, Decimal)>,
    /// Cash held for an entry (data-model.md `Order.reservation`).
    #[serde(with = "decimal")]
    pub reservation: Decimal,
    /// Always true in this version.
    pub simulated: bool,
}

/// What a caller supplies to create an order; the status starts at `pending_submission`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOrder {
    pub order_id: Uuid,
    pub client_id: ClientOrderId,
    pub purpose: OrderPurpose,
    pub kind: OrderKind,
    pub entry_method: Option<OrderMethod>,
    pub limit_price: Option<Decimal>,
    pub bound_price: Option<Decimal>,
    pub stop_price: Option<Decimal>,
    pub reference_price: Decimal,
    pub quantity: Decimal,
    pub origin: Origin,
    pub oco_group: Option<Uuid>,
    pub window_ends_at: Option<OffsetDateTime>,
    pub reservation: Decimal,
}

impl Order {
    pub fn new(new: NewOrder, now: OffsetDateTime) -> Self {
        let side = match new.purpose {
            OrderPurpose::Entry => Side::Buy,
            _ => Side::Sell,
        };
        Self {
            order_id: new.order_id,
            client_id: new.client_id,
            purpose: new.purpose,
            side,
            kind: new.kind,
            entry_method: new.entry_method,
            limit_price: new.limit_price,
            bound_price: new.bound_price,
            stop_price: new.stop_price,
            reference_price: new.reference_price,
            quantity: new.quantity,
            filled_quantity: Decimal::ZERO,
            status: OrderStatus::PendingSubmission,
            status_history: vec![(OrderStatus::PendingSubmission, now)],
            origin: new.origin,
            oco_group: new.oco_group,
            window_ends_at: new.window_ends_at,
            last_seen_volume: None,
            reservation: new.reservation,
            simulated: true,
        }
    }

    pub fn remaining(&self) -> Decimal {
        self.quantity - self.filled_quantity
    }

    /// Moves to `next`, appending one history entry; refuses anything the state machine forbids.
    pub fn transition(
        &mut self,
        next: OrderStatus,
        at: OffsetDateTime,
    ) -> Result<(), IllegalTransition> {
        if !self.status.can_become(next) {
            return Err(IllegalTransition {
                from: self.status,
                to: next,
            });
        }
        self.status = next;
        self.status_history.push((next, at));
        Ok(())
    }

    /// Adds `quantity` to the filled total and moves to `partially_filled` or `filled`. A second
    /// partial fill leaves the status, and the history, unchanged.
    pub fn apply_fill(
        &mut self,
        quantity: Decimal,
        at: OffsetDateTime,
    ) -> Result<(), IllegalTransition> {
        if !self.status.is_live() || quantity <= Decimal::ZERO || quantity > self.remaining() {
            return Err(IllegalTransition {
                from: self.status,
                to: OrderStatus::Filled,
            });
        }
        self.filled_quantity += quantity;
        if self.filled_quantity == self.quantity {
            self.transition(OrderStatus::Filled, at)
        } else if self.status == OrderStatus::Open {
            self.transition(OrderStatus::PartiallyFilled, at)
        } else {
            Ok(())
        }
    }
}

/// Which observation produced a fill (data-model.md `Fill.trigger`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillTrigger {
    Book,
    FormingCandle,
    ClosedCandle,
    Immediate,
}

/// Which side of the book a fill took (research E5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Liquidity {
    Maker,
    Taker,
}

/// What the fill model decided, before an id and the order's context are attached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FillDraft {
    pub price: Decimal,
    pub quantity: Decimal,
    pub liquidity: Liquidity,
    pub trigger: FillTrigger,
    pub gap_risk_quote: Option<Decimal>,
}

/// One execution against an order (data-model.md §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fill {
    pub fill_id: Uuid,
    pub order_id: Uuid,
    pub client_id: ClientOrderId,
    #[serde(with = "decimal")]
    pub price: Decimal,
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub fee: Decimal,
    pub fee_asset: String,
    #[serde(with = "decimal")]
    pub fee_quote: Decimal,
    pub liquidity: Liquidity,
    #[serde(with = "decimal")]
    pub reference_price: Decimal,
    #[serde(with = "decimal")]
    pub slippage_quote: Decimal,
    #[serde(with = "decimal")]
    pub slippage_fraction: Decimal,
    #[serde(with = "decimal_opt")]
    pub gap_risk_quote: Option<Decimal>,
    #[serde(with = "time::serde::rfc3339")]
    pub observed_at: OffsetDateTime,
    pub trigger: FillTrigger,
}

impl Fill {
    /// Attaches the order's context to a draft. The fee is in the quote asset, so `fee_quote`
    /// equals `fee` (identity conversion, FR-012). Slippage is signed, positive meaning worse
    /// than the reference.
    pub fn from_draft(
        fill_id: Uuid,
        order: &Order,
        draft: &FillDraft,
        fee: Decimal,
        fee_asset: &str,
        observed_at: OffsetDateTime,
    ) -> Self {
        let reference = order.reference_price;
        let (per_unit, fraction) = match order.side {
            Side::Buy => (
                draft.price - reference,
                (draft.price - reference) / reference,
            ),
            Side::Sell => (
                reference - draft.price,
                (reference - draft.price) / reference,
            ),
        };
        Self {
            fill_id,
            order_id: order.order_id,
            client_id: order.client_id.clone(),
            price: draft.price,
            quantity: draft.quantity,
            fee,
            fee_asset: fee_asset.to_owned(),
            fee_quote: fee,
            liquidity: draft.liquidity,
            reference_price: reference,
            slippage_quote: per_unit * draft.quantity,
            slippage_fraction: fraction,
            gap_risk_quote: draft.gap_risk_quote,
            observed_at,
            trigger: draft.trigger,
        }
    }
}

mod history {
    use super::OrderStatus;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use time::OffsetDateTime;

    #[derive(Serialize, Deserialize)]
    struct Entry {
        status: OrderStatus,
        #[serde(with = "time::serde::rfc3339")]
        at: OffsetDateTime,
    }

    pub fn serialize<S: Serializer>(
        value: &[(OrderStatus, OffsetDateTime)],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let entries: Vec<Entry> = value
            .iter()
            .map(|&(status, at)| Entry { status, at })
            .collect();
        entries.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<(OrderStatus, OffsetDateTime)>, D::Error> {
        let entries = Vec::<Entry>::deserialize(d)?;
        Ok(entries.into_iter().map(|e| (e.status, e.at)).collect())
    }
}

mod volume_cursor {
    use rust_decimal::Decimal;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use time::OffsetDateTime;

    #[derive(Serialize, Deserialize)]
    struct Cursor {
        #[serde(with = "time::serde::rfc3339")]
        open_time: OffsetDateTime,
        volume: String,
    }

    pub fn serialize<S: Serializer>(
        value: &Option<(OffsetDateTime, Decimal)>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .map(|(open_time, volume)| Cursor {
                open_time,
                volume: volume.to_string(),
            })
            .serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<(OffsetDateTime, Decimal)>, D::Error> {
        Option::<Cursor>::deserialize(d)?
            .map(|c| {
                c.volume
                    .parse()
                    .map(|v| (c.open_time, v))
                    .map_err(serde::de::Error::custom)
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

    fn at(seconds: i64) -> OffsetDateTime {
        T0 + time::Duration::seconds(seconds)
    }

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn order(purpose: OrderPurpose, quantity: &str) -> Order {
        Order::new(
            NewOrder {
                order_id: Uuid::from_u128(1),
                client_id: ClientOrderId::from_digest_hex(&"ab".repeat(16)),
                purpose,
                kind: OrderKind::Limit,
                entry_method: Some(OrderMethod::Limit),
                limit_price: Some(dec("100")),
                bound_price: Some(dec("100.5")),
                stop_price: None,
                reference_price: dec("100"),
                quantity: dec(quantity),
                origin: Origin::SystemRule {
                    rule: "test".into(),
                    entry_order_id: Uuid::from_u128(9),
                },
                oco_group: None,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            T0,
        )
    }

    const STATES: [OrderStatus; 7] = [
        OrderStatus::PendingSubmission,
        OrderStatus::Open,
        OrderStatus::PartiallyFilled,
        OrderStatus::Filled,
        OrderStatus::Cancelled,
        OrderStatus::Rejected,
        OrderStatus::Unknown,
    ];

    #[test]
    fn a_new_order_is_pending_with_one_history_entry() {
        let o = order(OrderPurpose::Entry, "1");
        assert_eq!(o.status, OrderStatus::PendingSubmission);
        assert_eq!(o.status_history, vec![(OrderStatus::PendingSubmission, T0)]);
        assert_eq!(o.side, Side::Buy);
        assert!(o.simulated);
        assert_eq!(order(OrderPurpose::ProtectiveStop, "1").side, Side::Sell);
    }

    #[test]
    fn the_happy_path_walks_every_documented_transition() {
        let mut o = order(OrderPurpose::Entry, "1");
        o.transition(OrderStatus::Open, at(1)).unwrap();
        o.apply_fill(dec("0.4"), at(2)).unwrap();
        assert_eq!(o.status, OrderStatus::PartiallyFilled);
        o.apply_fill(dec("0.6"), at(3)).unwrap();
        assert_eq!(o.status, OrderStatus::Filled);
        assert_eq!(o.remaining(), Decimal::ZERO);
        let seen: Vec<_> = o.status_history.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            seen,
            vec![
                OrderStatus::PendingSubmission,
                OrderStatus::Open,
                OrderStatus::PartiallyFilled,
                OrderStatus::Filled
            ]
        );
    }

    #[test]
    fn open_goes_straight_to_filled_on_a_full_fill() {
        let mut o = order(OrderPurpose::Entry, "1");
        o.transition(OrderStatus::Open, at(1)).unwrap();
        o.apply_fill(dec("1"), at(2)).unwrap();
        assert_eq!(o.status, OrderStatus::Filled);
        assert_eq!(o.status_history.len(), 3);
    }

    #[test]
    fn a_second_partial_fill_adds_no_history_entry() {
        let mut o = order(OrderPurpose::Entry, "1");
        o.transition(OrderStatus::Open, at(1)).unwrap();
        o.apply_fill(dec("0.2"), at(2)).unwrap();
        o.apply_fill(dec("0.3"), at(3)).unwrap();
        assert_eq!(o.status, OrderStatus::PartiallyFilled);
        assert_eq!(o.filled_quantity, dec("0.5"));
        assert_eq!(o.status_history.len(), 3);
    }

    #[test]
    fn cancel_and_reject_paths() {
        let mut open = order(OrderPurpose::Entry, "1");
        open.transition(OrderStatus::Open, at(1)).unwrap();
        open.transition(OrderStatus::Cancelled, at(2)).unwrap();
        assert!(open.status.is_terminal());

        let mut partial = order(OrderPurpose::Entry, "1");
        partial.transition(OrderStatus::Open, at(1)).unwrap();
        partial.apply_fill(dec("0.5"), at(2)).unwrap();
        partial.transition(OrderStatus::Cancelled, at(3)).unwrap();
        assert_eq!(partial.status, OrderStatus::Cancelled);

        let mut rejected = order(OrderPurpose::Entry, "1");
        rejected.transition(OrderStatus::Rejected, at(1)).unwrap();
        assert!(rejected.status.is_terminal());
    }

    #[test]
    fn unknown_resolves_by_lookup_to_the_actual_status() {
        for actual in [
            OrderStatus::Open,
            OrderStatus::PartiallyFilled,
            OrderStatus::Filled,
            OrderStatus::Cancelled,
            OrderStatus::Rejected,
        ] {
            let mut o = order(OrderPurpose::Entry, "1");
            o.transition(OrderStatus::Unknown, at(1)).unwrap();
            o.transition(actual, at(2)).unwrap();
            assert_eq!(o.status, actual);
        }
    }

    #[test]
    fn illegal_transitions_are_refused_and_leave_the_order_untouched() {
        let legal = |from: OrderStatus, to: OrderStatus| {
            use OrderStatus::*;
            matches!(
                (from, to),
                (PendingSubmission, Open | Rejected | Unknown)
                    | (Open, PartiallyFilled | Filled | Cancelled)
                    | (PartiallyFilled, Filled | Cancelled)
                    | (
                        Unknown,
                        Open | PartiallyFilled | Filled | Cancelled | Rejected
                    )
            )
        };
        for from in STATES {
            for to in STATES {
                let mut o = order(OrderPurpose::Entry, "1");
                o.status = from;
                let before = o.clone();
                let result = o.transition(to, at(1));
                if legal(from, to) {
                    assert!(result.is_ok(), "{from:?} -> {to:?}");
                } else {
                    assert_eq!(result, Err(IllegalTransition { from, to }));
                    assert_eq!(o, before, "{from:?} -> {to:?} must not change the order");
                }
            }
        }
    }

    #[test]
    fn terminal_states_never_leave() {
        for from in [
            OrderStatus::Filled,
            OrderStatus::Cancelled,
            OrderStatus::Rejected,
        ] {
            for to in STATES {
                assert!(!from.can_become(to), "{from:?} -> {to:?}");
            }
        }
    }

    #[test]
    fn a_fill_beyond_the_remainder_or_on_a_closed_order_is_refused() {
        let mut o = order(OrderPurpose::Entry, "1");
        assert!(o.apply_fill(dec("1"), at(1)).is_err(), "still pending");
        o.transition(OrderStatus::Open, at(1)).unwrap();
        assert!(o.apply_fill(dec("1.1"), at(2)).is_err());
        assert!(o.apply_fill(Decimal::ZERO, at(2)).is_err());
        assert_eq!(o.filled_quantity, Decimal::ZERO);
    }

    #[test]
    fn exactly_one_history_entry_per_status_change() {
        let mut o = order(OrderPurpose::ProtectiveStop, "2");
        o.transition(OrderStatus::Open, at(1)).unwrap();
        o.transition(OrderStatus::Cancelled, at(2)).unwrap();
        assert_eq!(o.status_history.len(), 3);
        assert_eq!(o.status_history[2], (OrderStatus::Cancelled, at(2)));
    }

    #[test]
    fn fill_slippage_is_signed_positive_when_worse() {
        let o = order(OrderPurpose::Entry, "1");
        let draft = FillDraft {
            price: dec("100.30"),
            quantity: dec("2"),
            liquidity: Liquidity::Taker,
            trigger: FillTrigger::Immediate,
            gap_risk_quote: None,
        };
        let fill = Fill::from_draft(Uuid::from_u128(7), &o, &draft, dec("0.2006"), "USDT", T0);
        assert_eq!(fill.slippage_quote, dec("0.60"));
        assert_eq!(fill.slippage_fraction, dec("0.003"));
        assert_eq!(fill.fee_quote, fill.fee);

        let sell = order(OrderPurpose::ProtectiveStop, "1");
        let draft = FillDraft {
            price: dec("94.9"),
            quantity: dec("1"),
            liquidity: Liquidity::Taker,
            trigger: FillTrigger::Book,
            gap_risk_quote: None,
        };
        let fill = Fill::from_draft(Uuid::from_u128(8), &sell, &draft, dec("0.0949"), "USDT", T0);
        assert_eq!(fill.slippage_quote, dec("5.1"));
        assert!(fill.slippage_fraction > Decimal::ZERO);
    }

    #[test]
    fn an_order_round_trips_through_json() {
        let mut o = order(OrderPurpose::Entry, "1");
        o.transition(OrderStatus::Open, at(1)).unwrap();
        o.last_seen_volume = Some((T0, dec("12.5")));
        let json = serde_json::to_string(&o).unwrap();
        let back: Order = serde_json::from_str(&json).unwrap();
        assert_eq!(back, o);
    }
}
