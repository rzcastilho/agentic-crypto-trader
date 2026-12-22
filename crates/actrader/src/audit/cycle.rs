//! Cycle runner: turns each closed candle into exactly one decision record (data-model.md §10).
//!
//! The market driver forwards one [`CandleClose`] per candle of the Instance's own interval. The
//! runner dedups, judges lateness against the injected clock, builds the record by value, writes
//! it through the [`TrailWriter`], and only then counts the cycle complete (FR-002, FR-008).

use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::Dispatch;
use tracing::instrument::WithSubscriber as _;

use super::oplog::Oplog;

use super::record::{DecisionRecord, Outcome, SKIP_CANDLE_CLOSE_LEARNED_LATE, Trigger, Versions};
use super::trail::{Appended, TrailError, TrailWriter};
use crate::clock::{Clock, format_rfc3339};
use crate::config::ResolvedConfig;
use crate::ids::{IdGenerator, InstanceId};
use crate::market::driver::CandleClose;
use crate::market::health::CANDLE_GRACE;
use crate::market::snapshot::audit_snapshot;

/// How long after a candle's close the Instance may learn of it and still decide on it. Shared
/// with 002's candle-missed grace: one constant.
pub const LATE_AFTER: Duration = CANDLE_GRACE;

/// What the dashboard shows of the trail: read from memory, never from disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditHead {
    pub entries: u64,
    pub last_written_at: Option<OffsetDateTime>,
}

pub type SharedAudit = Arc<RwLock<AuditHead>>;

/// Resolved configuration as `{key: {value, source}}` and the active limits as `{key: value}`
/// (research A16).
pub fn config_maps(config: &ResolvedConfig) -> (Map<String, Value>, Map<String, Value>) {
    let mut settings = Map::new();
    let mut limits = Map::new();
    let rows = config.settings();
    let setting_count = rows.len().saturating_sub(config.limits.len());
    for (index, row) in rows.into_iter().enumerate() {
        if index < setting_count {
            let source = serde_json::to_value(&row.source).unwrap_or(Value::Null);
            settings.insert(row.key, json!({ "value": row.value, "source": source }));
        } else {
            limits.insert(row.key, Value::String(row.value));
        }
    }
    (settings, limits)
}

/// What handling one close did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handled {
    /// A record is durable in the trail.
    Recorded {
        outcome: Outcome,
        appended: Appended,
    },
    /// No record: a replay, a close before Running, or the runner has halted.
    Ignored,
}

pub struct CycleRunner {
    instance_id: InstanceId,
    writer: TrailWriter,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    running_since: OffsetDateTime,
    last_recorded_close: Option<OffsetDateTime>,
    halted: bool,
    config: Map<String, Value>,
    limits: Map<String, Value>,
    versions: Versions,
    head: SharedAudit,
    /// Where this runner's operational-log events go while it runs as a task; `None` keeps the
    /// current dispatcher.
    dispatch: Option<Dispatch>,
}

/// Whole milliseconds between two monotonic readings.
fn millis_between(from: Duration, to: Duration) -> u64 {
    u64::try_from(to.saturating_sub(from).as_millis()).unwrap_or(u64::MAX)
}

impl CycleRunner {
    pub fn new(
        instance_id: InstanceId,
        writer: TrailWriter,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        config: &ResolvedConfig,
        head: SharedAudit,
    ) -> Self {
        let (config, limits) = config_maps(config);
        let running_since = clock.now();
        let last_recorded_close = writer.head().last_close;
        Self {
            instance_id,
            writer,
            clock,
            ids,
            running_since,
            last_recorded_close,
            halted: false,
            config,
            limits,
            versions: Versions::current(env!("CARGO_PKG_VERSION")),
            head,
            dispatch: None,
        }
    }

    /// Send this runner's operational-log events to `oplog`.
    #[must_use]
    pub fn with_oplog(mut self, oplog: &Oplog) -> Self {
        self.dispatch = Some(oplog.dispatch());
        self
    }

    pub fn is_halted(&self) -> bool {
        self.halted
    }

    pub fn writer(&self) -> &TrailWriter {
        &self.writer
    }

    /// Record the close, unless it is a replay, predates Running, or the runner has halted. On a
    /// write failure the runner halts and the error is returned for the caller to act on.
    pub fn handle(&mut self, close: CandleClose) -> Result<Handled, TrailError> {
        if self.halted {
            return Ok(Handled::Ignored);
        }
        let close_time = close.close_time;
        if self
            .last_recorded_close
            .is_some_and(|last| close_time <= last)
            || close_time < self.running_since
        {
            return Ok(Handled::Ignored);
        }
        let cycle_time = self.clock.now();
        let started = self.clock.monotonic();
        let lateness = cycle_time - close_time;
        let late = lateness > time::Duration::try_from(LATE_AFTER).unwrap_or_default();
        let (outcome, skip_reason) = if late {
            (
                Outcome::Skipped,
                Some(SKIP_CANDLE_CLOSE_LEARNED_LATE.to_owned()),
            )
        } else {
            (Outcome::NoAction, None)
        };
        let snapshot = audit_snapshot(&close.view, close.series);
        let decided = self.clock.monotonic();
        let snapshot_ms = millis_between(started, decided);
        let cycle_duration_ms = snapshot_ms;
        let written_at = self.clock.now();
        if written_at < cycle_time {
            tracing::warn!(
                by_ms = u64::try_from((cycle_time - written_at).whole_milliseconds())
                    .unwrap_or(u64::MAX),
                "wall clock moved backwards"
            );
        }
        let record = DecisionRecord {
            record_id: self.ids.next_id(),
            instance_id: self.instance_id,
            cycle_time,
            trigger: Trigger::Scheduled,
            candle_close_time: close_time,
            written_at: written_at.max(cycle_time),
            written_late: late,
            outcome,
            skip_reason,
            cycle_duration_ms,
            snapshot,
            config: self.config.clone(),
            limits: self.limits.clone(),
            versions: self.versions.clone(),
        };
        let write_started = self.clock.monotonic();
        match self.writer.append_decision(&record) {
            Ok(appended) => {
                let write_ms = millis_between(write_started, self.clock.monotonic());
                tracing::info!(
                    candle_close = %format_rfc3339(close_time),
                    outcome = outcome.as_str(),
                    decision_ms = cycle_duration_ms,
                    snapshot_ms,
                    write_ms,
                    total_ms = cycle_duration_ms.saturating_add(write_ms),
                    seq = appended.seq,
                    "cycle complete"
                );
                self.last_recorded_close = Some(close_time);
                let mut head = self.head.write().unwrap_or_else(|e| e.into_inner());
                head.entries = self.writer.head().count;
                head.last_written_at = Some(record.written_at);
                Ok(Handled::Recorded { outcome, appended })
            }
            Err(error) => {
                self.halted = true;
                Err(error)
            }
        }
    }
}

/// The task that feeds closes to a runner until the channel closes or the runner halts.
pub struct CycleTask {
    handle: JoinHandle<CycleRunner>,
}

impl CycleTask {
    /// Run `runner` over `closes`. A write failure ends the task with the runner halted: the error
    /// is logged and handed to `on_halt` (once), which moves the Instance to Halted (US3). No
    /// close is looked at after that, so no further cycle runs and nothing more is written.
    pub fn spawn(
        mut runner: CycleRunner,
        mut closes: mpsc::UnboundedReceiver<CandleClose>,
        on_halt: impl FnOnce(&TrailError) + Send + 'static,
    ) -> Self {
        let dispatch = runner
            .dispatch
            .clone()
            .unwrap_or_else(|| tracing::dispatcher::get_default(Dispatch::clone));
        let handle = tokio::spawn(
            async move {
                while let Some(close) = closes.recv().await {
                    if let Err(error) = runner.handle(close) {
                        tracing::error!(%error, "cannot write the decision record; the cycle runner stopped");
                        on_halt(&error);
                        break;
                    }
                }
                runner
            }
            .with_subscriber(dispatch),
        );
        Self { handle }
    }

    /// Stop waiting for closes and hand the runner back (its writer releases the trail lock when
    /// dropped).
    pub async fn finish(self) -> Option<CycleRunner> {
        self.handle.abort();
        self.handle.await.ok()
    }
}
