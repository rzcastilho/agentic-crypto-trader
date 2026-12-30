//! US1 (004), part 1: structural boundaries of the agent team (FR-027, research B14). A source
//! scan, because the type system alone cannot keep a module from importing something.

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

#[test]
fn agent_modules_import_no_exchange_secret_file_or_network_code() {
    let mut files = Vec::new();
    rust_files(&crate_src().join("agents"), &mut files);
    assert!(files.len() >= 7, "scanned {files:?}");
    let forbidden = [
        "crate::exchange",
        "exchange::",
        "crate::secrets",
        "secrets::",
        "std::fs",
        "tokio::fs",
        "reqwest",
        "std::net",
        "tokio::net",
        "tungstenite",
        "hyper",
    ];
    for file in files {
        let text = code(&file);
        for word in forbidden {
            assert!(
                !text.contains(word),
                "{} must not mention `{word}`",
                file.display()
            );
        }
    }
}

#[test]
fn sizing_is_pure_it_imports_no_gateway() {
    let text = code(&crate_src().join("sizing.rs"));
    for word in ["gateway", "crate::agents", "std::fs", "Clock", "tokio"] {
        assert!(!text.contains(word), "sizing.rs must not mention `{word}`");
    }
}

// ---- US3: the credential has one door (FR-027, FR-031) -------------------------------------

fn all_sources() -> Vec<PathBuf> {
    let mut files = Vec::new();
    rust_files(&crate_src(), &mut files);
    files
}

/// Code of `path` up to its `#[cfg(test)]` module: test code may build a secret to prove a point.
fn production_code(path: &Path) -> String {
    let text = code(path);
    match text.find("#[cfg(test)]") {
        Some(at) => text[..at].to_owned(),
        None => text,
    }
}

#[test]
fn the_credential_is_read_out_in_exactly_one_place_the_anthropic_adapter() {
    let sites: Vec<String> = all_sources()
        .iter()
        // The notification webhook destination (feature 013) is its own secret, read only by the
        // notification channel; it is not the AI credential.
        .filter(|file| !file.display().to_string().contains("/notify/"))
        .flat_map(|file| {
            let calls = production_code(file).matches("expose_secret()").count();
            std::iter::repeat_n(file.display().to_string(), calls)
        })
        .collect();
    assert_eq!(sites.len(), 1, "expose_secret() call sites: {sites:?}");
    assert!(
        sites[0].ends_with("gateway/anthropic.rs"),
        "the one site is the adapter, not {}",
        sites[0]
    );
}

#[test]
fn agents_see_text_in_and_text_out_never_a_credential_or_a_provider() {
    let mut files = Vec::new();
    rust_files(&crate_src().join("agents"), &mut files);
    for file in files {
        let text = code(&file);
        for word in [
            "secrecy",
            "SecretString",
            "AiCredential",
            "ModelProvider",
            "AnthropicProvider",
            "ProviderRequest",
        ] {
            assert!(
                !text.contains(word),
                "{} must not mention `{word}`",
                file.display()
            );
        }
    }
}

#[test]
fn only_the_gateway_and_the_start_wiring_name_the_production_provider() {
    for file in all_sources() {
        let path = file.display().to_string();
        if path.ends_with("gateway/anthropic.rs") || path.ends_with("instance.rs") {
            continue;
        }
        assert!(
            !production_code(&file).contains("AnthropicProvider"),
            "{path} reaches the provider around the gateway"
        );
    }
}

// ---- 008: one door to another program ------------------------------------------------------

#[test]
fn only_the_claude_code_adapter_starts_a_process() {
    for file in all_sources() {
        let path = file.display().to_string();
        if path.ends_with("gateway/claude_code.rs") {
            continue;
        }
        let text = production_code(&file);
        for word in ["process::Command", "Command::new", "process::{Command"] {
            assert!(!text.contains(word), "{path} mentions `{word}`");
        }
    }
}

#[test]
fn only_the_adapter_and_the_start_wiring_name_the_claude_code_provider() {
    for file in all_sources() {
        let path = file.display().to_string();
        if path.ends_with("gateway/claude_code.rs") || path.ends_with("instance.rs") {
            continue;
        }
        assert!(
            !production_code(&file).contains("ClaudeCodeProvider"),
            "{path} reaches the provider around the gateway"
        );
    }
}

// ---- 009: the Operator decides, no model does ----------------------------------------------

#[test]
fn the_approval_module_imports_nothing_from_the_gateway_the_agents_or_a_provider() {
    let mut files = Vec::new();
    rust_files(&crate_src().join("approval"), &mut files);
    assert!(files.len() >= 7, "scanned {files:?}");
    let forbidden = [
        "gateway",
        "crate::agents",
        "agents::",
        "ModelProvider",
        "AnthropicProvider",
        "ClaudeCodeProvider",
        "ProviderRequest",
        "AiCredential",
        "reqwest",
    ];
    for file in files {
        let text = code(&file);
        for word in forbidden {
            assert!(
                !text.contains(word),
                "{} must not mention `{word}`",
                file.display()
            );
        }
    }
}
