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

static HIGH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)delist|suspend").expect("severity pattern is valid"));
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

/// The announcement concerns the base or the quote asset: a whole-word, case-insensitive match
/// in its asset tags, headline or excerpt.
pub fn is_relevant(news: &RawNews, base: &str, quote: &str) -> bool {
    [base, quote].iter().any(|symbol| {
        news.assets.iter().any(|a| a.eq_ignore_ascii_case(symbol))
            || names(&news.headline, symbol)
            || names(&news.excerpt, symbol)
    })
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
