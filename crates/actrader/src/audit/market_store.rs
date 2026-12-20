//! Raw market-data store: candles and bid/ask observations (research A15, data-model.md §8).
//!
//! Closed candles go to `candles-<interval>.jsonl`, once per open time and never removed. Best
//! bid/ask observations go to `book/YYYY-MM-DD.jsonl`, at most one per UTC second (the first is
//! kept). A write that fails is reported once, counted, and otherwise ignored: the store never
//! halts the Instance (FR-025, FR-030).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::perms;
use crate::clock::format_rfc3339;
use crate::domain::interval::Interval;
use crate::exchange::{BookTop, Candle};

/// The store as the market driver shares it.
pub type SharedMarketStore = Arc<Mutex<MarketStore>>;

/// Directory of the day segments, under the market store.
pub const BOOK_DIR: &str = "book";

/// One closed candle (`CandleLine`, data-model.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandleLine {
    pub interval: String,
    pub open_time: String,
    pub close_time: String,
    pub open: String,
    pub high: String,
    pub low: String,
    pub close: String,
    pub volume: String,
}

impl CandleLine {
    pub fn of(candle: &Candle) -> Self {
        Self {
            interval: candle.interval.as_str().to_string(),
            open_time: format_rfc3339(candle.open_time),
            close_time: format_rfc3339(candle.close_time),
            open: candle.open.to_string(),
            high: candle.high.to_string(),
            low: candle.low.to_string(),
            close: candle.close.to_string(),
            volume: candle.volume.to_string(),
        }
    }
}

/// One best bid/ask observation (`BookObservation`, data-model.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookObservation {
    pub at: String,
    pub bid: String,
    pub ask: String,
}

/// File name of the raw segment for the UTC day of `at`.
pub fn day_name(at: OffsetDateTime) -> String {
    let date = at.to_offset(time::UtcOffset::UTC).date();
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

/// An open day segment.
#[derive(Debug)]
struct Segment {
    day: String,
    file: File,
}

/// Where one interval's candles go, with the open times already written.
#[derive(Debug, Default)]
struct CandleFile {
    file: Option<File>,
    written: BTreeSet<i64>,
    loaded: bool,
}

/// The Instance's raw market data. Cheap to call on every market event: a candle or observation
/// that is already stored, or throttled, costs a lookup.
#[derive(Debug)]
pub struct MarketStore {
    dir: PathBuf,
    candles: BTreeMap<Interval, CandleFile>,
    segment: Option<Segment>,
    last_second: Option<i64>,
    last_at: Option<OffsetDateTime>,
    failures: u64,
    reports: u64,
    failing: bool,
}

impl MarketStore {
    /// A store under `dir` (the market directory of the record store). Nothing is opened until
    /// the first write, so an unusable `dir` shows up as write failures, not here.
    pub fn open(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            candles: BTreeMap::new(),
            segment: None,
            last_second: None,
            last_at: None,
            failures: 0,
            reports: 0,
            failing: false,
        }
    }

    pub fn shared(self) -> SharedMarketStore {
        Arc::new(Mutex::new(self))
    }

    /// Writes that failed so far.
    pub fn failures(&self) -> u64 {
        self.failures
    }

    /// How many times a failure was reported: once per spell of failing, not once per write.
    pub fn reports(&self) -> u64 {
        self.reports
    }

    /// Whether `candle` still has to be written.
    pub fn needs_candle(&mut self, candle: &Candle) -> bool {
        let entry = self.candles.entry(candle.interval).or_default();
        if !entry.loaded {
            entry.loaded = true;
            let path = self
                .dir
                .join(format!("candles-{}.jsonl", candle.interval.as_str()));
            entry.written = stored_open_times(&path);
        }
        !entry.written.contains(&candle.open_time.unix_timestamp())
    }

    /// Append `candle` unless its open time is already stored.
    pub fn record_candle(&mut self, candle: &Candle) {
        if !self.needs_candle(candle) {
            return;
        }
        let line = CandleLine::of(candle);
        let path = self.dir.join(candle_file_name(&line.interval));
        let result = self.append_candle(candle, &line);
        self.settle(result, &path);
    }

    fn append_candle(&mut self, candle: &Candle, line: &CandleLine) -> io::Result<()> {
        let path = self.dir.join(candle_file_name(&line.interval));
        let entry = self.candles.entry(candle.interval).or_default();
        if entry.file.is_none() {
            entry.file = Some(open_append(&path)?);
        }
        let file = entry.file.as_mut().expect("opened above");
        write_line(file, line)?;
        entry.written.insert(candle.open_time.unix_timestamp());
        Ok(())
    }

    /// Append the best bid/ask unless one was already kept for the same UTC second, or this is
    /// the observation seen last.
    pub fn record_book(&mut self, book: &BookTop) {
        let at = book.received_at;
        if self.last_at == Some(at) {
            return;
        }
        let second = at.unix_timestamp();
        if self.last_second == Some(second) {
            return;
        }
        let observation = BookObservation {
            at: format_rfc3339(at),
            bid: book.bid.to_string(),
            ask: book.ask.to_string(),
        };
        let day = day_name(at);
        let result = self.append_book(&day, &observation);
        if result.is_ok() {
            self.last_second = Some(second);
            self.last_at = Some(at);
        }
        let path = self.dir.join(BOOK_DIR).join(format!("{day}.jsonl"));
        self.settle(result, &path);
    }

    fn append_book(&mut self, day: &str, observation: &BookObservation) -> io::Result<()> {
        if self.segment.as_ref().is_none_or(|s| s.day != day) {
            let book_dir = self.dir.join(BOOK_DIR);
            perms::create_dir_owner_only(&book_dir)?;
            let file = open_append(&book_dir.join(format!("{day}.jsonl")))?;
            self.segment = Some(Segment {
                day: day.to_string(),
                file,
            });
        }
        let segment = self.segment.as_mut().expect("opened above");
        write_line(&mut segment.file, observation)
    }

    /// Count a failure, and report the first of a spell of failures.
    fn settle(&mut self, result: io::Result<()>, path: &Path) {
        match result {
            Ok(()) => self.failing = false,
            Err(error) => {
                self.failures += 1;
                // A broken handle is reopened by the next write.
                self.segment = None;
                for entry in self.candles.values_mut() {
                    entry.file = None;
                }
                if !self.failing {
                    self.failing = true;
                    self.reports += 1;
                    tracing::warn!(
                        path = %path.display(),
                        cause = %error,
                        "storage warning: raw market data could not be written; \
                         the Instance keeps running and the decision trail is not affected; \
                         check free space and permissions on the records directory"
                    );
                }
            }
        }
    }
}

fn candle_file_name(interval: &str) -> String {
    format!("candles-{interval}.jsonl")
}

/// Unix seconds of every candle already in `path`; an unreadable file counts as empty.
fn stored_open_times(path: &Path) -> BTreeSet<i64> {
    let Ok(text) = fs::read_to_string(path) else {
        return BTreeSet::new();
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<CandleLine>(l).ok())
        .filter_map(|l| crate::clock::parse_rfc3339(&l.open_time).ok())
        .map(|t| t.unix_timestamp())
        .collect()
}

fn open_append(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    crate::paths::tighten_permissions(path)?;
    Ok(file)
}

fn write_line<T: Serialize>(file: &mut File, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    file.write_all(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use std::os::unix::fs::PermissionsExt;
    use time::Duration;
    use time::macros::datetime;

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

    fn book(at: OffsetDateTime, bid: i64) -> BookTop {
        BookTop {
            bid: Decimal::new(bid, 2),
            ask: Decimal::new(bid + 2, 2),
            spread: Decimal::ZERO,
            received_at: at,
        }
    }

    fn lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }

    #[test]
    fn a_candle_is_written_once_per_open_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = MarketStore::open(dir.path());
        let first = candle(datetime!(2026-12-20 16:00:00 UTC));
        store.record_candle(&first);
        store.record_candle(&first);
        store.record_candle(&candle(datetime!(2026-12-20 16:05:00 UTC)));
        let written = lines(&dir.path().join("candles-5m.jsonl"));
        assert_eq!(written.len(), 2);
        let line: CandleLine = serde_json::from_str(&written[0]).unwrap();
        assert_eq!(line, CandleLine::of(&first));
        assert_eq!(line.open_time, "2026-12-20T16:00:00Z");
        assert_eq!(line.open, "100.00");
        assert_eq!(line.volume, "12.5");
        assert_eq!(store.failures(), 0);
    }

    #[test]
    fn a_reopened_store_does_not_write_a_candle_twice() {
        let dir = tempfile::tempdir().unwrap();
        let c = candle(datetime!(2026-12-20 16:00:00 UTC));
        MarketStore::open(dir.path()).record_candle(&c);
        MarketStore::open(dir.path()).record_candle(&c);
        assert_eq!(lines(&dir.path().join("candles-5m.jsonl")).len(), 1);
    }

    #[test]
    fn book_observations_are_throttled_to_one_per_utc_second_keeping_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = MarketStore::open(dir.path());
        let t = datetime!(2026-12-20 16:00:07 UTC);
        store.record_book(&book(t + Duration::milliseconds(100), 10000));
        store.record_book(&book(t + Duration::milliseconds(600), 10001));
        store.record_book(&book(t + Duration::milliseconds(999), 10002));
        store.record_book(&book(t + Duration::milliseconds(1000), 10003));
        let written = lines(&dir.path().join("book/2026-12-20.jsonl"));
        assert_eq!(written.len(), 2);
        let first: BookObservation = serde_json::from_str(&written[0]).unwrap();
        assert_eq!(first.bid, "100.00");
        assert_eq!(first.ask, "100.02");
        assert_eq!(first.at, format_rfc3339(t + Duration::milliseconds(100)));
        let second: BookObservation = serde_json::from_str(&written[1]).unwrap();
        assert_eq!(second.bid, "100.03");
    }

    #[test]
    fn the_same_observation_seen_again_is_not_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = MarketStore::open(dir.path());
        let b = book(datetime!(2026-12-20 16:00:07 UTC), 10000);
        store.record_book(&b);
        store.record_book(&b);
        assert_eq!(lines(&dir.path().join("book/2026-12-20.jsonl")).len(), 1);
    }

    #[test]
    fn observations_go_to_the_segment_of_their_utc_day() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = MarketStore::open(dir.path());
        store.record_book(&book(datetime!(2026-12-20 23:59:59 UTC), 10000));
        store.record_book(&book(datetime!(2026-12-21 00:00:00 UTC), 10001));
        assert_eq!(lines(&dir.path().join("book/2026-12-20.jsonl")).len(), 1);
        assert_eq!(lines(&dir.path().join("book/2026-12-21.jsonl")).len(), 1);
    }

    #[test]
    fn files_and_directories_are_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = MarketStore::open(dir.path());
        store.record_candle(&candle(datetime!(2026-12-20 16:00:00 UTC)));
        store.record_book(&book(datetime!(2026-12-20 16:00:07 UTC), 10000));
        let mode = |p: &str| {
            fs::metadata(dir.path().join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("candles-5m.jsonl"), 0o600);
        assert_eq!(mode("book"), 0o700);
        assert_eq!(mode("book/2026-12-20.jsonl"), 0o600);
    }

    #[test]
    fn a_write_failure_is_reported_once_counted_and_never_fatal() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the book directory should be: every book write fails.
        fs::write(dir.path().join(BOOK_DIR), b"in the way").unwrap();
        let mut store = MarketStore::open(dir.path());
        for second in 0..3 {
            store.record_book(&book(
                datetime!(2026-12-20 16:00:00 UTC) + Duration::seconds(second),
                10000,
            ));
        }
        assert_eq!(store.failures(), 3);
        assert_eq!(store.reports(), 1);
        // Candles are a different file and keep working.
        store.record_candle(&candle(datetime!(2026-12-20 16:00:00 UTC)));
        assert_eq!(lines(&dir.path().join("candles-5m.jsonl")).len(), 1);
    }

    #[test]
    fn a_new_spell_of_failures_is_reported_again() {
        let dir = tempfile::tempdir().unwrap();
        let in_the_way = dir.path().join(BOOK_DIR);
        fs::write(&in_the_way, b"x").unwrap();
        let mut store = MarketStore::open(dir.path());
        let t = datetime!(2026-12-20 16:00:00 UTC);
        store.record_book(&book(t, 10000));
        fs::remove_file(&in_the_way).unwrap();
        store.record_book(&book(t + Duration::seconds(1), 10000));
        assert_eq!((store.failures(), store.reports()), (1, 1));
        fs::remove_dir_all(&in_the_way).unwrap();
        fs::write(&in_the_way, b"x").unwrap();
        store.record_book(&book(t + Duration::days(1), 10000));
        assert_eq!((store.failures(), store.reports()), (2, 2));
    }
}
