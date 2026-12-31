//! Pure confirmation texts and estimates built from `ConfirmFigures` (data-model.md §8).
//!
//! Every control restates its effect with the Instance's own current figures before it does
//! anything (FR-9.16). The figures come from the Instance's records and the system's own
//! arithmetic, never from an agent. Estimates are labelled "estimate"; with no best bid they read
//! "estimate unavailable — no current price" rather than a made-up number. Money is `Decimal`
//! throughout. Every text is plain text, never markup (009 FR-013).

use rust_decimal::Decimal;
use uuid::Uuid;

use super::request::PeakFlag;

/// What an estimate line says when there is no best bid (spec: "never fabricate").
pub const NO_ESTIMATE: &str = "estimate unavailable — no current price";

/// Added to every confirmation shown on a stale or disconnected page.
pub const STALE_NOTE: &str = "The figures shown may be out of date; your choice is applied using the Instance's current figures.";

/// Decimal places shown for a money figure; the arithmetic itself is never rounded.
const SHOWN_DP: u32 = 8;

/// What an open order is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderRole {
    Entry,
    Stop,
    Target,
}

/// One order that rests on the exchange now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenOrderFigure {
    pub id: Uuid,
    pub role: OrderRole,
    /// Ordered quantity, base asset.
    pub quantity: Decimal,
    /// How much of it is filled, base asset.
    pub filled: Decimal,
    pub price: Option<Decimal>,
}

/// The limits in force. Percent values are in percent (3 means 3 %).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitFigures {
    pub per_trade_risk: Decimal,
    pub daily_loss: Decimal,
    pub drawdown: Decimal,
    pub entries_per_day: u32,
}

/// The Instance's current figures a confirmation needs. The desk builds it from its own records
/// when the Operator opens the confirmation and again when the request is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmFigures {
    /// The Instance's own position, base asset. Zero when flat.
    pub position_qty: Decimal,
    pub base_asset: String,
    pub quote_asset: String,
    pub avg_entry: Option<Decimal>,
    pub stop: Option<Decimal>,
    pub target: Option<Decimal>,
    /// The best bid the Instance holds; `None` gives "estimate unavailable".
    pub best_bid: Option<Decimal>,
    /// The taker fee as a fraction (0.001 is 0.1 %).
    pub taker_fee_rate: Decimal,
    pub open_orders: Vec<OpenOrderFigure>,
    /// The Approval Request that is pending, if any.
    pub pending_approval: Option<Uuid>,
    pub limits: LimitFigures,
    /// The autonomy threshold in quote currency; `None` is unlimited.
    pub autonomy_threshold: Option<Decimal>,
    /// Measured daily loss, in percent.
    pub daily_loss_measured: Decimal,
    /// Measured drawdown from the peak, in percent.
    pub drawdown_measured: Decimal,
    /// The equity peak, quote currency.
    pub peak: Decimal,
    /// Current equity, quote currency.
    pub equity: Decimal,
    /// The page that asks is disconnected or stale.
    pub page_stale: bool,
}

impl ConfirmFigures {
    fn has_position(&self) -> bool {
        self.position_qty > Decimal::ZERO
    }
}

/// `qty × best bid × (1 − taker fee)`; `None` with no best bid.
pub fn estimated_proceeds(figures: &ConfirmFigures) -> Option<Decimal> {
    let bid = figures.best_bid?;
    Some(proceeds(figures.position_qty, bid, figures.taker_fee_rate))
}

/// The proceeds of selling `qty` at `bid` after the taker fee.
pub fn proceeds(qty: Decimal, bid: Decimal, taker_fee_rate: Decimal) -> Decimal {
    qty * bid * (Decimal::ONE - taker_fee_rate)
}

/// What the position cost: `qty × average entry`; `None` without an average entry.
pub fn cost_basis(figures: &ConfirmFigures) -> Option<Decimal> {
    Some(figures.position_qty * figures.avg_entry?)
}

/// Estimated result of selling now: proceeds less cost basis. Negative is a loss. `None` without
/// a best bid or an average entry.
pub fn estimated_result(figures: &ConfirmFigures) -> Option<Decimal> {
    Some(estimated_proceeds(figures)? - cost_basis(figures)?)
}

/// The most the position can lose if stopped at `stop`: `qty × (average entry − stop)`. Negative
/// means the stop is above the entry, a locked-in gain. `None` without an average entry.
pub fn max_loss_at(figures: &ConfirmFigures, stop: Decimal) -> Option<Decimal> {
    Some(figures.position_qty * (figures.avg_entry? - stop))
}

/// A money amount as plain text, rounded for display only.
fn amount(value: Decimal) -> String {
    value.round_dp(SHOWN_DP).normalize().to_string()
}

/// A signed result: `+12.5`, `-3`, `0`.
fn signed(value: Decimal) -> String {
    let shown = value.round_dp(SHOWN_DP).normalize();
    if shown > Decimal::ZERO {
        format!("+{shown}")
    } else {
        shown.to_string()
    }
}

fn percent(value: Decimal) -> String {
    format!("{} %", amount(value))
}

fn price_or_missing(value: Option<Decimal>, what: &str, quote: &str) -> String {
    match value {
        Some(v) => format!("{what} at {} {quote}", amount(v)),
        None => format!("{what} not found at the exchange"),
    }
}

fn finish(mut text: String, figures: &ConfirmFigures) -> String {
    if figures.page_stale {
        text.push(' ');
        text.push_str(STALE_NOTE);
    }
    text
}

/// The sale estimate for the current position: proceeds and result, or `NO_ESTIMATE`.
fn sale_estimate(figures: &ConfirmFigures) -> String {
    let quote = &figures.quote_asset;
    let Some(proceeds) = estimated_proceeds(figures) else {
        return format!("{NO_ESTIMATE}; the sale waits for a price.");
    };
    let result = match estimated_result(figures) {
        Some(r) => format!("estimated result {} {quote} after fees", signed(r)),
        None => "estimated result unavailable — no average entry".to_owned(),
    };
    format!(
        "about {} {quote} at the current bid (estimate), {result}.",
        amount(proceeds)
    )
}

fn pending_text(figures: &ConfirmFigures) -> &'static str {
    let entry = figures
        .open_orders
        .iter()
        .any(|o| o.role == OrderRole::Entry);
    match (entry, figures.pending_approval.is_some()) {
        (true, true) => "Cancels the pending entry order and Approval Request, stops all cycles.",
        (true, false) => "Cancels the pending entry order, stops all cycles.",
        (false, true) => "Cancels the pending Approval Request, stops all cycles.",
        (false, false) => "Stops all cycles; no entry order or Approval Request is pending.",
    }
}

/// The kill confirmation, for the choice the Operator made.
pub fn kill_text(figures: &ConfirmFigures, flatten: bool) -> String {
    let base = &figures.base_asset;
    let qty = amount(figures.position_qty);
    let lead = pending_text(figures);
    let text = if !figures.has_position() {
        format!("{lead} No position is open; the Instance will only be stopped from trading.")
    } else if flatten {
        format!(
            "{lead} Sells {qty} {base} at market now, {} It cancels the stop and target; the Instance ends with no position. Any remainder below the minimum order size is kept as residual and shown.",
            sale_estimate(figures)
        )
    } else {
        format!(
            "{lead} Your position of {qty} {base} stays open; its {} and {} stay in place. No new entries until you resume.",
            price_or_missing(figures.stop, "stop", &figures.quote_asset),
            price_or_missing(figures.target, "target", &figures.quote_asset)
        )
    };
    finish(text, figures)
}

/// The confirmation for resuming a Killed Instance (restates position, orders and limits).
pub fn resume_killed_text(figures: &ConfirmFigures) -> String {
    let quote = &figures.quote_asset;
    let position = if figures.has_position() {
        let entry = match figures.avg_entry {
            Some(p) => format!("average entry {} {quote}", amount(p)),
            None => "average entry unknown".to_owned(),
        };
        let unrealised = match estimated_result(figures) {
            Some(r) => format!("unrealised result {} {quote} (estimate)", signed(r)),
            None => format!("unrealised result: {NO_ESTIMATE}"),
        };
        format!(
            "Position: {} {}, {entry}, {}, {}, {unrealised}.",
            amount(figures.position_qty),
            figures.base_asset,
            price_or_missing(figures.stop, "stop", quote),
            price_or_missing(figures.target, "target", quote),
        )
    } else {
        "No position is open.".to_owned()
    };
    let orders = if figures.open_orders.is_empty() {
        "No orders are open.".to_owned()
    } else {
        format!("Open orders: {}.", orders_list(figures))
    };
    let threshold = threshold_text(figures);
    let l = &figures.limits;
    let text = format!(
        "{position} {orders} Limits in force: risk per trade {}, daily loss {}, drawdown {}, {} entries per day, {threshold}. Resuming places no order and does not recover any order the kill cancelled; cycles restart at the next candle close.",
        percent(l.per_trade_risk),
        percent(l.daily_loss),
        percent(l.drawdown),
        l.entries_per_day,
    );
    finish(text, figures)
}

fn threshold_text(figures: &ConfirmFigures) -> String {
    match figures.autonomy_threshold {
        Some(t) => format!("autonomy threshold {} {}", amount(t), figures.quote_asset),
        None => "autonomy threshold unlimited".to_owned(),
    }
}

fn orders_list(figures: &ConfirmFigures) -> String {
    figures
        .open_orders
        .iter()
        .map(|o| {
            let role = match o.role {
                OrderRole::Entry => "entry",
                OrderRole::Stop => "stop",
                OrderRole::Target => "target",
            };
            format!(
                "{role} {} of {} {} filled",
                amount(o.filled),
                amount(o.quantity),
                figures.base_asset
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The confirmation for resuming from a drawdown halt with the Operator's explicit peak choice.
pub fn resume_drawdown_text(figures: &ConfirmFigures, peak: PeakFlag) -> String {
    let quote = &figures.quote_asset;
    let l = &figures.limits;
    let state = format!(
        "Drawdown is {} against the {} limit; the peak is {} {quote} and equity is {} {quote}.",
        percent(figures.drawdown_measured),
        percent(l.drawdown),
        amount(figures.peak),
        amount(figures.equity),
    );
    let choice = match peak {
        PeakFlag::ResetPeak => format!(
            "The peak becomes the current equity, {} {quote}; drawdown is then zero and the earlier losses no longer count toward the drawdown limit.",
            amount(figures.equity)
        ),
        PeakFlag::KeepPeak => format!(
            "The peak stays at {} {quote}; the halt can trip again only through a new loss.",
            amount(figures.peak)
        ),
    };
    finish(
        format!(
            "{state} {choice} Resuming places no order; the daily-loss halt, if active, stays until the daily reset."
        ),
        figures,
    )
}

/// The close-at-market confirmation.
pub fn close_text(figures: &ConfirmFigures) -> String {
    let text = if figures.has_position() {
        format!(
            "Sells {} {} at market now, {} The stop and target are cancelled.",
            amount(figures.position_qty),
            figures.base_asset,
            sale_estimate(figures)
        )
    } else {
        "No position is open; there is nothing to sell.".to_owned()
    };
    finish(text, figures)
}

/// The cancel-pending-entry confirmation for `order_id`.
pub fn cancel_entry_text(figures: &ConfirmFigures, order_id: Uuid) -> String {
    let text = match figures.open_orders.iter().find(|o| o.id == order_id) {
        Some(o) => {
            let price = match o.price {
                Some(p) => format!(" at {} {}", amount(p), figures.quote_asset),
                None => String::new(),
            };
            format!(
                "Cancels entry order {order_id}: {} of {} {}{price} is filled. A filled part stays open and protected by a stop.",
                amount(o.filled),
                amount(o.quantity),
                figures.base_asset
            )
        }
        None => format!(
            "Cancels entry order {order_id}. A filled part, if any, stays open and protected by a stop."
        ),
    };
    finish(text, figures)
}

/// The tighten-stop confirmation: old stop, new stop and the new maximum loss at that stop. A
/// stop above the average entry gives a negative loss, which is said as a locked-in gain.
pub fn tighten_stop_text(figures: &ConfirmFigures, new_stop: Decimal) -> String {
    let quote = &figures.quote_asset;
    let old = match figures.stop {
        Some(s) => format!("{} {quote}", amount(s)),
        None => "none found".to_owned(),
    };
    let loss = match max_loss_at(figures, new_stop) {
        Some(l) if l < Decimal::ZERO => format!(
            "At the new stop the position locks in a gain of at least {} {quote}.",
            amount(-l)
        ),
        Some(l) if l.is_zero() => {
            format!("At the new stop the position breaks even: the maximum loss is 0 {quote}.")
        }
        Some(l) => format!(
            "The new maximum loss at that stop is {} {quote}.",
            amount(l)
        ),
        None => "The new maximum loss is unavailable — no average entry.".to_owned(),
    };
    finish(
        format!(
            "Moves the stop from {old} to {} {quote}. {loss}",
            amount(new_stop)
        ),
        figures,
    )
}

/// The request-a-cycle confirmation.
pub fn request_cycle_text(figures: &ConfirmFigures) -> String {
    finish(
        format!(
            "One decision cycle starts now. It may use the AI provider and count toward costs, and it may propose an entry, which the autonomy threshold ({}) then governs.",
            threshold_text(figures).trim_start_matches("autonomy threshold ")
        ),
        figures,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn figures() -> ConfirmFigures {
        ConfirmFigures {
            position_qty: dec("0.5"),
            base_asset: "BTC".to_owned(),
            quote_asset: "USDT".to_owned(),
            avg_entry: Some(dec("100")),
            stop: Some(dec("90")),
            target: Some(dec("120")),
            best_bid: Some(dec("110")),
            taker_fee_rate: dec("0.001"),
            open_orders: Vec::new(),
            pending_approval: None,
            limits: LimitFigures {
                per_trade_risk: dec("1"),
                daily_loss: dec("3"),
                drawdown: dec("8"),
                entries_per_day: 4,
            },
            autonomy_threshold: Some(dec("50")),
            daily_loss_measured: dec("0.5"),
            drawdown_measured: dec("9.2"),
            peak: dec("1000"),
            equity: dec("908"),
            page_stale: false,
        }
    }

    fn entry_order(filled: &str) -> OpenOrderFigure {
        OpenOrderFigure {
            id: Uuid::now_v7(),
            role: OrderRole::Entry,
            quantity: dec("1"),
            filled: dec(filled),
            price: Some(dec("99.5")),
        }
    }

    #[test]
    fn proceeds_are_qty_times_bid_less_the_taker_fee() {
        // 0.5 × 110 × 0.999 = 54.945
        assert_eq!(estimated_proceeds(&figures()), Some(dec("54.945")));
    }

    #[test]
    fn result_is_proceeds_less_the_cost_basis() {
        // 54.945 − 0.5 × 100
        assert_eq!(estimated_result(&figures()), Some(dec("4.945")));
        let loss = ConfirmFigures {
            best_bid: Some(dec("90")),
            ..figures()
        };
        // 44.955 − 50
        assert_eq!(estimated_result(&loss), Some(dec("-5.045")));
    }

    #[test]
    fn no_bid_means_no_estimate() {
        let f = ConfirmFigures {
            best_bid: None,
            ..figures()
        };
        assert_eq!(estimated_proceeds(&f), None);
        assert_eq!(estimated_result(&f), None);
        assert!(kill_text(&f, true).contains(NO_ESTIMATE));
        assert!(close_text(&f).contains(NO_ESTIMATE));
    }

    #[test]
    fn max_loss_is_qty_times_the_distance_from_entry() {
        assert_eq!(max_loss_at(&figures(), dec("90")), Some(dec("5")));
        assert_eq!(max_loss_at(&figures(), dec("100")), Some(Decimal::ZERO));
        assert_eq!(max_loss_at(&figures(), dec("104")), Some(dec("-2")));
    }

    #[test]
    fn kill_keep_restates_position_stop_and_target() {
        let f = ConfirmFigures {
            pending_approval: Some(Uuid::now_v7()),
            open_orders: vec![entry_order("0")],
            ..figures()
        };
        let t = kill_text(&f, false);
        assert!(t.starts_with(
            "Cancels the pending entry order and Approval Request, stops all cycles."
        ));
        assert!(t.contains("Your position of 0.5 BTC stays open"));
        assert!(t.contains("stop at 90 USDT and target at 120 USDT stay in place"));
        assert!(t.ends_with("No new entries until you resume."));
    }

    #[test]
    fn kill_flatten_states_estimate_and_result() {
        let t = kill_text(&figures(), true);
        assert!(t.contains(
            "Sells 0.5 BTC at market now, about 54.945 USDT at the current bid (estimate)"
        ));
        assert!(t.contains("estimated result +4.945 USDT after fees"));
        assert!(t.contains("It cancels the stop and target"));
        assert!(t.contains("ends with no position"));
    }

    #[test]
    fn kill_with_no_position_says_so() {
        let f = ConfirmFigures {
            position_qty: Decimal::ZERO,
            ..figures()
        };
        for flatten in [false, true] {
            assert!(
                kill_text(&f, flatten).contains(
                    "No position is open; the Instance will only be stopped from trading."
                )
            );
        }
    }

    #[test]
    fn kill_keep_names_a_missing_stop() {
        let f = ConfirmFigures {
            stop: None,
            ..figures()
        };
        assert!(kill_text(&f, false).contains("stop not found at the exchange"));
    }

    #[test]
    fn stale_page_adds_the_note_to_every_text() {
        let f = ConfirmFigures {
            page_stale: true,
            ..figures()
        };
        let id = Uuid::now_v7();
        for t in [
            kill_text(&f, true),
            kill_text(&f, false),
            resume_killed_text(&f),
            resume_drawdown_text(&f, PeakFlag::KeepPeak),
            close_text(&f),
            cancel_entry_text(&f, id),
            tighten_stop_text(&f, dec("95")),
            request_cycle_text(&f),
        ] {
            assert!(t.ends_with(STALE_NOTE), "{t}");
        }
        assert!(!close_text(&figures()).contains("out of date"));
    }

    #[test]
    fn close_states_quantity_proceeds_result_and_cancelled_orders() {
        let t = close_text(&figures());
        assert!(t.starts_with("Sells 0.5 BTC at market now"));
        assert!(t.contains("54.945 USDT"));
        assert!(t.contains("+4.945 USDT"));
        assert!(t.ends_with("The stop and target are cancelled."));
    }

    #[test]
    fn negative_result_is_shown_with_a_minus_sign() {
        let f = ConfirmFigures {
            best_bid: Some(dec("90")),
            ..figures()
        };
        assert!(close_text(&f).contains("estimated result -5.045 USDT after fees"));
    }

    #[test]
    fn cancel_entry_says_how_much_is_filled_and_that_it_stays_protected() {
        let order = entry_order("0.25");
        let id = order.id;
        let f = ConfirmFigures {
            open_orders: vec![order],
            ..figures()
        };
        let t = cancel_entry_text(&f, id);
        assert!(t.contains("0.25 of 1 BTC at 99.5 USDT is filled"));
        assert!(t.contains("stays open and protected"));
    }

    #[test]
    fn tighten_stop_states_old_new_and_max_loss() {
        let t = tighten_stop_text(&figures(), dec("96"));
        assert!(t.contains("from 90 USDT to 96 USDT"));
        assert!(t.contains("The new maximum loss at that stop is 2 USDT."));
    }

    #[test]
    fn tighten_stop_above_entry_says_locked_in_gain() {
        let t = tighten_stop_text(&figures(), dec("104"));
        assert!(t.contains("locks in a gain of at least 2 USDT"));
        assert!(!t.contains("maximum loss at that stop is -"));
        let even = tighten_stop_text(&figures(), dec("100"));
        assert!(even.contains("breaks even"));
    }

    #[test]
    fn resume_killed_restates_position_orders_and_limits() {
        let f = ConfirmFigures {
            open_orders: vec![entry_order("0")],
            ..figures()
        };
        let t = resume_killed_text(&f);
        assert!(t.contains(
            "Position: 0.5 BTC, average entry 100 USDT, stop at 90 USDT, target at 120 USDT"
        ));
        assert!(t.contains("unrealised result +4.945 USDT (estimate)"));
        assert!(t.contains("Open orders: entry 0 of 1 BTC filled."));
        assert!(t.contains("risk per trade 1 %, daily loss 3 %, drawdown 8 %, 4 entries per day, autonomy threshold 50 USDT"));
        assert!(t.contains("Resuming places no order and does not recover any order the kill cancelled; cycles restart at the next candle close."));
    }

    #[test]
    fn resume_killed_with_an_unlimited_threshold_and_no_stop() {
        let f = ConfirmFigures {
            autonomy_threshold: None,
            stop: None,
            ..figures()
        };
        let t = resume_killed_text(&f);
        assert!(t.contains("autonomy threshold unlimited"));
        assert!(t.contains("stop not found at the exchange"));
    }

    #[test]
    fn resume_drawdown_texts_differ_by_peak_choice() {
        let reset = resume_drawdown_text(&figures(), PeakFlag::ResetPeak);
        assert!(reset.contains("Drawdown is 9.2 % against the 8 % limit"));
        assert!(reset.contains("earlier losses no longer count toward the drawdown limit"));
        let keep = resume_drawdown_text(&figures(), PeakFlag::KeepPeak);
        assert!(keep.contains("The peak stays at 1000 USDT"));
        assert!(!keep.contains("no longer count"));
    }

    #[test]
    fn request_cycle_mentions_ai_costs_and_the_threshold() {
        let t = request_cycle_text(&figures());
        assert!(t.contains("AI provider"));
        assert!(t.contains("count toward costs"));
        assert!(t.contains("autonomy threshold (50 USDT)"));
        let unlimited = ConfirmFigures {
            autonomy_threshold: None,
            ..figures()
        };
        assert!(request_cycle_text(&unlimited).contains("(unlimited)"));
    }

    #[test]
    fn texts_carry_no_markup() {
        let f = ConfirmFigures {
            pending_approval: Some(Uuid::now_v7()),
            open_orders: vec![entry_order("0.1")],
            ..figures()
        };
        let id = f.open_orders[0].id;
        for t in [
            kill_text(&f, true),
            kill_text(&f, false),
            resume_killed_text(&f),
            resume_drawdown_text(&f, PeakFlag::ResetPeak),
            close_text(&f),
            cancel_entry_text(&f, id),
            tighten_stop_text(&f, dec("104")),
            request_cycle_text(&f),
        ] {
            assert!(!t.contains(['<', '>', '&', '`', '*']), "{t}");
        }
    }

    fn money() -> impl Strategy<Value = Decimal> {
        (1i64..1_000_000_000, 0u32..=8).prop_map(|(units, scale)| Decimal::new(units, scale))
    }

    fn fee() -> impl Strategy<Value = Decimal> {
        (0i64..=5_000).prop_map(|bp| Decimal::new(bp, 4))
    }

    proptest! {
        /// A higher bid never gives smaller proceeds.
        #[test]
        fn proceeds_are_monotonic_in_the_bid(
            qty in money(), a in money(), b in money(), fee in fee(),
        ) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            prop_assert!(proceeds(qty, lo, fee) <= proceeds(qty, hi, fee));
        }

        /// With no fee the proceeds are exactly qty × bid.
        #[test]
        fn zero_fee_gives_qty_times_bid(qty in money(), bid in money()) {
            prop_assert_eq!(proceeds(qty, bid, Decimal::ZERO), qty * bid);
        }

        /// A fee never raises the proceeds, and a higher fee never raises them either.
        #[test]
        fn fees_only_reduce_proceeds(qty in money(), bid in money(), f1 in fee(), f2 in fee()) {
            let (lo, hi) = if f1 <= f2 { (f1, f2) } else { (f2, f1) };
            prop_assert!(proceeds(qty, bid, hi) <= proceeds(qty, bid, lo));
            prop_assert!(proceeds(qty, bid, lo) <= qty * bid);
        }

        /// The result is proceeds minus qty × average entry, whatever the figures.
        #[test]
        fn result_is_proceeds_minus_cost(
            qty in money(), bid in money(), entry in money(), fee in fee(),
        ) {
            let f = ConfirmFigures {
                position_qty: qty,
                best_bid: Some(bid),
                avg_entry: Some(entry),
                taker_fee_rate: fee,
                ..figures()
            };
            prop_assert_eq!(
                estimated_result(&f),
                Some(proceeds(qty, bid, fee) - qty * entry)
            );
        }

        /// The maximum loss is qty × (entry − stop); it is negative exactly when the stop is
        /// above the entry, and the text then says gain rather than loss.
        #[test]
        fn max_loss_sign_matches_the_text(qty in money(), entry in money(), stop in money()) {
            let f = ConfirmFigures {
                position_qty: qty,
                avg_entry: Some(entry),
                ..figures()
            };
            let loss = max_loss_at(&f, stop).unwrap();
            prop_assert_eq!(loss, qty * (entry - stop));
            prop_assert_eq!(loss < Decimal::ZERO, stop > entry);
            let t = tighten_stop_text(&f, stop);
            if stop > entry {
                prop_assert!(t.contains("locks in a gain"));
            } else {
                prop_assert!(!t.contains("locks in a gain"));
            }
        }
    }
}
