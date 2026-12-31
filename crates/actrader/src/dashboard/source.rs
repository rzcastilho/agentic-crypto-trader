//! Where a dashboard process reads from (data-model.md §1): the running Instance's shared state
//! (`Live`, served by `actrader start`) or a stopped Instance's stored files (`Stored`, served
//! by `actrader dashboard`). An enum, not a trait (Constitution IX). The view-state and activity
//! fields of the full model are added with the stories that use them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rust_decimal::Decimal;
use time::OffsetDateTime;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::activity::ActivityLog;
use super::chart;
use super::view::{self, InstanceViewState, Integrity};
use crate::approval::desk::DeskHandle;
use crate::approval::fold::{ApprovalFold, fold_trail as approval_fold_trail};
use crate::audit::ai_availability_file;
use crate::audit::cycle::SharedAudit;
use crate::audit::latest;
use crate::audit::records::{RecordIndex, RecordsError};
use crate::audit::risk_state_file;
use crate::audit::spend_entry::CycleMode;
use crate::audit::trades::{Trades, fold_trail};
use crate::audit::verify;
use crate::clock::Clock;
use crate::config::limits::{LimitKey, Syntax, parse_limit};
use crate::error::AppError;
use crate::exchange::Candle;
use crate::market::driver::SharedMarket;
use crate::market::snapshot::MarketView;
use crate::output::PaperView;
use crate::policy::PolicyEvaluation;
use crate::store::{Record, SharedRecord};

/// How often the refresher re-reads the Instance's state (research D4).
pub const REFRESH_EVERY: Duration = Duration::from_millis(250);

/// The trail is verified again no more often than this, and only when it grew (research D13).
pub const REVERIFY_AFTER: time::Duration = time::Duration::seconds(60);

/// Whether the process named in the lifecycle record is still running, as `status` tests it,
/// evaluated without writing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    Alive,
    NotAlive,
}

#[derive(Clone)]
pub enum DashboardSource {
    Live {
        record: SharedRecord,
        market: SharedMarket,
        audit: SharedAudit,
        records_dir: PathBuf,
        clock: Arc<dyn Clock>,
        /// What the Instance has done lately: the feed's backlog and its live events.
        activity: ActivityLog,
        /// The latest [`InstanceViewState`] the refresher published; `None` until the first.
        state: watch::Receiver<Option<Arc<InstanceViewState>>>,
        /// The approval desk of the running Instance; the state-changing routes talk to it.
        /// `None` where no Instance runs behind the dashboard (tests of the dashboard alone).
        desk: Option<DeskHandle>,
    },
    Stored {
        record: Box<Record>,
        liveness: Liveness,
        /// The view built once from the stored files; it never changes.
        state: Arc<InstanceViewState>,
        records: Box<RecordIndex>,
        records_dir: PathBuf,
        /// When the stored state was read.
        as_of: OffsetDateTime,
    },
}

impl DashboardSource {
    /// `live` while the Instance runs in this process, `final` for a stored one.
    pub fn mode_label(&self) -> &'static str {
        match self {
            Self::Live { .. } => "live",
            Self::Stored { .. } => "final",
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self, Self::Live { .. })
    }

    /// The approval desk of the running Instance; `None` for a stored source, and for a live one
    /// that has no Instance behind it.
    pub fn desk(&self) -> Option<&DeskHandle> {
        match self {
            Self::Live { desk, .. } => desk.as_ref(),
            Self::Stored { .. } => None,
        }
    }

    /// The live market view; `None` for a stored source, or before the first one.
    pub fn market_view(&self) -> Option<MarketView> {
        match self {
            Self::Live { market, .. } => market.read().unwrap_or_else(|e| e.into_inner()).clone(),
            Self::Stored { .. } => None,
        }
    }

    /// The refresher's published state; `None` for a stored source, which has no live feed.
    /// The activity feed of a live source; `None` for a stored one (nothing is happening).
    pub fn activity(&self) -> Option<&ActivityLog> {
        match self {
            Self::Live { activity, .. } => Some(activity),
            Self::Stored { .. } => None,
        }
    }

    pub fn state_receiver(&self) -> Option<watch::Receiver<Option<Arc<InstanceViewState>>>> {
        match self {
            Self::Live { state, .. } => Some(state.clone()),
            Self::Stored { .. } => None,
        }
    }

    /// The injected clock's now for a live source, the read time for a stored one.
    pub fn now(&self) -> OffsetDateTime {
        match self {
            Self::Live { clock, .. } => clock.now(),
            Self::Stored { as_of, .. } => *as_of,
        }
    }

    /// What a threshold needs of the market: the quote currency (from the Instance's pair) and
    /// the decimals the quote price allows, `None` until the trading rules are loaded.
    pub fn quote_context(&self) -> (String, Option<u32>) {
        let quote = self.record().pair.quote().to_owned();
        let precision = match self {
            Self::Live { market, .. } => market
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|view| view.rules.price_increment.normalize().scale()),
            Self::Stored { .. } => None,
        };
        (quote, precision)
    }

    /// The lifecycle record as of now (a copy).
    pub fn record(&self) -> Record {
        match self {
            Self::Live { record, .. } => record.read().unwrap_or_else(|e| e.into_inner()).clone(),
            Self::Stored { record, .. } => (**record).clone(),
        }
    }
}

/// Reads that are repeated every refresh, kept between refreshes so that only changed files are
/// read again: the record index extends incrementally, and the trail and candle files are
/// re-decoded only when their length changed.
/// How the latest cycle ran against the AI spend controls, and why it escalated.
type LatestCycleMode = (CycleMode, Option<String>);

#[derive(Default)]
pub struct Gatherer {
    index: Option<RecordIndex>,
    trades: Option<(u64, Trades)>,
    approvals: Option<(u64, ApprovalFold)>,
    control: Option<(u64, crate::control::fold::ControlFold)>,
    candles: Option<(u64, Vec<Candle>)>,
    evaluation: Option<(u64, Option<PolicyEvaluation>)>,
    cycle_mode: Option<(u64, Option<LatestCycleMode>)>,
    integrity: Option<Verified>,
}

/// The last verification: the trail length it covered, when it ran and what it found.
struct Verified {
    trail_len: u64,
    at: OffsetDateTime,
    result: Integrity,
}

/// The checkpoint of the Instance whose record store is `records_dir` (`state/records/<id>`),
/// which lives beside the lifecycle record in `state/instances`.
fn checkpoint_of(records_dir: &Path, record: &Record) -> Option<PathBuf> {
    let state_dir = records_dir.parent()?.parent()?;
    Some(
        state_dir
            .join("instances")
            .join(format!("{}.checkpoint.json", record.id)),
    )
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

/// The limits in force: the Instance's own settings as `start` stored them, else the defaults.
fn limits_of(record: &Record) -> impl Fn(LimitKey) -> Decimal + '_ {
    |key| {
        record
            .settings
            .iter()
            .find(|s| s.key == key.key())
            .and_then(|s| parse_limit(key, &s.value, Syntax::CommandLine).ok())
            .unwrap_or(key.spec().default)
    }
}

impl Gatherer {
    /// The integrity of the audit trail (research D13): verified on the first gather and again
    /// only when the trail grew and [`REVERIFY_AFTER`] has passed. Read-only: it reuses
    /// `audit::verify`, which writes nothing. A trail that does not exist yet has nothing to
    /// verify. A failure seen while the trail is still being appended to is not believed until a
    /// pass over an unchanged trail confirms it.
    fn integrity(
        &mut self,
        record: &Record,
        records_dir: &Path,
        trail: &Path,
        trail_len: u64,
        now: OffsetDateTime,
        previous: Option<&InstanceViewState>,
    ) -> Integrity {
        if self.integrity.is_none()
            && let Some(prev) = previous
        {
            // A one-off gatherer (another trades page) carries the published result forward.
            self.integrity = Some(Verified {
                trail_len,
                at: now,
                result: prev.integrity.clone(),
            });
        }
        let due = self
            .integrity
            .as_ref()
            .is_none_or(|v| v.trail_len != trail_len && now - v.at >= REVERIFY_AFTER);
        if due {
            let result = if trail_len == 0 {
                Integrity::ok()
            } else {
                let checkpoint = checkpoint_of(records_dir, record).unwrap_or_default();
                let report = verify::verify(&record.id, trail, &checkpoint, None);
                match report.failure {
                    None => Integrity::ok(),
                    Some(failure) => {
                        Integrity::failed(failure.position.unwrap_or(1), &record.id.to_string())
                    }
                }
            };
            let stable = file_len(trail) == trail_len;
            if stable || result.ok {
                self.integrity = Some(Verified {
                    trail_len,
                    at: now,
                    result,
                });
            }
        }
        self.integrity
            .as_ref()
            .map_or_else(Integrity::ok, |v| v.result.clone())
    }

    /// The latest policy evaluation, re-read from the tail of the trail only when it grew.
    fn latest_evaluation(&mut self, trail: &Path, trail_len: u64) -> Option<PolicyEvaluation> {
        if self
            .evaluation
            .as_ref()
            .is_none_or(|(len, _)| *len != trail_len)
        {
            let latest = latest::latest_evaluation(trail).ok().flatten();
            self.evaluation = Some((trail_len, latest));
        }
        self.evaluation.as_ref().and_then(|(_, e)| e.clone())
    }

    /// How the latest cycle ran against the AI spend controls, re-read only when the trail grew.
    fn latest_cycle_mode(&mut self, trail: &Path, trail_len: u64) -> Option<LatestCycleMode> {
        if self
            .cycle_mode
            .as_ref()
            .is_none_or(|(len, _)| *len != trail_len)
        {
            let latest = latest::latest_cycle_mode(trail).ok().flatten();
            self.cycle_mode = Some((trail_len, latest));
        }
        self.cycle_mode.as_ref().and_then(|(_, m)| m.clone())
    }

    /// Build the live view from the Instance's files and shared state. Read-only: nothing is
    /// written and nothing is sent to the execution task (FR-003).
    pub fn gather(
        &mut self,
        record: &Record,
        market: Option<&MarketView>,
        records_dir: &Path,
        now: OffsetDateTime,
        trades_page: usize,
        previous: Option<&InstanceViewState>,
    ) -> InstanceViewState {
        self.gather_as(
            record,
            market,
            records_dir,
            now,
            trades_page,
            previous,
            "live",
        )
    }

    /// [`Gatherer::gather`] with the mode the view is labelled with (`live` or `final`).
    #[allow(clippy::too_many_arguments)]
    pub fn gather_as(
        &mut self,
        record: &Record,
        market: Option<&MarketView>,
        records_dir: &Path,
        now: OffsetDateTime,
        trades_page: usize,
        previous: Option<&InstanceViewState>,
        mode_label: &'static str,
    ) -> InstanceViewState {
        let trail = records_dir.join("trail.jsonl");
        let trail_len = file_len(&trail);
        if self
            .trades
            .as_ref()
            .is_none_or(|(len, _)| *len != trail_len)
        {
            let folded = fold_trail(&trail).unwrap_or_default();
            self.trades = Some((trail_len, folded));
        }
        match self.index.as_mut() {
            Some(index) => {
                let _ = index.extend();
            }
            None => self.index = RecordIndex::build(&trail).ok(),
        }
        if self
            .approvals
            .as_ref()
            .is_none_or(|(len, _)| *len != trail_len)
        {
            let folded = approval_fold_trail(&trail, record.mode)
                .unwrap_or_else(|_| ApprovalFold::new(record.mode));
            self.approvals = Some((trail_len, folded));
        }
        if self
            .control
            .as_ref()
            .is_none_or(|(len, _)| *len != trail_len)
        {
            let folded = crate::control::fold::fold_trail(&trail).unwrap_or_default();
            self.control = Some((trail_len, folded));
        }
        let integrity = self.integrity(record, records_dir, &trail, trail_len, now, previous);
        let paper = PaperView::read(
            records_dir,
            market.and_then(|m| m.book.as_ref().map(|b| b.bid)),
            record.state,
        );
        let candles_path = records_dir
            .join("market")
            .join(format!("candles-{}.jsonl", record.interval.as_str()));
        let candles_len = file_len(&candles_path);
        if self
            .candles
            .as_ref()
            .is_none_or(|(len, _)| *len != candles_len)
        {
            let read = chart::read_candles(&records_dir.join("market"), record.interval);
            self.candles = Some((candles_len, read));
        }
        let risk_state = risk_state_file::read(records_dir).ok().flatten();
        let latest = self.latest_evaluation(&trail, trail_len);
        let cycle_mode = self.latest_cycle_mode(&trail, trail_len);
        let ai = ai_availability_file::report(records_dir, record.state);
        let limits = limits_of(record);
        let stored = self.candles.as_ref().map_or(&[][..], |(_, c)| c.as_slice());
        let trades = self
            .trades
            .as_ref()
            .map(|(_, t)| t)
            .expect("trades folded above");
        let model = chart::layout(
            stored,
            record.interval,
            &view::lines(paper.as_ref()),
            &view::markers(trades, self.index.as_ref()),
        );
        view::build(
            &view::Inputs {
                record,
                market,
                paper: paper.as_ref(),
                trades,
                index: self.index.as_ref(),
                chart: model,
                trades_page,
                mode_label,
                now,
                risk_state: risk_state.as_ref(),
                latest: latest.as_ref(),
                cycle_mode: cycle_mode
                    .as_ref()
                    .map(|(mode, why)| (*mode, why.as_deref())),
                ai: ai.as_ref(),
                limit_of: &|key| limits(key),
                integrity,
                approval: self.approvals.as_ref().map(|(_, fold)| fold),
                control: self.control.as_ref().map(|(_, fold)| fold),
            },
            previous,
        )
    }
}

/// What the header says of an Instance whose record is in a live state but whose process is gone.
pub const DEAD_PROCESS_STATE: &str = "Running (last recorded) — process no longer alive";

/// The `Stored` source of a non-running Instance (`actrader dashboard`): its record, sidecars,
/// candles and trail read once into the single view this process serves. Read-only: nothing
/// under the data directory is written, locked or created, and nothing is contacted.
pub fn stored(
    record: Record,
    liveness: Liveness,
    records_dir: PathBuf,
    now: OffsetDateTime,
) -> Result<DashboardSource, AppError> {
    let trail = records_dir.join("trail.jsonl");
    let unreadable = |path: &Path, cause: &dyn std::fmt::Display| {
        AppError::runtime(
            format!("cannot read {}: {cause}", path.display()),
            "nothing is served",
            format!(
                "check the file; run `actrader verify {}` to check the audit trail",
                record.id
            ),
        )
    };
    let index = RecordIndex::build(&trail).map_err(|e| match e {
        RecordsError::Unreadable { path, cause } => unreadable(&path, &cause),
        other => unreadable(&trail, &other),
    })?;
    // The trail is read in full here so a file that cannot be read is refused up front rather
    // than shown as an empty page.
    if let Err(e) = std::fs::read(&trail)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(unreadable(&trail, &e));
    }
    let mut state =
        Gatherer::default().gather_as(&record, None, &records_dir, now, 1, None, "final");
    if liveness == Liveness::NotAlive && !record.state.is_terminal() {
        DEAD_PROCESS_STATE.clone_into(&mut state.header.state);
    }
    Ok(DashboardSource::Stored {
        record: Box::new(record),
        liveness,
        state: Arc::new(state),
        records: Box::new(index),
        records_dir,
        as_of: now,
    })
}

/// Start the refresher for a running Instance: every [`REFRESH_EVERY`] it builds the view and
/// publishes it only when its content changed. It ends when every receiver is gone. Returns the
/// `Live` source and the task.
pub fn live(
    record: SharedRecord,
    market: SharedMarket,
    audit: SharedAudit,
    records_dir: PathBuf,
    clock: Arc<dyn Clock>,
    activity: ActivityLog,
) -> (DashboardSource, JoinHandle<()>) {
    live_with_desk(record, market, audit, records_dir, clock, activity, None)
}

/// [`live`] with the approval desk of the Instance behind the dashboard.
pub fn live_with_desk(
    record: SharedRecord,
    market: SharedMarket,
    audit: SharedAudit,
    records_dir: PathBuf,
    clock: Arc<dyn Clock>,
    activity: ActivityLog,
    desk: Option<DeskHandle>,
) -> (DashboardSource, JoinHandle<()>) {
    let (tx, rx) = watch::channel(None::<Arc<InstanceViewState>>);
    let source = DashboardSource::Live {
        record: Arc::clone(&record),
        market: Arc::clone(&market),
        audit,
        records_dir: records_dir.clone(),
        clock: Arc::clone(&clock),
        activity,
        state: rx,
        desk,
    };
    let task = tokio::spawn(async move {
        let mut gatherer = Gatherer::default();
        let mut ticker = tokio::time::interval(REFRESH_EVERY);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // Clone out of the locks; none is held across an await.
            let snapshot = record.read().unwrap_or_else(|e| e.into_inner()).clone();
            let view = market.read().unwrap_or_else(|e| e.into_inner()).clone();
            let previous = tx.borrow().clone();
            let next = gatherer.gather(
                &snapshot,
                view.as_ref(),
                &records_dir,
                clock.now(),
                1,
                previous.as_deref(),
            );
            let changed = previous.as_ref().is_none_or(|p| p.version != next.version);
            if changed && tx.send(Some(Arc::new(next))).is_err() {
                return;
            }
            if tx.is_closed() {
                return;
            }
            ticker.tick().await;
        }
    });
    (source, task)
}
