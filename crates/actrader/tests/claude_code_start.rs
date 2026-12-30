//! The Claude Code start check (feature 008, contracts/claude-code-program.md §6 and cli.md
//! "`start` with `claude_code`"): every outcome, the order of location, the time limits, and what
//! `start` prints. Hermetic: the stand-in program, the fake exchange.

mod common;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader};
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use actrader::error::AppError;
use actrader::gateway::claude_code::{ProviderReadiness, start_check};
use common::Home;
use common::fake_claude::{FakeClaude, SIGNED_IN};

async fn check(env: &HashMap<String, OsString>) -> Result<ProviderReadiness, AppError> {
    start_check(|name| env.get(name).cloned()).await
}

async fn readiness(fake: &FakeClaude) -> ProviderReadiness {
    check(&fake.env()).await.expect("a readiness")
}

#[tokio::test]
async fn a_signed_in_subscription_at_the_minimum_version_is_ready_and_no_request_is_made() {
    let fake = FakeClaude::new();
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::Ready(_)
    ));
    fake.version("2.2.0 (Claude Code)");
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::Ready(_)
    ));
    assert!(fake.runs().is_empty(), "the check makes no -p run");
}

#[tokio::test]
async fn only_the_three_login_fields_are_kept() {
    let fake = FakeClaude::new();
    let shown = format!("{:?}", readiness(&fake).await);
    assert!(!shown.contains("operator-marker"), "{shown}");
}

#[tokio::test]
async fn the_program_is_the_override_or_else_claude_on_an_absolute_path_entry() {
    let fake = FakeClaude::new();
    let mut env = fake.env();
    env.remove("ACTRADER_CLAUDE_CODE_PATH");
    let path = format!(
        "relative::/nonexistent:{}:/usr/bin:/bin",
        fake.dir().display()
    );
    env.insert("PATH".into(), path.into());
    assert!(matches!(check(&env).await, Ok(ProviderReadiness::Ready(_))));
    // The override wins over a working `claude` on PATH.
    env.insert(
        "ACTRADER_CLAUDE_CODE_PATH".into(),
        "/nonexistent/claude".into(),
    );
    assert!(matches!(check(&env).await, Ok(ProviderReadiness::Missing)));
}

#[tokio::test]
async fn relative_path_entries_are_ignored_and_a_missing_program_is_missing() {
    let fake = FakeClaude::new();
    let mut env = fake.env();
    env.remove("ACTRADER_CLAUDE_CODE_PATH");
    env.insert("PATH".into(), ".:relative".into());
    assert!(matches!(check(&env).await, Ok(ProviderReadiness::Missing)));
    env.remove("PATH");
    assert!(matches!(check(&env).await, Ok(ProviderReadiness::Missing)));
}

#[tokio::test]
async fn a_relative_or_empty_override_is_invalid() {
    let fake = FakeClaude::new();
    for value in ["claude", "./claude", ""] {
        let mut env = fake.env();
        env.insert("ACTRADER_CLAUDE_CODE_PATH".into(), value.into());
        let error = check(&env).await.expect_err("refused");
        assert!(
            matches!(error, AppError::Invalid(_)),
            "{value:?}: {error:?}"
        );
    }
}

#[tokio::test]
async fn a_file_that_is_not_executable_is_missing() {
    let fake = FakeClaude::new();
    let mut env = fake.env();
    let plain = fake.dir().join("version.sh");
    env.insert("ACTRADER_CLAUDE_CODE_PATH".into(), plain.into());
    assert!(matches!(check(&env).await, Ok(ProviderReadiness::Missing)));
}

#[tokio::test]
async fn an_old_version_is_too_old_and_an_unreadable_one_unusable() {
    let fake = FakeClaude::new();
    fake.version("2.1.355 (Claude Code)");
    let ProviderReadiness::TooOld { found } = readiness(&fake).await else {
        panic!("not too old");
    };
    assert_eq!(found, "2.1.355");
    fake.version("unexpected");
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::Unusable
    ));
    fake.version_fails();
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::Unusable
    ));
}

#[tokio::test]
async fn the_login_must_be_a_first_party_subscription() {
    let fake = FakeClaude::new();
    fake.auth(r#"{"loggedIn":false}"#, 1);
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::SignedOut
    ));
    for json in [
        r#"{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty"}"#,
        r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"bedrock"}"#,
        r#"{"loggedIn":true}"#,
    ] {
        fake.auth(json, 0);
        assert!(
            matches!(readiness(&fake).await, ProviderReadiness::NotSubscription),
            "{json}"
        );
    }
    fake.auth("not json", 0);
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::Unusable
    ));
    fake.auth(SIGNED_IN, 1);
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::Unusable
    ));
}

#[tokio::test]
async fn the_version_has_five_seconds_and_the_login_status_eight() {
    let fake = FakeClaude::new();
    fake.version_hangs();
    let began = Instant::now();
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::Unusable
    ));
    let took = began.elapsed();
    assert!(
        (Duration::from_secs(5)..Duration::from_secs(7)).contains(&took),
        "{took:?}"
    );

    fake.version("2.1.356 (Claude Code)");
    fake.auth_hangs();
    let began = Instant::now();
    assert!(matches!(
        readiness(&fake).await,
        ProviderReadiness::Unusable
    ));
    let took = began.elapsed();
    assert!(
        (Duration::from_secs(8)..Duration::from_secs(10)).contains(&took),
        "{took:?}"
    );
}

// ---- `actrader start` ---------------------------------------------------------------------------

fn claude_home(program: &std::path::Path) -> Home {
    // A dead exchange address: the check must come first.
    let home = Home::new()
        .with_ai_key(None)
        .with_rest_url("http://127.0.0.1:1")
        .with_env("ACTRADER_CLAUDE_CODE_PATH", &program.display().to_string());
    let dir = home.path().join("config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[ai]\nprovider = \"claude_code\"\n",
    )
    .unwrap();
    home
}

fn start(home: &Home) -> (Output, Duration) {
    let began = Instant::now();
    let out = home
        .command()
        .args(["start", "BTC/USDT", "1h"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (out, began.elapsed())
}

#[test]
fn every_failed_check_prints_its_three_lines_and_creates_nothing() {
    type Break = fn(&FakeClaude);
    let cases: [(Break, &str, &str); 5] = [
        (
            |f| std::fs::remove_file(f.path()).unwrap(),
            "the Claude Code program was not found",
            "install Claude Code, or set ACTRADER_CLAUDE_CODE_PATH",
        ),
        (
            FakeClaude::version_fails,
            "the Claude Code program could not be run",
            "run `claude --version` and `claude doctor`",
        ),
        (
            |f| f.version("2.0.1 (Claude Code)"),
            "Claude Code 2.0.1 is older than 2.1.356",
            "run `claude update`",
        ),
        (
            |f| f.auth(r#"{"loggedIn":false}"#, 1),
            "Claude Code is not signed in",
            "run `claude auth login` as this user",
        ),
        (
            |f| {
                f.auth(
                    r#"{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty"}"#,
                    0,
                );
            },
            "Claude Code is not using a Claude subscription login",
            "run `claude auth login` and choose the subscription",
        ),
    ];
    for (damage, what, fix) in cases {
        let fake = FakeClaude::new();
        damage(&fake);
        let home = claude_home(&fake.path());
        let (out, took) = start(&home);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{stderr}");
        assert!(took < Duration::from_secs(15), "{took:?}");
        assert_eq!(
            stderr.lines().collect::<Vec<_>>(),
            [
                format!("error: {what}"),
                "  done: nothing was started; no Instance was created".to_owned(),
                format!("  fix: {fix}"),
            ]
        );
        let list = home.command().args(["list", "--json"]).output().unwrap();
        let listed = String::from_utf8_lossy(&list.stdout);
        assert!(!listed.contains("BTC/USDT"), "{listed}");
    }
}

#[test]
fn a_relative_override_exits_2() {
    let home = claude_home(std::path::Path::new("claude"));
    let (out, _) = start(&home);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("ACTRADER_CLAUDE_CODE_PATH"), "{stderr}");
}

// ---- what a started Instance says (contracts/cli.md) -------------------------------------------

const NOTICE: &str = "AI: agent requests use your Claude plan through Claude Code and share its limits.\n\
If usage credits are turned on in your Claude account, requests past the limit can cost money;\n\
turn them off or cap them there.\n";

/// Start an Instance, read `start`'s output until `last` has been printed, ask `status` in both
/// forms, then stop it.
fn session(home: &Home, last: &str) -> (String, String, serde_json::Value) {
    let mut child = home
        .command()
        .args(["start", "BTC/USDT", "1h"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (lines, printed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = lines.send(line);
        }
    });
    let mut out = String::new();
    let until = Instant::now() + Duration::from_secs(15);
    while !out.lines().any(|line| line.starts_with(last)) {
        let left = until.saturating_duration_since(Instant::now());
        let Ok(line) = printed.recv_timeout(left) else {
            let _ = child.kill();
            panic!("no line {last:?} in {out}");
        };
        out.push_str(&line);
        out.push('\n');
    }
    let id = out.split_whitespace().nth(1).expect("the id").to_owned();
    let status = |json: bool| {
        let mut command = home.command();
        command.args(["status", &id]);
        if json {
            command.arg("--json");
        }
        let answer = command.output().unwrap();
        assert!(answer.status.success(), "{answer:?}");
        String::from_utf8(answer.stdout).unwrap()
    };
    let text = status(false);
    let document = serde_json::from_str(&status(true)).unwrap();
    let stopped = home.command().args(["stop", &id]).output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    child.wait().unwrap();
    out.extend(printed.iter().map(|line| line + "\n"));
    (out, text, document)
}

#[test]
fn claude_code_gives_the_plan_notice_and_needs_no_key_even_with_one_stored() {
    let fake = FakeClaude::new();
    let home = Home::new().with_ai_key(None).with_env(
        "ACTRADER_CLAUDE_CODE_PATH",
        &fake.path().display().to_string(),
    );
    let dir = home.path().join("config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[ai]\nprovider = \"claude_code\"\n",
    )
    .unwrap();
    let secrets = dir.join("secrets.toml");
    std::fs::write(&secrets, "ai_provider_api_key = \"sk-ant-stored\"\n").unwrap();
    std::fs::set_permissions(
        &secrets,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();

    let (_, status, document) = session(&home, "turn them off");
    assert!(
        status.contains("ai credential: not needed (claude_code uses the Claude Code sign-in)\n"),
        "{status}"
    );
    assert!(!status.contains("ai credential: found"), "{status}");
    let row = status
        .lines()
        // The health block's "AI provider" line starts with a status symbol; skip it.
        .find(|l| {
            l.to_lowercase().contains("provider")
                && !l.trim_start().starts_with(['✓', '⚠', '✗', '–', '?'])
        })
        .expect("the provider row");
    assert!(
        row.contains("claude_code") && row.contains("config"),
        "{row}"
    );
    assert_eq!(
        document["ai_credential"],
        serde_json::json!({"found": false, "source": null, "required": false})
    );
}

#[test]
fn the_notice_follows_the_start_summary_without_waiting_for_a_reply() {
    let fake = FakeClaude::new();
    let home = Home::new().with_ai_key(None).with_env(
        "ACTRADER_CLAUDE_CODE_PATH",
        &fake.path().display().to_string(),
    );
    let dir = home.path().join("config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[ai]\nprovider = \"claude_code\"\n",
    )
    .unwrap();
    // `Home::spawn` gives no input at all.
    let (out, _, _) = session(&home, "turn them off");
    let at = out
        .find(NOTICE)
        .unwrap_or_else(|| panic!("no notice in {out}"));
    assert!(at > out.find("Warm-up:").unwrap(), "{out}");
}

#[test]
fn the_default_provider_has_no_notice_and_reports_its_key_as_required() {
    let home = Home::new();
    let (out, status, document) = session(&home, "Warm-up:");
    assert!(!out.contains("Claude plan"), "{out}");
    assert!(
        status.contains("ai credential: found (environment)\n"),
        "{status}"
    );
    assert_eq!(
        document["ai_credential"],
        serde_json::json!({"found": true, "source": "environment", "required": true})
    );
}
