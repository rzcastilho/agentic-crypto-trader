//! US2 (003): `actrader verify <ID> [--json]` through the real binary: exit codes, the three-part
//! failure on stderr, the document on stdout, and no output on the wrong stream
//! (contracts/cli.md, FR-011/012/013, NFR-7.4).

mod common;

use std::process::Output;

use common::trail::{TrailBuilder, modify_line, read_lines, remove_line, write_lines};
use common::{Home, schema};
use serde_json::Value;

/// A stopped Instance whose trail holds `entries` valid decision entries.
fn prepared(entries: u64) -> (Home, String) {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = home.command().args(["stop", &id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let scratch = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(scratch.path()).entries(entries).build();
    // `fs::copy` keeps the 0600 mode the writer gave the files.
    std::fs::copy(&built.trail, trail_of(&home, &id)).unwrap();
    std::fs::copy(&built.checkpoint, checkpoint_of(&home, &id)).unwrap();
    (home, id)
}

fn trail_of(home: &Home, id: &str) -> std::path::PathBuf {
    home.path()
        .join("state/records")
        .join(id)
        .join("trail.jsonl")
}

fn checkpoint_of(home: &Home, id: &str) -> std::path::PathBuf {
    home.path()
        .join("state/instances")
        .join(format!("{id}.checkpoint.json"))
}

fn verify(home: &Home, args: &[&str]) -> Output {
    home.command().arg("verify").args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn an_intact_trail_prints_the_summary_on_stdout_and_exits_0() {
    let (home, id) = prepared(10);
    let out = verify(&home, &[&id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.starts_with("Audit trail intact\n"), "{stdout}");
    assert!(stdout.contains(&format!("Instance:   {id}\n")), "{stdout}");
    assert!(stdout.contains("Entries:    10 checked\n"), "{stdout}");
    assert!(stdout.contains("First:      2026-12-20 "), "{stdout}");
    assert!(stdout.contains("Last:       2026-12-20 "), "{stdout}");
    assert!(!stdout.contains("Note:"), "{stdout}");
    assert_eq!(
        text(&out.stderr),
        "",
        "nothing on stderr, and no progress off a terminal"
    );
}

#[test]
fn a_trail_with_only_the_settings_entry_passes_and_a_running_instance_can_be_checked() {
    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let out = verify(&home, &[&started.id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("Entries:    1 checked\n"), "{stdout}");
    // The Instance starts on the real clock, so the year is not fixed.
    assert!(stdout.contains("First:      20"), "{stdout}");
}

#[test]
fn a_failure_goes_to_stderr_in_three_parts_with_nothing_on_stdout() {
    let (home, id) = prepared(10);
    modify_line(&trail_of(&home, &id), 3, |l| {
        l.replace("\"cycle_duration_ms\":100", "\"cycle_duration_ms\":5")
    });
    let out = verify(&home, &[&id]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout), "");
    let stderr = text(&out.stderr);
    assert!(
        stderr.starts_with("error: audit trail check failed at entry 4 (record "),
        "{stderr}"
    );
    assert!(stderr.contains("2026-12-20 "), "{stderr}");
    assert!(stderr.contains("): content altered\n"), "{stderr}");
    assert!(
        stderr.contains("  done: nothing was changed; 3 earlier entries are intact\n"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "  fix: keep the files as they are, do not run this Instance further, and restore the trail from a backup\n"
        ),
        "{stderr}"
    );
}

#[test]
fn every_kind_has_its_phrase() {
    type Damage = fn(&std::path::Path, &std::path::Path);
    let cases: Vec<(&str, Damage, &str)> = vec![
        ("removed", |t, _| remove_line(t, 4), "entry 5 ("),
        ("removed-first", |t, _| remove_line(t, 0), "entry 1 ("),
        (
            "inserted",
            |t, _| {
                let mut lines = read_lines(t);
                let copy = lines[2].clone();
                lines.insert(3, copy);
                write_lines(t, &lines);
            },
            "entry 4 (",
        ),
        (
            "truncated",
            |t, _| {
                let lines = read_lines(t);
                write_lines(t, &lines[..7]);
            },
            "entry 8",
        ),
        (
            "unreadable",
            |t, _| modify_line(t, 5, |_| "garbage".into()),
            "entry 6",
        ),
        (
            "newer",
            |t, _| {
                modify_line(t, 5, |l| l.replacen("\"v\":1", "\"v\":11", 1));
            },
            "entry 6",
        ),
        (
            "interrupted",
            |t, _| {
                let mut s = std::fs::read_to_string(t).unwrap();
                s.truncate(s.len() - 40);
                std::fs::write(t, s).unwrap();
            },
            "entry 10",
        ),
        (
            "no-trail",
            |t, _| std::fs::remove_file(t).unwrap(),
            "audit trail check failed: ",
        ),
        (
            "no-checkpoint",
            |_, c| std::fs::remove_file(c).unwrap(),
            "audit trail check failed: ",
        ),
    ];
    let phrases = [
        "the entry before this one is missing",
        "the entry before this one is missing",
        "entry out of order or inserted",
        "end of trail truncated (checkpoint expects 10 entries, trail has 7)",
        "entry cannot be read",
        "written by a newer record-format version (v11) that this version cannot read - this is not tampering",
        "final entry was only partly written (probable crash)",
        "no audit trail found at ",
        "the trail has entries but its checkpoint ",
    ];
    for ((name, damage, location), phrase) in cases.into_iter().zip(phrases) {
        let (home, id) = prepared(10);
        damage(&trail_of(&home, &id), &checkpoint_of(&home, &id));
        let out = verify(&home, &[&id]);
        assert_eq!(out.status.code(), Some(1), "{name}");
        assert_eq!(text(&out.stdout), "", "{name}");
        let stderr = text(&out.stderr);
        assert!(
            stderr.starts_with("error: audit trail check failed"),
            "{name}: {stderr}"
        );
        assert!(stderr.contains(location), "{name}: {stderr}");
        assert!(stderr.contains(phrase), "{name}: {stderr}");
        assert!(
            stderr.contains("\n  done: nothing was changed"),
            "{name}: {stderr}"
        );
        let fix = stderr
            .lines()
            .find(|l| l.starts_with("  fix: "))
            .unwrap_or_else(|| panic!("{name}: {stderr}"));
        if name == "newer" {
            assert!(fix.contains("upgrade actrader"), "{fix}");
        }
        if name == "interrupted" {
            assert!(fix.contains("earlier entries are intact"), "{fix}");
        }
    }
}

#[test]
fn a_checkpoint_behind_is_a_note_on_a_pass() {
    let (home, id) = prepared(10);
    let scratch = tempfile::tempdir().unwrap();
    let nine = TrailBuilder::new(scratch.path()).entries(9).build();
    std::fs::copy(&nine.checkpoint, checkpoint_of(&home, &id)).unwrap();
    let out = verify(&home, &[&id]);
    // The nine-entry checkpoint belongs to another chain only by instance id: same entries.
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("Note:       checkpoint behind trail by 1 entry"),
        "{}",
        text(&out.stdout)
    );
}

#[test]
fn usage_and_unknown_ids_have_their_own_exit_codes() {
    let home = Home::new();
    for args in [&[][..], &["not-a-uuid"][..], &["--bogus", "x"][..]] {
        let out = verify(&home, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(text(&out.stdout), "");
    }
    let unknown = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";
    for args in [&[unknown][..], &[unknown, "--json"][..]] {
        let out = verify(&home, args);
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        assert_eq!(text(&out.stdout), "", "no document before a result exists");
        assert_eq!(
            text(&out.stderr).lines().next().unwrap(),
            format!("error: no Instance with id {unknown}")
        );
    }
}

fn document(out: &Output) -> Value {
    let stdout = text(&out.stdout);
    assert!(!stdout.is_empty());
    let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    schema::check(schema::VERIFY_REPORT, &value).unwrap_or_else(|e| panic!("{e}\n{value:#}"));
    value
}

#[test]
fn json_output_is_one_schema_valid_document_for_pass_and_fail() {
    let (home, id) = prepared(10);
    let out = verify(&home, &[&id, "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let pass = document(&out);
    assert_eq!(pass["result"], "pass");
    assert_eq!(pass["entries_checked"], 10);
    assert_eq!(pass["instance_id"], id.as_str());
    assert_eq!(pass["failure"], Value::Null);
    assert!(pass["first_entry_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(text(&out.stderr), "");

    remove_line(&trail_of(&home, &id), 4);
    let out = verify(&home, &["--json", &id]);
    assert_eq!(out.status.code(), Some(1));
    let fail = document(&out);
    assert_eq!(fail["result"], "fail");
    assert_eq!(fail["entries_checked"], 4);
    assert_eq!(fail["failure"]["kind"], "entry_missing");
    assert_eq!(fail["failure"]["position"], 5);
    assert!(
        fail["failure"]["entry_time"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );
    // The human failure text still goes to stderr.
    assert!(text(&out.stderr).starts_with("error: audit trail check failed at entry 5"));

    std::fs::remove_file(trail_of(&home, &id)).unwrap();
    let out = verify(&home, &[&id, "--json"]);
    let gone = document(&out);
    assert_eq!(gone["failure"]["kind"], "trail_not_found");
    assert_eq!(gone["failure"]["position"], Value::Null);
}

#[test]
fn a_loosened_mode_is_warned_about_and_tightened() {
    use std::os::unix::fs::PermissionsExt as _;
    let (home, id) = prepared(3);
    let trail = trail_of(&home, &id);
    std::fs::set_permissions(&trail, std::fs::Permissions::from_mode(0o644)).unwrap();
    let out = verify(&home, &[&id, "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let report = document(&out);
    let notes = report["notes"].as_array().unwrap();
    assert!(
        notes.iter().any(|n| n["kind"] == "permission_tightened"
            && n["path"] == trail.display().to_string().as_str()),
        "{notes:?}"
    );
    let mode = std::fs::metadata(&trail).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}
