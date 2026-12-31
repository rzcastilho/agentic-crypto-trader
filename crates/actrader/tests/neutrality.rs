//! Exchange neutrality (SC-008, research M18): nothing outside `src/exchange/binance/` names an
//! exchange host, REST path, stream suffix, rate-limit header, concatenated symbol, or numeric
//! error code. The exchange's *name* (`Exchange::Binance`) is the Operator-chosen identity and is
//! allowed.

use std::fs;
use std::path::{Path, PathBuf};

const HOSTS: [&str; 2] = ["binance.com", "binance.vision"];
const REST_PREFIXES: [&str; 1] = ["/api/v3"];
const STREAM_SUFFIXES: [&str; 3] = ["@kline", "@bookTicker", "@ticker"];
const HEADER_PREFIXES: [&str; 1] = ["x-mbx"];
const QUOTE_SUFFIXES: [&str; 6] = ["USDT", "USDC", "BTC", "ETH", "BNB", "FDUSD"];

/// One source line split into its code (comments removed) and the contents of its string literals.
struct Line {
    code: String,
    literals: Vec<String>,
}

fn split(line: &str) -> Line {
    let mut code = String::new();
    let mut literals = Vec::new();
    let mut literal: Option<String> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match literal.as_mut() {
            Some(text) => match c {
                '\\' => {
                    text.push(c);
                    if let Some(next) = chars.next() {
                        text.push(next);
                    }
                }
                '"' => {
                    literals.push(literal.take().unwrap_or_default());
                    code.push(c);
                }
                _ => text.push(c),
            },
            None => match c {
                '"' => {
                    literal = Some(String::new());
                    code.push(c);
                }
                '/' if chars.peek() == Some(&'/') => break,
                _ => code.push(c),
            },
        }
        if literal.is_some() {
            code.push(c);
        }
    }
    if let Some(open) = literal {
        literals.push(open);
    }
    Line { code, literals }
}

/// Maximal runs of ASCII upper-case letters and digits.
fn tokens(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit()))
        .filter(|t| !t.is_empty())
        .collect()
}

fn is_concatenated_symbol(token: &str) -> bool {
    QUOTE_SUFFIXES
        .iter()
        .any(|suffix| token.len() >= suffix.len() + 2 && token.ends_with(suffix))
}

/// `-1xxx` / `-2xxx` as a standalone number: a sign, four digits, no digit after, and nothing
/// alphanumeric before the sign (so dates and ranges do not match).
fn has_error_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    (0..bytes.len()).any(|i| {
        bytes[i] == b'-'
            && matches!(bytes.get(i + 1), Some(b'1' | b'2'))
            && bytes
                .get(i + 2..i + 5)
                .is_some_and(|d| d.iter().all(u8::is_ascii_digit))
            && bytes.get(i + 5).is_none_or(|b| !b.is_ascii_alphanumeric())
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b')'))
    })
}

/// Every leak found in `source`, as `line N: what`.
fn violations(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (number, raw) in source.lines().enumerate() {
        let line = split(raw);
        let lower = raw.to_ascii_lowercase();
        let at = |what: &str| found_line(number, what);
        for host in HOSTS {
            if lower.contains(host) {
                found.push(at(&format!("exchange host {host}")));
            }
        }
        for prefix in REST_PREFIXES {
            if raw.contains(prefix) {
                found.push(at(&format!("REST path {prefix}")));
            }
        }
        for suffix in STREAM_SUFFIXES {
            if raw.contains(suffix) {
                found.push(at(&format!("stream suffix {suffix}")));
            }
        }
        for header in HEADER_PREFIXES {
            if lower.contains(header) {
                found.push(at("rate-limit header name"));
            }
        }
        for literal in &line.literals {
            for token in tokens(literal) {
                if is_concatenated_symbol(token) {
                    found.push(at(&format!("concatenated symbol {token}")));
                }
            }
        }
        if has_error_code(&line.code) {
            found.push(at("numeric exchange error code"));
        }
    }
    found
}

fn found_line(number: usize, what: &str) -> String {
    format!("line {}: {what}", number + 1)
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read source directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn outside_the_adapter() -> Vec<PathBuf> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let adapter = src.join("exchange").join("binance");
    // Announcements are a news source, not market data: their Binance-specific parsing lives in
    // `news/binance.rs` behind the `NewsSource` trait (research B11).
    let announcements = src.join("news").join("binance.rs");
    let mut all = Vec::new();
    sources(&src, &mut all);
    all.retain(|p| !p.starts_with(&adapter) && *p != announcements);
    all.sort();
    all
}

#[test]
fn no_exchange_specific_text_outside_the_adapter() {
    let files = outside_the_adapter();
    assert!(
        files.iter().any(|p| p.ends_with("exchange/mod.rs")),
        "the scan must cover the exchange module"
    );
    assert!(
        !files
            .iter()
            .any(|p| p.components().any(|c| c.as_os_str() == "binance")),
        "the adapter directory is excluded"
    );
    let mut leaks = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("read source file");
        for leak in violations(&text) {
            leaks.push(format!("{}: {leak}", file.display()));
        }
    }
    assert!(
        leaks.is_empty(),
        "exchange-specific text leaked:\n{}",
        leaks.join("\n")
    );
}

#[test]
fn the_audit_module_is_scanned_and_names_no_exchange_specifics() {
    // 003 US1 (T027): the audit trail sits outside the adapter, so it must stay exchange-neutral.
    let files: Vec<_> = outside_the_adapter()
        .into_iter()
        .filter(|p| p.components().any(|c| c.as_os_str() == "audit"))
        .collect();
    for name in ["cycle.rs", "record.rs", "trail.rs", "mod.rs"] {
        assert!(
            files.iter().any(|p| p.ends_with(name)),
            "the scan must cover audit/{name}"
        );
    }
    for file in files {
        let text = fs::read_to_string(&file).expect("read audit source file");
        let leaks = violations(&text);
        assert!(leaks.is_empty(), "{}: {leaks:?}", file.display());
    }
}

#[test]
fn the_spend_module_is_scanned_and_names_no_exchange_specifics() {
    // 012 (T052): the spend ledger and guard are priced in the quote asset, not an exchange's.
    let files: Vec<_> = outside_the_adapter()
        .into_iter()
        .filter(|p| p.components().any(|c| c.as_os_str() == "spend"))
        .collect();
    for name in ["ledger.rs", "guard.rs", "estimate.rs", "mod.rs"] {
        assert!(
            files.iter().any(|p| p.ends_with(name)),
            "the scan must cover spend/{name}"
        );
    }
    for file in files {
        let text = fs::read_to_string(&file).expect("read spend source file");
        let leaks = violations(&text);
        assert!(leaks.is_empty(), "{}: {leaks:?}", file.display());
    }
}

#[test]
fn the_adapter_directory_does_hold_the_exchange_specifics() {
    // Guards the scan itself: if the adapter held nothing, the exclusion would prove nothing.
    let adapter = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/exchange/binance");
    let mut files = Vec::new();
    sources(&adapter, &mut files);
    let leaks: usize = files
        .iter()
        .map(|f| violations(&fs::read_to_string(f).expect("read adapter file")).len())
        .sum();
    assert!(leaks > 0);
}

#[test]
fn a_seeded_violation_of_each_kind_is_caught() {
    let seeded = [
        ("host", r#"let url = "https://api.binance.com";"#),
        ("host", r#"let url = "https://data-api.binance.vision";"#),
        ("path", r#"let p = "/api/v3/klines";"#),
        ("suffix", r#"let s = format!("{x}@kline_1h");"#),
        ("suffix", r#"let s = "btcusdt@bookTicker";"#),
        ("suffix", r#"let s = "x@ticker";"#),
        ("header", r#"let h = "X-MBX-USED-WEIGHT-1M";"#),
        ("header", r#"let h = "x-mbx-used-weight";"#),
        ("symbol", r#"let s = "BTCUSDT";"#),
        ("symbol", r#"let s = "ETHBTC";"#),
        ("symbol", r#"let s = "SOLFDUSD";"#),
        ("code", "let code = -1121;"),
        ("code", r#"let c = "{\"code\":-2010}";"#),
        ("code", "match code { -1003 => 1, _ => 2 }"),
    ];
    for (kind, line) in seeded {
        assert!(
            !violations(line).is_empty(),
            "a seeded {kind} violation went unnoticed: {line}"
        );
    }
}

#[test]
fn neutral_text_is_not_flagged() {
    let clean = [
        "let exchange = Exchange::Binance;",
        r#"let pair = "BTC/USDT";"#,
        r#"let quote = "USDT";"#,
        "let at = datetime!(2026-12-20 16:00:00 UTC);",
        "let range = 1000-1001;",
        "let id = abs(x)-1000;",
        r#"let message = "pair is not trading";"#,
        "// see /api/v3 and BTCUSDT and -1121 in the adapter",
        r#"let n = "ETHEREUM";"#,
    ];
    for line in clean {
        let found = violations(line);
        // The comment line mentions leaks on purpose; only its comment text is exempt for codes
        // and symbols, so host/path/header patterns are the ones that still apply.
        if line.starts_with("//") {
            assert!(
                found.iter().all(|f| f.contains("REST path")),
                "{line}: {found:?}"
            );
        } else {
            assert!(found.is_empty(), "{line}: {found:?}");
        }
    }
}
