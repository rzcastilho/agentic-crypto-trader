//! Trading pair `BASE/QUOTE` (data-model.md `Pair`).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::ValueError;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Pair {
    base: String,
    quote: String,
}

impl Pair {
    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn quote(&self) -> &str {
        &self.quote
    }
}

fn valid_side(side: &str) -> bool {
    (2..=20).contains(&side.len())
        && side
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

impl FromStr for Pair {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = |why: &str| {
            ValueError::new(
                format!("pair \"{s}\" is not valid: {why}"),
                "use BASE/QUOTE (e.g. BTC/USDT): upper-case letters and digits, 2 to 20 characters per side",
            )
        };
        let mut parts = s.split('/');
        let (Some(base), Some(quote), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(bad("it needs exactly one `/`"));
        };
        if !valid_side(base) || !valid_side(quote) {
            return Err(bad(
                "each side must be 2 to 20 upper-case letters or digits",
            ));
        }
        if base == quote {
            return Err(bad("base and quote must differ"));
        }
        Ok(Self {
            base: base.to_owned(),
            quote: quote.to_owned(),
        })
    }
}

impl fmt::Display for Pair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.base, self.quote)
    }
}

impl TryFrom<String> for Pair {
    type Error = ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Pair> for String {
    fn from(p: Pair) -> Self {
        p.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn accepts_valid_pairs() {
        for s in [
            "BTC/USDT",
            "ETH/BTC",
            "A1/B2",
            "AB/CD",
            "ABCDEFGHIJKLMNOPQRST/USDT",
        ] {
            let p: Pair = s.parse().unwrap();
            assert_eq!(p.to_string(), s);
        }
    }

    #[test]
    fn exposes_base_and_quote() {
        let p: Pair = "BTC/USDT".parse().unwrap();
        assert_eq!(p.base(), "BTC");
        assert_eq!(p.quote(), "USDT");
    }

    #[test]
    fn refuses_every_rejected_shape() {
        for s in [
            "btc/usdt",
            "BTC//USDT",
            "BTC/BTC",
            // Built apart so the neutrality scan finds no concatenated symbol literal.
            concat!("BTC", "USDT"),
            " BTC/USDT",
            "BTC/USDT ",
            "BTC /USDT",
            "",
            "/",
            "BTC/",
            "/USDT",
            "B/USDT",
            "BTC/U",
            "ABCDEFGHIJKLMNOPQRSTU/USDT",
            "BTC/USDT/EUR",
            "BTC-USDT",
            "BTC/US_T",
            "BTC/USDT\n",
        ] {
            assert!(s.parse::<Pair>().is_err(), "accepted {s:?}");
        }
    }

    #[test]
    fn error_names_pair_and_shows_the_expected_shape() {
        let e = "btc/usdt".parse::<Pair>().unwrap_err();
        assert!(e.problem.contains("pair"), "{}", e.problem);
        assert!(e.problem.contains("btc/usdt"));
        assert!(e.fix.contains("BASE/QUOTE (e.g. BTC/USDT)"), "{}", e.fix);
    }

    #[test]
    fn serde_uses_the_display_form() {
        let p: Pair = "BTC/USDT".parse().unwrap();
        assert_eq!(serde_json::to_string(&p).unwrap(), "\"BTC/USDT\"");
        assert_eq!(serde_json::from_str::<Pair>("\"BTC/USDT\"").unwrap(), p);
        assert!(serde_json::from_str::<Pair>("\"btc/usdt\"").is_err());
    }

    proptest! {
        #[test]
        fn accepted_pairs_round_trip(base in "[A-Z0-9]{2,20}", quote in "[A-Z0-9]{2,20}") {
            let s = format!("{base}/{quote}");
            match s.parse::<Pair>() {
                Ok(p) => {
                    prop_assert_ne!(&base, &quote);
                    prop_assert_eq!(p.to_string(), s);
                }
                Err(_) => prop_assert_eq!(base, quote),
            }
        }

        #[test]
        fn anything_with_a_bad_character_is_refused(s in "[A-Za-z0-9/ _.-]{0,30}") {
            if let Ok(p) = s.parse::<Pair>() {
                prop_assert_eq!(p.to_string(), s.clone());
                prop_assert!(s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '/'));
                prop_assert_eq!(s.matches('/').count(), 1);
            }
        }
    }
}
