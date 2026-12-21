//! US3 and US6 (005): the `resume` command, the halts shown by `status`, and the `risk` view
//! (contracts/cli.md). Spawned binary, loopback stubs only.

mod common;

use std::process::Output;
use std::time::{Duration, Instant};

use actrader::audit::risk_state_file;
use actrader::policy::risk_state::{Halt, HaltRule, InstanceRiskState, ResumeCondition};
use common::Home;
use common::trail::{prepared_instance, records_path};
use rust_decimal::Decimal;
use serde_json::Value;
use time::macros::datetime;

const UNKNOWN: &str = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";

fn run(home: &Home, args: &[&str]) -> Output {
    home.command().args(args).output().expect("run actrader")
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

/// A sidecar with an active drawdown halt measured at 8.4 % against the 8 % limit.
fn drawdown_halt() -> InstanceRiskState {
    let at = datetime!(2026-12-21 14:05:00 UTC);
    let mut state = InstanceRiskState::fresh(Some(Decimal::from(1000)), at);
    state.active_halts.push(Halt {
        rule: HaltRule::InstanceDrawdown,
        measured: "8.4".to_owned(),
        limit: "8".to_owned(),
        since: at,
        resume: ResumeCondition::Operator,
    });
    state
}

#[test]
fn a_resume_without_the_flags_it_needs_is_a_usage_error() {
    let home = Home::new();
    let cases: [(&[&str], &str); 3] = [
        (
            &["--reset-peak"],
            "error: --acknowledge is required to resume after a drawdown halt",
        ),
        (
            &["--acknowledge"],
            "error: one of --reset-peak or --keep-peak is required",
        ),
        (
            &["--acknowledge", "--reset-peak", "--keep-peak"],
            "error: --reset-peak and --keep-peak cannot be used together",
        ),
    ];
    for (flags, message) in cases {
        let mut args = vec!["resume", UNKNOWN];
        args.extend_from_slice(flags);
        let out = run(&home, &args);
        assert_eq!(code(&out), 2, "{flags:?}: {}", stderr(&out));
        let text = stderr(&out);
        assert!(text.contains(message), "{flags:?}: {text}");
        assert!(text.contains("fix:"), "{text}");
    }
}

#[test]
fn resuming_an_unknown_instance_exits_3() {
    let home = Home::new();
    let out = run(&home, &["resume", UNKNOWN, "--acknowledge", "--reset-peak"]);
    assert_eq!(code(&out), 3, "{}", stderr(&out));
}

#[test]
fn resuming_an_instance_that_is_not_running_exits_1_and_writes_nothing() {
    let (home, id) = prepared_instance(0);
    let out = run(&home, &["resume", &id, "--acknowledge", "--keep-peak"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    assert!(stderr(&out).contains("is not running"), "{}", stderr(&out));
    let request = home
        .path()
        .join("state/instances")
        .join(format!("{id}.resume.json"));
    assert!(!request.exists());
}

#[test]
fn resuming_without_a_drawdown_halt_exits_1_with_a_fix() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let out = run(&home, &["resume", &s.id, "--acknowledge", "--reset-peak"]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let text = stderr(&out);
    assert!(
        text.contains(&format!("Instance {} has no drawdown halt to resume", s.id)),
        "{text}"
    );
    assert!(text.contains("fix:"), "{text}");
}

#[test]
fn status_lists_active_halts_and_resume_is_accepted_for_a_drawdown_halt() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    // No halt: status says nothing about halts.
    let quiet = stdout(&run(&home, &["status", &s.id]));
    assert!(!quiet.contains("halt instance-"), "{quiet}");
    let quiet_json: Value =
        serde_json::from_str(&stdout(&run(&home, &["status", &s.id, "--json"]))).unwrap();
    assert_eq!(quiet_json["active_halts"], serde_json::json!([]));

    risk_state_file::write(&records_path(&home, &s.id), &drawdown_halt()).unwrap();
    let text = stdout(&run(&home, &["status", &s.id]));
    let line = text
        .lines()
        .find(|l| l.contains("halt instance-drawdown"))
        .unwrap_or_else(|| panic!("no halt line in {text}"));
    for part in [
        "measured 8.4%",
        "limit 8%",
        "since 2026-12-21T14:05:00Z",
        "resumes: Operator resume with acknowledgement",
        &format!(
            "actrader resume {} --acknowledge --reset-peak|--keep-peak",
            s.id
        ),
    ] {
        assert!(line.contains(part), "{part} missing in {line}");
    }
    let json: Value =
        serde_json::from_str(&stdout(&run(&home, &["status", &s.id, "--json"]))).unwrap();
    let halt = &json["active_halts"][0];
    assert_eq!(halt["rule"], "instance-drawdown");
    assert_eq!(halt["measured"], "8.4");
    assert_eq!(halt["limit"], "8");
    assert_eq!(halt["since"], "2026-12-21T14:05:00Z");
    assert_eq!(halt["resume"], "operator");
    assert_eq!(halt["resume_text"], "Operator resume with acknowledgement");

    let out = run(&home, &["resume", &s.id, "--acknowledge", "--keep-peak"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!(
            "resume requested for {}; applied at the next risk evaluation\n",
            s.id
        )
    );
    // The running Instance takes the request up with its stop-file poll and removes the file.
    let request = home
        .path()
        .join("state/instances")
        .join(format!("{}.resume.json", s.id));
    let deadline = Instant::now() + Duration::from_secs(10);
    while request.exists() {
        assert!(Instant::now() < deadline, "the request was never picked up");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_daily_loss_halt_is_listed_without_a_resume_command() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let mut state = drawdown_halt();
    state.active_halts[0].rule = HaltRule::InstanceDailyLoss;
    state.active_halts[0].resume = ResumeCondition::DailyReset;
    state.active_halts[0].measured = "3.1".to_owned();
    state.active_halts[0].limit = "3".to_owned();
    risk_state_file::write(&records_path(&home, &s.id), &state).unwrap();
    let text = stdout(&run(&home, &["status", &s.id]));
    let line = text
        .lines()
        .find(|l| l.contains("halt instance-daily-loss"))
        .unwrap_or_else(|| panic!("no halt line in {text}"));
    assert!(line.contains("resumes: automatic at the daily reset, 00:00 universal time"));
    assert!(!line.contains("actrader resume"), "{line}");
}

// ---- US6: `actrader risk` ----

const NOT_COVERED: [&str; 3] = [
    "A stop does not guarantee the exit price; a gap through the stop can cause a larger loss than planned.",
    "Limits do not make a losing strategy profitable; a strategy can lose steadily inside every limit until a drawdown halt.",
    "The exchange itself is a risk the product cannot limit.",
];

/// A stopped Instance whose trail holds one v3 entry carrying a policy evaluation of an entry with
/// a stop `stop` away from the price (`99.9` is far too tight, `98` is inside every limit).
fn instance_with_evaluation(stop: &str) -> (Home, String) {
    use actrader::audit::checkpoint::Checkpoint;
    use actrader::audit::record::DecisionRecordV3;
    use actrader::audit::trail::TrailWriter;
    use actrader::clock::ManualClock;
    use actrader::ids::{IdGenerator, SequenceIdGenerator};
    use common::policy::PolicyInput;
    use common::trail::{FIRST_CLOSE, V2Kind, checkpoint_path, decision_v2, trail_path};
    use std::sync::Arc;

    let home = Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    assert_eq!(code(&run(&home, &["stop", &id])), 0);
    drop(started);

    let scratch = tempfile::tempdir().unwrap();
    let trail = scratch.path().join("trail.jsonl");
    let checkpoint = scratch.path().join("checkpoint.json");
    let clock = Arc::new(ManualClock::new(FIRST_CLOSE));
    Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
    let mut writer = TrailWriter::open(&trail, &checkpoint, clock).unwrap();
    let ids = SequenceIdGenerator::new();
    let base = decision_v2(&ids, ids.next_id(), 0, V2Kind::EntryProposed);
    let input = PolicyInput::new()
        .cycle(*base.record_id.as_uuid())
        .stop(Some(stop))
        .build();
    let evaluation = actrader::policy::evaluate(&input);
    writer
        .append_decision_v3(&DecisionRecordV3::new(base, vec![evaluation], None, None))
        .unwrap();
    drop(writer);
    std::fs::copy(&trail, trail_path(&home, &id)).unwrap();
    std::fs::copy(&checkpoint, checkpoint_path(&home, &id)).unwrap();
    (home, id)
}

/// A daily-loss state: 2 entries, a 31.00 loss on 1000.00, one loss in a row.
fn daily_loss_state() -> InstanceRiskState {
    let at = datetime!(2026-12-21 14:05:00 UTC);
    let mut state = InstanceRiskState::fresh(Some(Decimal::from(1000)), at);
    state.realized_today = Decimal::from(-31);
    state.entries_today = 2;
    state.consecutive_losses = 1;
    state.active_halts.push(Halt {
        rule: HaltRule::InstanceDailyLoss,
        measured: "3.1".to_owned(),
        limit: "3".to_owned(),
        since: at,
        resume: ResumeCondition::DailyReset,
    });
    state
}

#[test]
fn risk_for_an_unknown_instance_exits_3() {
    let home = Home::new();
    for args in [&["risk", UNKNOWN][..], &["risk", UNKNOWN, "--json"][..]] {
        let out = run(&home, args);
        assert_eq!(code(&out), 3, "{}", stderr(&out));
        assert!(stderr(&out).contains("fix:"), "{}", stderr(&out));
    }
}

#[test]
fn risk_for_an_instance_that_never_ran_prints_defaults_and_says_so() {
    let home = Home::new();
    let s = home.start(&["BTC/USDT", "1h"]);
    let out = run(&home, &["risk", &s.id]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("no risk evaluation yet"), "{text}");
    assert!(text.contains("  risk per trade            1%"), "{text}");
    assert!(text.contains("  entries per day           4"), "{text}");
    for sentence in NOT_COVERED {
        assert!(text.contains(sentence), "{sentence} missing in {text}");
    }
    let json: Value =
        serde_json::from_str(&stdout(&run(&home, &["risk", &s.id, "--json"]))).unwrap();
    assert_eq!(json["risk_state"], Value::Null);
    assert_eq!(json["active_halts"], serde_json::json!([]));
    assert_eq!(json["latest_evaluation"], Value::Null);
    assert_eq!(json["limits"]["risk_per_trade"], "1");
    assert_eq!(json["limits"]["entries_per_day"], "4");
    assert_eq!(json["limits"]["spread_limit"], "0.2");
}

#[test]
fn risk_human_output_follows_the_contract_order_and_content() {
    let (home, id) = instance_with_evaluation("99.9");
    risk_state_file::write(&records_path(&home, &id), &daily_loss_state()).unwrap();
    let out = run(&home, &["risk", &id]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    let headings = [
        "Limits in force",
        "Risk state",
        "Active halts",
        "Latest evaluation",
        "Not covered by these guardrails",
    ];
    let mut at = 0;
    for heading in headings {
        let found = text[at..]
            .find(heading)
            .unwrap_or_else(|| panic!("{heading} missing or out of order in {text}"));
        at += found + heading.len();
    }
    assert!(text.starts_with(&format!("Instance {id}  ")), "{text}");
    for line in [
        "  minimum reward-to-risk    1.5",
        "  Instance daily loss       3%",
        "  spread limit              0.2%",
        "  capital                   1000.00",
        "  result today              -31.00   (3.1% of 1000.00 at start of day)",
        "  entries today             2 of 4",
        "  consecutive losses        1",
        "  cooldown                  none",
        "  instance-daily-loss  measured 3.1%  limit 3%  since 2026-12-21T14:05:00Z",
        "    resumes: automatic at the daily reset, 00:00 universal time",
        "  FAIL stop-distance",
    ] {
        assert!(text.contains(line), "{line} missing in {text}");
    }
    assert!(text.contains("rejected"), "{text}");
    for sentence in NOT_COVERED {
        assert!(
            text.contains(&format!("  - {sentence}\n")),
            "{sentence} missing in {text}"
        );
    }
}

#[test]
fn risk_json_is_one_document_with_every_section() {
    let (home, id) = instance_with_evaluation("99.9");
    let mut state = daily_loss_state();
    state
        .active_halts
        .push(drawdown_halt().active_halts.remove(0));
    risk_state_file::write(&records_path(&home, &id), &state).unwrap();
    let out = run(&home, &["risk", &id, "--json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stdout(&out);
    assert_eq!(text.trim_end().lines().count(), 1, "{text}");
    let json: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["instance_id"], id.as_str());
    assert_eq!(json["limits"]["instance_daily_loss"], "3");
    assert_eq!(json["limits"]["instance_drawdown"], "8");
    assert_eq!(json["risk_state"]["capital"], "1000");
    assert_eq!(json["risk_state"]["result_today"], "-31");
    assert_eq!(json["risk_state"]["capital_day_start"], "1000");
    assert_eq!(json["risk_state"]["daily_loss_pct"], "3.1");
    assert_eq!(json["risk_state"]["entries_today"], 2);
    assert_eq!(json["risk_state"]["consecutive_losses"], 1);
    assert_eq!(json["risk_state"]["cooldown_until"], Value::Null);
    assert_eq!(json["risk_state"]["pending_entry"], false);
    let halts = json["active_halts"].as_array().unwrap();
    assert_eq!(halts.len(), 2, "each halt is shown");
    assert_eq!(halts[0]["rule"], "instance-daily-loss");
    assert_eq!(halts[0]["resume"], "daily_reset");
    assert_eq!(
        halts[0]["resume_text"],
        "automatic at the daily reset, 00:00 universal time"
    );
    assert_eq!(halts[1]["rule"], "instance-drawdown");
    assert_eq!(halts[1]["resume"], "operator");
    assert_eq!(json["latest_evaluation"]["verdict"], "rejected");
    assert_eq!(json["not_covered"], serde_json::json!(NOT_COVERED));
}

#[test]
fn risk_shows_an_approved_latest_evaluation_and_works_on_a_stopped_instance() {
    let (home, id) = instance_with_evaluation("98");
    let text = stdout(&run(&home, &["risk", &id]));
    assert!(text.contains("Latest evaluation"), "{text}");
    assert!(text.contains("approved"), "{text}");
    assert!(!text.contains("FAIL"), "{text}");
}
