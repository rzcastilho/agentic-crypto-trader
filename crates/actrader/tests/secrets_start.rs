//! US3 (004): the AI credential comes from the owner-only secret store or the environment, never
//! the command line; without one nothing starts and nothing is created (FR-029, FR-030, FR-031).
//! Spawned binary, loopback stubs only.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Output;

use common::Home;

const CANARY: &str = "sk-ant-canary-start-77";

fn run(home: &Home, args: &[&str]) -> Output {
    home.command()
        .arg("start")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run actrader")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn secrets_file(home: &Home) -> PathBuf {
    home.path().join("config").join("secrets.toml")
}

fn write_store(home: &Home, text: &str, mode: u32) -> PathBuf {
    let path = secrets_file(home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn assert_no_instance(home: &Home) {
    let dir = home.path().join("state").join("instances");
    match std::fs::read_dir(&dir) {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{dir:?}: {e}"),
        Ok(entries) => {
            let names: Vec<_> = entries.map(|e| e.unwrap().file_name()).collect();
            assert!(names.is_empty(), "files left behind: {names:?}");
        }
    }
}

#[test]
fn a_missing_credential_exits_1_naming_the_secret_the_file_and_the_variable() {
    let home = Home::new().with_ai_key(None);
    let out = run(&home, &["BTC/USDT", "1h"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let text = stderr(&out);
    assert!(text.contains("ai_provider_api_key"), "{text}");
    assert!(text.contains("ACTRADER_AI_API_KEY"), "{text}");
    assert!(
        text.contains(&secrets_file(&home).display().to_string()),
        "{text}"
    );
    assert!(
        text.contains("done: nothing was started; no Instance was created"),
        "{text}"
    );
    assert!(text.contains("fix: "), "{text}");
    assert_no_instance(&home);
}

#[test]
fn a_group_readable_store_is_refused_unread_and_its_content_is_never_printed() {
    let home = Home::new().with_ai_key(Some("sk-from-env"));
    write_store(
        &home,
        &format!("ai_provider_api_key = \"{CANARY}\"\n"),
        0o644,
    );
    let out = run(&home, &["BTC/USDT", "1h"]);
    assert_eq!(out.status.code(), Some(1));
    let text = stderr(&out);
    assert!(text.contains("0644"), "{text}");
    assert!(text.contains("chmod 600"), "{text}");
    assert!(text.contains("the file was not read"), "{text}");
    assert!(
        !text.contains(CANARY) && !text.contains("sk-from-env"),
        "{text}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(CANARY));
    assert_no_instance(&home);
}

#[test]
fn the_store_beats_the_environment_and_neither_value_is_printed() {
    let home = Home::new().with_ai_key(Some("sk-from-env"));
    write_store(
        &home,
        &format!("ai_provider_api_key = \"{CANARY}\"\n"),
        0o600,
    );
    let s = home.start(&["BTC/USDT", "1h"]);
    let status = home
        .command()
        .args(["status", &s.id])
        .output()
        .expect("status");
    let text = String::from_utf8_lossy(&status.stdout).into_owned();
    assert!(
        text.contains("ai credential: found (secret store)"),
        "{text}"
    );
    for shown in [&s.summary, &text, &stderr(&status)] {
        assert!(!shown.contains(CANARY) && !shown.contains("sk-from-env"));
    }
}

#[test]
fn credential_options_are_usage_errors_and_the_value_is_not_echoed() {
    for args in [
        ["--api-key", "sk-secret-cli-1"],
        ["--ai-key=sk-secret-cli-1", ""],
    ] {
        let home = Home::new();
        let args: Vec<&str> = ["BTC/USDT", "1h"]
            .into_iter()
            .chain(args.into_iter().filter(|a| !a.is_empty()))
            .collect();
        let out = run(&home, &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            !stderr(&out).contains("sk-secret-cli-1"),
            "{}",
            stderr(&out)
        );
        assert!(out.stdout.is_empty());
        assert_no_instance(&home);
    }
}
