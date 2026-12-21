//! US3 (004): `status` says where the AI credential is, never what it is, and lists the `ai.*`
//! settings with their sources (contracts/cli.md `status`). Spawned binary, loopback stubs only.

mod common;

use std::os::unix::fs::PermissionsExt;

use common::Home;
use serde_json::Value;

const CANARY: &str = "sk-ant-canary-status-31";

fn status(home: &Home, id: &str, json: bool) -> String {
    let mut cmd = home.command();
    cmd.args(["status", id]);
    if json {
        cmd.arg("--json");
    }
    let out = cmd.output().expect("status");
    assert_eq!(out.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(CANARY));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn the_environment_credential_is_reported_by_source_and_never_by_value() {
    let home = Home::new().with_ai_key(Some(CANARY));
    let s = home.start(&["BTC/USDT", "1h"]);
    let text = status(&home, &s.id, false);
    assert!(
        text.contains("ai credential: found (environment)"),
        "{text}"
    );
    assert!(text.contains("ai.model.standard"), "{text}");
    assert!(text.contains("ai.tier.strategist"), "{text}");
    assert!(!text.contains(CANARY));
    assert!(
        !tree_contains(&home.path().join("state"), CANARY),
        "the credential leaked into the trail, oplog or records"
    );

    let json = status(&home, &s.id, true);
    assert!(!json.contains(CANARY));
    let doc: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(doc["ai_credential"]["found"], true);
    assert_eq!(doc["ai_credential"]["source"], "environment");
    let keys: Vec<&str> = doc["instance"]["settings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["key"].as_str())
        .filter(|k| k.starts_with("ai."))
        .collect();
    assert_eq!(keys.len(), 11, "{keys:?}");
}

#[test]
fn the_store_credential_is_reported_as_the_secret_store() {
    let home = Home::new().with_ai_key(None);
    let path = home.path().join("config").join("secrets.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, format!("ai_provider_api_key = \"{CANARY}\"\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let s = home.start(&["BTC/USDT", "1h"]);
    let text = status(&home, &s.id, false);
    assert!(
        text.contains("ai credential: found (secret store)"),
        "{text}"
    );
    let doc: Value = serde_json::from_str(&status(&home, &s.id, true)).unwrap();
    assert_eq!(doc["ai_credential"]["source"], "secret store");
    // The Instance's own files never carry it either.
    let state = home.path().join("state");
    assert!(
        !tree_contains(&state, CANARY),
        "the credential leaked into state"
    );
}

fn tree_contains(dir: &std::path::Path, needle: &str) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            if p.is_dir() {
                tree_contains(&p, needle)
            } else {
                std::fs::read(&p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(needle))
            }
        })
}

#[test]
fn without_a_credential_status_says_not_found() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    // The same home, asked from a shell that no longer has the variable.
    let out = home
        .command()
        .env_remove("ACTRADER_AI_API_KEY")
        .args(["status", &s.id])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("ai credential: not found"), "{text}");
}
