//! Indicators (data-model.md `IndicatorSet`): pure functions over closed candles in exact
//! decimals, recomputed from scratch each time so nothing can drift (research M12).

use std::fmt;

use rust_decimal::{Decimal, RoundingStrategy};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::OffsetDateTime;

use crate::exchange::types::Candle;

/// Decimal places every indicator value is reported to.
pub const INDICATOR_SCALE: u32 = 8;

/// An indicator is either a number or not computable yet; a missing value is never 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorValue {
    /// Rounded to 8 dp, half-even, shown with exactly 8 decimals.
    Available(Decimal),
    Unavailable,
}

impl IndicatorValue {
    /// Round `value` to 8 dp half-even; the result always carries exactly 8 decimals.
    pub fn available(value: Decimal) -> Self {
        let mut rounded =
            value.round_dp_with_strategy(INDICATOR_SCALE, RoundingStrategy::MidpointNearestEven);
        rounded.rescale(INDICATOR_SCALE);
        Self::Available(rounded)
    }

    pub fn value(self) -> Option<Decimal> {
        match self {
            Self::Available(v) => Some(v),
            Self::Unavailable => None,
        }
    }
}

impl fmt::Display for IndicatorValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Available(v) => write!(f, "{v}"),
            Self::Unavailable => f.write_str("unavailable"),
        }
    }
}

/// Serialised as the decimal string, or the text `unavailable`.
impl Serialize for IndicatorValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for IndicatorValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = IndicatorValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a decimal string or \"unavailable\"")
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<Self::Value, E> {
                if text == "unavailable" {
                    return Ok(IndicatorValue::Unavailable);
                }
                text.parse::<Decimal>()
                    .map(IndicatorValue::Available)
                    .map_err(|_| {
                        E::custom(format!("\"{text}\" is not a decimal or \"unavailable\""))
                    })
            }
        }
        deserializer.deserialize_str(V)
    }
}

/// Most closed candles an indicator set is computed over.
pub const WINDOW: usize = 1_000;

/// Most Newton iterations of the square root.
const SQRT_ITERATIONS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Macd {
    pub line: IndicatorValue,
    pub signal: IndicatorValue,
    pub histogram: IndicatorValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bollinger {
    pub middle: IndicatorValue,
    pub upper: IndicatorValue,
    pub lower: IndicatorValue,
}

/// The fixed indicator set for one series, tied to its last closed candle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndicatorSet {
    /// Open time of the last closed candle used; `None` when there was none.
    pub as_of: Option<OffsetDateTime>,
    pub sma20: IndicatorValue,
    pub sma50: IndicatorValue,
    pub sma200: IndicatorValue,
    pub ema12: IndicatorValue,
    pub ema26: IndicatorValue,
    pub rsi14: IndicatorValue,
    pub macd: Macd,
    pub atr14: IndicatorValue,
    pub bollinger: Bollinger,
    pub avg_volume20: IndicatorValue,
}

fn value(v: Option<Decimal>) -> IndicatorValue {
    v.map_or(IndicatorValue::Unavailable, IndicatorValue::available)
}

/// Mean of the last `n` values.
fn mean_of_last(values: &[Decimal], n: usize) -> Option<Decimal> {
    let tail = values.get(values.len().checked_sub(n)?..)?;
    Some(tail.iter().sum::<Decimal>() / Decimal::from(n))
}

/// EMA series with factor 2/(n+1), seeded with the mean of the first `n` values. Entry `i` is the
/// EMA at `values[n - 1 + i]`; empty when there are fewer than `n` values.
fn ema_series(values: &[Decimal], n: usize) -> Vec<Decimal> {
    if values.len() < n {
        return Vec::new();
    }
    let alpha = Decimal::TWO / Decimal::from(n + 1);
    let mut ema = values[..n].iter().sum::<Decimal>() / Decimal::from(n);
    let mut out = vec![ema];
    for v in &values[n..] {
        ema += alpha * (*v - ema);
        out.push(ema);
    }
    out
}

/// Wilder smoothing: seeded with the mean of the first `n` values, then `(prev·(n−1) + x) / n`.
fn wilder(values: &[Decimal], n: usize) -> Option<Decimal> {
    if values.len() < n {
        return None;
    }
    let count = Decimal::from(n);
    let mut avg = values[..n].iter().sum::<Decimal>() / count;
    for v in &values[n..] {
        avg = (avg * (count - Decimal::ONE) + *v) / count;
    }
    Some(avg)
}

/// Square root by Newton iteration from a fixed start, at most 100 iterations, stopping when two
/// iterates are equal (deterministic; research M12).
pub fn sqrt(x: Decimal) -> Decimal {
    if x <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    let mut guess = x.max(Decimal::ONE);
    for _ in 0..SQRT_ITERATIONS {
        let next = (guess + x / guess) / Decimal::TWO;
        if next == guess {
            break;
        }
        guess = next;
    }
    guess
}

fn rsi(closes: &[Decimal]) -> Option<Decimal> {
    if closes.len() < 15 {
        return None;
    }
    let (mut gains, mut losses) = (Vec::new(), Vec::new());
    for pair in closes.windows(2) {
        let change = pair[1] - pair[0];
        gains.push(change.max(Decimal::ZERO));
        losses.push((-change).max(Decimal::ZERO));
    }
    let gain = wilder(&gains, 14)?;
    let loss = wilder(&losses, 14)?;
    if gain.is_zero() && loss.is_zero() {
        return Some(Decimal::from(50));
    }
    // RSI = 100 − 100 / (1 + gain / loss), which is 100 when there is no loss.
    Some(Decimal::ONE_HUNDRED * gain / (gain + loss))
}

fn atr(candles: &[&Candle]) -> Option<Decimal> {
    let mut ranges = Vec::with_capacity(candles.len());
    for (i, c) in candles.iter().enumerate() {
        let range = match i.checked_sub(1).map(|p| candles[p].close) {
            None => c.high - c.low,
            Some(prev) => (c.high - c.low)
                .max((c.high - prev).abs())
                .max((c.low - prev).abs()),
        };
        ranges.push(range);
    }
    wilder(&ranges, 14)
}

fn macd(closes: &[Decimal]) -> Macd {
    let fast = ema_series(closes, 12);
    let slow = ema_series(closes, 26);
    // `fast[14 + i]` and `slow[i]` are both the EMA at `closes[25 + i]`.
    let line: Vec<Decimal> = slow
        .iter()
        .enumerate()
        .map(|(i, s)| fast[14 + i] - *s)
        .collect();
    let signal = ema_series(&line, 9).last().copied();
    let line_now = line.last().copied();
    Macd {
        line: value(line_now),
        signal: value(signal),
        histogram: value(line_now.zip(signal).map(|(l, s)| l - s)),
    }
}

fn bollinger(closes: &[Decimal]) -> Bollinger {
    let Some(middle) = mean_of_last(closes, 20) else {
        let none = IndicatorValue::Unavailable;
        return Bollinger {
            middle: none,
            upper: none,
            lower: none,
        };
    };
    let tail = &closes[closes.len() - 20..];
    let variance = tail
        .iter()
        .map(|c| (*c - middle) * (*c - middle))
        .sum::<Decimal>()
        / Decimal::from(20);
    let band = Decimal::TWO * sqrt(variance);
    Bollinger {
        middle: value(Some(middle)),
        upper: value(Some(middle + band)),
        lower: value(Some(middle - band)),
    }
}

impl IndicatorSet {
    /// Compute every indicator from the closed candles among `candles` (oldest first), using at
    /// most the last 1,000. An indicator without enough candles is `Unavailable`.
    pub fn compute(candles: &[Candle]) -> Self {
        let closed: Vec<&Candle> = candles.iter().filter(|c| c.closed).collect();
        let closed = &closed[closed.len().saturating_sub(WINDOW)..];
        let closes: Vec<Decimal> = closed.iter().map(|c| c.close).collect();
        let volumes: Vec<Decimal> = closed.iter().map(|c| c.volume).collect();
        Self {
            as_of: closed.last().map(|c| c.open_time),
            sma20: value(mean_of_last(&closes, 20)),
            sma50: value(mean_of_last(&closes, 50)),
            sma200: value(mean_of_last(&closes, 200)),
            ema12: value(ema_series(&closes, 12).last().copied()),
            ema26: value(ema_series(&closes, 26).last().copied()),
            rsi14: value(rsi(&closes)),
            macd: macd(&closes),
            atr14: value(atr(closed)),
            bollinger: bollinger(&closes),
            avg_volume20: value(mean_of_last(&volumes, 20)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn available_rounds_to_8_dp_half_even() {
        assert_eq!(
            IndicatorValue::available(dec("1.123456785")),
            IndicatorValue::Available(dec("1.12345678"))
        );
        assert_eq!(
            IndicatorValue::available(dec("1.123456795")),
            IndicatorValue::Available(dec("1.12345680"))
        );
        assert_eq!(IndicatorValue::Unavailable.value(), None);
    }

    #[test]
    fn serialises_as_a_decimal_string_or_unavailable_and_round_trips() {
        let v = IndicatorValue::Available(dec("97012.10000000"));
        let json = serde_json::to_string(&v).unwrap();
        assert_eq!(json, "\"97012.10000000\"");
        assert_eq!(serde_json::from_str::<IndicatorValue>(&json).unwrap(), v);
        let json = serde_json::to_string(&IndicatorValue::Unavailable).unwrap();
        assert_eq!(json, "\"unavailable\"");
        assert_eq!(
            serde_json::from_str::<IndicatorValue>(&json).unwrap(),
            IndicatorValue::Unavailable
        );
        assert!(serde_json::from_str::<IndicatorValue>("\"n/a\"").is_err());
        assert!(serde_json::from_str::<IndicatorValue>("0").is_err());
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn rounding_is_half_even_8dp_idempotent_and_close(mantissa in -10_i64.pow(15)..10_i64.pow(15), scale in 0_u32..=14) {
            let raw = Decimal::new(mantissa, scale);
            let once = IndicatorValue::available(raw).value().unwrap();
            prop_assert!(once.scale() <= INDICATOR_SCALE);
            prop_assert_eq!(IndicatorValue::available(once).value().unwrap(), once);
            prop_assert!((once - raw).abs() <= Decimal::new(5, 9));
        }

        #[test]
        fn exact_midpoints_round_to_the_even_neighbour(units in -10_i64.pow(12)..10_i64.pow(12)) {
            // units.5e-8 sits exactly between two 8 dp values.
            let midpoint = Decimal::new(units * 10 + 5, 9);
            let rounded = IndicatorValue::available(midpoint).value().unwrap();
            let last_digit = (rounded * Decimal::new(1, 0) * Decimal::from(10_u64.pow(8))).abs() % Decimal::TWO;
            prop_assert_eq!(last_digit, Decimal::ZERO);
        }
    }
}
