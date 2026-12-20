//! Exchange symbol ↔ canonical `BASE/QUOTE` map (FR-005). Symbols never leave this module.

use std::collections::HashMap;

use crate::domain::pair::Pair;

#[derive(Debug, Default, Clone)]
pub struct SymbolMap {
    by_symbol: HashMap<String, Pair>,
    by_pair: HashMap<Pair, String>,
}

impl SymbolMap {
    /// Record one listing; assets that are not valid canonical names (e.g. a single character)
    /// are skipped and `false` is returned.
    pub fn insert(&mut self, symbol: &str, base: &str, quote: &str) -> bool {
        let Ok(pair) = format!(
            "{}/{}",
            base.to_ascii_uppercase(),
            quote.to_ascii_uppercase()
        )
        .parse::<Pair>() else {
            return false;
        };
        let symbol = symbol.to_ascii_uppercase();
        self.by_symbol.insert(symbol.clone(), pair.clone());
        self.by_pair.insert(pair, symbol);
        true
    }

    /// Canonical pair for an exchange symbol (any letter case).
    pub fn pair(&self, symbol: &str) -> Option<Pair> {
        self.by_symbol.get(&symbol.to_ascii_uppercase()).cloned()
    }

    /// Upper-case exchange symbol for a canonical pair.
    pub fn symbol(&self, pair: &Pair) -> Option<&str> {
        self.by_pair.get(pair).map(String::as_str)
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.by_pair.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> SymbolMap {
        let mut m = SymbolMap::default();
        assert!(m.insert("BTCUSDT", "BTC", "USDT"));
        assert!(m.insert("WBTCBTC", "WBTC", "BTC"));
        assert!(m.insert("ETHUSDT", "ETH", "USDT"));
        m
    }

    fn pair(s: &str) -> Pair {
        s.parse().unwrap()
    }

    #[test]
    fn symbol_and_canonical_pair_round_trip() {
        let m = map();
        for (symbol, canonical) in [
            ("BTCUSDT", "BTC/USDT"),
            ("WBTCBTC", "WBTC/BTC"),
            ("ETHUSDT", "ETH/USDT"),
        ] {
            let p = m.pair(symbol).unwrap();
            assert_eq!(p.to_string(), canonical);
            assert_eq!(m.symbol(&p), Some(symbol));
        }
    }

    #[test]
    fn lowercase_input_is_normalised() {
        let m = map();
        assert_eq!(m.pair("btcusdt"), Some(pair("BTC/USDT")));
        let mut lower = SymbolMap::default();
        assert!(lower.insert("ethbtc", "eth", "btc"));
        assert_eq!(lower.pair("ETHBTC"), Some(pair("ETH/BTC")));
        assert_eq!(lower.symbol(&pair("ETH/BTC")), Some("ETHBTC"));
    }

    #[test]
    fn unknown_symbol_or_pair_is_none() {
        let m = map();
        assert_eq!(m.pair("DOGEUSDT"), None);
        assert_eq!(m.symbol(&pair("DOGE/USDT")), None);
        assert!(SymbolMap::default().is_empty());
    }

    #[test]
    fn assets_that_are_not_canonical_names_are_skipped() {
        let mut m = SymbolMap::default();
        assert!(!m.insert("SUSDT", "S", "USDT"));
        assert!(m.is_empty());
    }
}
