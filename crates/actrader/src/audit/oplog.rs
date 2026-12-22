//! Operational log: tracing JSON layer writing `oplog.jsonl` (data-model.md §7, research A12).
//!
//! Each Instance owns one [`Oplog`]: a private `tracing` dispatcher with two layers, the file
//! layer (fixed at `info`, flat JSON lines, time from the injected `Clock`) and the stderr layer
//! (`ACTRADER_LOG`). Code that runs for the Instance emits through it by running under
//! [`Oplog::dispatch`]. A log that cannot be written is warned about once, counted, and never
//! stops the Instance (FR-025).

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Number, Value};
use tracing::field::{Field, Visit};
use tracing::{Dispatch, Event, Level, Subscriber};
use tracing_subscriber::filter::{EnvFilter, LevelFilter};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, Registry};

use super::perms;
use crate::clock::{Clock, format_rfc3339};
use crate::ids::InstanceId;

/// The filter of the stderr layer: `ACTRADER_LOG`, `warn` when unset or invalid.
pub fn stderr_filter() -> EnvFilter {
    EnvFilter::try_from_env("ACTRADER_LOG").unwrap_or_else(|_| EnvFilter::new("warn"))
}

/// Where the failure count of the log at `oplog` is published for a separate `status`.
pub fn failures_file(oplog: &Path) -> PathBuf {
    oplog.with_file_name("oplog.failures")
}

/// The failure count published beside the log at `oplog`; 0 when none was published.
pub fn published_failures(oplog: &Path) -> u64 {
    std::fs::read_to_string(failures_file(oplog))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// An Instance's operational log.
#[derive(Clone)]
pub struct Oplog {
    shared: Arc<Shared>,
    dispatch: Dispatch,
}

impl Oplog {
    /// Open the log at `path` (created with the record store). While `fault` is on every line
    /// fails to write (tests only; research A10). An unopenable file is the same as an unwritable
    /// one: warned about once and counted.
    pub fn open(
        path: &Path,
        clock: Arc<dyn Clock>,
        instance_id: InstanceId,
        fault: Option<Arc<AtomicBool>>,
    ) -> Self {
        Self::open_with_warning(path, clock, instance_id, fault, |text| {
            let _ = io::stderr().write_all(text.as_bytes());
        })
    }

    fn open_with_warning(
        path: &Path,
        clock: Arc<dyn Clock>,
        instance_id: InstanceId,
        fault: Option<Arc<AtomicBool>>,
        warn: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        let (file, open_error) = match OpenOptions::new().append(true).open(path) {
            Ok(file) => (Some(file), None),
            Err(error) => (None, Some(error)),
        };
        let shared = Arc::new(Shared {
            path: path.to_owned(),
            file: Mutex::new(file),
            failures: AtomicU64::new(0),
            warned: AtomicBool::new(false),
            fault,
            warn: Box::new(warn),
        });
        if let Some(error) = open_error {
            shared.failed(&error);
        }
        let file_layer = tracing_subscriber::fmt::layer()
            .event_format(OplogFormat {
                clock,
                instance_id: instance_id.to_string(),
            })
            .with_writer(LineWriter(Arc::clone(&shared)))
            .with_filter(LevelFilter::INFO);
        let stderr_layer = tracing_subscriber::fmt::layer()
            .with_writer(io::stderr)
            .with_ansi(false)
            .with_filter(stderr_filter());
        let dispatch = Dispatch::new(Registry::default().with(file_layer).with(stderr_layer));
        Self { shared, dispatch }
    }

    /// The dispatcher that routes events to this log (and to stderr per `ACTRADER_LOG`).
    pub fn dispatch(&self) -> Dispatch {
        self.dispatch.clone()
    }

    /// Run `emit` with this log as the current dispatcher.
    pub fn scope<R>(&self, emit: impl FnOnce() -> R) -> R {
        tracing::dispatcher::with_default(&self.dispatch, emit)
    }

    /// Lines that could not be written so far.
    pub fn write_failures(&self) -> u64 {
        self.shared.failures.load(Ordering::Relaxed)
    }
}

struct Shared {
    path: PathBuf,
    file: Mutex<Option<File>>,
    failures: AtomicU64,
    warned: AtomicBool,
    fault: Option<Arc<AtomicBool>>,
    warn: Box<dyn Fn(&str) + Send + Sync>,
}

impl Shared {
    fn write_line(&self, line: &[u8]) {
        let result = if self
            .fault
            .as_ref()
            .is_some_and(|switch| switch.load(Ordering::SeqCst))
        {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        } else {
            match self.file.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                Some(file) => file.write_all(line),
                None => Err(io::Error::from(io::ErrorKind::NotFound)),
            }
        };
        if let Err(error) = result {
            self.failed(&error);
        }
    }

    /// Count the failure, say so once, and publish the count (best effort) for `status`.
    fn failed(&self, error: &io::Error) {
        let count = self.failures.fetch_add(1, Ordering::SeqCst) + 1;
        if !self.warned.swap(true, Ordering::SeqCst) {
            (self.warn)(&format!(
                "warning: the operational log {} could not be written: {error}; the Instance \
                 keeps running and the audit trail is unaffected\n",
                self.path.display()
            ));
        }
        let published = failures_file(&self.path);
        if !published.exists() {
            let _ = perms::create_file_owner_only(&published);
        }
        let _ = std::fs::write(published, count.to_string());
    }
}

#[derive(Clone)]
struct LineWriter(Arc<Shared>);

impl<'a> MakeWriter<'a> for LineWriter {
    type Writer = Line;

    fn make_writer(&'a self) -> Line {
        Line(Arc::clone(&self.0))
    }
}

/// One formatted line; a failed write is absorbed, never reported to the caller.
struct Line(Arc<Shared>);

impl Write for Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_line(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Flat JSON lines: the common fields of `contracts/oplog.md` and the event's own fields, all
/// top-level; the timestamp is the injected clock's, never the system's (FR-020).
struct OplogFormat {
    clock: Arc<dyn Clock>,
    instance_id: String,
}

impl<S, N> FormatEvent<S, N> for OplogFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'w> FormatFields<'w> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        let mut entry = Map::new();
        event.record(&mut Fields(&mut entry));
        let message = entry.remove("message").unwrap_or(Value::Null);
        entry.insert(
            "timestamp".into(),
            Value::String(format_rfc3339(self.clock.now())),
        );
        entry.insert(
            "level".into(),
            Value::String(level_name(meta.level()).into()),
        );
        entry.insert("component".into(), Value::String(component(meta.target())));
        entry.insert("message".into(), message);
        entry.insert(
            "instance_id".into(),
            Value::String(self.instance_id.clone()),
        );
        let line = serde_json::to_string(&Value::Object(entry)).map_err(|_| fmt::Error)?;
        writeln!(writer, "{line}")
    }
}

fn level_name(level: &Level) -> &'static str {
    match *level {
        Level::ERROR => "error",
        Level::WARN => "warning",
        Level::INFO => "info",
        Level::DEBUG | Level::TRACE => "debug",
    }
}

/// `actrader::audit::cycle` → `audit::cycle`.
fn component(target: &str) -> String {
    target
        .strip_prefix("actrader::")
        .unwrap_or(target)
        .to_owned()
}

struct Fields<'a>(&'a mut Map<String, Value>);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0
            .insert(field.name().into(), Value::String(format!("{value:?}")));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0
            .insert(field.name().into(), Value::String(value.into()));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0
            .insert(field.name().into(), Value::Number(value.into()));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0
            .insert(field.name().into(), Value::Number(value.into()));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(field.name().into(), Value::Bool(value));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        let number = Number::from_f64(value).map_or(Value::Null, Value::Number);
        self.0.insert(field.name().into(), number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use time::macros::datetime;

    fn open(
        dir: &Path,
        fault: Option<Arc<AtomicBool>>,
    ) -> (Oplog, Arc<Mutex<Vec<String>>>, PathBuf) {
        let path = dir.join("oplog.jsonl");
        std::fs::write(&path, "").unwrap();
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&warnings);
        let clock = Arc::new(ManualClock::new(datetime!(2026-12-20 16:00:00 UTC)));
        let id = SequenceIdGenerator::new().next_id();
        let log = Oplog::open_with_warning(&path, clock, id, fault, move |text| {
            seen.lock().unwrap().push(text.to_owned());
        });
        (log, warnings, path)
    }

    #[test]
    fn lines_are_flat_with_injected_time_and_lowercase_levels() {
        let dir = tempfile::tempdir().unwrap();
        let (log, _, path) = open(dir.path(), None);
        log.scope(|| {
            tracing::info!(seq = 3_u64, outcome = "no_action", "cycle complete");
            tracing::warn!(by_ms = 5_u64, "wall clock moved backwards");
            tracing::debug!("below the fixed level");
        });
        let lines: Vec<Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "debug is not written");
        assert_eq!(lines[0]["timestamp"], "2026-12-20T16:00:00Z");
        assert_eq!(lines[0]["level"], "info");
        assert_eq!(lines[0]["message"], "cycle complete");
        assert_eq!(lines[0]["seq"], 3);
        assert_eq!(lines[0]["outcome"], "no_action");
        assert_eq!(lines[1]["level"], "warning");
        assert!(lines[0].get("target").is_none() && lines[0].get("fields").is_none());
    }

    #[test]
    fn a_policy_halt_line_carries_its_rule_values_and_resume_and_an_error_line_its_three_parts() {
        let dir = tempfile::tempdir().unwrap();
        let (log, _, path) = open(dir.path(), None);
        log.scope(|| {
            tracing::warn!(
                rule = "instance-daily-loss",
                measured = "3.1",
                limit = "3",
                resume = "automatic at the daily reset, 00:00 universal time",
                "entries halted by a policy limit"
            );
            tracing::error!(
                error = "the HaltTripped risk event could not be written",
                done = "the halt stays in force in memory",
                fix = "restore write access, then restart the Instance",
                "policy risk event not recorded"
            );
        });
        let lines: Vec<Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["level"], "warning");
        assert_eq!(lines[0]["rule"], "instance-daily-loss");
        assert_eq!(lines[0]["measured"], "3.1");
        assert_eq!(lines[0]["limit"], "3");
        assert!(lines[0]["resume"].as_str().unwrap().contains("daily reset"));
        assert_eq!(lines[1]["level"], "error");
        for part in ["error", "done", "fix"] {
            assert!(lines[1][part].is_string(), "{part} missing: {}", lines[1]);
        }
    }

    #[test]
    fn a_failing_log_warns_once_counts_and_drops() {
        let dir = tempfile::tempdir().unwrap();
        let fault = Arc::new(AtomicBool::new(false));
        let (log, warnings, path) = open(dir.path(), Some(Arc::clone(&fault)));
        log.scope(|| tracing::info!("written"));
        fault.store(true, Ordering::SeqCst);
        log.scope(|| {
            tracing::info!("lost one");
            tracing::info!("lost two");
        });
        assert_eq!(log.write_failures(), 2);
        let warnings = warnings.lock().unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("warning: the operational log "));
        assert!(warnings[0].contains("the audit trail is unaffected"));
        assert_eq!(published_failures(&path), 2);
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 1);
    }
}
