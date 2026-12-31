//! Feature 014, recovery authority boundary (Constitution I, FR-024): recovery is deterministic
//! and model-free, so `src/recovery/` imports nothing from `gateway` or `agents`; and the risk
//! gate and executor never reach into the summary rendering, so a rendered summary cannot become
//! an input to a trading decision. A source scan, because the type system alone cannot keep a
//! module from importing something.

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

fn src_files(module: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    rust_files(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(module),
        &mut files,
    );
    files.sort();
    files
}

/// Source text without line comments, so prose that names a forbidden path is not a violation.
fn code(source: &str) -> String {
    source
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn skip_space(chars: &[char], i: &mut usize) {
    while chars.get(*i).is_some_and(|c| c.is_whitespace()) {
        *i += 1;
    }
}

/// Read one use tree after `prefix`: a name, a name followed by `::` and a tree, `*`, or a
/// `{...}` group of trees. Leaves are pushed to `out`; `self` stands for the prefix itself.
fn use_tree(chars: &[char], i: &mut usize, prefix: &[String], out: &mut Vec<Vec<String>>) {
    skip_space(chars, i);
    match chars.get(*i) {
        Some('{') => {
            *i += 1;
            loop {
                skip_space(chars, i);
                match chars.get(*i) {
                    None => return,
                    Some('}') => {
                        *i += 1;
                        return;
                    }
                    Some(',') => *i += 1,
                    Some(_) => {
                        let before = *i;
                        use_tree(chars, i, prefix, out);
                        if *i == before {
                            *i += 1;
                        }
                    }
                }
            }
        }
        Some('*') => {
            *i += 1;
            out.push([prefix, &["*".to_owned()]].concat());
        }
        Some(c) if is_ident(*c) => {
            let begin = *i;
            while chars.get(*i).is_some_and(|c| is_ident(*c)) {
                *i += 1;
            }
            let name: String = chars[begin..*i].iter().collect();
            skip_space(chars, i);
            if chars.get(*i) == Some(&':') && chars.get(*i + 1) == Some(&':') {
                *i += 2;
                use_tree(chars, i, &[prefix, &[name]].concat(), out);
                return;
            }
            out.push(if name == "self" {
                prefix.to_vec()
            } else {
                [prefix, &[name]].concat()
            });
            // `path as alias`: the alias is not a path.
            let rest: String = chars[*i..].iter().take(3).collect();
            if rest.starts_with("as") && rest.chars().nth(2).is_some_and(char::is_whitespace) {
                *i += 2;
                skip_space(chars, i);
                while chars.get(*i).is_some_and(|c| is_ident(*c)) {
                    *i += 1;
                }
            }
        }
        _ => {}
    }
}

/// Every `crate::` path the (comment-free) source names, as module segments, with `use` groups
/// expanded: `use crate::{a, b::c};` gives `[a]` and `[b, c]`.
fn crate_paths(source: &str) -> Vec<Vec<String>> {
    const NEEDLE: &str = "crate::";
    let chars: Vec<char> = source.chars().collect();
    let needle: Vec<char> = NEEDLE.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at + needle.len() <= chars.len() {
        // A whole token only: `my_crate::x` is not ours.
        if chars[at..at + needle.len()] == needle[..] && (at == 0 || !is_ident(chars[at - 1])) {
            at += needle.len();
            use_tree(&chars, &mut at, &[], &mut out);
        } else {
            at += 1;
        }
    }
    out
}

/// The `crate::` paths in `source` that start with one of the `forbidden` segment lists.
fn violations(source: &str, forbidden: &[&[&str]]) -> Vec<String> {
    crate_paths(source)
        .into_iter()
        .filter(|path| {
            forbidden
                .iter()
                .any(|f| path.len() >= f.len() && path.iter().zip(f.iter()).all(|(a, b)| a == b))
        })
        .map(|path| format!("crate::{}", path.join("::")))
        .collect()
}

const RECOVERY_FORBIDDEN: [&[&str]; 2] = [&["gateway"], &["agents"]];
const RENDERING_FORBIDDEN: [&[&str]; 1] = [&["recovery", "summary"]];

fn scan(module: &str, forbidden: &[&[&str]]) -> Vec<String> {
    src_files(module)
        .iter()
        .flat_map(|file| {
            let text = std::fs::read_to_string(file).unwrap();
            violations(&text, forbidden)
                .into_iter()
                .map(|path| format!("{}: {path}", file.display()))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn a_recovery_module_importing_the_gateway_or_agents_is_flagged() {
    for source in [
        "use crate::gateway::Gateway;",
        "use crate::agents::roles::AgentRole;",
        "use crate::{clock::Clock, gateway};",
        "use crate::{ids, agents::{roles::View, Team}};",
        "fn f() { let _ = crate::gateway::usage::ai_cost; }",
        "use crate::\n    gateway::usage;",
    ] {
        assert!(
            !violations(&code(source), &RECOVERY_FORBIDDEN).is_empty(),
            "{source:?} must be flagged"
        );
    }
}

#[test]
fn policy_or_execution_importing_the_summary_rendering_is_flagged() {
    for source in [
        "use crate::recovery::summary::render;",
        "use crate::recovery::{summary, RecoveryGate};",
        "use crate::recovery::summary;",
        "use crate::{recovery::summary::Summary, clock::Clock};",
    ] {
        assert!(
            !violations(&code(source), &RENDERING_FORBIDDEN).is_empty(),
            "{source:?} must be flagged"
        );
    }
}

#[test]
fn allowed_imports_and_prose_are_not_flagged() {
    for source in [
        "use crate::clock::Clock;",
        "use crate::{audit::trail::TrailWriter, ids::IdGenerator};",
        "use crate::recovery::RecoveryGate;",
        "use crate::recovery::{RecoveryGate, matcher::Match};",
        "// use crate::gateway::Gateway;",
        "use crate::exchange::types::Order; // not crate::agents",
        "use crate::gateway_like::Thing; use crate::agentsmith::X;",
    ] {
        assert!(
            violations(&code(source), &RECOVERY_FORBIDDEN).is_empty(),
            "{source:?} must not be flagged for recovery"
        );
        assert!(
            violations(&code(source), &RENDERING_FORBIDDEN).is_empty(),
            "{source:?} must not be flagged for rendering"
        );
    }
}

#[test]
fn the_scanner_reads_use_groups_into_paths() {
    let mut paths = crate_paths("use crate::{a, b::{c, d}, e::*, f::{self}};");
    paths.sort();
    let want: Vec<Vec<String>> = [
        vec!["a"],
        vec!["b", "c"],
        vec!["b", "d"],
        vec!["e", "*"],
        vec!["f"],
    ]
    .into_iter()
    .map(|p| p.into_iter().map(str::to_owned).collect())
    .collect();
    assert_eq!(paths, want);
}

#[test]
fn recovery_modules_import_nothing_from_the_gateway_or_agents() {
    let files = src_files("recovery");
    // The final module set: a module that is renamed or dropped must be noticed here, so the
    // scan never quietly covers less than the feature ships.
    for name in [
        "mod",
        "choice",
        "fresh",
        "liveness",
        "matcher",
        "missed",
        "reconcile",
        "siblings",
        "summary",
        "unsure",
    ] {
        assert!(
            files.iter().any(|f| f.ends_with(format!("{name}.rs"))),
            "src/recovery/{name}.rs is missing; scanned {files:?}"
        );
    }
    let found = scan("recovery", &RECOVERY_FORBIDDEN);
    assert!(
        found.is_empty(),
        "recovery must stay model-free: {found:#?}"
    );
}

#[test]
fn policy_and_execution_import_no_summary_rendering() {
    for module in ["policy", "execution", "approval", "domain", "exchange"] {
        assert!(!src_files(module).is_empty(), "src/{module}/ is missing");
        let found = scan(module, &RENDERING_FORBIDDEN);
        assert!(
            found.is_empty(),
            "{module} must not render summaries: {found:#?}"
        );
    }
}
