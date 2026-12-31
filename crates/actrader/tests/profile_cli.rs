//! US6 (011): `actrader profile list|show|delete` through the real binary (contracts/cli.md;
//! US6-AS8). Output streams, exit codes, and the recording of a delete a running Instance made.

mod common;

use std::path::PathBuf;
use std::process::Output;

use common::Home;
use serde_json::Value;

fn profiles(home: &Home) -> PathBuf {
    let dir = home.path().join("config/profiles");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(home: &Home, args: &[&str]) -> Output {
    home.command().arg("profile").args(args).output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

const CAUTIOUS: &str = "strategy_profile = \"breakout\"\n[limits]\nrisk_per_trade = \"0.5%\"\n[ai.tier]\nnews_analyst = \"standard\"\n";

#[test]
fn list_and_show_print_valid_json_and_flag_an_invalid_file() {
    let home = Home::new();
    let dir = profiles(&home);
    std::fs::write(dir.join("cautious.toml"), CAUTIOUS).unwrap();
    std::fs::write(dir.join("broken.toml"), "colour = \"red\"\n").unwrap();

    let listed = run(&home, &["list", "--json"]);
    assert_eq!(listed.status.code(), Some(0), "{}", err(&listed));
    let doc: Value = serde_json::from_str(&out(&listed)).unwrap();
    assert_eq!(doc["dir"], dir.display().to_string());
    let names: Vec<&str> = doc["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["broken", "cautious"]);
    assert_eq!(doc["profiles"][0]["valid"], false);
    assert!(
        doc["profiles"][0]["error"]
            .as_str()
            .unwrap()
            .contains("colour")
    );
    assert_eq!(doc["profiles"][1]["valid"], true);
    assert_eq!(doc["profiles"][1]["settings"], 3);

    let text = run(&home, &["list"]);
    assert!(out(&text).contains("cautious  "), "{}", out(&text));
    assert!(out(&text).contains("3 settings"), "{}", out(&text));

    let shown = run(&home, &["show", "cautious", "--json"]);
    assert_eq!(shown.status.code(), Some(0), "{}", err(&shown));
    let doc: Value = serde_json::from_str(&out(&shown)).unwrap();
    assert_eq!(doc["name"], "cautious");
    assert_eq!(doc["settings"]["risk_per_trade"], "0.5%");
    assert_eq!(doc["settings"]["strategy_profile"], "breakout");
    assert_eq!(doc["settings"]["ai.tier.news_analyst"], "standard");
    assert_eq!(doc["valid"], true);
    assert_eq!(doc["errors"], serde_json::json!([]));

    let human = run(&home, &["show", "cautious"]);
    assert!(
        out(&human).contains("risk_per_trade = 0.5%"),
        "{}",
        out(&human)
    );
    assert!(out(&human).contains("valid: yes"), "{}", out(&human));

    let bad = run(&home, &["show", "broken", "--json"]);
    let doc: Value = serde_json::from_str(&out(&bad)).unwrap();
    assert_eq!(doc["valid"], false);
}

#[test]
fn no_profiles_is_not_an_error() {
    let home = Home::new();
    let listed = run(&home, &["list"]);
    assert_eq!(listed.status.code(), Some(0));
    assert!(
        out(&listed).contains("no profiles found in "),
        "{}",
        out(&listed)
    );
}

#[test]
fn a_missing_name_exits_1_and_lists_the_names_found() {
    let home = Home::new();
    std::fs::write(profiles(&home).join("cautious.toml"), CAUTIOUS).unwrap();
    for args in [&["show", "nope"][..], &["delete", "nope", "--yes"][..]] {
        let o = run(&home, args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        assert!(err(&o).contains("cautious"), "{}", err(&o));
        assert!(out(&o).is_empty());
    }
    // Letter case is part of the name.
    assert_eq!(run(&home, &["show", "Cautious"]).status.code(), Some(1));
}

#[test]
fn delete_without_a_terminal_needs_yes() {
    let home = Home::new();
    let path = profiles(&home).join("cautious.toml");
    std::fs::write(&path, CAUTIOUS).unwrap();
    let refused = home
        .command()
        .args(["profile", "delete", "cautious"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        err(&refused).contains("no terminal to confirm on"),
        "{}",
        err(&refused)
    );
    assert!(err(&refused).contains("--yes"), "{}", err(&refused));
    assert!(path.exists());

    let done = run(&home, &["delete", "cautious", "--yes"]);
    assert_eq!(done.status.code(), Some(0), "{}", err(&done));
    assert!(!path.exists());
}

#[test]
fn a_delete_a_running_instance_made_is_recorded_on_its_trail() {
    let home = Home::new();
    let path = profiles(&home).join("cautious.toml");
    std::fs::write(&path, CAUTIOUS).unwrap();
    let started = home.start(&["BTC/USDT", "1h"]);
    let done = run(&home, &["delete", "cautious", "--yes"]);
    assert_eq!(done.status.code(), Some(0), "{}", err(&done));
    assert!(!path.exists());
    let trail = home
        .path()
        .join("state/records")
        .join(&started.id)
        .join("trail.jsonl");
    let text = std::fs::read_to_string(trail).unwrap();
    assert!(text.contains("config_profile_deleted"), "{text}");
}
