//! Feature 005, Policy Engine purity: structural boundaries of `src/policy/` (research P1; FR-002,
//! Constitution I and III). A source scan, because the type system alone cannot keep a module from
//! importing something.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Source text without comments, so prose that names a forbidden thing is not a violation.
fn code(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

fn crate_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `word` occurs in `text` as a whole token: not inside a longer identifier, so `rand`
/// does not match `operand` and `Clock` does not match `ClockOffset`.
fn mentions(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

fn files_under(relative: &str) -> Vec<PathBuf> {
    let path = crate_src().join(relative);
    let mut files = Vec::new();
    if path.is_dir() {
        rust_files(&path, &mut files);
    } else {
        files.push(path);
    }
    files
}

#[test]
fn policy_modules_exist_and_are_scanned() {
    let files = files_under("policy");
    assert!(files.len() >= 7, "scanned {files:?}");
}

#[test]
fn policy_names_no_gateway_agent_audit_file_network_clock_or_randomness() {
    let forbidden = [
        "gateway",
        "agents",
        "audit",
        "SizedTradeProposal",
        "EntryMethod",
        "Confidence",
        "Evidence",
        "exchange::binance",
        "std::fs",
        "tokio",
        "reqwest",
        "Clock",
        "now_utc",
        "SystemTime",
        "Instant",
        "rand",
        "Uuid::now_v7",
    ];
    for file in files_under("policy") {
        let text = code(&file);
        for word in forbidden {
            assert!(
                !mentions(&text, word),
                "{} must not mention `{word}`",
                file.display()
            );
        }
    }
}

#[test]
fn policy_imports_only_policy_sizing_config_limits_and_domain() {
    let allowed = ["policy", "sizing", "config::limits", "domain"];
    for file in files_under("policy") {
        let text = code(&file);
        let mut rest = text.as_str();
        while let Some(at) = rest.find("crate::") {
            let tail = &rest[at + "crate::".len()..];
            let path: String = tail
                .chars()
                .take_while(|c| is_ident(*c) || *c == ':' || *c == '{')
                .collect();
            assert!(
                !path.starts_with('{'),
                "{} imports `crate::{{...}}`; name each module so the allowlist can be checked",
                file.display()
            );
            let ok = allowed
                .iter()
                .any(|a| path == *a || path.strip_prefix(a).is_some_and(|r| r.starts_with("::")));
            assert!(
                ok,
                "{} imports `crate::{path}`, outside the allowlist {allowed:?}",
                file.display()
            );
            rest = tail;
        }
    }
}

#[test]
fn allowlisted_modules_do_not_reach_the_gateway_agents_or_audit() {
    // An indirect dependency would let the engine reach a model through `sizing` or the limits.
    for relative in ["sizing.rs", "config/limits.rs", "domain"] {
        for file in files_under(relative) {
            let text = code(&file);
            for word in ["gateway", "agents", "audit"] {
                assert!(
                    !mentions(&text, word),
                    "{} must not mention `{word}`",
                    file.display()
                );
            }
        }
    }
}

#[test]
fn the_scan_helper_matches_whole_tokens_only() {
    assert!(mentions("let x = rand::random();", "rand"));
    assert!(!mentions("let operand = 1;", "rand"));
    assert!(!mentions("RuleId::ClockOffset", "Clock"));
    assert!(mentions("use crate::clock::Clock;", "Clock"));
    assert!(mentions("Uuid::now_v7()", "Uuid::now_v7"));
}
