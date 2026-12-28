//! US2 (003): `status` gains an Audit section (human) and an additive `audit` object (JSON) read
//! from the checkpoint and the trail's tail, without a full verification; it warns about and
//! tightens widened modes (contracts/cli.md, SC-007, FR-036/037, research A18).

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::process::Output;

use common::Home;
use common::trail::{
    TrailBuilder, checkpoint_path, modify_line, prepared_instance, records_path, trail_path,
};
use serde_json::Value;

fn status(home: &Home, id: &str, json: bool) -> Output {
    let mut command = home.command();
    command.args(["status", id]);
    if json {
        command.arg("--json");
    }
    command.env("TZ", "America/Sao_Paulo");
    command.output().unwrap()
}

fn human(home: &Home, id: &str) -> String {
    let out = status(home, id, false);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn audit_json(home: &Home, id: &str) -> Value {
    let out = status(home, id, true);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(doc["instance"].is_object(), "existing fields stay");
    doc["audit"].clone()
}

#[test]
fn the_audit_section_shows_entries_last_entry_checkpoint_location_and_failures() {
    let (home, id) = prepared_instance(10);
    let text = human(&home, &id);
    let records = records_path(&home, &id);
    let section = text
        .split("\nAudit:\n")
        .nth(1)
        .unwrap_or_else(|| panic!("no Audit section:\n{text}"));
    assert_eq!(
        section,
        format!(
            "  Entries:      10\n  Last entry:   2026-12-20 13:50:00 -03 (America/Sao_Paulo)\n  Checkpoint:   ok\n  Location:     {}\n  Log failures: 0\n",
            records.display()
        )
    );
}

#[test]
fn a_new_instance_has_no_entries_yet() {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let text = human(&home, &started.id);
    assert!(
        text.contains("  Entries:      0\n  Last entry:   none\n  Checkpoint:   ok\n"),
        "{text}"
    );
    let audit = audit_json(&home, &started.id);
    assert_eq!(audit["entries"], 0);
    assert_eq!(audit["last_entry_at"], Value::Null);
}

#[test]
fn the_json_audit_object_has_the_contract_fields() {
    let (home, id) = prepared_instance(1_204);
    let audit = audit_json(&home, &id);
    let object = audit.as_object().unwrap();
    let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "checkpoint",
            "entries",
            "last_entry_at",
            "location",
            "oplog_write_failures",
            "permission_warnings"
        ]
    );
    assert_eq!(audit["entries"], 1_204);
    assert!(audit["last_entry_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        audit["checkpoint"],
        serde_json::json!({"state": "ok", "behind_by": 0})
    );
    assert_eq!(
        audit["location"],
        records_path(&home, &id).display().to_string().as_str()
    );
    assert_eq!(audit["oplog_write_failures"], 0);
    assert_eq!(audit["permission_warnings"], serde_json::json!([]));
    assert!(human(&home, &id).contains("  Entries:      1,204\n"));
}

#[test]
fn a_checkpoint_behind_or_missing_is_said_so() {
    let (home, id) = prepared_instance(10);
    let scratch = tempfile::tempdir().unwrap();
    let nine = TrailBuilder::new(scratch.path()).entries(9).build();
    std::fs::copy(&nine.checkpoint, checkpoint_path(&home, &id)).unwrap();
    assert!(human(&home, &id).contains("  Checkpoint:   behind trail by 1 entry\n"));
    assert_eq!(
        audit_json(&home, &id)["checkpoint"],
        serde_json::json!({"state": "behind", "behind_by": 1})
    );

    std::fs::remove_file(checkpoint_path(&home, &id)).unwrap();
    assert!(human(&home, &id).contains("  Checkpoint:   missing\n"));
    assert_eq!(audit_json(&home, &id)["checkpoint"]["state"], "missing");
}

#[test]
fn status_reads_the_tail_and_does_not_verify_the_whole_trail() {
    let (home, id) = prepared_instance(10);
    modify_line(&trail_path(&home, &id), 2, |l| {
        l.replace("\"cycle_duration_ms\":100", "\"cycle_duration_ms\":2")
    });
    let text = human(&home, &id);
    assert!(text.contains("  Entries:      10\n"), "{text}");
    assert!(text.contains("  Checkpoint:   ok\n"), "{text}");
}

#[test]
fn a_widened_mode_is_warned_about_then_tightened() {
    let (home, id) = prepared_instance(3);
    let trail = trail_path(&home, &id);
    std::fs::set_permissions(&trail, std::fs::Permissions::from_mode(0o644)).unwrap();
    let text = human(&home, &id);
    let warning = text
        .lines()
        .find(|l| l.starts_with("  warning: "))
        .unwrap_or_else(|| panic!("no warning in:\n{text}"));
    assert!(warning.contains(&trail.display().to_string()), "{warning}");
    assert_eq!(
        std::fs::metadata(&trail).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        !human(&home, &id).contains("warning:"),
        "tightened, so quiet the second time"
    );

    std::fs::set_permissions(&trail, std::fs::Permissions::from_mode(0o666)).unwrap();
    let audit = audit_json(&home, &id);
    assert_eq!(
        audit["permission_warnings"],
        serde_json::json!([trail.display().to_string()])
    );
    assert_eq!(
        std::fs::metadata(&trail).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn an_instance_without_a_record_store_has_a_null_audit_object_and_no_section() {
    let (home, id) = prepared_instance(2);
    std::fs::remove_dir_all(records_path(&home, &id)).unwrap();
    assert!(!human(&home, &id).contains("Audit:"));
    assert_eq!(audit_json(&home, &id), Value::Null);
}

// ---- feature 009: `record show` prints the Approval section ---------------------------------

mod approval_record_show {
    use super::*;
    use actrader::approval::threshold::AutonomyThreshold;
    use common::gated::run_parked;

    fn show(args: &[&str], run: &common::gated::ParkedRun) -> (String, String) {
        let (home, id) = common::trail::prepared_instance(1);
        std::fs::copy(&run.trail, common::trail::trail_path(&home, &id)).expect("copy trail");
        std::fs::copy(&run.checkpoint, common::trail::checkpoint_path(&home, &id))
            .expect("copy checkpoint");
        let out = home
            .command()
            .args(["record", "show", &id])
            .args(args)
            .output()
            .expect("run record show");
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    #[test]
    fn the_approval_section_comes_after_the_policy_results_and_before_the_execution() {
        let run = run_parked(Some(AutonomyThreshold::Limit("50".parse().unwrap())), true);
        let (text, stderr) = show(&["--id", &run.record_id], &run);
        assert!(text.contains("\nApproval\n"), "{text}\n{stderr}");
        assert!(text.contains(&run.request_id.clone().unwrap()));
        assert!(text.contains("Status:     approved"));
        assert!(text.contains(&format!("Re-check {}:1 \u{2014} passed", run.record_id)));
        let policy = text.find("Policy").expect("policy results");
        let approval = text.find("\nApproval\n").unwrap();
        assert!(policy < approval, "{text}");
        let json = show(&["--id", &run.record_id, "--json"], &run).0;
        let value: serde_json::Value = serde_json::from_str(&json).expect("json");
        assert_eq!(value["approval"]["status"], "approved");
        assert_eq!(value["approval"]["display_status"], "approved");
    }

    #[test]
    fn a_record_without_a_request_prints_no_approval_section() {
        let run = run_parked(None, false);
        let (text, _) = show(&["--id", &run.record_id], &run);
        assert!(!text.contains("\nApproval\n"), "{text}");
        let json = show(&["--id", &run.record_id, "--json"], &run).0;
        let value: serde_json::Value = serde_json::from_str(&json).expect("json");
        assert!(value["approval"].is_null());
    }
}

// ---- feature 009: the autonomy threshold and where it came from (FR-003) --------------------

mod autonomy_threshold {
    use super::*;
    use actrader::approval::threshold::AutonomyThreshold;
    use actrader::audit::record::{ApprovalEntry, ApprovalEvent, ThresholdChanged};
    use actrader::audit::trail::TrailWriter;
    use actrader::clock::ManualClock;
    use actrader::ids::{IdGenerator, SequenceIdGenerator};
    use time::macros::datetime;

    fn change(home: &Home, id: &str, previous: AutonomyThreshold, new: AutonomyThreshold) {
        let ids = SequenceIdGenerator::new();
        let at = datetime!(2026-12-27 10:12:04 UTC);
        let clock = std::sync::Arc::new(ManualClock::new(at));
        let mut writer =
            TrailWriter::open(&trail_path(home, id), &checkpoint_path(home, id), clock)
                .expect("the prepared trail opens");
        let entry = ApprovalEntry::new(
            ids.next_id(),
            id.parse().expect("instance id"),
            at,
            ApprovalEvent::ThresholdChanged(ThresholdChanged {
                previous,
                new,
                initiator: "Operator".to_owned(),
                session: "1f2e3d4c5b6a7988".to_owned(),
                confirmed: false,
            }),
        );
        writer.append_approval(&entry).expect("append");
    }

    #[test]
    fn a_new_paper_instance_says_unlimited_by_default() {
        let home = Home::new();
        let started = home.start(&["BTC/USDT", "1h"]);
        let text = human(&home, &started.id);
        assert!(
            text.contains("Autonomy threshold: unlimited (default (paper))\n"),
            "{text}"
        );
        let out = status(&home, &started.id, true);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            doc["autonomy_threshold"],
            serde_json::json!({
                "value": "unlimited", "quote": "USDT", "source": "default",
                "mode": "paper", "changed_at": null
            })
        );
    }

    #[test]
    fn a_change_from_the_dashboard_shows_its_value_and_when() {
        let (home, id) = prepared_instance(3);
        change(
            &home,
            &id,
            AutonomyThreshold::Unlimited,
            AutonomyThreshold::Limit("50".parse().unwrap()),
        );
        let text = human(&home, &id);
        assert!(
            text.contains("Autonomy threshold: 50 USDT (dashboard, 2026-12-27T10:12:04Z)\n"),
            "{text}"
        );
        let out = status(&home, &id, true);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            doc["autonomy_threshold"],
            serde_json::json!({
                "value": "50", "quote": "USDT", "source": "dashboard",
                "mode": null, "changed_at": "2026-12-27T10:12:04Z"
            })
        );
    }
}
