//! US2: indicators match the independent exact-rational oracle at 8 dp, are identical on every
//! repeat, and are `unavailable` (never 0) until enough closed candles exist (SC-003, FR-015).

use std::path::PathBuf;
use std::str::FromStr;

use actrader::domain::interval::Interval;
use actrader::exchange::types::{Candle, RawCandle};
use actrader::market::indicators::{IndicatorSet, IndicatorValue};
use rust_decimal::Decimal;
use time::{Duration, OffsetDateTime};

/// Fixture name and the interval its candles use.
const FIXTURES: [(&str, Interval); 4] = [
    ("uptrend", Interval::H1),
    ("choppy", Interval::M15),
    ("flat", Interval::H1),
    ("largeprice", Interval::D1),
];

fn fixture(name: &str, kind: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/indicators")
        .join(format!("{name}.{kind}.csv"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap_or_else(|e| panic!("{text:?}: {e}"))
}

fn load(name: &str, interval: Interval) -> Vec<Candle> {
    let span = Duration::seconds(interval.duration().as_secs() as i64);
    fixture(name, "candles")
        .lines()
        .skip(1)
        .map(|line| {
            let f: Vec<&str> = line.split(',').collect();
            let open_time = OffsetDateTime::from_unix_timestamp(f[0].parse().unwrap()).unwrap();
            Candle::new(RawCandle {
                interval,
                open_time,
                close_time: open_time + span,
                open: dec(f[1]),
                high: dec(f[2]),
                low: dec(f[3]),
                close: dec(f[4]),
                volume: dec(f[5]),
                closed: true,
            })
            .unwrap()
        })
        .collect()
}

/// Values in the oracle's column order after the candle count.
fn columns(set: &IndicatorSet) -> Vec<IndicatorValue> {
    vec![
        set.sma20,
        set.sma50,
        set.sma200,
        set.ema12,
        set.ema26,
        set.rsi14,
        set.macd.line,
        set.macd.signal,
        set.macd.histogram,
        set.atr14,
        set.bollinger.middle,
        set.bollinger.upper,
        set.bollinger.lower,
        set.avg_volume20,
    ]
}

#[test]
fn every_fixture_matches_the_oracle_exactly_at_8_dp() {
    for (name, interval) in FIXTURES {
        let candles = load(name, interval);
        let expected = fixture(name, "expected");
        let mut lines = expected.lines();
        let header: Vec<&str> = lines.next().expect("header").split(',').collect();
        let mut checked = 0;
        for line in lines {
            let cells: Vec<&str> = line.split(',').collect();
            let count: usize = cells[0].parse().unwrap();
            let actual = columns(&IndicatorSet::compute(&candles[..count]));
            for (i, value) in actual.iter().enumerate() {
                assert_eq!(
                    value.to_string(),
                    cells[i + 1],
                    "{name}: {} after {count} candles",
                    header[i + 1]
                );
            }
            checked += 1;
        }
        assert!(checked >= 10, "{name}: only {checked} rows");
    }
}

#[test]
fn a_hundred_repeats_are_identical() {
    for (name, interval) in FIXTURES {
        let candles = load(name, interval);
        let first = IndicatorSet::compute(&candles);
        for _ in 0..100 {
            assert_eq!(IndicatorSet::compute(&candles), first, "{name}");
        }
    }
}

#[test]
fn each_indicator_is_unavailable_below_its_minimum_and_never_zero() {
    // (indicator, minimum closed candles) from data-model.md.
    let minimums: [(usize, usize); 14] = [
        (0, 20),  // sma20
        (1, 50),  // sma50
        (2, 200), // sma200
        (3, 12),  // ema12
        (4, 26),  // ema26
        (5, 15),  // rsi14
        (6, 26),  // macd line
        (7, 34),  // macd signal
        (8, 34),  // macd histogram
        (9, 14),  // atr14
        (10, 20), // bollinger middle
        (11, 20), // upper
        (12, 20), // lower
        (13, 20), // average volume
    ];
    let candles = load("uptrend", Interval::H1);
    for (index, minimum) in minimums {
        let below = columns(&IndicatorSet::compute(&candles[..minimum - 1]));
        assert_eq!(below[index], IndicatorValue::Unavailable, "column {index}");
        let at = columns(&IndicatorSet::compute(&candles[..minimum]));
        assert!(
            matches!(at[index], IndicatorValue::Available(_)),
            "column {index} at {minimum}"
        );
    }
    let none = IndicatorSet::compute(&[]);
    assert!(
        columns(&none)
            .iter()
            .all(|v| *v == IndicatorValue::Unavailable)
    );
    assert_eq!(none.as_of, None);
}

#[test]
fn a_forming_candle_never_enters_an_indicator() {
    let mut candles = load("uptrend", Interval::H1);
    let closed_only = IndicatorSet::compute(&candles);
    let last = candles.last().unwrap().clone();
    let open_time = last.open_time + Duration::hours(1);
    candles.push(Candle {
        open_time,
        close_time: open_time + Duration::hours(1),
        open: dec("9999"),
        high: dec("99999"),
        low: dec("1"),
        close: dec("77777"),
        volume: dec("123456"),
        closed: false,
        ..last.clone()
    });
    let with_forming = IndicatorSet::compute(&candles);
    assert_eq!(with_forming, closed_only);
    assert_eq!(with_forming.as_of, Some(last.open_time));
}

#[test]
fn rsi_edge_cases_follow_the_spec() {
    let rising: Vec<Candle> = load("uptrend", Interval::H1)
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            let price = Decimal::from(100 + i as i64);
            Candle {
                open: price,
                high: price,
                low: price,
                close: price,
                ..c
            }
        })
        .take(30)
        .collect();
    assert_eq!(
        IndicatorSet::compute(&rising).rsi14.to_string(),
        "100.00000000"
    );
    let flat: Vec<Candle> = rising
        .iter()
        .map(|c| Candle {
            open: dec("10"),
            high: dec("10"),
            low: dec("10"),
            close: dec("10"),
            ..c.clone()
        })
        .collect();
    let set = IndicatorSet::compute(&flat);
    assert_eq!(set.rsi14.to_string(), "50.00000000");
    assert_eq!(set.bollinger.upper, set.bollinger.middle);
    assert_eq!(set.bollinger.lower, set.bollinger.middle);
    assert_eq!(set.atr14.to_string(), "0.00000000");
}
