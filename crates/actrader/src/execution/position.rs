//! Positions and their results (data-model.md §4 and §4.1).
//!
//! Pure arithmetic over fills. All money is exact `Decimal`.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use super::order::{Fill, OrderStatus};
use crate::policy::input::decimal;
use crate::policy::input::decimal_opt;

/// How a position ended (data-model.md `Position.exit_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitType {
    Stop,
    Target,
    AgentExit,
    Time,
    Forced,
}

impl ExitType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Target => "target",
            Self::AgentExit => "agent_exit",
            Self::Time => "time",
            Self::Forced => "forced",
        }
    }
}

/// `open → closed` (data-model.md §4.1). Dust is an account field; a position closes when the
/// rest is dust.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PositionStatus {
    Open,
    Closed,
}

/// A Decision Record that acted on a position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordRef {
    pub cycle_id: Uuid,
    pub record_seq: u64,
}

/// The one position of an Instance (data-model.md §4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub position_id: Uuid,
    pub status: PositionStatus,
    /// The held quantity while open; zero once closed.
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    /// Volume-weighted entry fill price, fees excluded.
    #[serde(with = "decimal")]
    pub average_entry: Decimal,
    /// Σ buy cost including buy fees.
    #[serde(with = "decimal")]
    pub cost_basis: Decimal,
    #[serde(with = "decimal")]
    pub stop_price: Decimal,
    #[serde(with = "decimal_opt")]
    pub target_price: Option<Decimal>,
    pub stop_order_id: Option<Uuid>,
    pub target_order_id: Option<Uuid>,
    /// Feeds the client-id `seq` of system-rule orders.
    pub protection_generation: u32,
    #[serde(with = "time::serde::rfc3339::option")]
    pub time_exit_at: Option<OffsetDateTime>,
    pub entry_order_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub opened_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub closed_at: Option<OffsetDateTime>,
    pub exit_type: Option<ExitType>,
    #[serde(with = "decimal")]
    pub gross_result: Decimal,
    #[serde(with = "decimal")]
    pub fees_quote: Decimal,
    #[serde(with = "decimal")]
    pub net_result: Decimal,
    #[serde(with = "decimal")]
    pub gap_risk_quote: Decimal,
    pub decision_refs: Vec<RecordRef>,
    #[serde(with = "decimal")]
    pub dust_quantity: Decimal,
    /// Σ buy quantity × price, fees excluded.
    #[serde(with = "decimal")]
    pub bought_value: Decimal,
    #[serde(with = "decimal")]
    pub bought_quantity: Decimal,
    /// Σ sell quantity × price, fees excluded.
    #[serde(with = "decimal")]
    pub sold_value: Decimal,
    #[serde(with = "decimal")]
    pub sold_quantity: Decimal,
}

impl Position {
    /// Opens a position on its first entry fill.
    pub fn open(
        position_id: Uuid,
        entry_order_id: Uuid,
        first_fill: &Fill,
        stop_price: Decimal,
        target_price: Option<Decimal>,
        time_exit_at: Option<OffsetDateTime>,
    ) -> Self {
        let mut position = Self {
            position_id,
            status: PositionStatus::Open,
            quantity: Decimal::ZERO,
            average_entry: Decimal::ZERO,
            cost_basis: Decimal::ZERO,
            stop_price,
            target_price,
            stop_order_id: None,
            target_order_id: None,
            protection_generation: 0,
            time_exit_at,
            entry_order_id,
            opened_at: first_fill.observed_at,
            closed_at: None,
            exit_type: None,
            gross_result: Decimal::ZERO,
            fees_quote: Decimal::ZERO,
            net_result: Decimal::ZERO,
            gap_risk_quote: Decimal::ZERO,
            decision_refs: Vec::new(),
            dust_quantity: Decimal::ZERO,
            bought_value: Decimal::ZERO,
            bought_quantity: Decimal::ZERO,
            sold_value: Decimal::ZERO,
            sold_quantity: Decimal::ZERO,
        };
        position.record_entry_fill(first_fill);
        position
    }

    pub fn is_open(&self) -> bool {
        self.status == PositionStatus::Open
    }

    /// Adds an entry fill: quantity, volume-weighted `average_entry`, `cost_basis`, fees.
    pub fn record_entry_fill(&mut self, fill: &Fill) {
        self.quantity += fill.quantity;
        self.bought_quantity += fill.quantity;
        self.bought_value += fill.quantity * fill.price;
        self.average_entry = self.bought_value / self.bought_quantity;
        self.cost_basis += fill.quantity * fill.price + fill.fee_quote;
        self.fees_quote += fill.fee_quote;
    }

    /// Adds an exit fill: quantity out, proceeds, fees, and the gap risk of a stop gap fill.
    pub fn record_exit_fill(&mut self, fill: &Fill) {
        self.quantity -= fill.quantity;
        self.sold_quantity += fill.quantity;
        self.sold_value += fill.quantity * fill.price;
        self.fees_quote += fill.fee_quote;
        self.gap_risk_quote += fill.gap_risk_quote.unwrap_or(Decimal::ZERO);
    }

    /// Closes the position: `open → closed`. Whatever quantity is left becomes `dust_quantity`
    /// (the caller moves it to the account's dust). Results are fixed here:
    /// gross = Σ sell qty × price − Σ buy qty × price, net = gross − Σ fees.
    pub fn close(&mut self, exit_type: ExitType, at: OffsetDateTime) {
        self.dust_quantity = self.quantity;
        self.quantity = Decimal::ZERO;
        self.status = PositionStatus::Closed;
        self.closed_at = Some(at);
        self.exit_type = Some(exit_type);
        self.gross_result = self.sold_value - self.bought_value;
        self.net_result = self.gross_result - self.fees_quote;
    }

    /// Notes a Decision Record that acted on the position, once.
    pub fn add_decision_ref(&mut self, reference: RecordRef) {
        if !self.decision_refs.contains(&reference) {
            self.decision_refs.push(reference);
        }
    }

    /// What is left is below the pair's minimum order size and cannot be sold (FR-024).
    pub fn is_dust(&self, min_order_size: Decimal) -> bool {
        self.quantity > Decimal::ZERO && self.quantity < min_order_size
    }

    /// The invariant of SC-002: a protective order covers exactly the held quantity.
    pub fn is_covered_by(&self, order_quantity: Decimal, order_filled: Decimal) -> bool {
        order_quantity - order_filled == self.quantity
    }
}

/// An open position as the agents and the cycle runner see it (FR-022).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionView {
    #[serde(with = "decimal")]
    pub quantity: Decimal,
    #[serde(with = "decimal")]
    pub average_entry: Decimal,
    #[serde(with = "decimal")]
    pub stop_price: Decimal,
    #[serde(with = "decimal_opt")]
    pub target_price: Option<Decimal>,
    /// `quantity × (bid − average_entry)` at the last book; zero until a book was seen.
    #[serde(with = "decimal")]
    pub unrealized: Decimal,
}

/// What the cycle runner reads before it asks anything of the Executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionSnapshot {
    /// `None` when flat.
    pub position: Option<PositionView>,
    /// An entry order is resting.
    pub pending_entry: bool,
    /// The resting entry orders, by order id (feature 010: a cancel names one).
    #[serde(default)]
    pub entry_orders: Vec<uuid::Uuid>,
    #[serde(with = "decimal")]
    pub cash_free: Decimal,
}

/// Whether a protective order still counts as live cover.
pub fn counts_as_cover(status: OrderStatus) -> bool {
    status.is_live()
}

#[cfg(test)]
mod tests {
    use super::super::client_id::ClientOrderId;
    use super::super::order::{
        FillDraft, FillTrigger, Liquidity, NewOrder, Order, OrderKind, OrderPurpose, Origin,
    };
    use super::*;
    use time::macros::datetime;

    const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);
    const T1: OffsetDateTime = datetime!(2026-12-20 13:00:00 UTC);

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn order(purpose: OrderPurpose) -> Order {
        Order::new(
            NewOrder {
                order_id: Uuid::from_u128(1),
                client_id: ClientOrderId::from_digest_hex(&"ef".repeat(16)),
                purpose,
                kind: OrderKind::Limit,
                entry_method: None,
                limit_price: None,
                bound_price: None,
                stop_price: None,
                reference_price: dec("100"),
                quantity: dec("10"),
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

    /// Fee at `rate` of notional, as the fill model would charge it.
    fn fill(
        purpose: OrderPurpose,
        price: &str,
        quantity: &str,
        rate: &str,
        at: OffsetDateTime,
    ) -> Fill {
        let price = dec(price);
        let quantity = dec(quantity);
        let draft = FillDraft {
            price,
            quantity,
            liquidity: Liquidity::Taker,
            trigger: FillTrigger::Book,
            gap_risk_quote: None,
        };
        Fill::from_draft(
            Uuid::from_u128(5),
            &order(purpose),
            &draft,
            price * quantity * dec(rate),
            "USDT",
            at,
        )
    }

    fn opened(price: &str, quantity: &str) -> Position {
        Position::open(
            Uuid::from_u128(100),
            Uuid::from_u128(1),
            &fill(OrderPurpose::Entry, price, quantity, "0.001", T0),
            dec("95"),
            Some(dec("110")),
            None,
        )
    }

    #[test]
    fn opening_takes_quantity_entry_and_cost_basis_from_the_first_fill() {
        let p = opened("100", "10");
        assert_eq!(p.status, PositionStatus::Open);
        assert_eq!(p.quantity, dec("10"));
        assert_eq!(p.average_entry, dec("100"));
        assert_eq!(p.cost_basis, dec("1001"));
        assert_eq!(p.fees_quote, dec("1"));
        assert_eq!(p.opened_at, T0);
    }

    #[test]
    fn average_entry_is_volume_weighted_over_several_fills() {
        let mut p = opened("100", "1");
        p.record_entry_fill(&fill(OrderPurpose::Entry, "101", "3", "0.001", T0));
        p.record_entry_fill(&fill(OrderPurpose::Entry, "99", "4", "0.001", T0));
        // (100×1 + 101×3 + 99×4) / 8 = 799 / 8
        assert_eq!(p.quantity, dec("8"));
        assert_eq!(p.average_entry, dec("99.875"));
        // 799 notional + 0.1 + 0.303 + 0.396 fees
        assert_eq!(p.cost_basis, dec("799.799"));
        assert_eq!(p.fees_quote, dec("0.799"));
    }

    #[test]
    fn entry_100_exit_110_with_point_one_percent_fees() {
        let mut p = opened("100", "10");
        p.record_exit_fill(&fill(OrderPurpose::ProfitTarget, "110", "10", "0.001", T1));
        assert_eq!(p.quantity, Decimal::ZERO);
        p.close(ExitType::Target, T1);
        assert_eq!(p.status, PositionStatus::Closed);
        assert_eq!(p.gross_result, dec("100"));
        assert_eq!(p.fees_quote, dec("2.1"));
        assert_eq!(p.net_result, dec("97.9"));
        assert_eq!(p.exit_type, Some(ExitType::Target));
        assert_eq!(p.closed_at, Some(T1));
        assert_eq!(p.dust_quantity, Decimal::ZERO);
    }

    #[test]
    fn a_losing_stop_exit_has_a_negative_net_and_records_gap_risk() {
        let mut p = opened("100", "2");
        let mut f = fill(OrderPurpose::ProtectiveStop, "93", "2", "0.001", T1);
        f.gap_risk_quote = Some(dec("4"));
        p.record_exit_fill(&f);
        p.close(ExitType::Stop, T1);
        assert_eq!(p.gross_result, dec("-14"));
        assert_eq!(p.fees_quote, dec("0.2") + dec("0.186"));
        assert_eq!(p.net_result, dec("-14.386"));
        assert_eq!(p.gap_risk_quote, dec("4"));
    }

    #[test]
    fn partial_exits_keep_the_position_open_and_the_entry_average() {
        let mut p = opened("100", "10");
        p.record_exit_fill(&fill(OrderPurpose::Exit, "105", "4", "0.001", T1));
        assert!(p.is_open());
        assert_eq!(p.quantity, dec("6"));
        assert_eq!(p.average_entry, dec("100"));
        assert_eq!(p.gross_result, Decimal::ZERO, "results are fixed at close");
        p.record_exit_fill(&fill(OrderPurpose::Exit, "110", "6", "0.001", T1));
        p.close(ExitType::AgentExit, T1);
        // sold 420 + 660 = 1080 against 1000 bought
        assert_eq!(p.gross_result, dec("80"));
    }

    #[test]
    fn closing_with_a_remainder_moves_it_to_dust_quantity() {
        let mut p = opened("100", "1");
        p.record_exit_fill(&fill(OrderPurpose::Exit, "100", "0.9995", "0", T1));
        p.close(ExitType::AgentExit, T1);
        assert_eq!(p.dust_quantity, dec("0.0005"));
        assert_eq!(p.quantity, Decimal::ZERO);
        assert_eq!(p.status, PositionStatus::Closed);
    }

    #[test]
    fn decision_refs_are_deduplicated() {
        let mut p = opened("100", "1");
        let r = RecordRef {
            cycle_id: Uuid::from_u128(3),
            record_seq: 7,
        };
        p.add_decision_ref(r.clone());
        p.add_decision_ref(r);
        assert_eq!(p.decision_refs.len(), 1);
    }

    #[test]
    fn cover_means_remaining_order_quantity_equals_the_position() {
        let mut p = opened("100", "10");
        assert!(p.is_covered_by(dec("10"), Decimal::ZERO));
        p.record_exit_fill(&fill(OrderPurpose::Exit, "101", "4", "0", T1));
        assert!(!p.is_covered_by(dec("10"), Decimal::ZERO));
        assert!(p.is_covered_by(dec("6"), Decimal::ZERO));
        assert!(counts_as_cover(OrderStatus::Open));
        assert!(!counts_as_cover(OrderStatus::Cancelled));
    }

    #[test]
    fn a_position_round_trips_through_json() {
        let mut p = opened("100", "10");
        p.add_decision_ref(RecordRef {
            cycle_id: Uuid::from_u128(3),
            record_seq: 7,
        });
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Position>(&json).unwrap(), p);
    }
}
