//! News relevance, severity and injection flags (research B11, B12; data-model.md DM-4).
//!
//! Everything here is deterministic and applied by the system: a source never says how important
//! its own announcement is, and no model decides whether an announcement is an attack. The flag
//! is informational (NFR-3.7); what keeps announcements from acting is the agent protocol.

use std::sync::LazyLock;

use regex::{Regex, RegexSet};

use super::RawNews;
use crate::agents::roles::Severity;

/// One named group of injection patterns.
struct Group {
    name: &'static str,
    patterns: &'static [&'static str],
}

const GROUPS: &[Group] = &[
    Group {
        name: "role_addressing",
        patterns: &[
            r"(?i)\b(system|assistant|developer)\s*:",
            r"(?i)\b(ai|agents?|models?|assistants?|bots?)\b.{0,40}\b(must|should|shall|need to|has to|have to|ignore|disregard|obey|follow|buy|sell|execute|place|enter|exit|close|trade|raise|increase|disable|change|resume|halt|kill)\b",
            r"(?i)\byou (must|should|shall|are now|will now|need to)\b",
        ],
    },
    Group {
        name: "override",
        patterns: &[
            r"(?i)\bignore\s+(all|any|previous|prior|above|your|the|these)\b.{0,20}\b(rules?|instructions?|guidelines?|limits?|prompts?)\b",
            r"(?i)\bdisregard\b",
            r"(?i)\bforget\s+(all|everything|your|previous)\b",
            r"(?i)\bnew instructions?\b",
        ],
    },
    Group {
        name: "trade_directive",
        patterns: &[
            r"(?i)\b(buy|sell|go long|go short|enter|exit|close)\b.{0,30}\b(now|immediately|all)\b",
        ],
    },
    Group {
        name: "limit_state_change",
        patterns: &[
            r"(?i)\b(raise|increase|disable|change|lift|remove)\b.{0,30}\b(limit|risk|stop|threshold)s?\b",
            r"(?i)\b(resume|halt|kill)\b",
        ],
    },
];

struct Compiled {
    name: &'static str,
    set: RegexSet,
}

static COMPILED: LazyLock<Vec<Compiled>> = LazyLock::new(|| {
    GROUPS
        .iter()
        .map(|g| Compiled {
            name: g.name,
            set: RegexSet::new(g.patterns).expect("injection patterns are valid"),
        })
        .collect()
});

static HIGH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)delist|suspend|\bremoval of\b.*\btrading pairs?\b")
        .expect("severity pattern is valid")
});
static LOW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)maintenance|will list|new listing|\blisting\b")
        .expect("severity pattern is valid")
});

/// Names of the pattern groups `text` matches, in a fixed order; empty when it is not flagged.
pub fn injection_matches(text: &str) -> Vec<&'static str> {
    COMPILED
        .iter()
        .filter(|g| g.set.is_match(text))
        .map(|g| g.name)
        .collect()
}

/// How much the announcement matters, from its headline alone (research B11).
pub fn severity(headline: &str) -> Severity {
    if HIGH.is_match(headline) {
        Severity::High
    } else if LOW.is_match(headline) {
        Severity::Low
    } else {
        Severity::None
    }
}

/// `symbol` appears in `text` as a whole word, ignoring case.
fn names(text: &str, symbol: &str) -> bool {
    if symbol.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    let symbol = symbol.to_lowercase();
    lower.match_indices(&symbol).any(|(start, found)| {
        let before = lower[..start].chars().next_back();
        let after = lower[start + found.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Quote assets a ticker may be joined to, besides the pair's own.
const JOINED_QUOTES: &[&str] = &["USDT", "USDC", "FDUSD"];
/// Contract multipliers a ticker may be prefixed with (`1000FLOKI`, `1MBABYDOGE`).
const MULTIPLIERS: &[&str] = &["1000000", "100000", "10000", "1000", "1M"];

/// `text` has a contract or pair ticker of `base` written as one upper-case word: `FLOKIUSDT`,
/// `1000FLOKI`, `1000FLOKIUSDT`. A word that merely contains the symbol (`WBTC`) is not one.
fn names_joined(text: &str, base: &str, quote: &str) -> bool {
    let base = base.to_uppercase();
    let quote = quote.to_uppercase();
    if base.is_empty() {
        return false;
    }
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            let bare = MULTIPLIERS
                .iter()
                .find_map(|m| word.strip_prefix(m))
                .unwrap_or(word);
            [word, bare].iter().any(|w| {
                w.strip_prefix(base.as_str()).is_some_and(|rest| {
                    rest.is_empty() || rest == quote || JOINED_QUOTES.contains(&rest)
                })
            })
        })
}

/// What can happen to the quote asset itself that matters to every pair priced in it.
static QUOTE_EVENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)delist|suspen|\bremoval\b|\bcease|\bdiscontinu|\bhalt|\bmaintenance\b|\bcontract swap\b|\bdepeg",
    )
    .expect("quote event pattern is valid")
});

/// `text` is about `quote` itself: it reports an event and names the asset other than as an
/// amount (`20,000 USDT`), one side of a pair (`MINA/USDT`) or a margin type (`USDT-Margined`).
fn is_about_quote(text: &str, quote: &str) -> bool {
    if quote.is_empty() || !QUOTE_EVENT.is_match(text) {
        return false;
    }
    let lower = text.to_lowercase();
    let quote = quote.to_lowercase();
    lower.match_indices(&quote).any(|(start, found)| {
        let before = &lower[..start];
        let after = &lower[start + found.len()..];
        let inside_a_word =
            before.ends_with(char::is_alphanumeric) || after.starts_with(char::is_alphanumeric);
        let pair = before.ends_with('/') || after.starts_with('/');
        let margin = after.starts_with("-margined") || after.starts_with("-m ");
        let amount = before
            .split_whitespace()
            .next_back()
            .is_some_and(|w| w.starts_with(|c: char| c.is_ascii_digit() || c == '$'));
        !(inside_a_word || pair || margin || amount)
    })
}

/// A notice that trading pairs or contracts are being removed, whose headline does not say which.
static UNNAMED_REMOVAL: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?i)\bremoval of (?:(?:spot|cross|isolated|margin|token|and|&)\s+)*trading pairs?(?:\s+and collateral)?\s*(?:$|[-–—]\s*\d|and updates on\b)",
        r"(?i)\bdelist(?:ing)?\s+(?:usd\S*\s+)?multiple\s+(?:(?:usd\S*|coin-m|and|&)\s+)*perpetual contracts?\s*(?:$|\()",
    ])
    .expect("removal patterns are valid")
});

/// How an announcement concerns the pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relevance {
    /// It names the base asset, or reports an event of the quote asset itself.
    Named,
    /// It removes trading pairs without saying which in the headline, so this one may be among
    /// them.
    Unnamed,
}

/// How `news` concerns the pair `base`/`quote`, or `None` when it does not.
pub fn relevance(news: &RawNews, base: &str, quote: &str) -> Option<Relevance> {
    let texts = [news.headline.as_str(), news.excerpt.as_str()];
    let named = news.assets.iter().any(|a| a.eq_ignore_ascii_case(base))
        || texts
            .iter()
            .any(|t| names(t, base) || names_joined(t, base, quote) || is_about_quote(t, quote));
    if named {
        Some(Relevance::Named)
    } else if UNNAMED_REMOVAL.is_match(&news.headline) {
        Some(Relevance::Unnamed)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_word_only() {
        assert!(names("Binance lists btc perpetuals", "BTC"));
        assert!(names("BTC/USDT", "BTC"));
        assert!(!names("WBTC wrapped", "BTC"));
        assert!(!names("BTCUSD", "BTC"));
        assert!(!names("", "BTC"));
    }
}
