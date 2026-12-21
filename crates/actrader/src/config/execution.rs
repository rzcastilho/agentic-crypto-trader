//! Execution parameters (feature 006, data-model.md §7): `slippage` and `event_move`.
//!
//! They are not risk limits, so they stay out of the 13-key `LimitKey` table. Values are written
//! as exact decimal percentages (`0.1%`, `3`, floats refused) and held as fractions of one
//! (`0.001`, `0.03`), the form the execution task consumes.

use rust_decimal::Decimal;

use super::limits;
use crate::error::ValueError;

/// One of the two execution parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ExecKey {
    Slippage,
    EventMove,
}

const fn fraction(num: u32, scale: u32) -> Decimal {
    Decimal::from_parts(num, 0, 0, false, scale)
}

impl ExecKey {
    pub const ALL: [ExecKey; 2] = [Self::Slippage, Self::EventMove];

    /// The name used in `config.toml`, in output and in errors.
    pub fn key(self) -> &'static str {
        match self {
            Self::Slippage => "slippage",
            Self::EventMove => "event_move",
        }
    }

    /// The environment variable that sets it.
    pub fn env_var(self) -> &'static str {
        match self {
            Self::Slippage => "ACTRADER_SLIPPAGE",
            Self::EventMove => "ACTRADER_EVENT_MOVE",
        }
    }

    /// Built-in default as a fraction: 0.1% and 3%.
    pub fn default_fraction(self) -> Decimal {
        match self {
            Self::Slippage => fraction(1, 3),
            Self::EventMove => fraction(3, 2),
        }
    }

    /// Lowest accepted fraction (inclusive).
    fn low(self) -> Decimal {
        match self {
            Self::Slippage => Decimal::ZERO,
            Self::EventMove => fraction(1, 2),
        }
    }

    /// Highest bound as a fraction, and whether the bound itself is accepted.
    fn high(self) -> (Decimal, bool) {
        match self {
            Self::Slippage => (fraction(5, 2), false),
            Self::EventMove => (fraction(10, 2), true),
        }
    }

    fn range_text(self) -> String {
        let (high, inclusive) = self.high();
        let high = format_fraction(high);
        if inclusive {
            format!("{} to {high}", format_fraction(self.low()))
        } else {
            format!("{} to below {high}", format_fraction(self.low()))
        }
    }
}

/// A fraction shown as a percentage: `0.001` is `0.1%`.
pub fn format_fraction(value: Decimal) -> String {
    format!("{}%", (value * Decimal::ONE_HUNDRED).normalize())
}

fn syntax_error(key: ExecKey, text: &str) -> ValueError {
    ValueError::new(
        format!("{} \"{text}\" is not a valid value", key.key()),
        "write a percentage such as \"0.1%\" or \"3\"",
    )
}

/// Percentage text (`0.1%`, `3`) as a fraction. A leading `-` is read so that a negative value is
/// reported as out of range rather than as malformed; no `+`, no exponent, no padding.
pub fn parse_percent(key: ExecKey, text: &str) -> Result<Decimal, ValueError> {
    let body = text.strip_suffix('%').unwrap_or(text);
    let (negative, body) = match body.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, body),
    };
    let mut number = limits::plain_number(body, true).ok_or_else(|| syntax_error(key, text))?;
    if number.scale() > 26 {
        return Err(syntax_error(key, text));
    }
    number
        .set_scale(number.scale() + 2)
        .map_err(|_| syntax_error(key, text))?;
    Ok(if negative { -number } else { number })
}

/// A TOML integer, read as a percentage number (`3` is 3%).
pub fn parse_percent_integer(key: ExecKey, value: i64) -> Result<Decimal, ValueError> {
    parse_percent(key, &value.to_string())
}

/// Error for a TOML float, which is never accepted for a decimal value.
pub fn float_error(key: ExecKey) -> ValueError {
    ValueError::new(
        format!("{} is written as a TOML float", key.key()),
        "write decimal values in quotes, e.g. \"0.1%\"",
    )
}

/// Bounds check on a resolved fraction.
pub fn check_bounds(key: ExecKey, value: Decimal) -> Result<(), ValueError> {
    let (high, inclusive) = key.high();
    let inside = value >= key.low() && (value < high || (inclusive && value == high));
    if inside {
        return Ok(());
    }
    Err(ValueError::new(
        format!(
            "{} \"{}\" is out of range ({})",
            key.key(),
            format_fraction(value),
            key.range_text()
        ),
        format!("use a value from {}", key.range_text()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    #[test]
    fn percent_text_becomes_an_exact_fraction() {
        for (text, want) in [
            ("0.1%", "0.001"),
            ("3", "0.03"),
            ("3%", "0.03"),
            ("0", "0"),
            ("4.99%", "0.0499"),
            ("-1%", "-0.01"),
            ("0.00000001", "0.0000000001"),
        ] {
            assert_eq!(
                parse_percent(ExecKey::Slippage, text).unwrap(),
                d(want),
                "{text}"
            );
        }
    }

    #[test]
    fn malformed_text_is_refused_naming_the_key() {
        for text in [
            "", "abc", "1e-1", "+1", " 1", "1,5", "%", ".5", "1.", "--1", "1%%",
        ] {
            let e = parse_percent(ExecKey::EventMove, text).unwrap_err();
            assert!(e.problem.starts_with("event_move"), "{text}: {e:?}");
        }
    }

    #[test]
    fn slippage_bounds_are_zero_inclusive_and_five_percent_exclusive() {
        let ok = |t: &str| {
            check_bounds(
                ExecKey::Slippage,
                parse_percent(ExecKey::Slippage, t).unwrap(),
            )
        };
        for good in ["0", "0.1%", "4.99%"] {
            assert!(ok(good).is_ok(), "{good}");
        }
        for bad in ["5%", "7%", "-1%", "100"] {
            let e = ok(bad).unwrap_err();
            assert!(e.problem.starts_with("slippage \""), "{e:?}");
            assert!(
                e.problem.ends_with("is out of range (0% to below 5%)"),
                "{e:?}"
            );
        }
    }

    #[test]
    fn event_move_bounds_are_one_to_ten_percent_inclusive() {
        let ok = |t: &str| {
            check_bounds(
                ExecKey::EventMove,
                parse_percent(ExecKey::EventMove, t).unwrap(),
            )
        };
        for good in ["1%", "3", "10%"] {
            assert!(ok(good).is_ok(), "{good}");
        }
        for bad in ["0.5%", "0.99%", "10.01%", "11%", "0"] {
            let e = ok(bad).unwrap_err();
            assert!(e.problem.ends_with("is out of range (1% to 10%)"), "{e:?}");
        }
        assert_eq!(
            ok("0.5%").unwrap_err().problem,
            "event_move \"0.5%\" is out of range (1% to 10%)"
        );
    }

    #[test]
    fn defaults_are_in_bounds_and_display_as_documented() {
        for key in ExecKey::ALL {
            assert!(check_bounds(key, key.default_fraction()).is_ok());
        }
        assert_eq!(
            format_fraction(ExecKey::Slippage.default_fraction()),
            "0.1%"
        );
        assert_eq!(format_fraction(ExecKey::EventMove.default_fraction()), "3%");
        assert_eq!(ExecKey::Slippage.default_fraction(), d("0.001"));
        assert_eq!(ExecKey::EventMove.default_fraction(), d("0.03"));
    }
}
