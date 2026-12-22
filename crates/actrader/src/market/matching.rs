//! Close-match ranking for a pair the exchange does not list or does not trade (research M17).
//! Neutral: it works on canonical pairs only.

use crate::domain::pair::Pair;

/// At most this many suggestions are offered.
pub const MAX_MATCHES: usize = 5;

/// Largest edit distance for a pair that shares neither asset with the request.
const MAX_DISTANCE: usize = 2;

/// Levenshtein distance between two strings, by Unicode scalar value.
pub fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != *cb);
            current.push(substitution.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b.len()]
}

/// Rank `tradable` pairs against `requested`: first those sharing its base or quote asset, then
/// the others within edit distance 2; inside a group by distance, then alphabetically; at most
/// [`MAX_MATCHES`]. Empty when nothing is close.
pub fn close_matches(requested: &Pair, tradable: &[Pair]) -> Vec<Pair> {
    let wanted = requested.to_string();
    let mut shared: Vec<(usize, String, &Pair)> = Vec::new();
    let mut near: Vec<(usize, String, &Pair)> = Vec::new();
    for pair in tradable.iter().filter(|p| *p != requested) {
        let text = pair.to_string();
        let distance = levenshtein(&wanted, &text);
        if pair.base() == requested.base() || pair.quote() == requested.quote() {
            shared.push((distance, text, pair));
        } else if distance <= MAX_DISTANCE {
            near.push((distance, text, pair));
        }
    }
    shared.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    near.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    shared
        .into_iter()
        .chain(near)
        .take(MAX_MATCHES)
        .map(|(_, _, pair)| pair.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(s: &str) -> Pair {
        s.parse().unwrap()
    }

    fn pairs(list: &[&str]) -> Vec<Pair> {
        list.iter().map(|s| pair(s)).collect()
    }

    fn texts(found: Vec<Pair>) -> Vec<String> {
        found.into_iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn levenshtein_table() {
        for (a, b, d) in [
            ("", "", 0),
            ("abc", "abc", 0),
            ("abc", "", 3),
            ("", "abc", 3),
            ("kitten", "sitting", 3),
            ("BTC/USDX", "BTC/USDT", 1),
            ("flaw", "lawn", 2),
        ] {
            assert_eq!(levenshtein(a, b), d, "{a} vs {b}");
        }
    }

    #[test]
    fn shared_asset_group_comes_first_then_edit_distance_group() {
        let tradable = pairs(&["BTC/USDC", "BTC/USDT", "ETH/USDT", "BTX/USDX", "WBTC/BTC"]);
        // ETH/USDT shares nothing with BTC/USDX and is 4 edits away, so it is not close.
        assert_eq!(
            texts(close_matches(&pair("BTC/USDX"), &tradable)),
            ["BTC/USDC", "BTC/USDT", "BTX/USDX"]
        );
    }

    #[test]
    fn ties_are_alphabetical_inside_a_group() {
        let tradable = pairs(&["BTC/USDT", "BTC/USDC", "BTC/USDD"]);
        assert_eq!(
            texts(close_matches(&pair("BTC/USDX"), &tradable)),
            ["BTC/USDC", "BTC/USDD", "BTC/USDT"]
        );
    }

    #[test]
    fn shared_group_is_sorted_by_distance() {
        let tradable = pairs(&["BTC/FDUSD", "BTC/USDC", "BTC/EUR"]);
        let found = texts(close_matches(&pair("BTC/USDT"), &tradable));
        assert_eq!(found[0], "BTC/USDC");
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn result_is_capped_at_five() {
        let tradable = pairs(&[
            "BTC/AAA", "BTC/BBB", "BTC/CCC", "BTC/DDD", "BTC/EEE", "BTC/FFF", "BTC/GGG",
        ]);
        assert_eq!(
            close_matches(&pair("BTC/XYZ"), &tradable).len(),
            MAX_MATCHES
        );
    }

    #[test]
    fn pair_sharing_nothing_is_suggested_only_within_two_edits() {
        let tradable = pairs(&["BTX/USDX", "BTC/USDX"]);
        assert_eq!(
            texts(close_matches(&pair("BTC/USDT"), &tradable)),
            ["BTC/USDX", "BTX/USDX"]
        );
        assert!(close_matches(&pair("ETH/EUR"), &pairs(&["BTX/USDX"])).is_empty());
    }

    #[test]
    fn distant_pairs_with_nothing_shared_are_not_suggested() {
        let tradable = pairs(&["ETH/USDT", "SOL/EUR"]);
        assert!(close_matches(&pair("BTC/USDX"), &tradable).is_empty());
        assert!(close_matches(&pair("BTC/USDX"), &[]).is_empty());
    }

    #[test]
    fn the_requested_pair_is_never_suggested_to_itself() {
        let tradable = pairs(&["BTC/USDT", "BTC/USDC"]);
        assert_eq!(
            texts(close_matches(&pair("BTC/USDT"), &tradable)),
            ["BTC/USDC"]
        );
    }
}
