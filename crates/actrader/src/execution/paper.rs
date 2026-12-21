//! The simulated venue: idempotent place, cancel, lookup (research E12, contracts/execution.md).
//!
//! An in-process order book keyed by client id. It decides nothing about prices or fills; the
//! fill model and the Position Monitor do, and report fills here. Pure: time arrives as a value.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use time::OffsetDateTime;

use super::client_id::ClientOrderId;
use super::order::{IllegalTransition, Order, OrderKind, OrderPurpose, OrderStatus};
use crate::exchange::types::TradingRules;

/// Why the venue refused an order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleViolation {
    QuantityBelowMinimum,
    QuantityAboveMaximum,
    QuantityIncrement,
    PriceIncrement,
    ValueBelowMinimum,
    /// Scripted by a [`FaultPlan`].
    Fault(String),
}

impl RuleViolation {
    pub fn describe(&self) -> String {
        match self {
            Self::QuantityBelowMinimum => "quantity below the pair minimum".to_owned(),
            Self::QuantityAboveMaximum => "quantity above the pair maximum".to_owned(),
            Self::QuantityIncrement => "quantity is not a multiple of the increment".to_owned(),
            Self::PriceIncrement => "price is not a multiple of the increment".to_owned(),
            Self::ValueBelowMinimum => "order value below the pair minimum".to_owned(),
            Self::Fault(why) => why.clone(),
        }
    }
}

/// What `place` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceOutcome {
    Accepted,
    /// The client id was already placed; nothing changed (FR-013).
    Duplicate(OrderStatus),
    Rejected(RuleViolation),
}

/// What `cancel` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelOutcome {
    Cancelled,
    /// Already filled, cancelled, or rejected.
    AlreadyTerminal(OrderStatus),
    NotFound,
}

/// Scripted venue rejections for tests; empty in production (research E12).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultPlan {
    reject: Vec<(OrderPurpose, u32)>,
}

impl FaultPlan {
    pub fn none() -> Self {
        Self::default()
    }

    /// Reject the next `times` placements with `purpose`.
    pub fn reject(mut self, purpose: OrderPurpose, times: u32) -> Self {
        self.reject.push((purpose, times));
        self
    }

    fn take(&mut self, purpose: OrderPurpose) -> bool {
        for (p, remaining) in &mut self.reject {
            if *p == purpose && *remaining > 0 {
                *remaining -= 1;
                return true;
            }
        }
        false
    }
}

/// Orders by client id.
#[derive(Debug, Clone, Default)]
pub struct PaperVenue {
    orders: BTreeMap<ClientOrderId, Order>,
    faults: FaultPlan,
}

impl PaperVenue {
    pub fn new(faults: FaultPlan) -> Self {
        Self {
            orders: BTreeMap::new(),
            faults,
        }
    }

    /// Places an order, idempotently on its client id: a second call returns
    /// `Duplicate(status)` and changes nothing. A rejected order is kept (status `rejected`) so a
    /// retry of the same id is a duplicate, never a second attempt.
    pub fn place(
        &mut self,
        mut order: Order,
        rules: &TradingRules,
        at: OffsetDateTime,
    ) -> PlaceOutcome {
        if let Some(existing) = self.orders.get(&order.client_id) {
            return PlaceOutcome::Duplicate(existing.status);
        }
        let violation = if self.faults.take(order.purpose) {
            Some(RuleViolation::Fault(format!(
                "scripted rejection of a {} order",
                order.purpose.as_str()
            )))
        } else {
            check_rules(&order, rules)
        };
        let outcome = match violation {
            Some(violation) => {
                let _ = order.transition(OrderStatus::Rejected, at);
                PlaceOutcome::Rejected(violation)
            }
            None => {
                let _ = order.transition(OrderStatus::Open, at);
                PlaceOutcome::Accepted
            }
        };
        self.orders.insert(order.client_id.clone(), order);
        outcome
    }

    pub fn cancel(&mut self, client_id: &ClientOrderId, at: OffsetDateTime) -> CancelOutcome {
        match self.orders.get_mut(client_id) {
            None => CancelOutcome::NotFound,
            Some(order) if order.status.is_live() => {
                let _ = order.transition(OrderStatus::Cancelled, at);
                CancelOutcome::Cancelled
            }
            Some(order) => CancelOutcome::AlreadyTerminal(order.status),
        }
    }

    pub fn lookup(&self, client_id: &ClientOrderId) -> Option<&Order> {
        self.orders.get(client_id)
    }

    /// The order for in-place bookkeeping (reservation, volume cursor); never changes its status.
    pub fn order_mut(&mut self, client_id: &ClientOrderId) -> Option<&mut Order> {
        self.orders.get_mut(client_id)
    }

    /// Puts back an order known from the trail or the sidecar after a restart, as it was.
    pub fn restore(&mut self, order: Order) {
        self.orders.insert(order.client_id.clone(), order);
    }

    /// Records a fill of `quantity` on a resting order.
    pub fn apply_fill(
        &mut self,
        client_id: &ClientOrderId,
        quantity: Decimal,
        at: OffsetDateTime,
    ) -> Result<&Order, IllegalTransition> {
        let order = self.orders.get_mut(client_id).ok_or(IllegalTransition {
            from: OrderStatus::Unknown,
            to: OrderStatus::Filled,
        })?;
        order.apply_fill(quantity, at)?;
        Ok(order)
    }

    /// Updates the volume-budget cursor of a resting order (FR-008).
    pub fn set_last_seen_volume(
        &mut self,
        client_id: &ClientOrderId,
        cursor: Option<(OffsetDateTime, Decimal)>,
    ) {
        if let Some(order) = self.orders.get_mut(client_id) {
            order.last_seen_volume = cursor;
        }
    }

    /// Orders still resting (open or partially filled), in client-id order.
    pub fn open_orders(&self) -> impl Iterator<Item = &Order> {
        self.orders.values().filter(|o| o.status.is_live())
    }

    pub fn orders(&self) -> impl Iterator<Item = &Order> {
        self.orders.values()
    }
}

fn is_multiple(value: Decimal, increment: Decimal) -> bool {
    increment.is_zero() || (value / increment).fract().is_zero()
}

/// Whether `order` still satisfies `rules`: what a resting order is checked against after the
/// trading rules change (FR-025).
pub fn conforms(order: &Order, rules: &TradingRules) -> bool {
    check_rules(order, rules).is_none()
}

fn check_rules(order: &Order, rules: &TradingRules) -> Option<RuleViolation> {
    if order.quantity < rules.min_order_size {
        return Some(RuleViolation::QuantityBelowMinimum);
    }
    if order.quantity > rules.max_order_size {
        return Some(RuleViolation::QuantityAboveMaximum);
    }
    if !is_multiple(order.quantity, rules.quantity_increment) {
        return Some(RuleViolation::QuantityIncrement);
    }
    let priced = [order.limit_price, order.stop_price];
    if priced
        .into_iter()
        .flatten()
        .any(|p| !is_multiple(p, rules.price_increment))
    {
        return Some(RuleViolation::PriceIncrement);
    }
    let unit_price = match order.kind {
        OrderKind::Limit => order.limit_price,
        OrderKind::StopMarket => order.stop_price,
        OrderKind::Market => None,
    }
    .unwrap_or(order.reference_price);
    if order.quantity * unit_price < rules.min_order_value {
        return Some(RuleViolation::ValueBelowMinimum);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::order::{NewOrder, Origin};
    use super::*;
    use crate::exchange::types::FeeSchedule;
    use crate::exchange::types::FeeSource;
    use time::macros::datetime;
    use uuid::Uuid;

    const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn rules() -> TradingRules {
        TradingRules {
            pair: "BTC/USDT".parse().unwrap(),
            price_increment: dec("0.01"),
            quantity_increment: dec("0.001"),
            min_order_size: dec("0.001"),
            max_order_size: dec("100"),
            min_order_value: dec("10"),
            fees: FeeSchedule {
                maker: dec("0.001"),
                taker: dec("0.001"),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: T0,
        }
    }

    fn order(n: u128, purpose: OrderPurpose, price: &str, quantity: &str) -> Order {
        let (kind, limit, stop) = match purpose {
            OrderPurpose::ProtectiveStop => (OrderKind::StopMarket, None, Some(dec(price))),
            OrderPurpose::Exit | OrderPurpose::ForcedExit => (OrderKind::Market, None, None),
            _ => (OrderKind::Limit, Some(dec(price)), None),
        };
        Order::new(
            NewOrder {
                order_id: Uuid::from_u128(n),
                client_id: ClientOrderId::from_digest_hex(&format!("{n:032x}")),
                purpose,
                kind,
                entry_method: None,
                limit_price: limit,
                bound_price: None,
                stop_price: stop,
                reference_price: dec(price),
                quantity: dec(quantity),
                origin: Origin::SystemRule {
                    rule: "test".into(),
                    entry_order_id: Uuid::from_u128(99),
                },
                oco_group: None,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            T0,
        )
    }

    #[test]
    fn place_accepts_and_the_order_rests_open() {
        let mut venue = PaperVenue::new(FaultPlan::none());
        let o = order(1, OrderPurpose::Entry, "100", "1");
        let id = o.client_id.clone();
        assert_eq!(venue.place(o, &rules(), T0), PlaceOutcome::Accepted);
        assert_eq!(venue.lookup(&id).unwrap().status, OrderStatus::Open);
        assert_eq!(venue.open_orders().count(), 1);
    }

    #[test]
    fn place_is_idempotent_on_client_id() {
        let mut venue = PaperVenue::new(FaultPlan::none());
        let o = order(1, OrderPurpose::Entry, "100", "1");
        let id = o.client_id.clone();
        venue.place(o.clone(), &rules(), T0);
        let after_first = venue.lookup(&id).unwrap().clone();
        let again = venue.place(o, &rules(), T0 + time::Duration::seconds(5));
        assert_eq!(again, PlaceOutcome::Duplicate(OrderStatus::Open));
        assert_eq!(venue.lookup(&id).unwrap(), &after_first);
        assert_eq!(venue.orders().count(), 1);
    }

    #[test]
    fn a_duplicate_of_a_filled_order_reports_its_status_and_changes_nothing() {
        let mut venue = PaperVenue::new(FaultPlan::none());
        let o = order(1, OrderPurpose::Entry, "100", "1");
        let id = o.client_id.clone();
        venue.place(o.clone(), &rules(), T0);
        venue.apply_fill(&id, dec("1"), T0).unwrap();
        assert_eq!(
            venue.place(o, &rules(), T0),
            PlaceOutcome::Duplicate(OrderStatus::Filled)
        );
        assert_eq!(venue.lookup(&id).unwrap().filled_quantity, dec("1"));
    }

    #[test]
    fn cancel_closes_a_live_order_and_reports_terminal_ones() {
        let mut venue = PaperVenue::new(FaultPlan::none());
        let o = order(1, OrderPurpose::ProfitTarget, "110", "1");
        let id = o.client_id.clone();
        venue.place(o, &rules(), T0);
        assert_eq!(venue.cancel(&id, T0), CancelOutcome::Cancelled);
        assert_eq!(venue.lookup(&id).unwrap().status, OrderStatus::Cancelled);
        assert_eq!(
            venue.cancel(&id, T0),
            CancelOutcome::AlreadyTerminal(OrderStatus::Cancelled)
        );
        let unknown = ClientOrderId::from_digest_hex(&"0".repeat(32));
        assert_eq!(venue.cancel(&unknown, T0), CancelOutcome::NotFound);
        assert!(venue.lookup(&unknown).is_none());
        assert_eq!(venue.open_orders().count(), 0);
    }

    #[test]
    fn partial_fills_leave_the_order_resting() {
        let mut venue = PaperVenue::new(FaultPlan::none());
        let o = order(1, OrderPurpose::Entry, "100", "1");
        let id = o.client_id.clone();
        venue.place(o, &rules(), T0);
        let o = venue.apply_fill(&id, dec("0.4"), T0).unwrap();
        assert_eq!(o.status, OrderStatus::PartiallyFilled);
        assert_eq!(venue.open_orders().count(), 1);
        assert!(venue.apply_fill(&id, dec("0.7"), T0).is_err());
    }

    #[test]
    fn rule_violations_reject_and_keep_the_rejected_order() {
        let cases = [
            (
                order(1, OrderPurpose::Entry, "100", "0.0001"),
                RuleViolation::QuantityBelowMinimum,
            ),
            (
                order(2, OrderPurpose::Entry, "100", "101"),
                RuleViolation::QuantityAboveMaximum,
            ),
            (
                order(3, OrderPurpose::Entry, "100", "1.0005"),
                RuleViolation::QuantityIncrement,
            ),
            (
                order(4, OrderPurpose::Entry, "100.005", "1"),
                RuleViolation::PriceIncrement,
            ),
            (
                order(5, OrderPurpose::Entry, "1", "1"),
                RuleViolation::ValueBelowMinimum,
            ),
            (
                order(6, OrderPurpose::ProtectiveStop, "95.001", "1"),
                RuleViolation::PriceIncrement,
            ),
        ];
        for (o, expected) in cases {
            let mut venue = PaperVenue::new(FaultPlan::none());
            let id = o.client_id.clone();
            assert_eq!(
                venue.place(o.clone(), &rules(), T0),
                PlaceOutcome::Rejected(expected)
            );
            assert_eq!(venue.lookup(&id).unwrap().status, OrderStatus::Rejected);
            assert_eq!(venue.open_orders().count(), 0);
            assert_eq!(
                venue.place(o, &rules(), T0),
                PlaceOutcome::Duplicate(OrderStatus::Rejected)
            );
        }
    }

    #[test]
    fn a_fault_plan_forces_scripted_rejections_then_stops() {
        let mut venue = PaperVenue::new(FaultPlan::none().reject(OrderPurpose::ProtectiveStop, 2));
        let stop = |n| order(n, OrderPurpose::ProtectiveStop, "95", "1");
        assert!(matches!(
            venue.place(stop(1), &rules(), T0),
            PlaceOutcome::Rejected(RuleViolation::Fault(_))
        ));
        // A different purpose is unaffected and does not consume the plan.
        assert_eq!(
            venue.place(order(2, OrderPurpose::Entry, "100", "1"), &rules(), T0),
            PlaceOutcome::Accepted
        );
        assert!(matches!(
            venue.place(stop(3), &rules(), T0),
            PlaceOutcome::Rejected(_)
        ));
        assert_eq!(venue.place(stop(4), &rules(), T0), PlaceOutcome::Accepted);
    }

    #[test]
    fn market_orders_are_checked_at_the_reference_price() {
        let mut venue = PaperVenue::new(FaultPlan::none());
        let exit = order(1, OrderPurpose::Exit, "100", "1");
        assert_eq!(venue.place(exit, &rules(), T0), PlaceOutcome::Accepted);
    }
}
