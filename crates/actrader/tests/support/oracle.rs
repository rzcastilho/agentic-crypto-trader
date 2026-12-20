//! Independent reference for the indicator set: the textbook definitions from the spec
//! Clarifications evaluated in exact rational arithmetic (`BigRational`), so it shares no
//! arithmetic with the production `Decimal` code (research M13). Square roots are taken at
//! 10⁻⁴⁰ with an integer Newton iteration; the reported values are rounded half-even to 8 dp.
//!
//! A value that lies within 10⁻¹⁸ of a rounding midpoint without being exactly on it could round
//! differently in 28-digit `Decimal`; [`Oracle::row`] reports it as an error so the history is
//! replaced rather than trusted.
#![allow(dead_code)]

use num_bigint::{BigInt, Sign};
use num_rational::BigRational;

pub type Q = BigRational;

/// One candle of a fixture history.
#[derive(Debug, Clone)]
pub struct Bar {
    pub open_time: i64,
    pub high: Q,
    pub low: Q,
    pub close: Q,
    pub volume: Q,
}

pub const COLUMNS: [&str; 15] = [
    "candles",
    "sma20",
    "sma50",
    "sma200",
    "ema12",
    "ema26",
    "rsi14",
    "macd_line",
    "macd_signal",
    "macd_histogram",
    "atr14",
    "bollinger_middle",
    "bollinger_upper",
    "bollinger_lower",
    "avg_volume20",
];

/// The prefix lengths a fixture is checked at: around every minimum-candle boundary and the end.
pub const PREFIXES: [usize; 22] = [
    1, 5, 13, 14, 15, 19, 20, 21, 25, 26, 33, 34, 35, 49, 50, 51, 100, 199, 200, 201, 250, 1000,
];

fn int(n: i64) -> Q {
    Q::from_integer(BigInt::from(n))
}

/// Parse a decimal string such as `-12.3400` exactly.
pub fn parse(text: &str) -> Q {
    let (neg, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let numerator: BigInt = format!("{whole}{frac}").parse().expect("decimal digits");
    let denominator = BigInt::from(10).pow(frac.len() as u32);
    let q = Q::new(numerator, denominator);
    if neg { -q } else { q }
}

/// `open_time,open,high,low,close,volume` rows.
pub fn read_candles(csv: &str) -> Vec<Bar> {
    csv.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let f: Vec<&str> = line.split(',').collect();
            assert_eq!(f.len(), 6, "bad candle row {line:?}");
            Bar {
                open_time: f[0].parse().expect("open time"),
                high: parse(f[2]),
                low: parse(f[3]),
                close: parse(f[4]),
                volume: parse(f[5]),
            }
        })
        .collect()
}

fn sum(values: &[Q]) -> Q {
    values.iter().fold(int(0), |a, b| a + b)
}

fn sma(values: &[Q], n: usize) -> Option<Q> {
    (values.len() >= n).then(|| sum(&values[values.len() - n..]) / int(n as i64))
}

fn ema_series(values: &[Q], n: usize) -> Vec<Q> {
    if values.len() < n {
        return Vec::new();
    }
    let alpha = int(2) / int(n as i64 + 1);
    let mut ema = sum(&values[..n]) / int(n as i64);
    let mut out = vec![ema.clone()];
    for v in &values[n..] {
        // The textbook form: α·x + (1 − α)·previous.
        ema = &alpha * v + (int(1) - &alpha) * &ema;
        out.push(ema.clone());
    }
    out
}

fn wilder(values: &[Q], n: usize) -> Option<Q> {
    if values.len() < n {
        return None;
    }
    let mut avg = sum(&values[..n]) / int(n as i64);
    for v in &values[n..] {
        avg = (&avg * int(n as i64 - 1) + v) / int(n as i64);
    }
    Some(avg)
}

/// ⌊√x · 10⁴⁰⌋ / 10⁴⁰ for x ≥ 0 by integer Newton iteration.
pub fn sqrt_1e40(x: &Q) -> Q {
    assert!(x.numer().sign() != Sign::Minus);
    let scale = BigInt::from(10).pow(80);
    let target = (x.numer() * &scale) / x.denom();
    if target == BigInt::from(0) {
        return int(0);
    }
    let mut guess = target.clone();
    loop {
        let next = (&guess + &target / &guess) / 2;
        if next >= guess {
            break;
        }
        guess = next;
    }
    Q::new(guess, BigInt::from(10).pow(40))
}

pub enum Value {
    Unavailable,
    Exact(Q),
}

fn some(q: Option<Q>) -> Value {
    q.map_or(Value::Unavailable, Value::Exact)
}

/// Every indicator over the closed candles `bars`, in [`COLUMNS`] order after `candles`.
pub fn indicators(bars: &[Bar]) -> Vec<Value> {
    let bars = &bars[bars.len().saturating_sub(1000)..];
    let closes: Vec<Q> = bars.iter().map(|b| b.close.clone()).collect();
    let volumes: Vec<Q> = bars.iter().map(|b| b.volume.clone()).collect();

    let rsi = (closes.len() >= 15).then(|| {
        let (mut gains, mut losses) = (Vec::new(), Vec::new());
        for w in closes.windows(2) {
            let change = &w[1] - &w[0];
            gains.push(if change > int(0) {
                change.clone()
            } else {
                int(0)
            });
            losses.push(if change < int(0) { -change } else { int(0) });
        }
        let gain = wilder(&gains, 14).unwrap();
        let loss = wilder(&losses, 14).unwrap();
        if gain == int(0) && loss == int(0) {
            int(50)
        } else if loss == int(0) {
            int(100)
        } else {
            // 100 − 100 / (1 + RS) with RS = gain / loss.
            int(100) - int(100) / (int(1) + gain / loss)
        }
    });

    let fast = ema_series(&closes, 12);
    let slow = ema_series(&closes, 26);
    let line: Vec<Q> = slow
        .iter()
        .enumerate()
        .map(|(i, s)| fast[14 + i].clone() - s)
        .collect();
    let line_now = line.last().cloned();
    let signal = ema_series(&line, 9).last().cloned();
    let histogram = line_now.clone().zip(signal.clone()).map(|(l, s)| l - s);

    let mut ranges = Vec::new();
    for (i, b) in bars.iter().enumerate() {
        let hl = &b.high - &b.low;
        ranges.push(if i == 0 {
            hl
        } else {
            let prev = &bars[i - 1].close;
            let a = (&b.high - prev).max(-(&b.high - prev));
            let c = (&b.low - prev).max(-(&b.low - prev));
            hl.max(a).max(c)
        });
    }

    let (mid, upper, lower) = match sma(&closes, 20) {
        None => (None, None, None),
        Some(m) => {
            let tail = &closes[closes.len() - 20..];
            let variance =
                sum(&tail.iter().map(|c| (c - &m) * (c - &m)).collect::<Vec<_>>()) / int(20);
            let band = int(2) * sqrt_1e40(&variance);
            (Some(m.clone()), Some(&m + &band), Some(&m - &band))
        }
    };

    vec![
        some(sma(&closes, 20)),
        some(sma(&closes, 50)),
        some(sma(&closes, 200)),
        some(ema_series(&closes, 12).last().cloned()),
        some(ema_series(&closes, 26).last().cloned()),
        some(rsi),
        some(line_now),
        some(signal),
        some(histogram),
        some(wilder(&ranges, 14)),
        some(mid),
        some(upper),
        some(lower),
        some(sma(&volumes, 20)),
    ]
}

/// Round to 8 dp half-even and print with exactly 8 decimals. `Err` for a value within 10⁻¹⁸ of
/// (but not on) a rounding midpoint.
pub fn format_8dp(q: &Q) -> Result<String, String> {
    let scaled = q * Q::from_integer(BigInt::from(10).pow(8));
    let floor = scaled.floor();
    let frac = &scaled - &floor;
    let half = Q::new(BigInt::from(1), BigInt::from(2));
    let distance = if frac >= half {
        &frac - &half
    } else {
        &half - &frac
    };
    // 10⁻¹⁸ in the unit of 10⁻⁸ is 10⁻¹⁰.
    let tolerance = Q::new(BigInt::from(1), BigInt::from(10).pow(10));
    if distance != int(0) && distance < tolerance {
        return Err(format!(
            "value {} is too close to a rounding midpoint",
            scaled
        ));
    }
    let floor_int = floor.to_integer();
    let rounded = if frac > half || (frac == half && &floor_int % 2 != BigInt::from(0)) {
        floor_int + 1
    } else {
        floor_int
    };
    let negative = rounded.sign() == Sign::Minus;
    let digits = rounded.magnitude().to_string();
    let padded = format!("{digits:0>9}");
    let (whole, frac_digits) = padded.split_at(padded.len() - 8);
    Ok(format!(
        "{}{whole}.{frac_digits}",
        if negative { "-" } else { "" }
    ))
}

/// The expected-values CSV for a history: one row per [`PREFIXES`] length that fits, plus the
/// full length.
pub fn expected_csv(bars: &[Bar]) -> Result<String, String> {
    let mut lengths: Vec<usize> = PREFIXES
        .iter()
        .copied()
        .filter(|n| *n <= bars.len())
        .collect();
    if !lengths.contains(&bars.len()) {
        lengths.push(bars.len());
    }
    let mut out = COLUMNS.join(",");
    out.push('\n');
    for n in lengths {
        out.push_str(&n.to_string());
        for value in indicators(&bars[..n]) {
            out.push(',');
            match value {
                Value::Unavailable => out.push_str("unavailable"),
                Value::Exact(q) => {
                    out.push_str(&format_8dp(&q).map_err(|e| format!("at {n} candles: {e}"))?)
                }
            }
        }
        out.push('\n');
    }
    Ok(out)
}
