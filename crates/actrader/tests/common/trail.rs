//! Audit-trail test support (feature 003): build a trail of N decision entries in a temporary
//! directory with an injected clock and deterministic ids, read and edit its lines, and pin the
//! display zone. Hermetic: no network, no system clock, no system zone.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::record::{
    DecisionRecord, Feed, Freshness, MarketSnapshot, Outcome, Trigger, Versions, WarmUp,
};
use actrader::audit::trail::TrailWriter;
use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use serde_json::Map;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

/// First candle close of every built trail.
pub const FIRST_CLOSE: OffsetDateTime = datetime!(2026-12-20 16:05:00 UTC);

/// Minutes between consecutive candle closes in a built trail.
pub const STEP_MINUTES: i64 = 5;

/// A decision record for the candle that closed `index` steps after [`FIRST_CLOSE`].
pub fn decision(ids: &dyn IdGenerator, instance_id: InstanceId, index: u64) -> DecisionRecord {
    let close = FIRST_CLOSE + Duration::minutes(STEP_MINUTES * i64::try_from(index).unwrap());
    DecisionRecord {
        record_id: ids.next_id(),
        instance_id,
        cycle_time: close + Duration::milliseconds(200),
        trigger: Trigger::Scheduled,
        candle_close_time: close,
        written_at: close + Duration::milliseconds(300),
        written_late: false,
        outcome: Outcome::NoAction,
        skip_reason: None,
        cycle_duration_ms: 100,
        snapshot: MarketSnapshot {
            pair: "BTC/USDT".into(),
            series: vec![],
            indicators: BTreeMap::from([("sma_20".into(), "100.55".into())]),
            best_bid: Some("100.89".into()),
            best_ask: Some("100.91".into()),
            spread: Some("0.02".into()),
            recent_volume: None,
            freshness: Freshness {
                stale: false,
                reasons: vec![],
                bid_ask_age_ms: Some(120),
            },
            warm_up: WarmUp {
                complete: true,
                remaining: BTreeMap::new(),
            },
            trading_rules: BTreeMap::from([("tick_size".into(), "0.01".into())]),
            clock_offset_ms: Some(0),
            clock_flagged: false,
            feed: Feed::Live,
        },
        config: Map::new(),
        limits: Map::new(),
        versions: Versions::current("0.1.0"),
    }
}

/// Writes N decision entries through a real [`TrailWriter`].
pub struct TrailBuilder {
    dir: PathBuf,
    entries: u64,
}

/// Where a built trail lives and what it holds.
#[derive(Debug, Clone)]
pub struct BuiltTrail {
    pub instance_id: InstanceId,
    pub trail: PathBuf,
    pub checkpoint: PathBuf,
    /// `hash` of each entry, in order.
    pub hashes: Vec<String>,
    /// `record_id` of each entry, in order.
    pub record_ids: Vec<InstanceId>,
}

impl TrailBuilder {
    /// Files go in `dir` (a tempdir): `trail.jsonl` and `checkpoint.json`.
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            entries: 0,
        }
    }

    pub fn entries(mut self, count: u64) -> Self {
        self.entries = count;
        self
    }

    pub fn build(self) -> BuiltTrail {
        let ids = SequenceIdGenerator::new();
        let instance_id = ids.next_id();
        let trail = self.dir.join("trail.jsonl");
        let checkpoint = self.dir.join("checkpoint.json");
        let clock = Arc::new(ManualClock::new(FIRST_CLOSE));
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).expect("empty checkpoint");
        let mut writer =
            TrailWriter::open(&trail, &checkpoint, clock).expect("open the trail for writing");
        let mut hashes = Vec::new();
        let mut record_ids = Vec::new();
        for index in 0..self.entries {
            let record = decision(&ids, instance_id, index);
            record_ids.push(record.record_id);
            hashes.push(writer.append_decision(&record).expect("append").hash);
        }
        drop(writer);
        BuiltTrail {
            instance_id,
            trail,
            checkpoint,
            hashes,
            record_ids,
        }
    }
}

/// The lines of a trail file, without their newlines.
pub fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .expect("read the trail")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Replace the file's content with `lines`, each newline-terminated.
pub fn write_lines(path: &Path, lines: &[String]) {
    let mut text = lines.join("\n");
    if !lines.is_empty() {
        text.push('\n');
    }
    std::fs::write(path, text).expect("write the trail");
}

/// Apply `edit` to line `index` (0-based) in place.
pub fn modify_line(path: &Path, index: usize, edit: impl FnOnce(&str) -> String) {
    let mut lines = read_lines(path);
    lines[index] = edit(&lines[index]);
    write_lines(path, &lines);
}

/// Remove line `index` (0-based).
pub fn remove_line(path: &Path, index: usize) {
    let mut lines = read_lines(path);
    lines.remove(index);
    write_lines(path, &lines);
}

/// The display zone for a test: named explicitly so no test depends on the machine's zone. The
/// bundled time-zone database (dev-dependency) means this works on images without zoneinfo.
pub fn local_zone(name: &str) -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::get(name).expect("a known IANA zone")
}

/// Pin the zone a spawned `actrader` process displays times in.
pub fn with_zone(command: &mut Command, zone: &str) {
    command.env("TZ", zone);
}

/// A stopped Instance (started, then stopped through the binary) whose trail and checkpoint are
/// replaced by `entries` valid decision entries. Returns the home and the Instance id.
pub fn prepared_instance(entries: u64) -> (super::Home, String) {
    let home = super::Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = home.command().args(["stop", &id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let scratch = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(scratch.path()).entries(entries).build();
    // `fs::copy` keeps the 0600 mode the writer gave the files.
    std::fs::copy(&built.trail, trail_path(&home, &id)).unwrap();
    std::fs::copy(&built.checkpoint, checkpoint_path(&home, &id)).unwrap();
    (home, id)
}

pub fn trail_path(home: &super::Home, id: &str) -> PathBuf {
    records_path(home, id).join("trail.jsonl")
}

pub fn records_path(home: &super::Home, id: &str) -> PathBuf {
    home.path().join("state/records").join(id)
}

pub fn checkpoint_path(home: &super::Home, id: &str) -> PathBuf {
    home.path()
        .join("state/instances")
        .join(format!("{id}.checkpoint.json"))
}
