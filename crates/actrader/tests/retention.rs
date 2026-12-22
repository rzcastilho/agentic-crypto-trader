//! US5 (003): bid/ask observations older than one year are compacted to one summary per candle,
//! younger data and closed candles are untouched, a second run changes nothing, and the audit
//! trail verifies before and after (FR-031, FR-032, SC-007, SC-010).
//! Hermetic: tempdirs, fixed times passed to `compact`; no network, no system clock.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use actrader::audit::market_store::MarketStore;
use actrader::audit::retention::{BookSummary, compact};
use actrader::audit::verify::{VerifyResult, verify};
use actrader::domain::interval::Interval;
use actrader::exchange::{BookTop, Candle};
use common::trail::TrailBuilder;
use rust_decimal::Decimal;
use time::macros::datetime;
use time::{Date, Duration, OffsetDateTime};

/// The injected "now" of every run.
const NOW: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

/// The first day of the 13 months of data.
const FIRST_DAY: Date = time::macros::date!(2025 - 11 - 20);

/// The last day that ended at or before `NOW − 365 days` (2025-12-20 12:00 UTC).
const LAST_OLD_DAY: Date = time::macros::date!(2025 - 12 - 19);

/// The day segments from `FIRST_DAY` to the day before `NOW`.
fn days() -> impl Iterator<Item = Date> {
    let mut day = FIRST_DAY;
    std::iter::from_fn(move || {
        let current = day;
        day = day.next_day()?;
        (current < NOW.date()).then_some(current)
    })
}

fn book(at: OffsetDateTime, bid: i64) -> BookTop {
    BookTop {
        bid: Decimal::new(bid, 2),
        ask: Decimal::new(bid + 2, 2),
        spread: Decimal::ZERO,
        received_at: at,
    }
}

fn candle(open_time: OffsetDateTime) -> Candle {
    Candle {
        interval: Interval::M5,
        open_time,
        close_time: open_time + Duration::minutes(5) - Duration::milliseconds(1),
        open: Decimal::new(10000, 2),
        high: Decimal::new(10100, 2),
        low: Decimal::new(9900, 2),
        close: Decimal::new(10050, 2),
        volume: Decimal::new(125, 1),
        closed: true,
    }
}

/// 13 months of market data: per day three observations (two 5 m candles) and one closed candle.
fn thirteen_months(market: &Path) {
    fs::create_dir_all(market).unwrap();
    let mut store = MarketStore::open(market);
    for day in days() {
        let midnight = day.midnight().assume_utc();
        store.record_book(&book(midnight + Duration::seconds(1), 10000));
        store.record_book(&book(midnight + Duration::minutes(3), 10200));
        store.record_book(&book(midnight + Duration::minutes(7), 10100));
        store.record_candle(&candle(midnight));
    }
    assert_eq!(store.failures(), 0);
}

/// Every file under `dir`, relative path to bytes.
fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                out.insert(relative, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn summary_lines(path: &Path) -> Vec<BookSummary> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn data_younger_than_a_year_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let market = dir.path().join("market");
    thirteen_months(&market);
    let before = contents(&market);
    // A year before the first day: nothing is old enough.
    let done = compact(&market, datetime!(2026-11-19 12:00:00 UTC), Interval::M5).unwrap();
    assert_eq!(done.days_compacted, 0);
    assert_eq!(contents(&market), before);
}

#[test]
fn bid_ask_older_than_a_year_becomes_one_summary_per_candle() {
    let dir = tempfile::tempdir().unwrap();
    let market = dir.path().join("market");
    thirteen_months(&market);
    let before = contents(&market);

    let done = compact(&market, NOW, Interval::M5).unwrap();

    let old_days = days().filter(|d| *d <= LAST_OLD_DAY).count();
    assert!(old_days > 25, "the data covers a month before the cutoff");
    assert_eq!(done.days_compacted, old_days as u64);
    assert_eq!(done.cutoff, datetime!(2025-12-20 12:00:00 UTC));

    let after = contents(&market);
    for day in days() {
        let raw = PathBuf::from(format!("book/{day}.jsonl"));
        let summary = PathBuf::from(format!("book/{day}.summary.jsonl"));
        if day <= LAST_OLD_DAY {
            assert!(!after.contains_key(&raw), "{day} raw is gone");
            assert!(after.contains_key(&summary), "{day} has its summary");
        } else {
            assert_eq!(after.get(&raw), before.get(&raw), "{day} is untouched");
            assert!(!after.contains_key(&summary), "{day} has no summary");
        }
    }
    // Closed candles stay verbatim.
    let candles = PathBuf::from("candles-5m.jsonl");
    assert_eq!(after[&candles], before[&candles]);

    // One summary per candle that had observations; the numbers are the day's observations.
    let lines = summary_lines(&market.join("book/2025-12-01.summary.jsonl"));
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].candle_open_time, "2025-12-01T00:00:00Z");
    assert_eq!(lines[0].interval, "5m");
    assert_eq!(lines[0].observations, 2);
    assert_eq!(
        (
            lines[0].bid.open.as_str(),
            lines[0].bid.high.as_str(),
            lines[0].bid.low.as_str(),
            lines[0].bid.close.as_str()
        ),
        ("100.00", "102.00", "100.00", "102.00")
    );
    assert_eq!(lines[0].ask.high, "102.02");
    assert_eq!(lines[1].candle_open_time, "2025-12-01T00:05:00Z");
    assert_eq!(lines[1].observations, 1);
    assert_eq!(lines[1].bid.close, "101.00");
}

#[test]
fn a_second_run_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let market = dir.path().join("market");
    thirteen_months(&market);
    compact(&market, NOW, Interval::M5).unwrap();
    let once = contents(&market);
    let again = compact(&market, NOW, Interval::M5).unwrap();
    assert_eq!(again.days_compacted, 0);
    assert_eq!(contents(&market), once);
}

#[test]
fn a_crash_between_the_summary_and_the_raw_delete_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let market = dir.path().join("market");
    thirteen_months(&market);
    let clean = tempfile::tempdir().unwrap();
    let reference = clean.path().join("market");
    thirteen_months(&reference);
    compact(&reference, NOW, Interval::M5).unwrap();

    // The day has both its raw file and a summary that may be partial or stale.
    let summary = market.join("book/2025-12-01.summary.jsonl");
    fs::write(&summary, "{\"partial\":").unwrap();
    assert!(market.join("book/2025-12-01.jsonl").exists());

    let done = compact(&market, NOW, Interval::M5).unwrap();
    assert!(done.days_compacted > 0);
    assert!(!market.join("book/2025-12-01.jsonl").exists());
    assert_eq!(contents(&market), contents(&reference));
}

#[test]
fn compaction_never_opens_the_trail_and_the_trail_verifies_before_and_after() {
    let dir = tempfile::tempdir().unwrap();
    let trail = TrailBuilder::new(dir.path()).entries(5).build();
    let market = dir.path().join("market");
    thirteen_months(&market);

    let report = verify(&trail.instance_id, &trail.trail, &trail.checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    let trail_bytes = fs::read(&trail.trail).unwrap();
    let checkpoint_bytes = fs::read(&trail.checkpoint).unwrap();

    // Nothing may be read or written there while compaction runs (a no-op for a root user).
    for path in [&trail.trail, &trail.checkpoint] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    let done = compact(&market, NOW, Interval::M5).unwrap();
    assert!(done.days_compacted > 0);
    for path in [&trail.trail, &trail.checkpoint] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    assert_eq!(fs::read(&trail.trail).unwrap(), trail_bytes);
    assert_eq!(fs::read(&trail.checkpoint).unwrap(), checkpoint_bytes);
    let report = verify(&trail.instance_id, &trail.trail, &trail.checkpoint, None);
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
}

#[test]
fn files_and_directories_stay_owner_only_after_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let market = dir.path().join("market");
    thirteen_months(&market);
    compact(&market, NOW, Interval::M5).unwrap();
    assert_eq!(mode(&market.join("book")), 0o700);
    for day in days() {
        let path = if day <= LAST_OLD_DAY {
            market.join(format!("book/{day}.summary.jsonl"))
        } else {
            market.join(format!("book/{day}.jsonl"))
        };
        assert_eq!(mode(&path), 0o600, "{}", path.display());
    }
    assert_eq!(mode(&market.join("candles-5m.jsonl")), 0o600);
    // No temporary file is left behind by the atomic summary write.
    let stray: Vec<_> = fs::read_dir(market.join("book"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with('.'))
        .collect();
    assert!(stray.is_empty(), "{stray:?}");
}
