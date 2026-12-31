//! US6 (010): `actrader kill` and the extended `actrader resume` over the request inbox
//! (contracts/cli.md). Spawned binary, loopback stubs only.

mod common;

use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use common::Home;
use common::trail::prepared_instance;
use serde_json::Value;

const UNKNOWN: &str = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";

fn run(home: &Home, args: &[&str]) -> Output {
    let mut cmd = home.command();
    cmd.args(args).stdin(Stdio::null());
    cmd.output().expect("run actrader")
}

fn code(out: &Output) -> i32 {
    out.status.code().expect("exit code")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn json(out: &Output) -> Value {
    serde_json::from_str(&stdout(out)).unwrap_or_else(|e| panic!("one JSON document: {e}"))
}

fn control_files(home: &Home, id: &str) -> Vec<String> {
    let dir = home
        .path()
        .join("state/instances")
        .join(format!("{id}.control"));
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

fn state_of(home: &Home, id: &str) -> String {
    let status = json(&run(home, &["status", id, "--json"]));
    status["instance"]["state"]
        .as_str()
        .expect("state")
        .to_owned()
}

#[test]
fn a_kill_without_exactly_one_choice_exits_2_and_changes_nothing() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    for flags in [
        &["--yes"][..],
        &["--keep-positions", "--flatten", "--yes"][..],
    ] {
        let mut args = vec!["kill", s.id.as_str()];
        args.extend_from_slice(flags);
        let out = run(&home, &args);
        assert_eq!(code(&out), 2, "{flags:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("exactly one of --keep-positions or --flatten is required"),
            "{}",
            stderr(&out)
        );
        assert!(stdout(&out).is_empty());
    }
    assert!(control_files(&home, &s.id).is_empty());
    assert_eq!(state_of(&home, &s.id), "Running");
}

#[test]
fn a_kill_without_a_terminal_or_yes_is_refused_and_changes_nothing() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let out = run(&home, &["kill", &s.id, "--keep-positions"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("confirmation required"),
        "{}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
    assert!(control_files(&home, &s.id).is_empty());
    assert_eq!(state_of(&home, &s.id), "Running");
}

#[test]
fn an_unknown_instance_exits_3() {
    let home = Home::new();
    let out = run(&home, &["kill", UNKNOWN, "--flatten", "--yes"]);
    assert_eq!(code(&out), 3, "{}", stderr(&out));
}

#[test]
fn a_kill_of_an_instance_that_is_not_running_is_refused() {
    let (home, id) = prepared_instance(0);
    let out = run(&home, &["kill", &id, "--flatten", "--yes"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let text = stderr(&out);
    assert!(text.contains(&format!("{id} is not running (")), "{text}");
    assert!(text.contains("nothing was cancelled or sold"), "{text}");
    assert!(
        text.contains("an ended Instance's position cannot be changed"),
        "{text}"
    );
    assert!(control_files(&home, &id).is_empty());
}

#[test]
fn kill_then_resume_round_trip_prints_text_and_one_json_document() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);

    let out = run(&home, &["kill", &s.id, "--keep-positions", "--yes"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("No position is open"), "{text}");
    assert!(text.contains("state: Killed"), "{text}");
    assert!(text.contains("by command line"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    assert_eq!(state_of(&home, &s.id), "Killed");
    assert!(
        control_files(&home, &s.id).is_empty(),
        "request and answer are both removed"
    );

    // A repeat kill reports the kill in force; nothing changes and the exit is 0.
    let again = run(&home, &["kill", &s.id, "--flatten", "--yes", "--json"]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    let doc = json(&again);
    assert_eq!(doc["outcome"], "no_change");
    assert_eq!(doc["reason"], Value::Null);
    assert_eq!(doc["status"]["state"], "Killed");
    assert_eq!(doc["status"]["kill"]["choice"], "keep_positions");
    assert_eq!(doc["status"]["kill"]["origin"], "command_line");
    assert!(doc["request_id"].is_string());
    assert!(doc["status"]["open_orders"].is_array());
    assert!(doc["status"]["halts"].is_array());

    // The peak flags do not belong to a Killed Instance.
    let flagged = run(
        &home,
        &["resume", &s.id, "--acknowledge", "--reset-peak", "--yes"],
    );
    assert_eq!(code(&flagged), 2, "{}", stderr(&flagged));
    assert!(
        stderr(&flagged).contains(
            "the Instance is Killed: resume from Killed first, then resume the drawdown halt with a peak choice"
        ),
        "{}",
        stderr(&flagged)
    );
    assert_eq!(state_of(&home, &s.id), "Killed");

    // Without --acknowledge nothing is sent.
    let unacknowledged = run(&home, &["resume", &s.id, "--yes"]);
    assert_eq!(code(&unacknowledged), 2, "{}", stderr(&unacknowledged));
    assert!(control_files(&home, &s.id).is_empty());

    let resumed = run(
        &home,
        &["resume", &s.id, "--acknowledge", "--yes", "--json"],
    );
    assert_eq!(code(&resumed), 0, "{}", stderr(&resumed));
    let doc = json(&resumed);
    assert_eq!(doc["outcome"], "done");
    assert_eq!(doc["status"]["kill"], Value::Null);
    assert_ne!(doc["status"]["state"], "Killed");
    assert_ne!(state_of(&home, &s.id), "Killed");

    // Resuming a Running Instance changes nothing.
    let running = run(
        &home,
        &["resume", &s.id, "--acknowledge", "--reset-peak", "--yes"],
    );
    assert_eq!(code(&running), 1, "{}", stderr(&running));
}

#[test]
fn no_answer_in_time_exits_3_and_the_request_stays_queued() {
    let home = Home::new();
    let mut s = home.start(&["BTC/USDT", "1h"]);
    let pid = s.guard.child().id().to_string();
    // A stopped process still holds its lock and answers nothing.
    assert!(
        Command::new("kill")
            .args(["-STOP", &pid])
            .status()
            .unwrap()
            .success()
    );
    let mut cmd = home.command();
    cmd.env("ACTRADER_CONTROL_WAIT_MS", "800")
        .args(["kill", &s.id, "--keep-positions", "--yes", "--json"])
        .stdin(Stdio::null());
    let began = Instant::now();
    let out = cmd.output().unwrap();
    let waited = began.elapsed();
    let queued = control_files(&home, &s.id);
    let _ = Command::new("kill").args(["-CONT", &pid]).status();

    assert_eq!(code(&out), 3, "{}", stderr(&out));
    assert!(waited >= Duration::from_millis(800), "{waited:?}");
    assert!(stderr(&out).contains("no answer yet"), "{}", stderr(&out));
    assert!(stderr(&out).contains("stays queued"), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(&format!("actrader status {}", s.id)),
        "{}",
        stderr(&out)
    );
    assert_eq!(json(&out)["outcome"], "pending");
    assert_eq!(queued.len(), 1, "{queued:?}");
}

#[test]
fn the_legacy_resume_file_is_still_honoured() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let request = home
        .path()
        .join("state/instances")
        .join(format!("{}.resume.json", s.id));
    let body = serde_json::json!({
        "format": 1,
        "peak": "reset",
        "acknowledged": true,
        "requested_at": "2026-12-28T10:00:00Z",
    });
    std::fs::write(&request, serde_json::to_vec(&body).unwrap()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while request.exists() {
        assert!(Instant::now() < deadline, "the legacy file was never read");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(state_of(&home, &s.id), "Running");
}
