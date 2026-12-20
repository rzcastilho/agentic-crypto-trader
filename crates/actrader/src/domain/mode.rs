//! Operating mode and exchange (data-model.md `Mode`, `Exchange`).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::ValueError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Mode {
    Paper,
    Backtest,
    Live,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::Backtest => "backtest",
            Self::Live => "live",
        }
    }

    /// `backtest` and `live` parse, but cannot start in this version.
    pub fn validate_available(self) -> Result<(), ValueError> {
        match self {
            Self::Paper => Ok(()),
            Self::Backtest | Self::Live => Err(ValueError::new(
                format!(
                    "mode \"{self}\" cannot start: only paper mode is available in this version"
                ),
                "use mode paper",
            )),
        }
    }
}

impl FromStr for Mode {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "paper" => Ok(Self::Paper),
            "backtest" => Ok(Self::Backtest),
            "live" => Ok(Self::Live),
            _ => Err(ValueError::new(
                format!("mode \"{s}\" is not recognised"),
                "use one of paper, backtest, live (only paper can start in this version)",
            )),
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<String> for Mode {
    type Error = ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Mode> for String {
    fn from(m: Mode) -> Self {
        m.as_str().to_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Exchange {
    Binance,
}

impl Exchange {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Binance => "binance",
        }
    }
}

impl FromStr for Exchange {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "binance" => Ok(Self::Binance),
            _ => Err(ValueError::new(
                format!("exchange \"{s}\" is not supported"),
                "use binance",
            )),
        }
    }
}

impl fmt::Display for Exchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<String> for Exchange {
    type Error = ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Exchange> for String {
    fn from(e: Exchange) -> Self {
        e.as_str().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_three_modes_parse_and_display() {
        for (s, m) in [
            ("paper", Mode::Paper),
            ("backtest", Mode::Backtest),
            ("live", Mode::Live),
        ] {
            assert_eq!(s.parse::<Mode>().unwrap(), m);
            assert_eq!(m.to_string(), s);
        }
    }

    #[test]
    fn mode_matching_is_exact_lower_case() {
        for s in ["Paper", "PAPER", " paper", "paper ", "", "demo"] {
            assert!(s.parse::<Mode>().is_err(), "accepted {s:?}");
        }
    }

    #[test]
    fn unknown_mode_error_names_mode_and_lists_values() {
        let e = "demo".parse::<Mode>().unwrap_err();
        assert!(e.problem.contains("mode"));
        assert!(e.fix.contains("paper"));
    }

    #[test]
    fn only_paper_is_available() {
        assert!(Mode::Paper.validate_available().is_ok());
        for m in [Mode::Backtest, Mode::Live] {
            let e = m.validate_available().unwrap_err();
            assert!(
                e.problem
                    .contains("only paper mode is available in this version"),
                "{}",
                e.problem
            );
            assert!(e.fix.contains("paper"));
        }
    }

    #[test]
    fn binance_parses_and_displays() {
        assert_eq!("binance".parse::<Exchange>().unwrap(), Exchange::Binance);
        assert_eq!(Exchange::Binance.to_string(), "binance");
    }

    #[test]
    fn unknown_exchange_lists_binance() {
        for s in ["Binance", "BINANCE", "kraken", "", " binance"] {
            let e = s.parse::<Exchange>().unwrap_err();
            assert!(e.problem.contains("exchange"));
            assert!(e.fix.contains("binance"));
        }
    }

    #[test]
    fn serde_uses_lower_case_names() {
        assert_eq!(serde_json::to_string(&Mode::Paper).unwrap(), "\"paper\"");
        assert_eq!(
            serde_json::to_string(&Exchange::Binance).unwrap(),
            "\"binance\""
        );
        assert_eq!(
            serde_json::from_str::<Mode>("\"live\"").unwrap(),
            Mode::Live
        );
        assert!(serde_json::from_str::<Exchange>("\"Binance\"").is_err());
    }
}
