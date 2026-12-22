//! The independent indicator oracle: self-checks on hand-computable cases, and the `#[ignore]`
//! generator behind `mise run fixtures` that rewrites `fixtures/indicators/*.expected.csv`.

#[path = "support/oracle.rs"]
mod oracle;

use std::path::PathBuf;

use oracle::{Value, format_8dp, indicators, parse, read_candles, sqrt_1e40};

/// Fixture histories: name and the interval their candles use.
const FIXTURES: [&str; 4] = ["uptrend", "choppy", "flat", "largeprice"];

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/indicators")
}

fn rows(closes: &[&str]) -> String {
    let mut csv = String::from("open_time,open,high,low,close,volume\n");
    for (i, c) in closes.iter().enumerate() {
        csv.push_str(&format!(
            "{},{c},{c},{c},{c},1\n",
            1_767_225_600 + 3600 * i as i64
        ));
    }
    csv
}

fn text(v: &Value) -> String {
    match v {
        Value::Unavailable => "unavailable".to_owned(),
        Value::Exact(q) => format_8dp(q).unwrap(),
    }
}

#[test]
fn rounding_is_half_even_at_8_dp_and_midpoint_neighbours_are_refused() {
    assert_eq!(format_8dp(&parse("1.123456785")).unwrap(), "1.12345678");
    assert_eq!(format_8dp(&parse("1.123456795")).unwrap(), "1.12345680");
    assert_eq!(format_8dp(&parse("-0.000000005")).unwrap(), "0.00000000");
    assert_eq!(format_8dp(&parse("-1.5")).unwrap(), "-1.50000000");
    assert!(format_8dp(&parse("1.1234567850000000001")).is_err());
}

#[test]
fn square_root_is_exact_for_perfect_squares_and_close_otherwise() {
    assert_eq!(sqrt_1e40(&parse("2.25")), parse("1.5"));
    let root = sqrt_1e40(&parse("2"));
    assert_eq!(format_8dp(&root).unwrap(), "1.41421356");
}

#[test]
fn a_flat_history_has_rsi_50_flat_bands_and_zero_atr() {
    let bars = read_candles(&rows(&["10"; 40]));
    let v = indicators(&bars);
    assert_eq!(text(&v[0]), "10.00000000"); // sma20
    assert_eq!(text(&v[5]), "50.00000000"); // rsi14
    assert_eq!(text(&v[9]), "0.00000000"); // atr14
    assert_eq!(text(&v[10]), "10.00000000"); // bollinger middle
    assert_eq!(text(&v[11]), "10.00000000"); // upper
    assert_eq!(text(&v[12]), "10.00000000"); // lower
}

#[test]
fn a_rising_history_has_rsi_100_and_a_known_sma() {
    let closes: Vec<String> = (1..=30).map(|i| i.to_string()).collect();
    let refs: Vec<&str> = closes.iter().map(String::as_str).collect();
    let v = indicators(&read_candles(&rows(&refs)));
    assert_eq!(text(&v[5]), "100.00000000");
    assert_eq!(text(&v[0]), "20.50000000"); // mean of 11..=30
    assert_eq!(text(&v[1]), "unavailable");
    // EMA12 of 1..=30: seeded 6.5, then each step moves 2/13 of the way to the next close.
    assert!(matches!(v[3], Value::Exact(_)));
}

/// Rewrites every `<name>.expected.csv` from its `<name>.candles.csv`. Run by `mise run fixtures`.
#[test]
#[ignore = "regenerates the committed fixtures"]
fn generate_fixtures() {
    for name in FIXTURES {
        let candles = std::fs::read_to_string(dir().join(format!("{name}.candles.csv"))).unwrap();
        let expected = oracle::expected_csv(&read_candles(&candles))
            .unwrap_or_else(|e| panic!("{name}: {e}; choose another history"));
        std::fs::write(dir().join(format!("{name}.expected.csv")), expected).unwrap();
    }
}
