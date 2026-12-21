//! The paper account: cash and base balances and their invariants (data-model.md §1).
//!
//! Pure bookkeeping. Every operation either applies in full or leaves the account untouched.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::order::{Fill, Order};
use crate::policy::input::decimal;

/// Why an account operation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AccountError {
    #[error("not enough free cash")]
    InsufficientCash,
    #[error("not enough base asset held")]
    InsufficientBase,
    #[error("quantity must be positive")]
    NotPositive,
    #[error("more base committed than held")]
    OverCommitted,
}

/// The Simulated Account of one Instance (data-model.md §1).
///
/// The `total_*` and `allocation` fields exist to state the conservation and "sold ≤ bought"
/// invariants; they are not part of the position logic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperAccount {
    pub quote_asset: String,
    pub base_asset: String,
    #[serde(with = "decimal")]
    pub allocation: Decimal,
    #[serde(with = "decimal")]
    pub cash_free: Decimal,
    #[serde(with = "decimal")]
    pub cash_reserved: Decimal,
    #[serde(with = "decimal")]
    pub base_held: Decimal,
    #[serde(with = "decimal")]
    pub base_committed: Decimal,
    #[serde(with = "decimal")]
    pub dust: Decimal,
    #[serde(with = "decimal")]
    pub fees_paid_quote: Decimal,
    #[serde(with = "decimal")]
    pub total_bought_quantity: Decimal,
    #[serde(with = "decimal")]
    pub total_sold_quantity: Decimal,
    /// Σ buy cost, fees included.
    #[serde(with = "decimal")]
    pub total_buy_cost: Decimal,
    /// Σ sale proceeds, fees deducted.
    #[serde(with = "decimal")]
    pub total_sale_proceeds: Decimal,
}

impl PaperAccount {
    /// A new account holding the whole allocation as free cash (FR-001).
    pub fn new(quote_asset: &str, base_asset: &str, allocation: Decimal) -> Self {
        Self {
            quote_asset: quote_asset.to_owned(),
            base_asset: base_asset.to_owned(),
            allocation,
            cash_free: allocation,
            cash_reserved: Decimal::ZERO,
            base_held: Decimal::ZERO,
            base_committed: Decimal::ZERO,
            dust: Decimal::ZERO,
            fees_paid_quote: Decimal::ZERO,
            total_bought_quantity: Decimal::ZERO,
            total_sold_quantity: Decimal::ZERO,
            total_buy_cost: Decimal::ZERO,
            total_sale_proceeds: Decimal::ZERO,
        }
    }

    /// Base asset not already promised to a resting non-protective sell.
    pub fn base_available(&self) -> Decimal {
        self.base_held - self.base_committed
    }

    /// Moves `order.reservation` from free to reserved cash.
    pub fn reserve(&mut self, order: &Order) -> Result<(), AccountError> {
        let amount = order.reservation;
        if amount < Decimal::ZERO {
            return Err(AccountError::NotPositive);
        }
        if amount > self.cash_free {
            return Err(AccountError::InsufficientCash);
        }
        self.cash_free -= amount;
        self.cash_reserved += amount;
        Ok(())
    }

    /// Returns what is left of an order's reservation to free cash and clears it on the order.
    pub fn release(&mut self, order: &mut Order) {
        let amount = order.reservation.min(self.cash_reserved);
        self.cash_reserved -= amount;
        self.cash_free += amount;
        order.reservation = Decimal::ZERO;
    }

    /// A buy fill: the reservation pays `quantity × price + fee` (anything beyond it comes from
    /// free cash) and the base asset is added to the holding. Excess reservation stays with the
    /// order until [`Self::release`].
    pub fn apply_buy_fill(&mut self, order: &mut Order, fill: &Fill) -> Result<(), AccountError> {
        if fill.quantity <= Decimal::ZERO {
            return Err(AccountError::NotPositive);
        }
        let cost = fill.quantity * fill.price + fill.fee_quote;
        let from_reserve = cost.min(order.reservation).min(self.cash_reserved);
        let from_free = cost - from_reserve;
        if from_free > self.cash_free {
            return Err(AccountError::InsufficientCash);
        }
        order.reservation -= from_reserve;
        self.cash_reserved -= from_reserve;
        self.cash_free -= from_free;
        self.base_held += fill.quantity;
        self.fees_paid_quote += fill.fee_quote;
        self.total_bought_quantity += fill.quantity;
        self.total_buy_cost += cost;
        Ok(())
    }

    /// A sell fill: `quantity × price − fee` goes to free cash.
    pub fn apply_sell_fill(&mut self, fill: &Fill) -> Result<(), AccountError> {
        if fill.quantity <= Decimal::ZERO {
            return Err(AccountError::NotPositive);
        }
        if fill.quantity > self.base_held {
            return Err(AccountError::InsufficientBase);
        }
        if self.base_committed > self.base_held - fill.quantity {
            return Err(AccountError::OverCommitted);
        }
        let proceeds = fill.quantity * fill.price - fill.fee_quote;
        self.base_held -= fill.quantity;
        self.cash_free += proceeds;
        self.fees_paid_quote += fill.fee_quote;
        self.total_sold_quantity += fill.quantity;
        self.total_sale_proceeds += proceeds;
        Ok(())
    }

    /// Promises `quantity` of the holding to a resting non-protective sell.
    pub fn commit(&mut self, quantity: Decimal) -> Result<(), AccountError> {
        if quantity <= Decimal::ZERO {
            return Err(AccountError::NotPositive);
        }
        if quantity > self.base_available() {
            return Err(AccountError::InsufficientBase);
        }
        self.base_committed += quantity;
        Ok(())
    }

    /// Frees a promise (the sell filled, was cancelled, or no longer fits the holding).
    pub fn uncommit(&mut self, quantity: Decimal) {
        self.base_committed = (self.base_committed - quantity).max(Decimal::ZERO);
    }

    /// Moves a residual below the pair minimum out of the holding (FR-024).
    pub fn move_to_dust(&mut self, quantity: Decimal) -> Result<(), AccountError> {
        if quantity <= Decimal::ZERO {
            return Err(AccountError::NotPositive);
        }
        if quantity > self.base_held {
            return Err(AccountError::InsufficientBase);
        }
        if self.base_committed > self.base_held - quantity {
            return Err(AccountError::OverCommitted);
        }
        self.base_held -= quantity;
        self.dust += quantity;
        Ok(())
    }

    /// Conservation of the allocation (data-model.md §1).
    pub fn is_conserved(&self) -> bool {
        self.cash_free + self.cash_reserved + self.total_buy_cost - self.total_sale_proceeds
            == self.allocation
    }

    /// Every invariant of data-model.md §1 at once.
    pub fn invariants_hold(&self) -> bool {
        self.cash_free >= Decimal::ZERO
            && self.cash_reserved >= Decimal::ZERO
            && self.base_held >= Decimal::ZERO
            && self.base_committed >= Decimal::ZERO
            && self.base_committed <= self.base_held
            && self.total_sold_quantity <= self.total_bought_quantity
            && self.is_conserved()
    }
}

#[cfg(test)]
mod tests {
    use super::super::client_id::ClientOrderId;
    use super::super::order::{
        FillDraft, FillTrigger, Liquidity, NewOrder, OrderKind, OrderPurpose, Origin,
    };
    use super::*;
    use crate::policy::input::OrderMethod;
    use proptest::prelude::*;
    use time::OffsetDateTime;
    use uuid::Uuid;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn entry(reservation: &str, quantity: &str) -> Order {
        Order::new(
            NewOrder {
                order_id: Uuid::from_u128(1),
                client_id: ClientOrderId::from_digest_hex(&"cd".repeat(16)),
                purpose: OrderPurpose::Entry,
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
                reservation: dec(reservation),
            },
            OffsetDateTime::UNIX_EPOCH,
        )
    }

    fn fill_of(order: &Order, price: &str, quantity: &str, fee: &str) -> Fill {
        let draft = FillDraft {
            price: dec(price),
            quantity: dec(quantity),
            liquidity: Liquidity::Maker,
            trigger: FillTrigger::Book,
            gap_risk_quote: None,
        };
        Fill::from_draft(
            Uuid::from_u128(5),
            order,
            &draft,
            dec(fee),
            "USDT",
            OffsetDateTime::UNIX_EPOCH,
        )
    }

    fn sell_order() -> Order {
        let mut o = entry("0", "1");
        o.side = super::super::order::Side::Sell;
        o.purpose = OrderPurpose::ProtectiveStop;
        o
    }

    #[test]
    fn a_new_account_holds_the_allocation_as_free_cash() {
        let a = PaperAccount::new("USDT", "BTC", dec("1000"));
        assert_eq!(a.cash_free, dec("1000"));
        assert_eq!(a.cash_reserved, Decimal::ZERO);
        assert!(a.invariants_hold());
    }

    #[test]
    fn reserve_moves_cash_and_release_returns_it() {
        let mut a = PaperAccount::new("USDT", "BTC", dec("1000"));
        let mut o = entry("300", "3");
        a.reserve(&o).unwrap();
        assert_eq!((a.cash_free, a.cash_reserved), (dec("700"), dec("300")));
        a.release(&mut o);
        assert_eq!((a.cash_free, a.cash_reserved), (dec("1000"), dec("0")));
        assert_eq!(o.reservation, Decimal::ZERO);
        assert!(a.invariants_hold());
    }

    #[test]
    fn reserve_beyond_free_cash_is_refused_and_changes_nothing() {
        let mut a = PaperAccount::new("USDT", "BTC", dec("100"));
        let before = a.clone();
        assert_eq!(
            a.reserve(&entry("100.01", "1")),
            Err(AccountError::InsufficientCash)
        );
        assert_eq!(a, before);
    }

    #[test]
    fn a_buy_fill_spends_the_reservation_and_adds_base() {
        let mut a = PaperAccount::new("USDT", "BTC", dec("1000"));
        let mut o = entry("301", "3");
        a.reserve(&o).unwrap();
        let fill = fill_of(&o, "100", "3", "0.3");
        a.apply_buy_fill(&mut o, &fill).unwrap();
        assert_eq!(a.base_held, dec("3"));
        assert_eq!(o.reservation, dec("0.7"));
        assert_eq!(a.cash_reserved, dec("0.7"));
        assert_eq!(a.cash_free, dec("699"));
        assert_eq!(a.fees_paid_quote, dec("0.3"));
        a.release(&mut o);
        assert_eq!(a.cash_free, dec("699.7"));
        assert_eq!(a.cash_reserved, Decimal::ZERO);
        assert!(a.invariants_hold());
    }

    #[test]
    fn a_sell_fill_adds_net_proceeds_and_removes_base() {
        let mut a = PaperAccount::new("USDT", "BTC", dec("1000"));
        let mut o = entry("300.3", "3");
        a.reserve(&o).unwrap();
        {
            let f = fill_of(&o, "100", "3", "0.3");
            a.apply_buy_fill(&mut o, &f)
        }
        .unwrap();
        a.release(&mut o);
        let sell = fill_of(&sell_order(), "110", "3", "0.33");
        a.apply_sell_fill(&sell).unwrap();
        assert_eq!(a.base_held, Decimal::ZERO);
        assert_eq!(a.cash_free, dec("1000") - dec("300.3") + dec("329.67"));
        assert_eq!(a.fees_paid_quote, dec("0.63"));
        assert!(a.invariants_hold());
    }

    #[test]
    fn selling_more_than_held_or_than_uncommitted_is_refused() {
        let mut a = PaperAccount::new("USDT", "BTC", dec("1000"));
        let mut o = entry("200", "2");
        a.reserve(&o).unwrap();
        {
            let f = fill_of(&o, "100", "2", "0");
            a.apply_buy_fill(&mut o, &f)
        }
        .unwrap();
        let before = a.clone();
        assert_eq!(
            a.apply_sell_fill(&fill_of(&sell_order(), "100", "2.1", "0")),
            Err(AccountError::InsufficientBase)
        );
        a.commit(dec("1.5")).unwrap();
        let committed = a.clone();
        assert_eq!(
            a.apply_sell_fill(&fill_of(&sell_order(), "100", "1", "0")),
            Err(AccountError::OverCommitted)
        );
        assert_eq!(a, committed);
        assert_ne!(a, before);
        assert_eq!(a.commit(dec("0.6")), Err(AccountError::InsufficientBase));
        a.uncommit(dec("1.5"));
        assert_eq!(a.base_committed, Decimal::ZERO);
    }

    #[test]
    fn dust_leaves_the_holding_and_is_kept_apart() {
        let mut a = PaperAccount::new("USDT", "BTC", dec("1000"));
        let mut o = entry("100.1", "1");
        a.reserve(&o).unwrap();
        {
            let f = fill_of(&o, "100", "1", "0.1");
            a.apply_buy_fill(&mut o, &f)
        }
        .unwrap();
        a.apply_sell_fill(&fill_of(&sell_order(), "100", "0.9995", "0"))
            .unwrap();
        a.move_to_dust(dec("0.0005")).unwrap();
        assert_eq!(a.base_held, Decimal::ZERO);
        assert_eq!(a.dust, dec("0.0005"));
        assert_eq!(
            a.move_to_dust(dec("0.0001")),
            Err(AccountError::InsufficientBase)
        );
        assert!(a.invariants_hold());
    }

    #[test]
    fn a_non_positive_quantity_is_refused() {
        let mut a = PaperAccount::new("USDT", "BTC", dec("10"));
        assert_eq!(a.commit(Decimal::ZERO), Err(AccountError::NotPositive));
        assert_eq!(
            a.move_to_dust(Decimal::ZERO),
            Err(AccountError::NotPositive)
        );
    }

    #[derive(Debug, Clone)]
    enum Op {
        Buy { qty: u32, price: u32, fee: u32 },
        Sell { qty: u32, price: u32, fee: u32 },
        Commit(u32),
        Uncommit(u32),
        Dust(u32),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (1u32..500, 50u32..150, 0u32..50).prop_map(|(qty, price, fee)| Op::Buy {
                qty,
                price,
                fee
            }),
            (1u32..500, 50u32..150, 0u32..50).prop_map(|(qty, price, fee)| Op::Sell {
                qty,
                price,
                fee
            }),
            (1u32..300).prop_map(Op::Commit),
            (1u32..300).prop_map(Op::Uncommit),
            (1u32..50).prop_map(Op::Dust),
        ]
    }

    proptest! {
        #[test]
        fn invariants_hold_after_any_operation_sequence(ops in proptest::collection::vec(op(), 0..60)) {
            let mut a = PaperAccount::new("USDT", "BTC", dec("100000"));
            for op in ops {
                match op {
                    Op::Buy { qty, price, fee } => {
                        let quantity = Decimal::new(qty as i64, 2);
                        let fee = Decimal::new(fee as i64, 3);
                        let reservation = quantity * Decimal::from(price) * dec("1.01") + fee;
                        let mut o = entry(&reservation.to_string(), &quantity.to_string());
                        if a.reserve(&o).is_ok() {
                            let f = fill_of(&o, &price.to_string(), &quantity.to_string(), &fee.to_string());
                            let _ = a.apply_buy_fill(&mut o, &f);
                            a.release(&mut o);
                        }
                    }
                    Op::Sell { qty, price, fee } => {
                        let quantity = Decimal::new(qty as i64, 2);
                        let fee = Decimal::new(fee as i64, 3);
                        let f = fill_of(&sell_order(), &price.to_string(), &quantity.to_string(), &fee.to_string());
                        let _ = a.apply_sell_fill(&f);
                    }
                    Op::Commit(q) => { let _ = a.commit(Decimal::new(q as i64, 2)); }
                    Op::Uncommit(q) => a.uncommit(Decimal::new(q as i64, 2)),
                    Op::Dust(q) => { let _ = a.move_to_dust(Decimal::new(q as i64, 4)); }
                }
                prop_assert!(a.invariants_hold(), "{a:?}");
            }
        }
    }
}
