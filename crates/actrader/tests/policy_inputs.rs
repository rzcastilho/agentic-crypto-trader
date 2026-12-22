//! Health inputs of the Policy Engine (feature 005, data-model.md §3): the pure candle helpers at
//! their 14/15 and 19/20 candle boundaries, and the collector's source for every field.
//! Hermetic: `ManualClock`, a market view built by hand, no exchange.

mod common;

use std::time::Duration;

use actrader::audit::policy_inputs::{collect, exchange_rules, records_writable};
use actrader::clock::{Clock, ManualClock};
use actrader::domain::interval::Interval;
use actrader::domain::mode::Exchange;
use actrader::domain::pair::Pair;
use actrader::exchange::types::RawCandle;
use actrader::exchange::{Candle, FeeSchedule, FeeSource, TradingRules};
use actrader::market::agent_view::AgentSeries;
use actrader::market::driver::CandleClose;
use actrader::market::indicators::IndicatorValue;
use actrader::market::snapshot::{
    BollingerView, BookView, IndicatorSetView, MacdView, StaleReasonView,
};
use actrader::market::state::{MarketInput, MarketState, Now};
use actrader::policy::figures::{Bar, atr14_prior, avg_traded_value_20, latest_true_range};
use rust_decimal::Decimal;
use time::Duration as TimeDuration;

use common::policy::{T0, dec};

fn bar(high: &str, low: &str, close: &str, volume: &str) -> Bar {
    Bar {
        high: dec(high),
        low: dec(low),
        close: dec(close),
        volume: dec(volume),
    }
}

/// `count` bars with a true range of 2 around a close of 100.
fn flat(count: usize) -> Vec<Bar> {
    vec![bar("101", "99", "100", "10"); count]
}

#[test]
fn the_prior_atr_needs_fifteen_candles() {
    assert_eq!(atr14_prior(&flat(0)), None);
    assert_eq!(atr14_prior(&flat(14)), None);
    assert_eq!(atr14_prior(&flat(15)), Some(dec("2")));
}

#[test]
fn the_prior_atr_leaves_the_latest_candle_out_and_smooths_the_way_wilder_does() {
    // 14 candles with a true range of 2, a 15th with 16, then the latest: the prior ATR is the
    // 14-candle seed of 2 moved by the 15th: (2·13 + 16) / 14 = 3.
    let mut bars = flat(14);
    bars.push(bar("108", "92", "100", "10"));
    bars.push(bar("130", "90", "120", "10"));
    assert_eq!(atr14_prior(&bars), Some(dec("3")));
    // The latest true range is the gap-widened range of the last candle: 130 − 90 = 40.
    assert_eq!(latest_true_range(&bars), Some(dec("40")));
}

#[test]
fn the_true_range_includes_the_gap_from_the_previous_close() {
    let bars = [bar("101", "99", "100", "1"), bar("112", "110", "111", "1")];
    // High − low is 2, but the high is 12 above the previous close.
    assert_eq!(latest_true_range(&bars), Some(dec("12")));
    assert_eq!(latest_true_range(&[]), None);
    assert_eq!(latest_true_range(&bars[..1]), Some(dec("2")));
}

#[test]
fn the_traded_value_mean_needs_twenty_candles_and_uses_the_last_twenty() {
    assert_eq!(avg_traded_value_20(&flat(19)), None);
    assert_eq!(avg_traded_value_20(&flat(20)), Some(dec("1000")));
    // An older, much larger candle is outside the 20.
    let mut bars = vec![bar("101", "99", "100", "1000")];
    bars.extend(flat(20));
    assert_eq!(avg_traded_value_20(&bars), Some(dec("1000")));
    // volume × close, averaged: ten candles of 10 × 100 and ten of 30 × 100.
    let mut mixed = vec![bar("101", "99", "100", "10"); 10];
    mixed.extend(vec![bar("101", "99", "100", "30"); 10]);
    assert_eq!(avg_traded_value_20(&mixed), Some(dec("2000")));
}

fn pair() -> Pair {
    "BTC/USDT".parse().unwrap()
}

fn rules() -> TradingRules {
    TradingRules {
        pair: pair(),
        price_increment: Decimal::new(1, 2),
        quantity_increment: Decimal::new(1, 5),
        min_order_size: Decimal::new(1, 5),
        max_order_size: Decimal::from(9000),
        min_order_value: Decimal::from(5),
        fees: FeeSchedule {
            maker: Decimal::new(1, 3),
            taker: Decimal::new(2, 3),
            source: FeeSource::ExchangeDefaultTier,
        },
        fetched_at: T0,
    }
}

fn candle(hours: i64) -> Candle {
    let open_time = T0 + TimeDuration::hours(hours - 1);
    let price = Decimal::from(1000 + hours);
    Candle::new(RawCandle {
        interval: Interval::H1,
        open_time,
        close_time: open_time + TimeDuration::hours(1),
        open: price,
        high: price + Decimal::ONE,
        low: price - Decimal::ONE,
        close: price,
        volume: Decimal::from(10),
        closed: true,
    })
    .unwrap()
}

/// A close whose view has everything: a book, a recent bid/ask, an offset, ATR14 3 and `history`
/// candles (true range 2, volume 10, closes 1,000 up by 1 each).
fn full_close(history: i64) -> CandleClose {
    let clock = ManualClock::new(T0);
    let state = MarketState::new(Exchange::Binance, pair(), Interval::H1, rules());
    let mut view = state.view(Now {
        wall: clock.now(),
        mono: clock.monotonic(),
    });
    view.stale.stale = false;
    view.stale.reasons.clear();
    view.book = Some(BookView {
        bid: dec("100.10"),
        ask: dec("100.12"),
        spread: dec("0.0002"),
    });
    view.last_received.bid_ask = Some(T0 - TimeDuration::seconds(3));
    view.clock.offset_ms = Some(-250);
    let none = IndicatorValue::Unavailable;
    view.indicators.insert(
        Interval::H1,
        IndicatorSetView {
            as_of: None,
            sma20: none,
            sma50: none,
            sma200: none,
            ema12: none,
            ema26: none,
            rsi14: none,
            macd: MacdView {
                line: none,
                signal: none,
                histogram: none,
            },
            atr14: IndicatorValue::Available(Decimal::from(3)),
            bollinger: BollingerView {
                middle: none,
                upper: none,
                lower: none,
            },
            avg_volume20: none,
        },
    );
    let candles: Vec<Candle> = (-history..0).map(candle).collect();
    CandleClose {
        close_time: T0,
        view,
        series: state.audit_series(),
        candles: [(Interval::H1, AgentSeries::of(candles.iter()))].into(),
    }
}

#[test]
fn every_field_comes_from_its_source() {
    let health = collect(&full_close(30), Interval::H1, T0, true);
    assert_eq!(health.best_bid, Some(dec("100.10")));
    assert_eq!(health.best_ask, Some(dec("100.12")));
    assert_eq!(health.spread, Some(dec("0.0002")));
    assert_eq!(health.book_age, Some(Duration::from_secs(3)));
    assert_eq!(health.candle_missed, Some(false));
    assert_eq!(health.clock_offset_ms, Some(-250));
    assert_eq!(health.pair_trading, Some(true));
    assert_eq!(health.atr14, Some(Decimal::from(3)));
    assert_eq!(health.latest_true_range, Some(dec("2")));
    assert_eq!(health.atr14_prior, Some(dec("2")));
    // Closes 1,000 − 30 + 10 … 999 over the last 20: 980..=999, mean 989.5, volume 10.
    assert_eq!(health.avg_traded_value_20, Some(dec("9895")));
    assert_eq!(health.records_writable, Some(true));
}

#[test]
fn stale_reasons_and_the_writer_state_are_passed_through() {
    let mut close = full_close(30);
    close.view.stale.reasons = vec![
        StaleReasonView::CandleMissed,
        StaleReasonView::PairNotTrading,
    ];
    let health = collect(&close, Interval::H1, T0, false);
    assert_eq!(health.candle_missed, Some(true));
    assert_eq!(health.pair_trading, Some(false));
    assert_eq!(health.records_writable, Some(false));
}

#[test]
fn a_missing_source_leaves_its_field_none() {
    let mut close = full_close(10);
    close.view.book = None;
    close.view.last_received.bid_ask = None;
    close.view.clock.offset_ms = None;
    close.view.indicators.clear();
    let health = collect(&close, Interval::H1, T0, true);
    assert_eq!(health.best_bid, None);
    assert_eq!(health.best_ask, None);
    assert_eq!(health.spread, None);
    assert_eq!(health.book_age, None);
    assert_eq!(health.clock_offset_ms, None);
    assert_eq!(health.atr14, None);
    // Ten candles: too few for the prior ATR (15) and the traded value (20), enough for one range.
    assert_eq!(health.atr14_prior, None);
    assert_eq!(health.avg_traded_value_20, None);
    assert_eq!(health.latest_true_range, Some(dec("2")));

    let no_candles = CandleClose {
        candles: Default::default(),
        ..full_close(10)
    };
    let health = collect(&no_candles, Interval::H1, T0, true);
    assert_eq!(health.latest_true_range, None);
    assert_eq!(health.atr14_prior, None);
    assert_eq!(health.avg_traded_value_20, None);
}

#[test]
fn the_candle_boundaries_hold_through_the_collector() {
    let at = |count: i64| collect(&full_close(count), Interval::H1, T0, true);
    assert_eq!(at(14).atr14_prior, None);
    assert_eq!(at(15).atr14_prior, Some(dec("2")));
    assert_eq!(at(19).avg_traded_value_20, None);
    assert!(at(20).avg_traded_value_20.is_some());
}

#[test]
fn the_exchange_rules_come_from_the_market_view() {
    let rules = exchange_rules(&full_close(1));
    assert_eq!(rules.min_quantity, dec("0.00001"));
    assert_eq!(rules.quantity_increment, dec("0.00001"));
    assert_eq!(rules.min_order_value, dec("5"));
    assert_eq!(rules.taker_fee, dec("0.002"));
}

#[test]
fn the_records_are_writable_only_when_the_writer_is_running_and_the_last_append_worked() {
    // (audit writer halted, last append failed) → writable
    assert!(records_writable(false, false));
    assert!(!records_writable(true, false), "a halted audit writer");
    assert!(!records_writable(false, true), "the last append failed");
    assert!(!records_writable(true, true));
}

#[test]
fn the_collector_reports_the_record_store_state_it_is_given() {
    let writable = records_writable(false, false);
    assert_eq!(
        collect(&full_close(30), Interval::H1, T0, writable).records_writable,
        Some(true)
    );
    let halted = records_writable(true, false);
    assert_eq!(
        collect(&full_close(30), Interval::H1, T0, halted).records_writable,
        Some(false)
    );
}

#[test]
fn a_pair_that_the_exchange_does_not_list_as_trading_is_not_trading() {
    let clock = ManualClock::new(T0);
    let mut state = MarketState::new(Exchange::Binance, pair(), Interval::H1, rules());
    let now = Now {
        wall: clock.now(),
        mono: clock.monotonic(),
    };
    for (listed_trading, expected) in [(true, true), (false, false)] {
        state.apply(MarketInput::PairStatus(Ok(listed_trading)), now);
        let view = state.view(now);
        let close = CandleClose {
            close_time: T0,
            view,
            ..full_close(30)
        };
        assert_eq!(
            collect(&close, Interval::H1, T0, true).pair_trading,
            Some(expected),
            "listed as trading: {listed_trading}"
        );
    }
}

#[test]
fn health_inputs_hold_no_exchange_specific_types() {
    // Constitution IV: the engine's inputs are plain values, whatever exchange produced them.
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/policy/input.rs"),
    )
    .unwrap();
    let start = source
        .find("pub struct HealthInputs")
        .expect("HealthInputs");
    let body = &source[start..source[start..].find("\n}\n").map(|n| start + n).unwrap()];
    for forbidden in [
        "binance",
        "Binance",
        "Exchange",
        "exchange::",
        "Venue",
        "Listing",
    ] {
        assert!(
            !body.contains(forbidden),
            "HealthInputs mentions `{forbidden}`:\n{body}"
        );
    }
    let imports: String = source
        .lines()
        .filter(|l| l.trim_start().starts_with("use "))
        .collect();
    assert!(
        !imports.contains("exchange"),
        "policy/input.rs imports from the exchange side: {imports}"
    );
}
