//! US2 (003): every time shown to a person is local with the zone named; every stored or JSON
//! time is UTC with `Z` (SC-006, FR-018/019). The zone is pinned per run with `TZ`, so no test
//! depends on the machine's own zone.

mod common;

use actrader::clock::local;
use common::trail::{local_zone, prepared_instance, with_zone};
use serde_json::Value;
use time::macros::datetime;

fn run(home: &common::Home, zone: &str, args: &[&str]) -> std::process::Output {
    let mut command = home.command();
    command.args(args);
    with_zone(&mut command, zone);
    command.output().unwrap()
}

fn stdout(out: &std::process::Output) -> String {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Entry 1 is written at 16:05:00.3 UTC and entry 10 at 16:50:00.3 UTC on 2026-12-20.
const EXPECTED: [(&str, &str, &str); 3] = [
    (
        "America/Sao_Paulo",
        "2026-12-20 13:05:00 -03 (America/Sao_Paulo)",
        "2026-12-20 13:50:00 -03 (America/Sao_Paulo)",
    ),
    (
        "Europe/London",
        "2026-12-20 16:05:00 UTC (Europe/London)",
        "2026-12-20 16:50:00 UTC (Europe/London)",
    ),
    (
        "Asia/Kolkata",
        "2026-12-20 21:35:00 +05:30 (Asia/Kolkata)",
        "2026-12-20 22:20:00 +05:30 (Asia/Kolkata)",
    ),
];

#[test]
fn verify_names_the_zone_in_each_pinned_zone() {
    let (home, id) = prepared_instance(10);
    for (zone, first, last) in EXPECTED {
        let out = stdout(&run(&home, zone, &["verify", &id]));
        assert!(
            out.contains(&format!("First:      {first}\n")),
            "{zone}: {out}"
        );
        assert!(
            out.contains(&format!("Last:       {last}\n")),
            "{zone}: {out}"
        );
    }
}

#[test]
fn a_failure_names_the_entry_time_in_the_zone() {
    let (home, id) = prepared_instance(10);
    common::trail::modify_line(&common::trail::trail_path(&home, &id), 0, |l| {
        l.replace("\"cycle_duration_ms\":100", "\"cycle_duration_ms\":1")
    });
    for (zone, first, _) in EXPECTED {
        let out = run(&home, zone, &["verify", &id]);
        assert_eq!(out.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(&format!("; {first})")), "{zone}: {stderr}");
    }
}

#[test]
fn status_names_the_zone_in_each_pinned_zone() {
    let (home, id) = prepared_instance(10);
    for (zone, _, last) in EXPECTED {
        let out = stdout(&run(&home, zone, &["status", &id]));
        assert!(
            out.contains(&format!("  Last entry:   {last}\n")),
            "{zone}: {out}"
        );
    }
}

#[test]
fn json_times_stay_utc_with_z_whatever_the_zone() {
    let (home, id) = prepared_instance(10);
    for (zone, _, _) in EXPECTED {
        let verify: Value =
            serde_json::from_str(&stdout(&run(&home, zone, &["verify", &id, "--json"]))).unwrap();
        assert_eq!(verify["first_entry_at"], "2026-12-20T16:05:00.3Z", "{zone}");
        assert_eq!(verify["last_entry_at"], "2026-12-20T16:50:00.3Z", "{zone}");
        let status: Value =
            serde_json::from_str(&stdout(&run(&home, zone, &["status", &id, "--json"]))).unwrap();
        assert_eq!(
            status["audit"]["last_entry_at"], "2026-12-20T16:50:00.3Z",
            "{zone}"
        );
    }
    // What is stored is UTC too.
    let lines = common::trail::read_lines(&common::trail::trail_path(&home, &id));
    let first: Value = serde_json::from_str(&lines[0]).unwrap();
    for field in ["cycle_time", "candle_close_time", "written_at"] {
        assert!(
            first["entry"][field].as_str().unwrap().ends_with('Z'),
            "{field}"
        );
    }
}

#[test]
fn an_unknown_zone_shows_utc_and_says_so() {
    let (home, id) = prepared_instance(3);
    let out = stdout(&run(&home, "Not/AZone", &["verify", &id]));
    assert!(
        out.contains("First:      2026-12-20 16:05:00 UTC (UTC)\n"),
        "{out}"
    );
}

#[test]
fn daylight_saving_changes_the_offset_but_not_the_zone_name() {
    let london = local_zone("Europe/London");
    assert_eq!(
        local::format(datetime!(2026-07-01 12:00:00 UTC), &london),
        "2026-07-01 13:00:00 +01 (Europe/London)"
    );
    assert_eq!(
        local::format(datetime!(2026-12-20 12:00:00 UTC), &london),
        "2026-12-20 12:00:00 UTC (Europe/London)"
    );
    let sao_paulo = local_zone("America/Sao_Paulo");
    assert_eq!(
        local::format(datetime!(2026-12-20 19:05:00 UTC), &sao_paulo),
        "2026-12-20 16:05:00 -03 (America/Sao_Paulo)"
    );
    assert_eq!(
        local::format(
            datetime!(2026-12-20 16:05:00 UTC),
            &local_zone("Asia/Kolkata")
        ),
        "2026-12-20 21:35:00 +05:30 (Asia/Kolkata)"
    );
}
