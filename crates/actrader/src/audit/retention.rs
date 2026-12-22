//! Retention and compaction of the raw market-data store (research A15).
//!
//! Best bid/ask observations older than one year are replaced by one summary per candle of the
//! Instance's interval. Whole UTC-day segments are compacted, so raw observations are kept for at
//! least one year. Closed candles are never touched, and neither is the audit trail: nothing here
//! opens it (FR-032).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::{Date, Duration, OffsetDateTime, Time};

use super::market_store::{BOOK_DIR, BookObservation};
use crate::clock::{format_rfc3339, parse_rfc3339};
use crate::domain::interval::Interval;
use crate::paths::write_private_file_atomic;

/// Raw bid/ask observations are kept this long (built-in default, not configurable).
pub const RETENTION: Duration = Duration::days(365);

/// Open, high, low and close of one side of the book within a candle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ohlc {
    pub open: String,
    pub high: String,
    pub low: String,
    pub close: String,
}

/// What stays of a candle's observations after compaction (`BookSummary`, data-model.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookSummary {
    pub candle_open_time: String,
    pub interval: String,
    pub bid: Ohlc,
    pub ask: Ohlc,
    pub observations: u64,
}

/// What one run did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compaction {
    /// Day segments replaced by their summary in this run.
    pub days_compacted: u64,
    /// Observations before this instant were eligible.
    pub cutoff: OffsetDateTime,
}

/// Compact every day segment of `dir` (the market store directory) that ended at or before
/// `now − 365 days`. Idempotent: a day that already has only its summary is skipped, and a day
/// found with both files (a run that stopped between the two steps) is summarised again from the
/// raw file, which is then removed.
pub fn compact(dir: &Path, now: OffsetDateTime, interval: Interval) -> io::Result<Compaction> {
    let cutoff = now - RETENTION;
    let book = dir.join(BOOK_DIR);
    let mut days_compacted = 0;
    let entries = match fs::read_dir(&book) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Compaction {
                days_compacted,
                cutoff,
            });
        }
        Err(e) => return Err(e),
    };
    let mut raw_days: Vec<(Date, std::path::PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| Some((raw_day(&e.file_name().to_string_lossy())?, e.path())))
        .collect();
    raw_days.sort();
    for (date, raw) in raw_days {
        let end = date.with_time(Time::MIDNIGHT).assume_utc() + Duration::days(1);
        if end > cutoff {
            continue;
        }
        let summary = raw.with_file_name(format!("{date}.summary.jsonl"));
        let text = fs::read_to_string(&raw)?;
        write_private_file_atomic(&summary, summarise(&text, interval).as_bytes())?;
        fs::remove_file(&raw)?;
        days_compacted += 1;
    }
    Ok(Compaction {
        days_compacted,
        cutoff,
    })
}

/// The day of a raw segment name (`YYYY-MM-DD.jsonl`); summaries and anything else give `None`.
fn raw_day(name: &str) -> Option<Date> {
    let stem = name.strip_suffix(".jsonl")?;
    if stem.len() != 10 {
        return None;
    }
    let format = time::macros::format_description!("[year]-[month]-[day]");
    Date::parse(stem, &format).ok()
}

/// One side of the book while a candle's observations are folded in.
struct Side {
    open: Decimal,
    high: Decimal,
    low: Decimal,
    close: Decimal,
}

impl Side {
    fn new(price: Decimal) -> Self {
        Self {
            open: price,
            high: price,
            low: price,
            close: price,
        }
    }

    fn take(&mut self, price: Decimal) {
        self.high = self.high.max(price);
        self.low = self.low.min(price);
        self.close = price;
    }

    fn ohlc(&self) -> Ohlc {
        Ohlc {
            open: self.open.to_string(),
            high: self.high.to_string(),
            low: self.low.to_string(),
            close: self.close.to_string(),
        }
    }
}

struct Candle {
    bid: Side,
    ask: Side,
    observations: u64,
}

/// One summary line per candle that has at least one observation, oldest candle first. Lines
/// that cannot be read are left out: they hold nothing to summarise.
fn summarise(raw: &str, interval: Interval) -> String {
    let span = i64::try_from(interval.duration().as_secs()).unwrap_or(i64::MAX);
    let mut observations: Vec<(OffsetDateTime, Decimal, Decimal)> = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<BookObservation>(l).ok())
        .filter_map(|o| {
            Some((
                parse_rfc3339(&o.at).ok()?,
                o.bid.parse::<Decimal>().ok()?,
                o.ask.parse::<Decimal>().ok()?,
            ))
        })
        .collect();
    // A stable sort keeps the stored order of observations that share an instant.
    observations.sort_by_key(|(at, _, _)| *at);
    let mut candles: BTreeMap<i64, Candle> = BTreeMap::new();
    for (at, bid, ask) in observations {
        let ts = at.unix_timestamp();
        let open_time = ts - ts.rem_euclid(span);
        match candles.get_mut(&open_time) {
            Some(candle) => {
                candle.bid.take(bid);
                candle.ask.take(ask);
                candle.observations += 1;
            }
            None => {
                candles.insert(
                    open_time,
                    Candle {
                        bid: Side::new(bid),
                        ask: Side::new(ask),
                        observations: 1,
                    },
                );
            }
        }
    }
    let mut out = String::new();
    for (open_time, candle) in candles {
        let open_at = OffsetDateTime::from_unix_timestamp(open_time)
            .expect("a timestamp that was parsed from RFC 3339 is in range");
        let line = BookSummary {
            candle_open_time: format_rfc3339(open_at),
            interval: interval.as_str().to_string(),
            bid: candle.bid.ohlc(),
            ask: candle.ask.ohlc(),
            observations: candle.observations,
        };
        out.push_str(&serde_json::to_string(&line).expect("a summary always serialises"));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn obs(at: &str, bid: &str, ask: &str) -> String {
        format!(r#"{{"at":"{at}","bid":"{bid}","ask":"{ask}"}}"#)
    }

    #[test]
    fn a_candles_observations_become_open_high_low_close_and_a_count() {
        let raw = [
            obs("2026-01-01T00:00:01Z", "100.00", "100.02"),
            obs("2026-01-01T00:01:00Z", "101.50", "101.52"),
            obs("2026-01-01T00:02:00Z", "99.00", "99.05"),
            obs("2026-01-01T00:04:59Z", "100.25", "100.30"),
            obs("2026-01-01T00:05:00Z", "100.40", "100.45"),
        ]
        .join("\n");
        let out = summarise(&raw, Interval::M5);
        let lines: Vec<BookSummary> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].candle_open_time, "2026-01-01T00:00:00Z");
        assert_eq!(lines[0].interval, "5m");
        assert_eq!(lines[0].observations, 4);
        assert_eq!(
            lines[0].bid,
            Ohlc {
                open: "100.00".into(),
                high: "101.50".into(),
                low: "99.00".into(),
                close: "100.25".into()
            }
        );
        assert_eq!(lines[0].ask.high, "101.52");
        assert_eq!(lines[0].ask.low, "99.05");
        assert_eq!(lines[1].candle_open_time, "2026-01-01T00:05:00Z");
        assert_eq!(lines[1].observations, 1);
    }

    #[test]
    fn unreadable_lines_are_left_out_and_empty_input_gives_no_summary() {
        let raw = format!("garbage\n{}\n\n", obs("2026-01-01T00:00:01Z", "1", "2"));
        assert_eq!(summarise(&raw, Interval::M5).lines().count(), 1);
        assert_eq!(summarise("", Interval::M5), "");
    }

    #[test]
    fn only_raw_day_segments_are_recognised() {
        assert!(raw_day("2026-01-01.jsonl").is_some());
        assert!(raw_day("2026-01-01.summary.jsonl").is_none());
        assert!(raw_day("2026-13-01.jsonl").is_none());
        assert!(raw_day("notes.jsonl").is_none());
    }

    #[test]
    fn a_missing_book_directory_is_nothing_to_do() {
        let dir = tempfile::tempdir().unwrap();
        let done = compact(dir.path(), datetime!(2026-12-20 12:00:00 UTC), Interval::M5).unwrap();
        assert_eq!(done.days_compacted, 0);
        assert_eq!(done.cutoff, datetime!(2025-12-20 12:00:00 UTC));
    }
}
