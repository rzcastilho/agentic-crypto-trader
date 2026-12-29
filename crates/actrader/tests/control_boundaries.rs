//! Feature 010, control boundaries: structural limits of `src/control/` (plan.md "Constitution
//! Check"; Constitution I and III). The control desk decides and records Operator controls; it
//! never reaches an AI provider, the gateway, the agents, the news fetchers, a network client, or
//! the dashboard that calls it. A source scan, because the type system alone cannot keep a module
//! from importing something.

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

fn control_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src/control"),
        &mut files,
    );
    files.sort();
    files
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `word` occurs in `text` as a whole token: not inside a longer identifier.
fn mentions(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// The top-level modules of this crate that `src/control/` may import from.
const ALLOWED: [&str; 8] = [
    "approval",
    "audit",
    "clock",
    "control",
    "domain",
    "execution",
    "ids",
    "policy",
];

/// Plain `crate::` paths, without the module groups, that are fine too.
const ALLOWED_LEAVES: [&str; 2] = ["paths", "error"];

#[test]
fn the_control_modules_exist_and_are_scanned() {
    let names: Vec<String> = control_files()
        .iter()
        .map(|f| f.file_name().and_then(|n| n.to_str()).unwrap().to_owned())
        .collect();
    for expected in [
        "mod.rs",
        "desk.rs",
        "flatten.rs",
        "fold.rs",
        "inbox.rs",
        "request.rs",
        "validate.rs",
        "confirm.rs",
        "banner.rs",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "src/control/{expected} is missing; scanned {names:?}"
        );
    }
}

#[test]
fn control_names_no_gateway_provider_agents_news_dashboard_or_network_client() {
    let forbidden = [
        "crate::gateway",
        "crate::agents",
        "crate::news",
        "crate::dashboard",
        "crate::market",
        "crate::exchange",
        "reqwest",
        "hyper",
        "axum",
        "tokio_tungstenite",
        "anthropic",
        "Anthropic",
        "openai",
        "OpenAI",
    ];
    for file in control_files() {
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
fn imports_stay_inside_the_allowlist() {
    for file in control_files() {
        let text = code(&file);
        let mut rest = text.as_str();
        while let Some(at) = rest.find("crate::") {
            let tail = &rest[at + "crate::".len()..];
            let module: String = tail.chars().take_while(|&c| is_ident(c)).collect();
            assert!(
                !module.is_empty(),
                "{} imports `crate::{{..}}`; name the module so the allowlist can be checked",
                file.display()
            );
            assert!(
                ALLOWED.contains(&module.as_str()) || ALLOWED_LEAVES.contains(&module.as_str()),
                "{} imports `crate::{module}`, outside the allowlist {ALLOWED:?} and {ALLOWED_LEAVES:?}",
                file.display()
            );
            rest = tail;
        }
    }
}

#[test]
fn the_scan_helper_matches_whole_tokens_only() {
    assert!(mentions("use crate::gateway::x;", "crate::gateway"));
    assert!(!mentions("use crate::gateway_extra;", "crate::gateway"));
    assert!(!mentions("let hypertext = 1;", "hyper"));
    assert!(mentions("use hyper::Body;", "hyper"));
}
