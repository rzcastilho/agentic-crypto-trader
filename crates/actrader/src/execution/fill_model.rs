//! The pure fill model: bounds, limits, stops, and chunking (contracts/execution.md).
//!
//! Every function is arithmetic over `Decimal`; nothing here reads a clock or does I/O. All
//! rounding is a floor, so no price or quantity ever exceeds the bound it was derived from
//! (research E5, NFR-5.3).

use rust_decimal::Decimal;
use time::OffsetDateTime;

use super::order::{FillDraft, FillTrigger, Liquidity, Order, OrderKind, Side};
use crate::exchange::types::{Candle, TradingRules};
use crate::policy::input::OrderMethod;

/// The share of a candle's newly traded volume one resting order may take per evaluation
/// (FR-008, fixed in this version).
pub const VOLUME_SHARE: Decimal = Decimal::from_parts(1, 0, 0, false, 1);

/// One observation of the market, as the fill model sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    Book {
        bid: Decimal,
        ask: Decimal,
        at: OffsetDateTime,
    },
    /// The forming Instance candle; its volume is cumulative.
    Forming {
        candle: Candle,
    },
    Closed {
        candle: Candle,
    },
}

/// `value` rounded down to a multiple of `increment`; unchanged when the increment is not positive.
pub fn floor_to(value: Decimal, increment: Decimal) -> Decimal {
    if increment <= Decimal::ZERO {
        return value;
    }
    (value / increment).floor() * increment
}

/// `value` rounded up to a multiple of `increment`; unchanged when the increment is not positive.
fn ceil_to(value: Decimal, increment: Decimal) -> Decimal {
    if increment <= Decimal::ZERO {
        return value;
    }
    (value / increment).ceil() * increment
}

/// `B = reference × (1 + tolerance)`, rounded down to the price increment (FR-006).
pub fn entry_bound(reference: Decimal, tolerance: Decimal, rules: &TradingRules) -> Decimal {
    floor_to(
        reference * (Decimal::ONE + tolerance),
        rules.price_increment,
    )
}

/// The entry order's limit price: `min(ask, B)` for a `limit` entry, `B` for a `market` entry.
pub fn entry_limit(
    method: OrderMethod,
    ask: Decimal,
    bound: Decimal,
    rules: &TradingRules,
) -> Decimal {
    match method {
        OrderMethod::Limit => floor_to(ask.min(bound), rules.price_increment),
        OrderMethod::Market => bound,
    }
}

/// The price a `market` entry fills at once, `min(ask × (1 + slippage), B)` rounded down, or
/// `None` when the ask is already above `B` and the order has to rest (FR-006).
pub fn immediate_market_entry(
    ask: Decimal,
    bound: Decimal,
    costs: &super::Costs,
    rules: &TradingRules,
) -> Option<Decimal> {
    (ask <= bound).then(|| {
        floor_to(
            (ask * (Decimal::ONE + costs.slippage)).min(bound),
            rules.price_increment,
        )
    })
}

/// The smallest quantity at `price` that satisfies both the minimum size and the minimum value.
fn minimum_quantity(price: Decimal, rules: &TradingRules) -> Decimal {
    let by_value = if price > Decimal::ZERO {
        ceil_to(rules.min_order_value / price, rules.quantity_increment)
    } else {
        Decimal::ZERO
    };
    rules.min_order_size.max(by_value)
}

/// The part of `remaining` one evaluation may fill with `available` base to spend, or `None` to
/// wait for more volume (FR-008): at least the pair minimum, rounded down to the increment, and
/// never leaving a non-zero remainder below the minimum.
pub fn conform_chunk(
    available: Decimal,
    remaining: Decimal,
    price: Decimal,
    rules: &TradingRules,
) -> Option<Decimal> {
    let minimum = minimum_quantity(price, rules);
    let mut chunk = floor_to(available.min(remaining), rules.quantity_increment);
    if remaining - chunk > Decimal::ZERO && remaining - chunk < minimum {
        // The remainder would not be sellable: take it all if the volume allows, else leave a
        // remainder that conforms.
        chunk = if available >= remaining {
            remaining
        } else {
            floor_to(remaining - minimum, rules.quantity_increment)
        };
    }
    (chunk > Decimal::ZERO && chunk >= minimum).then_some(chunk)
}

/// The base volume traded in `candle` since `order`'s previous evaluation: the increase of the
/// candle's cumulative volume, or all of it when the cursor is on an earlier candle (FR-008).
pub fn new_volume(order: &Order, candle: &Candle) -> Decimal {
    match order.last_seen_volume {
        Some((open_time, seen)) if open_time == candle.open_time => {
            (candle.volume - seen).max(Decimal::ZERO)
        }
        _ => candle.volume,
    }
}

/// Where `order`'s volume cursor stands after evaluating `candle`; the caller stores it whether
/// or not a fill came out (unused budget is not carried forward).
pub fn volume_cursor(candle: &Candle) -> (OffsetDateTime, Decimal) {
    (candle.open_time, candle.volume)
}

/// Evaluates a resting limit order (entry buy, target sell) against one observation: a fill only
/// when price trades strictly through the limit, at the limit, at the maker rate, for at most 10 %
/// of the volume traded since the order's previous evaluation.
///
/// A bare book update carries no volume, so it never fills: the candle updates do.
pub fn evaluate_resting(
    order: &Order,
    observation: &Observation,
    rules: &TradingRules,
) -> Option<FillDraft> {
    if order.kind != OrderKind::Limit || !order.status.is_live() {
        return None;
    }
    let limit = order.limit_price?;
    let (candle, trigger) = match observation {
        Observation::Book { .. } => return None,
        Observation::Forming { candle } => (candle, FillTrigger::FormingCandle),
        Observation::Closed { candle } => (candle, FillTrigger::ClosedCandle),
    };
    let through = match order.side {
        Side::Buy => candle.low < limit,
        Side::Sell => candle.high > limit,
    };
    if !through {
        return None;
    }
    let budget = new_volume(order, candle) * VOLUME_SHARE;
    let quantity = conform_chunk(budget, order.remaining(), limit, rules)?;
    Some(FillDraft {
        price: limit,
        quantity,
        liquidity: Liquidity::Maker,
        trigger,
        gap_risk_quote: None,
    })
}

/// Evaluates a resting stop-market sell against one observation (data-model.md §2–§3).
///
/// The stop triggers on a touch: a best bid at or below `S`, or a candle whose low reaches `S`.
/// A price that has already jumped below `S` is a gap and fills at that price with no slippage,
/// recording `(S − price) × quantity` as gap risk; otherwise the fill is `S` less slippage,
/// rounded down. The stop is always a taker and always takes everything that is left.
///
/// `first_after_placement` is true when the candle opened after the stop was placed, so its open
/// is a price the stop could have gapped through; for a candle that began earlier only the low
/// counts, and a book update decides by the bid alone.
pub fn evaluate_stop(
    order: &Order,
    observation: &Observation,
    first_after_placement: bool,
    costs: &super::Costs,
    rules: &TradingRules,
) -> Option<FillDraft> {
    if order.kind != OrderKind::StopMarket || !order.status.is_live() {
        return None;
    }
    let stop = order.stop_price?;
    let quantity = order.remaining();
    if quantity <= Decimal::ZERO {
        return None;
    }
    let (gap_price, touched, trigger) = match observation {
        Observation::Book { bid, .. } => (Some(*bid).filter(|bid| bid < &stop), *bid <= stop, {
            FillTrigger::Book
        }),
        Observation::Forming { candle } | Observation::Closed { candle } => (
            Some(candle.open).filter(|open| first_after_placement && open < &stop),
            candle.low <= stop,
            if matches!(observation, Observation::Closed { .. }) {
                FillTrigger::ClosedCandle
            } else {
                FillTrigger::FormingCandle
            },
        ),
    };
    if !touched {
        return None;
    }
    let (price, gap_risk_quote) = match gap_price {
        Some(price) => {
            let price = floor_to(price, rules.price_increment);
            (price, Some((stop - price) * quantity))
        }
        None => (
            floor_to(
                stop * (Decimal::ONE - costs.slippage),
                rules.price_increment,
            ),
            None,
        ),
    };
    Some(FillDraft {
        price,
        quantity,
        liquidity: Liquidity::Taker,
        trigger,
        gap_risk_quote,
    })
}

/// A sale of `quantity` at once: the bid less slippage, rounded down, at the taker rate.
pub fn market_exit(
    quantity: Decimal,
    bid: Decimal,
    costs: &super::Costs,
    rules: &TradingRules,
) -> FillDraft {
    FillDraft {
        price: floor_to(bid * (Decimal::ONE - costs.slippage), rules.price_increment),
        quantity,
        liquidity: Liquidity::Taker,
        trigger: FillTrigger::Immediate,
        gap_risk_quote: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exchange::types::{FeeSchedule, FeeSource};
    use crate::execution::Costs;
    use crate::execution::client_id::{ClientOrderId, CycleKey};
    use crate::execution::order::OrderStatus;
    use crate::execution::order::{NewOrder, OrderPurpose, Origin};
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
                taker: dec("0.002"),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: T0,
        }
    }

    fn costs() -> Costs {
        Costs {
            maker: dec("0.001"),
            taker: dec("0.002"),
            slippage: dec("0.001"),
        }
    }

    fn candle(low: &str, volume: &str) -> Candle {
        Candle {
            interval: crate::domain::interval::Interval::M5,
            open_time: T0,
            close_time: T0 + time::Duration::minutes(5),
            open: dec("100.5"),
            high: dec("101"),
            low: dec(low),
            close: dec("100.4"),
            volume: dec(volume),
            closed: true,
        }
    }

    fn resting_entry(limit: &str, quantity: &str) -> Order {
        let mut order = Order::new(
            NewOrder {
                order_id: Uuid::from_u128(1),
                client_id: ClientOrderId::derive(
                    "i",
                    CycleKey::Cycle(Uuid::from_u128(1)),
                    "d",
                    OrderPurpose::Entry,
                    0,
                ),
                purpose: OrderPurpose::Entry,
                kind: OrderKind::Limit,
                entry_method: Some(OrderMethod::Limit),
                limit_price: Some(dec(limit)),
                bound_price: Some(dec("100.5")),
                stop_price: None,
                reference_price: dec("100"),
                quantity: dec(quantity),
                origin: Origin::Decision {
                    cycle_id: Uuid::from_u128(1),
                    record_seq: 1,
                    record_hash: None,
                    evaluation_id: None,
                },
                oco_group: None,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            T0,
        );
        order.transition(OrderStatus::Open, T0).unwrap();
        order
    }

    #[test]
    fn the_bound_is_the_reference_plus_tolerance_rounded_down() {
        assert_eq!(
            entry_bound(dec("100"), dec("0.005"), &rules()),
            dec("100.50")
        );
        // 123.45 × 1.005 = 124.06725 → 124.06
        assert_eq!(
            entry_bound(dec("123.45"), dec("0.005"), &rules()),
            dec("124.06")
        );
    }

    #[test]
    fn a_market_entry_fills_at_once_at_the_ask_plus_slippage_floored() {
        let bound = entry_bound(dec("100"), dec("0.005"), &rules());
        // 100.2 × 1.001 = 100.3002 → 100.30
        assert_eq!(
            immediate_market_entry(dec("100.2"), bound, &costs(), &rules()),
            Some(dec("100.30"))
        );
    }

    #[test]
    fn a_market_entry_never_fills_above_the_bound() {
        let bound = entry_bound(dec("100"), dec("0.005"), &rules());
        // 100.5 × 1.001 = 100.6005 would pass B; it is capped at B.
        assert_eq!(
            immediate_market_entry(dec("100.5"), bound, &costs(), &rules()),
            Some(dec("100.50"))
        );
    }

    #[test]
    fn a_market_entry_with_the_ask_above_the_bound_rests_at_the_bound() {
        let bound = entry_bound(dec("100"), dec("0.005"), &rules());
        assert_eq!(
            immediate_market_entry(dec("100.6"), bound, &costs(), &rules()),
            None
        );
        assert_eq!(
            entry_limit(OrderMethod::Market, dec("100.6"), bound, &rules()),
            dec("100.50")
        );
    }

    #[test]
    fn a_limit_entry_rests_at_the_lesser_of_ask_and_bound() {
        let bound = entry_bound(dec("100"), dec("0.005"), &rules());
        assert_eq!(
            entry_limit(OrderMethod::Limit, dec("100.2"), bound, &rules()),
            dec("100.20")
        );
        assert_eq!(
            entry_limit(OrderMethod::Limit, dec("100.9"), bound, &rules()),
            dec("100.50")
        );
        // An ask off the price grid is rounded down, never up.
        assert_eq!(
            entry_limit(OrderMethod::Limit, dec("100.209"), bound, &rules()),
            dec("100.20")
        );
    }

    #[test]
    fn touching_the_limit_exactly_does_not_fill() {
        let order = resting_entry("100.20", "1");
        let book = Observation::Book {
            bid: dec("100.1"),
            ask: dec("100.20"),
            at: T0,
        };
        assert_eq!(evaluate_resting(&order, &book, &rules()), None);
        let touch = Observation::Closed {
            candle: candle("100.20", "10"),
        };
        assert_eq!(evaluate_resting(&order, &touch, &rules()), None);
    }

    #[test]
    fn through_the_limit_fills_at_the_limit_at_the_maker_rate_for_a_tenth_of_the_volume() {
        let order = resting_entry("100.20", "5");
        let through = Observation::Closed {
            candle: candle("100.19", "10"),
        };
        let fill = evaluate_resting(&order, &through, &rules()).expect("through the limit");
        assert_eq!(fill.price, dec("100.20"));
        assert_eq!(fill.quantity, dec("1"));
        assert_eq!(fill.liquidity, Liquidity::Maker);
        assert_eq!(fill.trigger, FillTrigger::ClosedCandle);
        assert_eq!(fill.gap_risk_quote, None);
    }

    #[test]
    fn a_small_order_fills_in_full_and_a_large_one_only_up_to_the_budget() {
        let through = Observation::Forming {
            candle: candle("100.0", "100"),
        };
        let small = resting_entry("100.20", "0.5");
        assert_eq!(
            evaluate_resting(&small, &through, &rules())
                .unwrap()
                .quantity,
            dec("0.5")
        );
        let large = resting_entry("100.20", "50");
        assert_eq!(
            evaluate_resting(&large, &through, &rules())
                .unwrap()
                .quantity,
            dec("10")
        );
    }

    #[test]
    fn only_volume_since_the_previous_evaluation_counts() {
        let mut order = resting_entry("100.20", "5");
        order.last_seen_volume = Some((T0, dec("8")));
        let through = Observation::Forming {
            candle: candle("100.0", "20"),
        };
        // (20 − 8) × 10 % = 1.2
        assert_eq!(
            evaluate_resting(&order, &through, &rules())
                .unwrap()
                .quantity,
            dec("1.2")
        );
        // The cursor on an earlier candle: the new candle's volume all counts.
        order.last_seen_volume = Some((T0 - time::Duration::minutes(5), dec("999")));
        assert_eq!(
            evaluate_resting(&order, &through, &rules())
                .unwrap()
                .quantity,
            dec("2")
        );
    }

    #[test]
    fn a_chunk_below_the_pair_minimum_waits_for_more_volume() {
        let order = resting_entry("100.20", "5");
        // 0.05 base × 10 % = 0.005 — a minimum of 0.001 is met by size, but 0.005 × 100.20 =
        // 0.501 is below the 10 minimum value.
        let through = Observation::Closed {
            candle: candle("100.0", "0.05"),
        };
        assert_eq!(evaluate_resting(&order, &through, &rules()), None);
        assert_eq!(
            conform_chunk(dec("0.0005"), dec("5"), dec("100.20"), &rules()),
            None
        );
    }

    #[test]
    fn a_chunk_never_leaves_a_remainder_below_the_minimum() {
        let r = rules();
        // Minimum at 100.20: max(0.001, ceil(10 / 100.20 = 0.0998…, 0.001)) = 0.100.
        // Remaining 1.05, budget 1.0 → remainder 0.05 is too small: reduce to leave 0.100.
        assert_eq!(
            conform_chunk(dec("1.0"), dec("1.05"), dec("100.20"), &r),
            Some(dec("0.950"))
        );
        // Budget covers everything: take the whole remainder.
        assert_eq!(
            conform_chunk(dec("1.2"), dec("1.05"), dec("100.20"), &r),
            Some(dec("1.05"))
        );
        // A remainder that conforms is left alone.
        assert_eq!(
            conform_chunk(dec("1.0"), dec("2.0"), dec("100.20"), &r),
            Some(dec("1.0"))
        );
        // No conforming split exists: wait.
        assert_eq!(
            conform_chunk(dec("0.12"), dec("0.15"), dec("100.20"), &r),
            None
        );
    }

    fn resting_stop(stop: &str, quantity: &str) -> Order {
        let mut order = Order::new(
            NewOrder {
                order_id: Uuid::from_u128(2),
                client_id: ClientOrderId::derive(
                    "i",
                    CycleKey::System,
                    "p",
                    OrderPurpose::ProtectiveStop,
                    0,
                ),
                purpose: OrderPurpose::ProtectiveStop,
                kind: OrderKind::StopMarket,
                entry_method: None,
                limit_price: None,
                bound_price: None,
                stop_price: Some(dec(stop)),
                reference_price: dec(stop),
                quantity: dec(quantity),
                origin: Origin::SystemRule {
                    rule: "place_protection".to_owned(),
                    entry_order_id: Uuid::from_u128(1),
                },
                oco_group: None,
                window_ends_at: None,
                reservation: Decimal::ZERO,
            },
            T0,
        );
        order.transition(OrderStatus::Open, T0).unwrap();
        order
    }

    fn range(open: &str, high: &str, low: &str, closed: bool) -> Candle {
        Candle {
            open: dec(open),
            high: dec(high),
            low: dec(low),
            closed,
            ..candle(low, "10")
        }
    }

    #[test]
    fn a_stop_gapped_through_fills_at_the_open_with_the_gap_as_risk_and_no_slippage() {
        let order = resting_stop("95", "2");
        let gap = Observation::Closed {
            candle: range("93", "94", "92", true),
        };
        let fill = evaluate_stop(&order, &gap, true, &costs(), &rules()).expect("gap");
        assert_eq!(fill.price, dec("93"));
        assert_eq!(fill.quantity, dec("2"));
        assert_eq!(fill.liquidity, Liquidity::Taker);
        // (95 − 93) × 2
        assert_eq!(fill.gap_risk_quote, Some(dec("4")));
        assert_eq!(fill.trigger, FillTrigger::ClosedCandle);
    }

    #[test]
    fn a_stop_touched_by_the_bid_fills_at_the_stop_less_slippage_floored() {
        let order = resting_stop("95", "2");
        let touch = Observation::Book {
            bid: dec("95"),
            ask: dec("95.1"),
            at: T0,
        };
        let fill = evaluate_stop(&order, &touch, false, &costs(), &rules()).expect("touch");
        // 95 × 0.999 = 94.905 → 94.90
        assert_eq!(fill.price, dec("94.90"));
        assert_eq!(fill.liquidity, Liquidity::Taker);
        assert_eq!(fill.gap_risk_quote, None);
        assert_eq!(fill.trigger, FillTrigger::Book);
    }

    #[test]
    fn a_bid_already_below_the_stop_is_a_gap_at_that_bid() {
        let order = resting_stop("95", "2");
        let below = Observation::Book {
            bid: dec("94.2"),
            ask: dec("94.3"),
            at: T0,
        };
        let fill = evaluate_stop(&order, &below, false, &costs(), &rules()).expect("gap");
        assert_eq!(fill.price, dec("94.20"));
        assert_eq!(fill.gap_risk_quote, Some(dec("1.6")));
    }

    #[test]
    fn a_candle_that_reaches_the_stop_without_gapping_fills_at_the_stop_less_slippage() {
        let order = resting_stop("95", "2");
        let reach = Observation::Closed {
            candle: range("100", "101", "95", true),
        };
        let fill = evaluate_stop(&order, &reach, true, &costs(), &rules()).expect("reach");
        assert_eq!(fill.price, dec("94.90"));
        assert_eq!(fill.gap_risk_quote, None);
        // Above the stop: nothing.
        let above = Observation::Closed {
            candle: range("100", "101", "95.01", true),
        };
        assert_eq!(
            evaluate_stop(&order, &above, true, &costs(), &rules()),
            None
        );
    }

    #[test]
    fn a_candle_that_opened_before_the_stop_existed_cannot_gap() {
        let order = resting_stop("95", "2");
        let early = Observation::Forming {
            candle: range("94", "101", "94", false),
        };
        let fill = evaluate_stop(&order, &early, false, &costs(), &rules()).expect("range");
        assert_eq!(fill.price, dec("94.90"));
        assert_eq!(fill.gap_risk_quote, None);
        assert_eq!(fill.trigger, FillTrigger::FormingCandle);
    }

    #[test]
    fn a_candle_through_both_stop_and_target_fills_the_stop_and_the_target_would_too() {
        // S 95, T 110, low 94, high 111: the model fills each on its own; the monitor takes the
        // stop first and cancels the target.
        let stop = resting_stop("95", "2");
        let both = Observation::Closed {
            candle: range("100", "111", "94", true),
        };
        assert!(evaluate_stop(&stop, &both, true, &costs(), &rules()).is_some());
        let mut target = resting_entry("110", "2");
        target.side = Side::Sell;
        target.purpose = OrderPurpose::ProfitTarget;
        assert!(evaluate_resting(&target, &both, &rules()).is_some());
    }

    #[test]
    fn a_market_exit_sells_at_the_bid_less_slippage_floored_as_taker() {
        let fill = market_exit(dec("1.5"), dec("100.1"), &costs(), &rules());
        // 100.1 × 0.999 = 99.9999 → 99.99
        assert_eq!(fill.price, dec("99.99"));
        assert_eq!(fill.quantity, dec("1.5"));
        assert_eq!(fill.liquidity, Liquidity::Taker);
        assert_eq!(fill.trigger, FillTrigger::Immediate);
        assert_eq!(fill.gap_risk_quote, None);
    }

    #[test]
    fn a_stop_that_is_done_or_not_a_stop_is_not_evaluated() {
        let mut order = resting_stop("95", "2");
        let touch = Observation::Book {
            bid: dec("90"),
            ask: dec("91"),
            at: T0,
        };
        assert_eq!(
            evaluate_stop(&resting_entry("100", "1"), &touch, true, &costs(), &rules()),
            None
        );
        order.transition(OrderStatus::Cancelled, T0).unwrap();
        assert_eq!(
            evaluate_stop(&order, &touch, true, &costs(), &rules()),
            None
        );
    }

    #[test]
    fn rounding_is_always_down() {
        assert_eq!(floor_to(dec("1.2349"), dec("0.001")), dec("1.234"));
        assert_eq!(floor_to(dec("5"), dec("0")), dec("5"));
    }
}
