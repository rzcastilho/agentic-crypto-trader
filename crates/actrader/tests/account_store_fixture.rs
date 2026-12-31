//! Quickstart #29: the committed v1 account log stays readable; a newer format is refused with the
//! three-part error; a broken hash chain or a sequence gap is found by the reader and by
//! `verify_account_log` (contracts/account-store.md "Envelope"). Hermetic: committed files copied
//! to a tempdir, manual clock.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use actrader::alerts::fold::{AlertState, NotificationState};
use actrader::alerts::store::{AccountStore, EntryKind, NewEntry, StoreError};
use actrader::alerts::{AlertId, NotificationId};
use actrader::audit::verify::{AccountLogFailure, verify_account_log};
use actrader::clock::ManualClock;
use actrader::error::AppError;
use actrader::paths::Paths;
use common::account::START;

const FIXTURE_ENTRIES: u64 = 9;
const WRITER: &str = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";

fn fixture_text() -> String {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/account/v1/alerts.jsonl");
    std::fs::read_to_string(path).expect("the committed fixture")
}

/// A home whose account log is `text`.
fn home_with(text: &str) -> (tempfile::TempDir, Paths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(dir.path());
    std::fs::create_dir_all(paths.account_dir()).unwrap();
    std::fs::write(paths.account_store_file(), text).unwrap();
    (dir, paths)
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

fn joined(lines: &[String]) -> String {
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[test]
fn the_committed_v1_log_is_read_and_verifies() {
    let (_dir, paths) = home_with(&fixture_text());
    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!(report.failure, None);
    assert_eq!(report.entries_checked, FIXTURE_ENTRIES);

    let state = AccountStore::read_state(&paths.account_store_file()).unwrap();
    assert_eq!(state.entries, FIXTURE_ENTRIES);
    assert_eq!(state.unreadable, 0);
    let alert_id: AlertId = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d01".parse().unwrap();
    let alert = &state.alerts[&alert_id];
    assert_eq!(alert.state(), AlertState::Resolved);
    assert_eq!(alert.seen_count, 2);
    assert!(alert.acknowledged_at.is_some());
    assert!(state.active.is_empty());
    let note: NotificationId = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4e01".parse().unwrap();
    assert!(matches!(
        state.notifications[&note].state,
        NotificationState::Delivered { .. }
    ));
    assert_eq!(state.sender.as_ref().unwrap().instance_id, WRITER);
    assert_eq!(state.source_cursors[WRITER], 42);
}

#[test]
fn a_store_continues_the_committed_chain() {
    let (_dir, paths) = home_with(&fixture_text());
    let store = AccountStore::open(&paths, Arc::new(ManualClock::new(START))).unwrap();
    let (state, written) = store
        .transact(&WRITER, |state| {
            assert_eq!(state.entries, FIXTURE_ENTRIES);
            vec![NewEntry::new(
                EntryKind::SourceCursor,
                serde_json::json!({"instance_id": WRITER, "trail_seq": 43}),
            )]
        })
        .unwrap();
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].seq, FIXTURE_ENTRIES + 1);
    assert_eq!(state.source_cursors[WRITER], 43);
    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!(report.failure, None);
    assert_eq!(report.entries_checked, FIXTURE_ENTRIES + 1);
}

#[test]
fn a_newer_format_is_refused_with_the_three_part_error() {
    let mut all = lines(&fixture_text());
    let last = all.len() - 1;
    all[last] = all[last].replacen("\"v\":1", "\"v\":2", 1);
    let (_dir, paths) = home_with(&joined(&all));

    let err = AccountStore::read_state(&paths.account_store_file()).unwrap_err();
    assert!(
        matches!(err, StoreError::NewerVersion { version: 2 }),
        "{err:?}"
    );
    let AppError::Runtime(detail) = err.to_app_error() else {
        panic!("a runtime error")
    };
    assert!(detail.what.contains("newer version"), "{}", detail.what);
    assert!(detail.done.contains("nothing was changed"));
    assert!(detail.fix.contains("upgrade"));

    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!(
        report.failure,
        Some((
            FIXTURE_ENTRIES,
            AccountLogFailure::NewerFormat { version: 2 }
        ))
    );
    // the store refuses to open the log for writing as well
    let store = AccountStore::open(&paths, Arc::new(ManualClock::new(START))).unwrap();
    assert!(matches!(
        store.snapshot().unwrap_err(),
        StoreError::NewerVersion { .. }
    ));
}

#[test]
fn an_altered_entry_breaks_the_hash_chain_at_the_next_line() {
    let mut all = lines(&fixture_text());
    all[2] = all[2].replace("action_required", "warning");
    let (_dir, paths) = home_with(&joined(&all));

    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!(report.failure, Some((4, AccountLogFailure::ChainBroken)));
    assert_eq!(report.entries_checked, 3);
    let err = AccountStore::read_state(&paths.account_store_file()).unwrap_err();
    assert!(
        matches!(err, StoreError::Corrupt { line: 4, .. }),
        "{err:?}"
    );
}

#[test]
fn a_missing_or_inserted_entry_is_a_sequence_gap() {
    let all = lines(&fixture_text());
    let mut missing = all.clone();
    missing.remove(3);
    let (_a, paths) = home_with(&joined(&missing));
    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!(report.failure, Some((4, AccountLogFailure::SequenceGap)));
    assert!(matches!(
        AccountStore::read_state(&paths.account_store_file()).unwrap_err(),
        StoreError::Corrupt { line: 4, .. }
    ));

    let mut duplicated = all.clone();
    duplicated.insert(3, all[2].clone());
    let (_b, paths) = home_with(&joined(&duplicated));
    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!(report.failure, Some((4, AccountLogFailure::SequenceGap)));
}

#[test]
fn a_partly_written_last_line_and_garbage_are_reported() {
    let text = fixture_text();
    let (_a, paths) = home_with(text.trim_end_matches('\n'));
    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!(
        report.failure,
        Some((FIXTURE_ENTRIES, AccountLogFailure::PartialFinalLine))
    );
    let (_b, paths) = home_with(&format!("{text}{{not json}}\n"));
    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!(
        report.failure,
        Some((FIXTURE_ENTRIES + 1, AccountLogFailure::Unreadable))
    );
}

#[test]
fn a_missing_log_is_an_empty_account() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(dir.path());
    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!((report.entries_checked, report.failure), (0, None));
    let state = AccountStore::read_state(&paths.account_store_file()).unwrap();
    assert_eq!(state.entries, 0);
    assert!(!paths.account_dir().exists(), "reading creates nothing");
}

#[test]
fn the_store_is_owner_only_and_shares_one_chain_between_processes() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(dir.path());
    let clock = Arc::new(ManualClock::new(START));
    let first = AccountStore::open(&paths, clock.clone()).unwrap();
    let second = AccountStore::open(&paths, clock).unwrap();

    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&paths.account_dir()), 0o700);
    assert_eq!(mode(&paths.account_store_file()), 0o600);
    assert_eq!(mode(&paths.account_lock_file()), 0o600);

    let cursor = |n: u64| {
        vec![NewEntry::new(
            EntryKind::SourceCursor,
            serde_json::json!({"instance_id": WRITER, "trail_seq": n}),
        )]
    };
    first.transact(&WRITER, |_| cursor(1)).unwrap();
    // the second handle sees the first's entry before it decides, and chains after it
    let (state, written) = second
        .transact(&WRITER, |state| {
            assert_eq!(state.entries, 1);
            cursor(2)
        })
        .unwrap();
    assert_eq!(written[0].seq, 2);
    assert_eq!(state.source_cursors[WRITER], 2);
    first
        .transact(&WRITER, |s| {
            assert_eq!(s.entries, 2);
            Vec::new()
        })
        .unwrap();
    let report = verify_account_log(&paths.account_store_file()).unwrap();
    assert_eq!((report.entries_checked, report.failure), (2, None));
}
