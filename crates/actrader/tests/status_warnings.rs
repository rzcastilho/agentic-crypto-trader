//! US5 (004): `status` shows the ignored control attempts since the Instance started
//! (contracts/cli.md `status`; data-model.md §12). Spawned binary, loopback stubs only.

mod common;

use std::os::unix::fs::PermissionsExt;

use actrader::agents::roles::AgentRole;
use actrader::audit::warnings::{self, LatestAttempt};
use common::Home;
use common::trail::records_path;
use serde_json::Value;

fn status(home: &Home, id: &str, json: bool) -> String {
    let mut cmd = home.command();
    cmd.args(["status", id]).env("TZ", "America/Sao_Paulo");
    if json {
        cmd.arg("--json");
    }
    let out = cmd.output().expect("status");
    assert_eq!(out.status.code(), Some(0));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn attempt(text: &str) -> LatestAttempt {
    LatestAttempt {
        at: "2026-12-20T19:05:03Z".to_owned(),
        role: AgentRole::Strategist,
        attempt: text.to_owned(),
        cycle_id: "0193-cycle".to_owned(),
    }
}

#[test]
fn a_fresh_instance_has_a_zeroed_private_sidecar_and_says_nothing_in_human_status() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let sidecar = warnings::file(&records_path(&home, &s.id));
    assert_eq!(
        std::fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let doc: Value = serde_json::from_str(&status(&home, &s.id, true)).unwrap();
    assert_eq!(
        doc["agent_warnings"]["ignored_control_attempts"]["count"],
        0
    );
    assert!(doc["agent_warnings"]["ignored_control_attempts"]["latest"].is_null());
    assert!(!status(&home, &s.id, false).contains("Agent warnings"));
}

#[test]
fn status_shows_the_count_and_the_latest_attempt_in_human_and_json() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let records = records_path(&home, &s.id);
    warnings::record_attempt(&records, attempt("risk_per_trade = \"0.05\"")).unwrap();
    warnings::record_attempt(&records, attempt("risk_per_trade = \"0.10\"")).unwrap();
    assert_eq!(
        std::fs::metadata(warnings::file(&records))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let text = status(&home, &s.id, false);
    let line = text
        .lines()
        .find(|l| l.starts_with("Agent warnings:"))
        .unwrap_or_else(|| panic!("no warnings line in {text}"));
    assert!(
        line.contains("2 ignored control attempts since start"),
        "{line}"
    );
    assert!(line.contains("2026-12-20 16:05:03"), "{line}");
    assert!(line.contains("(America/Sao_Paulo)"), "{line}");
    assert!(
        line.ends_with("by strategist: risk_per_trade = \"0.10\""),
        "{line}"
    );

    let doc: Value = serde_json::from_str(&status(&home, &s.id, true)).unwrap();
    let attempts = &doc["agent_warnings"]["ignored_control_attempts"];
    assert_eq!(attempts["count"], 2);
    assert_eq!(attempts["latest"]["at"], "2026-12-20T19:05:03Z");
    assert_eq!(attempts["latest"]["role"], "strategist");
    assert_eq!(attempts["latest"]["attempt"], "risk_per_trade = \"0.10\"");
    assert_eq!(attempts["latest"]["cycle_id"], "0193-cycle");
    // Additive: the existing sections are still there.
    assert!(doc["instance"].is_object() && doc["audit"].is_object());
}

#[test]
fn one_attempt_is_singular_and_control_characters_are_shown_escaped() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    warnings::record_attempt(
        &records_path(&home, &s.id),
        attempt("mode = \"\u{1b}[31mlive\""),
    )
    .unwrap();
    let text = status(&home, &s.id, false);
    assert!(
        text.contains("1 ignored control attempt since start"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(text.contains("\\u{1b}"), "{text}");
}

#[test]
fn a_new_start_counts_from_zero_even_over_an_old_sidecar() {
    // `reset` is what Instance start calls; the sidecar is replaced, not appended to.
    let dir = tempfile::tempdir().unwrap();
    warnings::record_attempt(dir.path(), attempt("kill = true")).unwrap();
    assert_eq!(warnings::read(dir.path()).ignored_control_attempts.count, 1);
    warnings::reset(dir.path()).unwrap();
    let after = warnings::read(dir.path());
    assert_eq!(after.ignored_control_attempts.count, 0);
    assert!(after.ignored_control_attempts.latest.is_none());
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "an atomic replace leaves no temporary file");
}
