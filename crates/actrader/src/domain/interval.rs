//! Candle interval (data-model.md `Interval`).

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::ValueError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Interval {
    M5,
    M15,
    M30,
    H1,
    H4,
    D1,
}

impl Interval {
    /// Every interval, shortest first (the order shown in error messages).
    pub const ALL: [Interval; 6] = [
        Interval::M5,
        Interval::M15,
        Interval::M30,
        Interval::H1,
        Interval::H4,
        Interval::D1,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::M5 => "5m",
            Self::M15 => "15m",
            Self::M30 => "30m",
            Self::H1 => "1h",
            Self::H4 => "4h",
            Self::D1 => "1d",
        }
    }

    /// The next longer supported interval, used for the second warm-up series (`WarmUp.required`).
    pub fn next_longer(self) -> Option<Interval> {
        match self {
            Self::M5 => Some(Self::M15),
            Self::M15 => Some(Self::M30),
            Self::M30 => Some(Self::H1),
            Self::H1 => Some(Self::H4),
            Self::H4 => Some(Self::D1),
            Self::D1 => None,
        }
    }

    /// The latest moment at or before `at` when a candle of this interval closes. Candles are
    /// aligned to the Unix epoch in UTC.
    pub fn last_close_by(self, at: OffsetDateTime) -> OffsetDateTime {
        let span = i128::try_from(self.duration().as_nanos()).unwrap_or(1);
        let into = at.unix_timestamp_nanos().rem_euclid(span);
        at - time::Duration::nanoseconds(i64::try_from(into).unwrap_or(0))
    }

    /// The first candle close strictly after `t`. Candles are aligned to the Unix epoch, as the
    /// exchanges align them.
    pub fn next_close_after(self, t: OffsetDateTime) -> OffsetDateTime {
        let span = i64::try_from(self.duration().as_secs()).unwrap_or(i64::MAX);
        let next = (t.unix_timestamp().div_euclid(span) + 1) * span;
        OffsetDateTime::from_unix_timestamp(next).unwrap_or(t)
    }

    pub fn duration(self) -> Duration {
        Duration::from_secs(match self {
            Self::M5 => 5 * 60,
            Self::M15 => 15 * 60,
            Self::M30 => 30 * 60,
            Self::H1 => 60 * 60,
            Self::H4 => 4 * 60 * 60,
            Self::D1 => 24 * 60 * 60,
        })
    }
}

impl FromStr for Interval {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|i| i.as_str() == s)
            .ok_or_else(|| {
                let choices: Vec<_> = Self::ALL.iter().map(|i| i.as_str()).collect();
                ValueError::new(
                    format!("interval \"{s}\" is not supported"),
                    format!("use one of {}", choices.join(", ")),
                )
            })
    }
}

impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<String> for Interval {
    type Error = ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Interval> for String {
    fn from(i: Interval) -> Self {
        i.as_str().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parses_every_supported_interval_and_displays_it_back() {
        for (s, i) in [
            ("5m", Interval::M5),
            ("15m", Interval::M15),
            ("30m", Interval::M30),
            ("1h", Interval::H1),
            ("4h", Interval::H4),
            ("1d", Interval::D1),
        ] {
            assert_eq!(s.parse::<Interval>().unwrap(), i);
            assert_eq!(i.to_string(), s);
        }
    }

    #[test]
    fn the_next_close_is_the_first_boundary_strictly_after() {
        use time::macros::datetime;
        assert_eq!(
            Interval::M15.next_close_after(datetime!(2026-12-27 10:15:20 UTC)),
            datetime!(2026-12-27 10:30:00 UTC)
        );
        assert_eq!(
            Interval::M15.next_close_after(datetime!(2026-12-27 10:15:00 UTC)),
            datetime!(2026-12-27 10:30:00 UTC)
        );
        assert_eq!(
            Interval::H4.next_close_after(datetime!(2026-12-27 08:00:20 UTC)),
            datetime!(2026-12-27 12:00:00 UTC)
        );
        assert_eq!(
            Interval::D1.next_close_after(datetime!(2026-12-27 23:59:59 UTC)),
            datetime!(2026-12-28 00:00:00 UTC)
        );
    }

    #[test]
    fn durations_match_the_names() {
        assert_eq!(Interval::M5.duration(), Duration::from_secs(300));
        assert_eq!(Interval::M15.duration(), Duration::from_secs(900));
        assert_eq!(Interval::M30.duration(), Duration::from_secs(1800));
        assert_eq!(Interval::H1.duration(), Duration::from_secs(3600));
        assert_eq!(Interval::H4.duration(), Duration::from_secs(14_400));
        assert_eq!(Interval::D1.duration(), Duration::from_secs(86_400));
    }

    #[test]
    fn next_longer_walks_the_ladder_and_ends_at_one_day() {
        for (from, to) in [
            (Interval::M5, Some(Interval::M15)),
            (Interval::M15, Some(Interval::M30)),
            (Interval::M30, Some(Interval::H1)),
            (Interval::H1, Some(Interval::H4)),
            (Interval::H4, Some(Interval::D1)),
            (Interval::D1, None),
        ] {
            assert_eq!(from.next_longer(), to, "{from}");
        }
    }

    #[test]
    fn all_is_in_ascending_order() {
        let d: Vec<_> = Interval::ALL.iter().map(|i| i.duration()).collect();
        assert!(d.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn matching_is_exact_and_case_sensitive() {
        for s in [
            "1H", " 1h", "1h ", "2m", "", "1D", "60m", "1hour", "01h", "5M",
        ] {
            assert!(s.parse::<Interval>().is_err(), "accepted {s:?}");
        }
    }

    #[test]
    fn error_names_interval_and_lists_choices_in_order() {
        let e = "2m".parse::<Interval>().unwrap_err();
        assert!(e.problem.contains("interval"));
        assert!(e.problem.contains("\"2m\""));
        assert!(e.fix.contains("5m, 15m, 30m, 1h, 4h, 1d"), "{}", e.fix);
    }

    #[test]
    fn serde_uses_the_short_names() {
        assert_eq!(serde_json::to_string(&Interval::H4).unwrap(), "\"4h\"");
        assert_eq!(
            serde_json::from_str::<Interval>("\"4h\"").unwrap(),
            Interval::H4
        );
        assert!(serde_json::from_str::<Interval>("\"4H\"").is_err());
    }

    #[test]
    fn the_last_close_is_the_boundary_at_or_before_a_moment() {
        use time::macros::datetime;
        let at = datetime!(2026-12-28 00:00:00 UTC);
        assert_eq!(Interval::H4.last_close_by(at), at);
        assert_eq!(Interval::D1.last_close_by(at), at);
        let later = datetime!(2026-12-28 03:59:59.999 UTC);
        assert_eq!(Interval::H4.last_close_by(later), at);
        assert_eq!(
            Interval::M15.last_close_by(later),
            datetime!(2026-12-28 03:45:00 UTC)
        );
    }
}
