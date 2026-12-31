//! The impure side of policy inputs (feature 005, research P4): reads what the market side holds
//! at a candle close and hands the Policy Engine plain values. The engine itself stays pure.

use std::time::Duration;

use rust_decimal::Decimal;
use serde_json::Value;
use time::OffsetDateTime;

use crate::domain::interval::Interval;
use crate::market::driver::CandleClose;
use crate::market::snapshot::{MarketView, StaleReasonView};
use crate::policy::figures::{self, Bar};
use crate::policy::input::{ExchangeRules, HealthInputs};

/// The closed candles of `interval` shown at this close, oldest first. Anything unreadable ends
/// the list, so a reading never rests on a guessed candle.
fn bars(close: &CandleClose, interval: Interval) -> Vec<Bar> {
    let Some(series) = close.candles.get(&interval) else {
        return Vec::new();
    };
    let field = |candle: &Value, name: &str| -> Option<Decimal> {
        candle.get(name)?.as_str()?.parse().ok()
    };
    series
        .candles
        .iter()
        .map_while(|candle| {
            Some(Bar {
                high: field(candle, "high")?,
                low: field(candle, "low")?,
                close: field(candle, "close")?,
                volume: field(candle, "volume")?,
            })
        })
        .collect()
}

/// The close of the latest closed candle of `interval` shown at this close: the mark the risk
/// state values an open position at. `None` when the series is absent or unreadable.
pub fn last_close(close: &CandleClose, interval: Interval) -> Option<Decimal> {
    bars(close, interval).last().map(|bar| bar.close)
}

/// Whether the record store can take a decision: the audit writer has not halted the runner
/// (`CycleRunner::is_halted`) and the last append did not fail (`TrailWriter::is_failed`).
pub fn records_writable(audit_halted: bool, last_append_failed: bool) -> bool {
    !audit_halted && !last_append_failed
}

/// Every health reading the rules use, each `None` when its source is absent.
///
/// `now` is the cycle time and `records_writable` says whether the record writer is healthy.
pub fn collect(
    close: &CandleClose,
    interval: Interval,
    now: OffsetDateTime,
    records_writable: bool,
) -> HealthInputs {
    let view = &close.view;
    let bars = bars(close, interval);
    let book = view.book.as_ref();
    HealthInputs {
        best_bid: book.map(|b| b.bid),
        best_ask: book.map(|b| b.ask),
        spread: book.map(|b| b.spread),
        book_age: view
            .last_received
            .bid_ask
            .map(|at| Duration::try_from(now - at).unwrap_or(Duration::ZERO)),
        candle_missed: Some(view.stale.reasons.contains(&StaleReasonView::CandleMissed)),
        clock_offset_ms: view.clock.offset_ms,
        pair_trading: Some(
            !view
                .stale
                .reasons
                .contains(&StaleReasonView::PairNotTrading),
        ),
        atr14: view
            .indicators
            .get(&interval)
            .and_then(|set| set.atr14.value()),
        latest_true_range: figures::latest_true_range(&bars),
        atr14_prior: figures::atr14_prior(&bars),
        avg_traded_value_20: figures::avg_traded_value_20(&bars),
        records_writable: Some(records_writable),
    }
}

/// Bring the readings that change between closes up to date from a newer market view: the book,
/// its age, the missed-candle flag, the clock offset and whether the pair trades. The readings
/// derived from the closed candles are left as they were at the close.
pub fn refresh_health(health: &mut HealthInputs, view: &MarketView, now: OffsetDateTime) {
    let book = view.book.as_ref();
    health.best_bid = book.map(|b| b.bid);
    health.best_ask = book.map(|b| b.ask);
    health.spread = book.map(|b| b.spread);
    health.book_age = view
        .last_received
        .bid_ask
        .map(|at| Duration::try_from(now - at).unwrap_or(Duration::ZERO));
    health.candle_missed = Some(view.stale.reasons.contains(&StaleReasonView::CandleMissed));
    health.clock_offset_ms = view.clock.offset_ms;
    health.pair_trading = Some(
        !view
            .stale
            .reasons
            .contains(&StaleReasonView::PairNotTrading),
    );
}

/// The subset of the exchange's trading rules the engine reads, from the market view.
pub fn exchange_rules(close: &CandleClose) -> ExchangeRules {
    exchange_rules_of(&close.view)
}

/// [`exchange_rules`] from a market view alone.
pub fn exchange_rules_of(view: &MarketView) -> ExchangeRules {
    let rules = &view.rules;
    ExchangeRules {
        min_quantity: rules.min_order_size,
        quantity_increment: rules.quantity_increment,
        min_order_value: rules.min_order_value,
        taker_fee: rules.fees.taker,
    }
}
