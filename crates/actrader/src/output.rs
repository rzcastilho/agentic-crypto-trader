//! Human output (contracts/cli.md): plain text, no colour, no escape codes.

use std::fmt::Write as _;

use serde::Serialize;

use crate::approval::threshold::{AutonomyThreshold, ThresholdSource, ThresholdState};
use crate::audit::ai_availability_file::{Reported, UNKNOWN_DETAIL};
use crate::audit::summary::{AuditSummary, CheckpointState};
use crate::audit::verify::{NoteKind, VerificationReport};
use crate::audit::warnings::AgentWarnings;
use crate::clock::{format_rfc3339, local};
use crate::config::limits::LimitKey;
use crate::config::{Allocation, SettingView};
use crate::domain::interval::Interval;
use crate::domain::mode::{Exchange, Mode};
use crate::domain::pair::Pair;
use crate::domain::state::InstanceState;
use crate::error::{AppError, VerifyLocation};
use crate::ids::InstanceId;
use crate::market::snapshot::{
    BlockingReasonView, FeedStateView, MarketView, RulesView, StaleReasonView, WarmUpView,
};
use crate::store::{Record, RecordError};

/// Pad each column to its widest cell; the last column is not padded.
fn table<const N: usize>(header: [&str; N], rows: &[[String; N]]) -> String {
    let mut widths = header.map(|h| h.chars().count());
    for r in rows {
        for (w, cell) in widths.iter_mut().zip(r) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: [&str; N]| {
        let mut out = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == N {
                out.push_str(cell);
            } else {
                let _ = write!(out, "{cell:<w$}  ", w = widths[i]);
            }
        }
        out.push('\n');
        out
    };
    let mut out = line(header);
    for r in rows {
        out.push_str(&line(std::array::from_fn(|i| r[i].as_str())));
    }
    out
}

/// A change waiting for the next candle close, as `status` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingView {
    pub value: String,
    /// `about HH:MM UTC`; `null` once the Instance stopped before the change came into force.
    pub takes_effect: Option<String>,
    pub never_took_effect: bool,
}

impl PendingView {
    /// The words after `pending: `.
    fn text(&self) -> String {
        match &self.takes_effect {
            Some(at) => format!("pending: {}, takes effect {at}", self.value),
            None => format!(
                "pending: {}, never took effect (the Instance stopped first)",
                self.value
            ),
        }
    }
}

/// One setting of `status`: the row of the record, with the value and source in force now when
/// the lifecycle record holds a settings snapshot, and what is pending (feature 011, FR-034).
#[derive(Debug, Clone, Serialize)]
pub struct StatusSetting {
    #[serde(flatten)]
    pub view: SettingView,
    pub pending: Option<PendingView>,
}

/// The record's settings with the snapshot's values in force and the pending ones.
pub fn status_settings(record: &Record) -> Vec<StatusSetting> {
    let snapshot = record.settings_snapshot.as_ref();
    let live = !matches!(
        record.state,
        InstanceState::Stopped | InstanceState::Failed | InstanceState::Stopping
    );
    record
        .settings
        .iter()
        .map(|row| {
            let snap_key = row
                .key
                .strip_prefix("ai.tier.")
                .map_or_else(|| row.key.clone(), |role| format!("tier.{role}"));
            let mut view = row.clone();
            let mut pending = None;
            if let Some(snapshot) = snapshot {
                if let Some(held) = snapshot.in_force.iter().find(|r| r.key == snap_key) {
                    view.value.clone_from(&held.value);
                    view.source = held.source.clone();
                }
                pending = snapshot
                    .pending
                    .iter()
                    .find(|p| p.key == snap_key)
                    .map(|p| PendingView {
                        value: p.value.clone(),
                        takes_effect: live
                            .then(|| {
                                snapshot
                                    .promote_at
                                    .as_deref()
                                    .and_then(|at| {
                                        time::OffsetDateTime::parse(
                                            at,
                                            &time::format_description::well_known::Rfc3339,
                                        )
                                        .ok()
                                    })
                                    .map(|at| {
                                        format!("about {:02}:{:02} UTC", at.hour(), at.minute())
                                    })
                            })
                            .flatten(),
                        never_took_effect: !live,
                    });
            }
            StatusSetting { view, pending }
        })
        .collect()
}

/// What a limit looser than its default costs, for the suffix of its row (feature 011, FR-032):
/// the allocation is the capital, and no market figure is used.
fn looser_than_default(record: &Record, row: &crate::config::SettingView) -> Option<String> {
    use crate::config::limits::{self, ChangeKind};
    use rust_decimal::Decimal;
    let key = LimitKey::from_key(&row.key)?;
    let number = |text: &str| {
        text.trim_end_matches(|c: char| !c.is_ascii_digit())
            .parse::<Decimal>()
            .ok()
    };
    let value = number(&row.value)?;
    let default = key.spec().default;
    if limits::direction(key, default, value) != ChangeKind::Loosen {
        return None;
    }
    let pct = |k: LimitKey| {
        record
            .settings
            .iter()
            .find(|s| s.key == k.key())
            .and_then(|s| number(&s.value))
            .unwrap_or(k.spec().default)
    };
    let allocation = record.allocation.to_string().parse::<Decimal>().ok()?;
    let figures = crate::control::consequence::ConsequenceFigures {
        quote_asset: record.pair.quote().to_owned(),
        allocation,
        capital: allocation,
        capital_day_start: allocation,
        peak_equity: allocation,
        loss_today: Decimal::ZERO,
        drawdown_now: Decimal::ZERO,
        entries_today: 0,
        last_price: None,
        avg_traded_value_per_interval: None,
        interval: record.interval,
        risk_per_trade_pct: pct(LimitKey::RiskPerTrade),
        position_value_cap_pct: pct(LimitKey::PositionValueCap),
        daily_loss_pct: pct(LimitKey::InstanceDailyLoss),
        drawdown_pct: pct(LimitKey::InstanceDrawdown),
    };
    Some(format!(
        "looser than default \u{2014} {}",
        crate::control::consequence::startup_phrase(key, default, value, &figures)
    ))
}

/// The settings table and the limits table, each row with its source.
fn settings_tables(record: &Record) -> String {
    let mut settings = Vec::new();
    let mut limits = Vec::new();
    for effective in status_settings(record) {
        let s = &effective.view;
        let mut value = s.value.clone();
        if s.key == "allocation" {
            value = format!("{value} {}", record.pair.quote());
        }
        let mut source = s.source.label();
        if let Some(suffix) = looser_than_default(record, s) {
            source = format!("{source}  {suffix}");
        }
        if let Some(pending) = &effective.pending {
            source = format!("{source}  {}", pending.text());
        }
        let cells = [s.label.clone(), value, source];
        if LimitKey::from_key(&s.key).is_some() {
            limits.push(cells);
        } else {
            settings.push(cells);
        }
    }
    let mut out = table(["Setting", "Value", "Source"], &settings);
    out.push('\n');
    out.push_str(&table(["Limit", "Value", "Source"], &limits));
    out
}

/// Said after the start summary with the Claude Code provider (008 FR-025). It asks nothing.
pub const CLAUDE_CODE_NOTICE: &str = "AI: agent requests use your Claude plan through Claude Code and share its limits.\n\
     If usage credits are turned on in your Claude account, requests past the limit can cost money;\n\
     turn them off or cap them there.\n";

/// A cost with at least two fractional digits and no more than it has, so `0.1` reads `0.10`
/// and `4.36608` is not rounded.
fn exact_cost(value: rust_decimal::Decimal) -> String {
    let mut shown = value.normalize();
    if shown.scale() < 2 {
        shown.rescale(2);
    }
    shown.to_string()
}

/// `value` with a comma between thousands, as the fixed allowances are written in the spec.
fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The "AI spend" block of the startup summary (contracts/cli.md): prices, the expected daily
/// spend with its basis, the cap and its source with the proposal, and the fixed 30-day
/// thresholds, with the notice for an estimate above the halt amount or for caps not (fully)
/// enforced.
pub fn spend_summary(plan: &crate::spend::StartPlan) -> String {
    use crate::spend::estimate::money;
    use crate::spend::{HALT_PCT, WARN_PCT};
    let quote = &plan.quote;
    let hundred = rust_decimal::Decimal::from(100);
    let mut out = String::from("\nAI spend\n");
    let prices: Vec<String> = plan
        .price_sources
        .iter()
        .map(|(tier, source)| {
            let price = plan.prices.for_tier(*tier);
            let shown = |p: Option<rust_decimal::Decimal>| {
                p.map_or_else(|| "unknown".to_owned(), |p| p.normalize().to_string())
            };
            format!(
                "{tier} {} / {} ({source})",
                shown(price.input_per_mtok),
                shown(price.output_per_mtok)
            )
        })
        .collect();
    let _ = writeln!(
        out,
        "  Prices ({quote} per 1M units): {}",
        prices.join(", ")
    );
    match &plan.estimate {
        Some(e) => {
            let _ = writeln!(
                out,
                "  Expected AI spend: {} {quote}/day ({} cycles × {}, basis: {})",
                money(e.expected_daily),
                e.cycles_per_day.normalize(),
                exact_cost(e.full_cycle_cost),
                e.basis.label()
            );
        }
        None => {
            let _ = writeln!(
                out,
                "  Expected AI spend: unknown (no prices configured); no cap proposed"
            );
        }
    }
    if let Some(e) = &plan.estimate
        && e.basis == crate::spend::estimate::Basis::WorstCase
    {
        let _ = writeln!(
            out,
            "  Worst case per cycle: {} {quote} ({} invocations × {} input and {} output units, at the highest prices in use)",
            exact_cost(e.full_cycle_cost),
            crate::spend::WORST_CASE_INVOCATIONS,
            thousands(crate::spend::WORST_CASE_INPUT_UNITS),
            thousands(crate::spend::WORST_CASE_OUTPUT_UNITS),
        );
    }
    match (&plan.cap, &plan.estimate) {
        (Some(cap), Some(e)) => {
            let _ = writeln!(
                out,
                "  Daily cap: {} {quote} ({})   proposal: {}",
                money(cap.value),
                cap.source,
                money(e.proposal)
            );
        }
        (Some(cap), None) => {
            let _ = writeln!(
                out,
                "  Daily cap: {} {quote} ({})",
                money(cap.value),
                cap.source
            );
        }
        (None, _) => {
            let _ = writeln!(out, "  Daily cap: none");
        }
    }
    let share = |pct: u32| money(plan.allocation * rust_decimal::Decimal::from(pct) / hundred);
    let _ = writeln!(
        out,
        "  30-day thresholds (fixed): warning above {WARN_PCT} % ({} {quote}), halt above {HALT_PCT} % ({} {quote})",
        share(WARN_PCT),
        share(HALT_PCT)
    );
    if let Some(e) = &plan.estimate
        && e.exceeds_halt
    {
        let _ = writeln!(
            out,
            "  warning: expected 30-day spend {} exceeds the 30-day halt amount {}; the Instance is expected to reach its daily cap or the 30-day halt",
            money(e.expected_daily * rust_decimal::Decimal::from(30)),
            money(e.halt_amount)
        );
    }
    match &plan.enforcement {
        crate::spend::Enforcement::Full => {}
        crate::spend::Enforcement::NotEnforced => {
            out.push_str(
                "  AI spend caps are not enforced: no prices configured; set prices to enable them\n",
            );
        }
        crate::spend::Enforcement::Partial { unpriced } => {
            let tiers: Vec<String> = unpriced.iter().map(ToString::to_string).collect();
            let _ = writeln!(
                out,
                "  AI spend caps partly enforced: tier {} has no price",
                tiers.join(", ")
            );
        }
    }
    out
}

/// The startup summary printed once the Instance is Running.
pub fn startup_summary(record: &Record, records_dir: &std::path::Path) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Instance {} is {} ({})",
        record.id, record.state, record.state_reason
    );
    let _ = writeln!(
        out,
        "Dashboard: {}\nRecords:    {}\n",
        record.dashboard_address.as_deref().unwrap_or("-"),
        records_dir.display()
    );
    out.push_str(&settings_tables(record));
    let _ = write!(
        out,
        "\nLimits are shown and validated only; nothing trades in this version.\n\
         Press Ctrl-C or run `actrader stop {}` to stop.\n",
        record.id
    );
    out
}

/// The line printed when an Instance finishes stopping.
pub fn stop_line(record: &Record) -> String {
    format!(
        "Instance {} is {} ({}). No open positions or orders remain.\n",
        record.id, record.state, record.state_reason
    )
}

/// The line `stop` adds when a simulated position stays open: as recorded, with its stop and
/// target, and no longer monitored (spec Clarification).
pub fn open_position_line(paper: &PaperView) -> Option<String> {
    let position = paper.position.as_ref().filter(|p| p.is_open())?;
    Some(format!(
        "The simulated position ({} {}, stop {:.2}) remains open and is no longer monitored.\n",
        position.quantity.normalize(),
        paper.account.base_asset,
        position.stop_price
    ))
}

/// The line printed when an Instance finishes stopping while a simulated position is open.
pub fn stop_line_with_position(record: &Record, paper: &PaperView) -> String {
    match open_position_line(paper) {
        Some(line) => format!(
            "Instance {} is {} ({}).\n{line}",
            record.id, record.state, record.state_reason
        ),
        None => stop_line(record),
    }
}

/// The line printed when `stop` finds the Instance already Stopped.
pub fn already_stopped_line(record: &Record) -> String {
    format!("Instance {} is already stopped.\n", record.id)
}

/// The line printed when `stop` finds the Instance not running (Failed).
pub fn not_running_line(record: &Record) -> String {
    format!(
        "Instance {} is not running: {} ({}).\n",
        record.id, record.state, record.state_reason
    )
}

/// One stderr warning for a record `list` could not read.
pub fn record_error_line(error: &RecordError) -> String {
    format!(
        "warning: cannot read {}: {}\n",
        error.path.display(),
        error.message
    )
}

fn dashboard_cell(record: &Record) -> String {
    record
        .dashboard_address
        .clone()
        .unwrap_or_else(|| "-".to_owned())
}

/// `list` human output; `No Instances.` when there is nothing to show.
pub fn list_table(records: &[Record]) -> String {
    if records.is_empty() {
        return "No Instances.\n".to_owned();
    }
    let rows: Vec<[String; 6]> = records
        .iter()
        .map(|r| {
            [
                r.id.to_string(),
                r.pair.to_string(),
                r.interval.to_string(),
                r.mode.to_string(),
                r.state.to_string(),
                dashboard_cell(r),
            ]
        })
        .collect();
    table(
        ["ID", "PAIR", "INTERVAL", "MODE", "STATE", "DASHBOARD"],
        &rows,
    )
}

fn percent(fraction: rust_decimal::Decimal) -> String {
    format!(
        "{}%",
        (fraction * rust_decimal::Decimal::ONE_HUNDRED).normalize()
    )
}

fn fees_line(rules: &RulesView) -> String {
    format!(
        "maker {} · taker {} ({})",
        percent(rules.fees.maker),
        percent(rules.fees.taker),
        rules.fees.source
    )
}

/// `price step 0.01 · quantity step 0.00001 · order size 0.00001–9000 · min value 5`
fn rules_line(rules: &RulesView) -> String {
    format!(
        "price step {} · quantity step {} · order size {}–{} · min value {}",
        rules.price_increment,
        rules.quantity_increment,
        rules.min_order_size,
        rules.max_order_size,
        rules.min_order_value
    )
}

/// The `Market:`, `Rules:` and `Fees:` lines that follow the 001 startup summary
/// (contracts/cli.md step 7).
pub fn market_summary(view: &MarketView) -> String {
    format!(
        "\nMarket:     {} on {}\nRules:      {} {}\nFees:       {}\nWarm-up:    {}\n",
        view.pair,
        view.exchange,
        rules_line(&view.rules),
        view.pair.quote(),
        fees_line(&view.rules),
        warm_up_summary(&view.warm_up)
    )
}

/// `1h: 160 remaining, 4h: 190 remaining`
fn countdown(warm_up: &WarmUpView) -> String {
    warm_up
        .series
        .iter()
        .map(|s| format!("{}: {} remaining", s.interval, s.remaining))
        .collect::<Vec<_>>()
        .join(", ")
}

fn estimate_hours(warm_up: &WarmUpView) -> u64 {
    warm_up.estimate_seconds.unwrap_or(0).div_ceil(3600)
}

/// The startup `Warm-up:` line (contracts/cli.md step 7).
fn warm_up_summary(warm_up: &WarmUpView) -> String {
    if warm_up.complete {
        let counts = warm_up
            .series
            .iter()
            .map(|s| format!("{}: {}", s.interval, s.closed))
            .collect::<Vec<_>>()
            .join(", ");
        format!("complete ({counts} closed candles)")
    } else {
        format!(
            "insufficient history — {}; entries possible in about {}h",
            countdown(warm_up),
            estimate_hours(warm_up)
        )
    }
}

/// The `status` Warm-up row: complete, or the per-series countdown and the longest wait.
pub(crate) fn warm_up_row(warm_up: &WarmUpView) -> String {
    if warm_up.complete {
        "complete".to_owned()
    } else {
        format!(
            "{} · entries possible in about {}h",
            countdown(warm_up),
            estimate_hours(warm_up)
        )
    }
}

fn age(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

pub(crate) fn stale_reason(reason: StaleReasonView) -> &'static str {
    match reason {
        StaleReasonView::NoDataYet => "no data yet",
        StaleReasonView::BidAskOlderThan10s => "bid/ask older than 10 seconds",
        StaleReasonView::CandleMissed => "candle missed",
        StaleReasonView::SeriesGap => "series gap",
        StaleReasonView::PairNotTrading => "pair not trading normally",
    }
}

fn blocking_reason(reason: BlockingReasonView) -> &'static str {
    match reason {
        BlockingReasonView::DataStale => "data stale",
        BlockingReasonView::ClockBeyondTolerance => "clock offset beyond tolerance",
        BlockingReasonView::ClockUnknown => "clock offset unknown",
        BlockingReasonView::InsufficientHistory => "insufficient history",
    }
}

/// `97012.10 / 97012.11 · spread 0.00000010`, or `no data yet`.
fn book_line(view: &MarketView) -> String {
    match &view.book {
        Some(book) => format!("{} / {} · spread {}", book.bid, book.ask, book.spread),
        None => "no data yet".to_owned(),
    }
}

fn volume_line(view: &MarketView) -> String {
    let shown =
        |v: Option<rust_decimal::Decimal>| v.map_or("no data yet".to_owned(), |v| v.to_string());
    format!(
        "current candle {} · 24h {}",
        shown(view.volume.current_candle),
        shown(view.volume.last_24h)
    )
}

fn last_data_line(view: &MarketView) -> String {
    let at = |t: Option<time::OffsetDateTime>| {
        t.map_or("none yet".to_owned(), crate::clock::format_rfc3339)
    };
    let last = &view.last_received;
    format!(
        "bid/ask {} · candles {} · volume {}",
        at(last.bid_ask),
        at(last.candles),
        at(last.volume)
    )
}

/// The `Market` section of `status` (contracts/cli.md). `view.current` selects the heading.
pub fn market_section(view: &MarketView) -> String {
    let written = crate::clock::format_rfc3339(view.written_at);
    let mut out = String::new();
    if view.current {
        let _ = writeln!(out, "\nMarket (as of {written})");
    } else {
        let _ = writeln!(out, "\nMarket (not current — last written {written})");
    }
    let _ = writeln!(out, "  Pair:          {} on {}", view.pair, view.exchange);
    let _ = writeln!(
        out,
        "  Rules:         {} · fetched {} ago{}",
        rules_line(&view.rules),
        age(view.rules.age_seconds),
        if view.rules.stale { " (STALE)" } else { "" }
    );
    let _ = writeln!(out, "  Fees:          {}", fees_line(&view.rules));
    let _ = writeln!(out, "  Warm-up:       {}", warm_up_row(&view.warm_up));
    let feed = match view.feed.state {
        FeedStateView::Live => "live".to_owned(),
        FeedStateView::PollingOnly => "polling".to_owned(),
        FeedStateView::ReconnectingPolling => match view.feed.next_retry_at {
            Some(at) => format!(
                "reconnecting (attempt {}, next try {}), polling",
                view.feed.attempt,
                crate::clock::format_rfc3339(at)
            ),
            None => format!("reconnecting (attempt {}), polling", view.feed.attempt),
        },
    };
    let _ = writeln!(out, "  Feed:          {feed}");
    let _ = writeln!(out, "  Bid / ask:     {}", book_line(view));
    let _ = writeln!(out, "  Volume:        {}", volume_line(view));
    let _ = writeln!(out, "  Last data:     {}", last_data_line(view));
    if view.stale.stale {
        let reasons: Vec<_> = view
            .stale
            .reasons
            .iter()
            .map(|r| stale_reason(*r))
            .collect();
        let _ = writeln!(out, "  Data:          STALE — {}", reasons.join("; "));
    } else {
        let _ = writeln!(out, "  Data:          fresh");
    }
    match (view.clock.offset_ms, view.clock.blocking) {
        (None, _) => {
            let _ = writeln!(out, "  Clock offset:  unknown (BLOCKING)");
        }
        (Some(ms), false) => {
            let _ = writeln!(out, "  Clock offset:  {ms:+} ms (ok)");
        }
        (Some(ms), true) => {
            let _ = writeln!(out, "  Clock offset:  {ms:+} ms (BEYOND 1 s TOLERANCE)");
        }
    }
    if view.entries_blocked {
        let reasons: Vec<_> = view
            .blocking_reasons
            .iter()
            .map(|r| blocking_reason(*r))
            .collect();
        let _ = writeln!(
            out,
            "  Entries:       will be blocked — {}",
            reasons.join("; ")
        );
    } else {
        let _ = writeln!(out, "  Entries:       allowed by market data");
    }
    out
}

/// `status` human output: the Instance, then the `Market` section when a snapshot exists.
pub fn status_text(record: &Record, market: Option<&MarketView>) -> String {
    status_text_with_audit(record, market, None)
}

/// [`status_text`] with the `Audit` section after `Market` when the Instance has a record store.
pub fn status_text_with_audit(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditSummary>,
) -> String {
    status_text_full(record, market, audit, None)
}

/// Where the AI credential was found, or that it was not: never the value (FR-031).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AiCredentialStatus {
    pub found: bool,
    /// `"secret store"` or `"environment"`.
    pub source: Option<&'static str>,
    /// Whether the Instance's provider needs an API key at all (008).
    pub required: bool,
}

impl AiCredentialStatus {
    /// With Claude Code no key is looked up (FR-003, FR-020).
    pub fn not_required() -> Self {
        Self {
            found: false,
            source: None,
            required: false,
        }
    }

    pub fn of(source: Option<crate::secrets::CredentialSource>) -> Self {
        Self {
            found: source.is_some(),
            source: source.map(crate::secrets::CredentialSource::label),
            required: true,
        }
    }

    /// `ai credential: found (secret store)` / `ai credential: not found`.
    pub fn line(&self) -> String {
        if !self.required {
            return "ai credential: not needed (claude_code uses the Claude Code sign-in)"
                .to_owned();
        }
        match self.source {
            Some(source) => format!("ai credential: found ({source})"),
            None => "ai credential: not found".to_owned(),
        }
    }
}

/// [`status_text_with_audit`] with the `ai credential:` line after the settings.
pub fn status_text_full(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditSummary>,
    credential: Option<&AiCredentialStatus>,
) -> String {
    status_text_halts(record, market, audit, credential, &[])
}

/// A halt as `status` and `risk` show it: the stored fields and what clears it, in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HaltView {
    pub rule: crate::policy::risk_state::HaltRule,
    pub measured: String,
    pub limit: String,
    pub since: String,
    pub resume: crate::policy::risk_state::ResumeCondition,
    pub resume_text: String,
    /// `daily_reset` or `needs_resume_peak_choice` (feature 010).
    pub resume_condition: &'static str,
}

impl HaltView {
    pub fn of(halt: &crate::policy::risk_state::Halt) -> Self {
        Self {
            rule: halt.rule,
            measured: halt.measured.clone(),
            limit: halt.limit.clone(),
            since: crate::clock::format_rfc3339(halt.since),
            resume: halt.resume,
            resume_text: halt.resume.text().to_owned(),
            resume_condition: match halt.resume {
                crate::policy::risk_state::ResumeCondition::DailyReset => "daily_reset",
                crate::policy::risk_state::ResumeCondition::Operator => "needs_resume_peak_choice",
            },
        }
    }
}

/// How the 30-day AI spend halt ends: only the Operator, acknowledged, on the dashboard.
pub const AI_SPEND_30_DAY_RESUME: &str =
    "only an acknowledged resume on the dashboard, after you have read the spend";

/// The 30-day AI spend as `status` shows it (feature 012, contracts/cli.md), worked out from the
/// trail alone: the known spend, the allocation, and whether the warning or the halt holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThirtyDayStatus {
    pub spend: rust_decimal::Decimal,
    pub allocation: rust_decimal::Decimal,
    pub quote: String,
    pub warning: bool,
    pub halt: bool,
}

impl ThirtyDayStatus {
    fn pct(&self) -> String {
        crate::spend::percent_of(self.spend, self.allocation)
    }

    /// `AI spend 30 days: 12.34 USDT = 1.23 % of 1000 USDT (warning > 2 %, halt > 5 %)`, and a
    /// warning line while the warning is raised.
    pub fn text(&self) -> String {
        let show = |value: rust_decimal::Decimal| format!("{} {}", value.normalize(), self.quote);
        let mut out = format!(
            "AI spend 30 days: {} = {} % of {} (warning > {} %, halt > {} %)\n",
            show(self.spend),
            rust_decimal::Decimal::from_str_exact(&self.pct())
                .unwrap_or_default()
                .round_dp(2)
                .normalize(),
            show(self.allocation),
            crate::spend::WARN_PCT,
            crate::spend::HALT_PCT,
        );
        if self.warning {
            let _ = writeln!(
                out,
                "Warning: AI spend of the last 30 days is above {} % of the allocation; entries halt above {} %.",
                crate::spend::WARN_PCT,
                crate::spend::HALT_PCT,
            );
        }
        out
    }
}

/// `status --json` with `ai_spend`: the costs report's spend figures (contracts/cli.md).
pub fn with_ai_spend_json(status: &str, report: &crate::spend::report::CostsReport) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(status).expect("status is a JSON document");
    let mut spend = report.to_json();
    if let Some(object) = spend.as_object_mut() {
        // The per-day, role and trade tables belong to the costs page, not to `status`.
        for key in [
            "days",
            "roles",
            "trades",
            "not_attributed",
            "total_cost",
            "mode",
            "quote",
        ] {
            object.remove(key);
        }
        if report.estimate.is_none() {
            object.insert("estimate".to_owned(), serde_json::Value::Null);
        }
    }
    value["ai_spend"] = spend;
    document(&value)
}

/// The "AI spend today" line and the enforcement notice of `status` (contracts/cli.md), before
/// the 30-day lines.
pub fn ai_spend_today_text(report: &crate::spend::report::CostsReport) -> String {
    use crate::spend::estimate::money;
    let quote = &report.quote;
    let show = |text: &str| {
        text.parse::<rust_decimal::Decimal>()
            .map_or_else(|_| text.to_owned(), money)
    };
    let today = &report.today;
    let mut out = match (&today.cap, &today.pct_of_cap) {
        (Some(cap), Some(pct)) => format!(
            "AI spend today: {} / {} {quote} ({pct} %), resets 00:00 UTC",
            show(&today.spend),
            show(cap),
        ),
        _ => format!(
            "AI spend today: {} {quote} (no daily cap), resets 00:00 UTC",
            show(&today.spend)
        ),
    };
    if today.unknown > 0 {
        let _ = write!(
            out,
            "   [{} {} of unknown cost]",
            today.unknown,
            if today.unknown == 1 {
                "request"
            } else {
                "requests"
            }
        );
    }
    out.push('\n');
    match report.enforcement {
        "not_enforced" => out.push_str(
            "AI spend caps are not enforced: no prices configured; set prices to enable them\n",
        ),
        "partial" => {
            let _ = writeln!(
                out,
                "AI spend caps partly enforced: tier {} has no price",
                report.unpriced_tiers.join(", ")
            );
        }
        _ => {}
    }
    out
}

/// `status` with the AI spend lines before `Started:`: today against the cap, then the 30 days.
pub fn with_ai_spend_text(status: &str, report: &crate::spend::report::CostsReport) -> String {
    let thirty = ThirtyDayStatus {
        spend: report.rolling_30d.spend.parse().unwrap_or_default(),
        allocation: report.rolling_30d.allocation.parse().unwrap_or_default(),
        quote: report.quote.clone(),
        warning: report.warning,
        halt: report
            .halts
            .iter()
            .any(|h| h == crate::policy::risk_state::HaltRule::AiSpend30Day.as_str()),
    };
    let block = format!("{}{}", ai_spend_today_text(report), thirty.text());
    status.replacen("\nStarted:   ", &format!("\n{block}Started:   "), 1)
}

/// One line per halt, as `status` shows them under the state (contracts/cli.md).
pub fn halt_lines(id: &impl std::fmt::Display, halts: &[HaltView]) -> String {
    use crate::policy::risk_state::ResumeCondition;
    let mut out = String::new();
    for halt in halts {
        if halt.rule == crate::policy::risk_state::HaltRule::AiSpendDailyCap {
            let _ = writeln!(
                out,
                "  {}  (spent {} of the daily cap {}, since {})",
                crate::spend::guard::ENTRIES_PAUSED_STATUS,
                halt.measured,
                halt.limit,
                halt.since,
            );
            continue;
        }
        if halt.rule == crate::policy::risk_state::HaltRule::AiSpend30Day {
            let _ = writeln!(
                out,
                "  halt {}  measured {}%  limit {}%  since {}  resumes: {}",
                halt.rule.as_str(),
                halt.measured,
                halt.limit,
                halt.since,
                AI_SPEND_30_DAY_RESUME,
            );
            continue;
        }
        let how = match halt.resume {
            ResumeCondition::Operator => {
                format!(" (actrader resume {id} --acknowledge --reset-peak|--keep-peak)")
            }
            ResumeCondition::DailyReset => String::new(),
        };
        let _ = writeln!(
            out,
            "  halt {}  measured {}%  limit {}%  since {}  resumes: {}{how}",
            halt.rule.as_str(),
            halt.measured,
            halt.limit,
            halt.since,
            halt.resume_text,
        );
    }
    out
}

/// [`status_text_full`] with a line for each active halt under the state.
pub fn status_text_halts(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditSummary>,
    credential: Option<&AiCredentialStatus>,
    halts: &[HaltView],
) -> String {
    status_text_paper(record, market, audit, credential, halts, None)
}

/// `status` for people, with the simulated account's block between the market and the audit
/// sections when the Instance has one (feature 006, contracts/cli.md).
pub fn status_text_paper(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditSummary>,
    credential: Option<&AiCredentialStatus>,
    halts: &[HaltView],
    paper: Option<&PaperView>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Instance {}", record.id);
    let _ = writeln!(
        out,
        "State:     {} ({}) since {}",
        record.state, record.state_reason, record.state_changed_at
    );
    out.push_str(&halt_lines(&record.id, halts));
    let _ = writeln!(out, "Started:   {}", record.started_at);
    let _ = writeln!(
        out,
        "Stopped:   {}",
        record.stopped_at.as_deref().unwrap_or("-")
    );
    let _ = writeln!(out, "Dashboard: {}\n", dashboard_cell(record));
    out.push_str(&settings_tables(record));
    if let Some(credential) = credential {
        let _ = writeln!(out, "{}\n", credential.line());
    }
    if let Some(view) = market {
        out.push_str(&market_section(view));
    }
    if let Some(paper) = paper {
        out.push_str(&paper_block(paper));
    }
    if let Some(audit) = audit {
        out.push_str(&audit_section(audit));
        out.push_str(&agent_warnings_line(&audit.agent_warnings));
    }
    out
}

/// `status` with the AI availability line before `Started:`; unchanged while AI is available or
/// there is nothing to report (contracts/ai-availability.md §3).
pub fn with_ai_text(status: &str, reported: Option<&Reported>) -> String {
    let line = match reported {
        None => return status.to_owned(),
        Some(Reported::Unknown) => {
            format!("AI:        unknown — {UNKNOWN_DETAIL}. Exits keep working.\n")
        }
        Some(Reported::Known(state)) => {
            if state.available {
                return status.to_owned();
            }
            format!(
                "AI:        UNAVAILABLE since {} — {}. No new entries; exits keep working.\n",
                state.since.as_deref().unwrap_or("-"),
                escape_controls(state.detail.as_deref().unwrap_or("-")),
            )
        }
    };
    status.replacen("\nStarted:   ", &format!("\n{line}Started:   "), 1)
}

/// The autonomy threshold in force and where it came from, for `status` (FR-003).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThresholdLine {
    value: AutonomyThreshold,
    quote: String,
    source: ThresholdSource,
}

impl ThresholdLine {
    /// The threshold `state` holds, shown in `quote`.
    pub fn of(state: &ThresholdState, quote: &str) -> Self {
        Self {
            value: state.current,
            quote: quote.to_owned(),
            source: state.source,
        }
    }

    fn source_text(&self) -> String {
        match self.source {
            ThresholdSource::Default(mode) => format!("default ({})", mode.as_str()),
            ThresholdSource::Dashboard { at } => format!("dashboard, {}", format_rfc3339(at)),
        }
    }

    /// `Autonomy threshold: unlimited (default (paper))` / `… 50 USDT (dashboard, <UTC>)`.
    pub fn line(&self) -> String {
        let shown = match self.value {
            AutonomyThreshold::Unlimited => self.value.as_text(),
            AutonomyThreshold::Limit(_) => format!("{} {}", self.value.as_text(), self.quote),
        };
        format!("Autonomy threshold: {shown} ({})", self.source_text())
    }

    fn json(&self) -> serde_json::Value {
        let (source, mode, changed_at) = match self.source {
            ThresholdSource::Default(mode) => ("default", Some(mode.as_str()), None),
            ThresholdSource::Dashboard { at } => ("dashboard", None, Some(format_rfc3339(at))),
        };
        serde_json::json!({
            "value": self.value.as_text(),
            "quote": self.quote,
            "source": source,
            "mode": mode,
            "changed_at": changed_at,
        })
    }
}

/// `status` with the `Autonomy threshold:` line before `Started:`.
pub fn with_threshold_text(status: &str, threshold: &ThresholdLine) -> String {
    status.replacen(
        "\nStarted:   ",
        &format!("\n{}\nStarted:   ", threshold.line()),
        1,
    )
}

/// `status --json` with the additive top-level `autonomy_threshold`.
pub fn with_threshold_json(status: &str, threshold: &ThresholdLine) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(status).expect("status is a JSON document");
    value["autonomy_threshold"] = threshold.json();
    document(&value)
}

/// What a kill in force did, as `status` and `risk` show it (feature 010, contracts/cli.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KillView {
    /// `keep_positions` or `flatten`.
    pub choice: &'static str,
    pub at: String,
    /// `command line` or `dashboard, session <id>`.
    pub origin: String,
    /// `none: the positions were kept`, `confirmed`, or `unconfirmed: …`.
    pub flatten: String,
    pub residual: Option<String>,
}

impl KillView {
    pub fn of(kill: &crate::control::fold::KillProgress) -> Self {
        use crate::control::fold::FlattenState;
        use crate::control::request::{KillChoice, Origin};
        let (flatten, residual) = match &kill.flatten {
            None => ("none: the positions were kept".to_owned(), None),
            Some(FlattenState::Confirmed { residual }) => (
                "confirmed".to_owned(),
                residual.map(|r| r.normalize().to_string()),
            ),
            Some(other) => (format!("unconfirmed: {other:?}"), None),
        };
        Self {
            choice: match kill.choice {
                KillChoice::KeepPositions => "keep_positions",
                KillChoice::Flatten => "flatten",
            },
            at: crate::clock::format_rfc3339(kill.at),
            origin: match &kill.origin {
                Origin::Dashboard { session } => format!("dashboard, session {session}"),
                Origin::CommandLine => "command line".to_owned(),
            },
            flatten,
            residual,
        }
    }

    /// `Killed — <choice> by <origin> at <time>; flatten <…>; residual <qty>`.
    pub fn line(&self) -> String {
        let mut line = format!(
            "Killed — {} by {} at {}; flatten {}",
            self.choice, self.origin, self.at, self.flatten
        );
        if let Some(residual) = &self.residual {
            let _ = write!(line, "; residual {residual}");
        }
        line
    }
}

/// `status` with the `Killed — …` line after the state, nothing without a kill.
pub fn with_kill_text(status: &str, kill: Option<&KillView>) -> String {
    let Some(kill) = kill else {
        return status.to_owned();
    };
    status.replacen(
        "\nStarted:   ",
        &format!("\n{}\nStarted:   ", kill.line()),
        1,
    )
}

/// `risk` with the `Killed — …` line under the heading, nothing without a kill.
pub fn with_kill_risk_text(risk: &str, kill: Option<&KillView>) -> String {
    let Some(kill) = kill else {
        return risk.to_owned();
    };
    match risk.split_once('\n') {
        Some((head, rest)) => format!("{head}\n{}\n{rest}", kill.line()),
        None => format!("{risk}\n{}\n", kill.line()),
    }
}

/// `status --json` / `risk --json` with the additive top-level `kill` (`null` unless killed) and
/// `halts` (rule, measured, limit and resume condition of each halt in force).
pub fn with_kill_and_halts_json(
    document_text: &str,
    kill: Option<&KillView>,
    halts: &[HaltView],
    pretty: bool,
) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(document_text).expect("the document is JSON");
    value["kill"] = kill.map_or(serde_json::Value::Null, |k| {
        serde_json::to_value(k).unwrap_or_default()
    });
    value["halts"] = halts
        .iter()
        .map(|h| {
            serde_json::json!({
                "rule": h.rule.as_str(),
                "measured": h.measured,
                "limit": h.limit,
                "resume_condition": h.resume_condition,
            })
        })
        .collect();
    if pretty {
        document(&value)
    } else {
        format!("{value}\n")
    }
}

/// `status --json` with the additive top-level `ai_availability`, `null` with nothing to report.
pub fn with_ai_json(status: &str, reported: Option<&Reported>) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(status).expect("status is a JSON document");
    value["ai_availability"] = reported.map(Reported::json).unwrap_or_default();
    document(&value)
}

/// The account's alerts as `status` shows them (feature 013, contracts/cli.md): active counts per
/// severity, how many were raised since the Operator last opened the alert centre, and the
/// Action-required alerts nobody has acknowledged yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertsView {
    action_required: u64,
    warning: u64,
    info: u64,
    since_last_visit: u64,
    needs_attention: Vec<AttentionRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AttentionRow {
    alert_id: String,
    alert_type: &'static str,
    raised_at: time::OffsetDateTime,
    label: Option<String>,
}

impl AlertsView {
    /// Fold the account log at `path` without locking, creating or appending to it; a missing
    /// log is an empty account.
    pub fn read(path: &std::path::Path) -> Result<Self, crate::alerts::store::StoreError> {
        crate::alerts::store::AccountStore::read_state(path).map(|state| Self::of(&state))
    }

    pub fn of(state: &crate::alerts::fold::AccountState) -> Self {
        use crate::alerts::Severity;
        use crate::alerts::fold::AlertState;
        let mut view = Self {
            action_required: 0,
            warning: 0,
            info: 0,
            since_last_visit: 0,
            needs_attention: Vec::new(),
        };
        for alert in state.alerts_in_order() {
            if state
                .settings
                .last_visit_at
                .is_none_or(|visit| alert.raised_at > visit)
            {
                view.since_last_visit += 1;
            }
            if !alert.is_active() {
                continue;
            }
            match alert.severity {
                Severity::ActionRequired => view.action_required += 1,
                Severity::Warning => view.warning += 1,
                Severity::Info => view.info += 1,
            }
            if alert.severity == Severity::ActionRequired && alert.state() == AlertState::Active {
                let label = alert.instance_label.as_ref().and_then(|l| {
                    let field = |name: &str| l.get(name).and_then(|v| v.as_str());
                    Some(format!("{} {}", field("pair")?, field("mode")?))
                });
                view.needs_attention.push(AttentionRow {
                    alert_id: alert.alert_id.to_string(),
                    alert_type: alert.key.alert_type.name(),
                    raised_at: alert.raised_at,
                    label,
                });
            }
        }
        view
    }

    fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.action_required > 0 {
            parts.push(format!("{} action required", self.action_required));
        }
        if self.warning > 0 {
            parts.push(plural(self.warning, "warning", "warnings"));
        }
        if self.info > 0 {
            parts.push(format!("{} info", self.info));
        }
        let active = if parts.is_empty() {
            "none".to_owned()
        } else {
            parts.join(", ")
        };
        format!(
            "Alerts: {active} active ({} since last visit)\n",
            self.since_last_visit
        )
    }

    /// The `Alerts:` line and one line per alert that needs attention.
    pub fn text(&self) -> String {
        let mut out = self.summary();
        for row in &self.needs_attention {
            let _ = write!(
                out,
                "  {}  {}  {}",
                crate::alerts::Severity::ActionRequired,
                row.alert_type.replace('_', " "),
                local_at(row.raised_at),
            );
            if let Some(label) = &row.label {
                let _ = write!(out, "  ({})", escape_controls(label));
            }
            out.push('\n');
        }
        out
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "action_required": self.action_required,
            "warning": self.warning,
            "info": self.info,
            "since_last_visit": self.since_last_visit,
            "needs_attention": self.needs_attention.iter().map(|row| serde_json::json!({
                "alert_id": row.alert_id,
                "type": row.alert_type,
                "raised_at": format_rfc3339(row.raised_at),
            })).collect::<Vec<_>>(),
        })
    }
}

/// `status` with the alerts block before `Started:`.
pub fn with_alerts_text(status: &str, alerts: &AlertsView) -> String {
    status.replacen(
        "\nStarted:   ",
        &format!("\n{}Started:   ", alerts.text()),
        1,
    )
}

/// `status --json` with the additive top-level `alerts` object.
pub fn with_alerts_json(status: &str, alerts: &AlertsView) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(status).expect("status is a JSON document");
    value["alerts"] = alerts.json();
    document(&value)
}

/// The notification channel and its delivery state as `status` shows them (feature 013,
/// contracts/cli.md): whether a destination is configured (only its masked form), which process
/// sends, how many notifications wait, and the current delivery failure if any. Read-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationsView(crate::dashboard::notifications::NotificationSummary);

impl NotificationsView {
    /// Fold the account log at the store file and read the destination from the secret store and
    /// `env` (the value of `ACTRADER_NOTIFICATION_DESTINATION`). Nothing is locked, created or
    /// appended; a missing log is an empty account.
    pub fn read(
        paths: &crate::paths::Paths,
        env: Option<std::ffi::OsString>,
    ) -> Result<Self, crate::alerts::store::StoreError> {
        let state = crate::alerts::store::AccountStore::read_state(&paths.account_store_file())?;
        let channel = crate::notify::destination::resolve(paths, env).status();
        Ok(Self(
            crate::dashboard::notifications::NotificationSummary::of(&state, channel),
        ))
    }

    /// The `Notifications:` line, and a second line while delivery is failing.
    pub fn text(&self) -> String {
        escape_controls(&self.0.line())
    }

    pub fn json(&self) -> serde_json::Value {
        self.0.cli_json()
    }
}

/// `status` with the notifications block after the alerts block, before `Started:`.
pub fn with_notifications_text(status: &str, notifications: &NotificationsView) -> String {
    status.replacen(
        "\nStarted:   ",
        &format!("\n{}Started:   ", notifications.text()),
        1,
    )
}

/// `status --json` with the additive top-level `notifications` object.
pub fn with_notifications_json(status: &str, notifications: &NotificationsView) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(status).expect("status is a JSON document");
    value["notifications"] = notifications.json();
    document(&value)
}

/// The health panel as `status` shows it (feature 013, FR-032, contracts/cli.md): what the stored
/// records show of the seven items. Live request outcomes are not available to a separate process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthView(crate::health::HealthReport);

impl HealthView {
    /// Build from the account log, the Instance's market snapshot and the channel configuration.
    /// Read-only: nothing is locked, created or appended.
    pub fn read(
        paths: &crate::paths::Paths,
        instance: crate::ids::InstanceId,
        paper: bool,
        channel_configured: bool,
    ) -> Result<Self, crate::alerts::store::StoreError> {
        let state = crate::alerts::store::AccountStore::read_state(&paths.account_store_file())?;
        let collector = crate::health::collect::HealthCollector::new(
            std::sync::Arc::new(crate::clock::SystemClock),
            paths.market_file(&instance),
            paper,
        );
        Ok(Self(collector.report_offline(&state, channel_configured)))
    }

    /// The `Health:` block, one line per item with symbol and text.
    pub fn text(&self) -> String {
        let mut out = String::from("Health:\n");
        for r in &self.0.items {
            let _ = writeln!(
                out,
                "  {} {:<18} {}: {}",
                r.status.symbol(),
                r.item.label(),
                r.status.text(),
                escape_controls(&r.figure)
            );
        }
        out
    }

    pub fn json(&self) -> serde_json::Value {
        self.0.to_json()
    }
}

/// `status` with the health block before `Started:`.
pub fn with_health_text(status: &str, health: &HealthView) -> String {
    status.replacen(
        "\nStarted:   ",
        &format!("\n{}Started:   ", health.text()),
        1,
    )
}

/// `status --json` with the additive top-level `health` object.
pub fn with_health_json(status: &str, health: &HealthView) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(status).expect("status is a JSON document");
    value["health"] = health.json();
    document(&value)
}

/// The `Agent warnings:` line of `status`; nothing while no control attempt was ignored.
pub fn agent_warnings_line(warnings: &AgentWarnings) -> String {
    let attempts = &warnings.ignored_control_attempts;
    let Some(latest) = attempts.latest.as_ref().filter(|_| attempts.count > 0) else {
        return String::new();
    };
    format!(
        "\nAgent warnings: {} since start; latest {} by {}: {}\n",
        plural(
            attempts.count,
            "ignored control attempt",
            "ignored control attempts"
        ),
        local_time(&latest.at),
        latest.role.as_str(),
        escape_controls(&latest.attempt),
    )
}

/// Thousands separators: `1,204`.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A stored UTC RFC 3339 time shown in the Operator's zone with the zone named (FR-019).
fn local_time(utc: &str) -> String {
    crate::clock::parse_rfc3339(utc).map_or_else(|_| utc.to_owned(), local::format_system)
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", grouped(n), if n == 1 { one } else { many })
}

/// The `Audit` section of `status` (contracts/cli.md).
pub fn audit_section(audit: &AuditSummary) -> String {
    let mut out = String::from("\nAudit:\n");
    let _ = writeln!(out, "  Entries:      {}", grouped(audit.entries));
    let _ = writeln!(
        out,
        "  Last entry:   {}",
        audit
            .last_entry_at
            .as_deref()
            .map_or_else(|| "none".to_owned(), local_time)
    );
    let checkpoint = match audit.checkpoint.state {
        CheckpointState::Ok => "ok".to_owned(),
        CheckpointState::Behind => format!(
            "behind trail by {}",
            plural(audit.checkpoint.behind_by, "entry", "entries")
        ),
        CheckpointState::Ahead => format!(
            "ahead of trail by {} (run `actrader verify`)",
            plural(audit.checkpoint.behind_by, "entry", "entries")
        ),
        CheckpointState::Missing => "missing".to_owned(),
    };
    let _ = writeln!(out, "  Checkpoint:   {checkpoint}");
    let _ = writeln!(out, "  Location:     {}", audit.location);
    let _ = writeln!(out, "  Log failures: {}", audit.oplog_write_failures);
    for warning in &audit.permission_warnings {
        let _ = writeln!(out, "  warning: {}", warning.message);
    }
    out
}

/// `verify` on success: the human summary for stdout (contracts/cli.md).
pub fn verify_pass_text(report: &VerificationReport) -> String {
    let when = |at: &Option<String>| at.as_deref().map_or_else(|| "none".to_owned(), local_time);
    let mut out = String::from("Audit trail intact\n");
    let _ = writeln!(out, "Instance:   {}", report.instance_id);
    let _ = writeln!(
        out,
        "Entries:    {} checked",
        grouped(report.entries_checked)
    );
    if report.approval_entries > 0 {
        let _ = writeln!(
            out,
            "Approvals:  {} approval entries checked",
            grouped(report.approval_entries)
        );
    }
    let _ = writeln!(out, "First:      {}", when(&report.first_entry_at));
    let _ = writeln!(out, "Last:       {}", when(&report.last_entry_at));
    for note in &report.notes {
        let _ = writeln!(out, "Note:       {}", note.message);
    }
    out
}

/// `verify --json`: the one document on stdout, for a pass and for a failure.
pub fn verify_json(report: &VerificationReport) -> String {
    document(report)
}

/// `verify` on failure: the three-part error (exit 1) naming the first failing entry. Permission
/// notes are not part of it; they go to stderr as warnings (see [`verify_warnings`]).
pub fn verify_failure(report: &VerificationReport) -> Option<AppError> {
    let failure = report.failure.as_ref()?;
    let at = failure.position.map(|position| VerifyLocation {
        position,
        record_id: failure.record_id.clone(),
        at: failure.entry_time.as_deref().map(local_time),
    });
    Some(AppError::verify_finding(
        &failure.to_verify_failure(),
        at.as_ref(),
    ))
}

/// Permission findings of a verify run, one `warning:` line each, for stderr in human mode.
pub fn verify_warnings(report: &VerificationReport) -> String {
    report
        .notes
        .iter()
        .filter(|n| {
            matches!(
                n.kind,
                NoteKind::PermissionTightened | NoteKind::PermissionWarning
            )
        })
        .fold(String::new(), |mut out, n| {
            let _ = writeln!(out, "warning: {}", n.message);
            out
        })
}

#[derive(Serialize)]
struct InstanceSummary<'a> {
    id: InstanceId,
    pair: &'a Pair,
    interval: Interval,
    mode: Mode,
    state: InstanceState,
    dashboard_address: Option<&'a str>,
}

impl<'a> InstanceSummary<'a> {
    fn of(r: &'a Record) -> Self {
        Self {
            id: r.id,
            pair: &r.pair,
            interval: r.interval,
            mode: r.mode,
            state: r.state,
            dashboard_address: r.dashboard_address.as_deref(),
        }
    }
}

#[derive(Serialize)]
struct InstanceStatus<'a> {
    #[serde(flatten)]
    summary: InstanceSummary<'a>,
    exchange: Exchange,
    allocation: &'a Allocation,
    state_reason: &'a str,
    state_changed_at: &'a str,
    started_at: &'a str,
    stopped_at: Option<&'a str>,
    settings: Vec<StatusSetting>,
}

#[derive(Serialize)]
struct ListOutput<'a> {
    instances: Vec<InstanceSummary<'a>>,
    errors: Vec<RecordErrorView>,
}

#[derive(Serialize)]
struct RecordErrorView {
    path: String,
    message: String,
}

#[derive(Serialize)]
struct StatusOutput<'a> {
    instance: InstanceStatus<'a>,
    /// `null` when the Instance never reached the market stage.
    market: Option<&'a MarketView>,
    /// `null` when the Instance has no record store.
    audit: Option<&'a AuditSummary>,
    /// Additive: where the credential was found, never its value; `null` when not looked up.
    ai_credential: Option<&'a AiCredentialStatus>,
    /// Additive: control attempts ignored since the Instance started; zero when none.
    agent_warnings: AgentWarnings,
    /// Additive: the policy halts in force, each with what clears it; empty when none.
    active_halts: &'a [HaltView],
}

fn document<T: Serialize>(value: &T) -> String {
    let mut text = serde_json::to_string_pretty(value).expect("views always serialise");
    text.push('\n');
    text
}

/// `list --json`: the single document on stdout (`ListOutput`).
pub fn list_json(records: &[Record], errors: &[RecordError]) -> String {
    document(&ListOutput {
        instances: records.iter().map(InstanceSummary::of).collect(),
        errors: errors
            .iter()
            .map(|e| RecordErrorView {
                path: e.path.display().to_string(),
                message: e.message.clone(),
            })
            .collect(),
    })
}

/// `status --json`: the single document on stdout (`StatusOutput`).
pub fn status_json(record: &Record, market: Option<&MarketView>) -> String {
    status_json_with_audit(record, market, None)
}

/// [`status_json`] with the additive top-level `audit` object.
pub fn status_json_with_audit(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditSummary>,
) -> String {
    status_json_full(record, market, audit, None)
}

/// [`status_json_with_audit`] with the additive top-level `ai_credential` object.
pub fn status_json_full(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditSummary>,
    credential: Option<&AiCredentialStatus>,
) -> String {
    status_json_halts(record, market, audit, credential, &[])
}

/// [`status_json_full`] with the additive top-level `active_halts` array.
pub fn status_json_halts(
    record: &Record,
    market: Option<&MarketView>,
    audit: Option<&AuditSummary>,
    credential: Option<&AiCredentialStatus>,
    halts: &[HaltView],
) -> String {
    document(&StatusOutput {
        instance: InstanceStatus {
            summary: InstanceSummary::of(record),
            exchange: record.exchange,
            allocation: &record.allocation,
            state_reason: &record.state_reason,
            state_changed_at: &record.state_changed_at,
            started_at: &record.started_at,
            stopped_at: record.stopped_at.as_deref(),
            settings: status_settings(record),
        },
        market,
        audit,
        ai_credential: credential,
        agent_warnings: audit.map(|a| a.agent_warnings.clone()).unwrap_or_default(),
        active_halts: halts,
    })
}

// ---- `record show` (feature 004, contracts/cli.md) ----------------------------------------

/// What `actrader risk` shows for one Instance (contracts/cli.md).
pub struct RiskReport<'a> {
    pub instance_id: String,
    pub state: InstanceState,
    /// The limits in force: the Instance's own settings.
    pub limits: &'a crate::policy::input::PolicyLimits,
    /// `None` until the Instance has run a risk evaluation.
    pub risk_state: Option<&'a crate::policy::risk_state::InstanceRiskState>,
    pub latest_evaluation: Option<&'a crate::policy::PolicyEvaluation>,
}

fn money(value: rust_decimal::Decimal) -> String {
    format!("{:.2}", value.round_dp(2))
}

fn short(value: rust_decimal::Decimal) -> String {
    value.round_dp(2).normalize().to_string()
}

fn limits_block(limits: &crate::policy::input::PolicyLimits) -> String {
    use crate::config::limits::{LimitKey, format_limit};
    let rows = [
        (
            "risk per trade",
            format_limit(LimitKey::RiskPerTrade, limits.risk_per_trade),
        ),
        (
            "position value cap",
            format_limit(LimitKey::PositionValueCap, limits.position_value_cap),
        ),
        (
            "minimum reward-to-risk",
            format_limit(LimitKey::MinRewardToRisk, limits.min_reward_to_risk),
        ),
        (
            "liquidity fraction",
            format_limit(LimitKey::LiquidityFraction, limits.liquidity_fraction),
        ),
        ("entries per day", limits.entries_per_day.to_string()),
        (
            "Instance daily loss",
            format_limit(LimitKey::InstanceDailyLoss, limits.instance_daily_loss),
        ),
        (
            "Instance drawdown",
            format_limit(LimitKey::InstanceDrawdown, limits.instance_drawdown),
        ),
        (
            "spread limit",
            format_limit(LimitKey::SpreadLimit, limits.spread_limit),
        ),
    ];
    let mut out = String::from("Limits in force\n");
    for (label, value) in rows {
        let _ = writeln!(out, "  {label:<26}{value}");
    }
    out
}

fn risk_state_block(
    state: Option<&crate::policy::risk_state::InstanceRiskState>,
    limits: &crate::policy::input::PolicyLimits,
) -> String {
    let mut out = String::from("Risk state\n");
    let Some(state) = state else {
        out.push_str("  no risk evaluation yet\n");
        return out;
    };
    let summary = state.summary();
    let capital = summary.capital.map_or_else(|| "unknown".to_owned(), money);
    let rows = [
        ("capital", capital),
        (
            "equity",
            format!(
                "{}   peak {}   drawdown {}%",
                money(summary.equity),
                money(summary.peak_equity),
                short(summary.drawdown_pct)
            ),
        ),
        (
            "result today",
            format!(
                "{}   ({}% of {} at start of day)",
                money(summary.result_today),
                short(summary.daily_loss_pct),
                money(summary.capital_day_start)
            ),
        ),
        (
            "entries today",
            format!("{} of {}", summary.entries_today, limits.entries_per_day),
        ),
        ("consecutive losses", summary.consecutive_losses.to_string()),
        (
            "cooldown",
            summary.cooldown_until.map_or_else(
                || "none".to_owned(),
                |at| format!("until {}", crate::clock::format_rfc3339(at)),
            ),
        ),
    ];
    for (label, value) in rows {
        let _ = writeln!(out, "  {label:<26}{value}");
    }
    out
}

fn halts_block(state: Option<&crate::policy::risk_state::InstanceRiskState>) -> String {
    let mut out = String::from("Active halts\n");
    let halts = state.map_or(&[][..], |s| &s.active_halts[..]);
    if halts.is_empty() {
        out.push_str("  none\n");
    }
    for halt in halts.iter().map(HaltView::of) {
        let _ = writeln!(
            out,
            "  {}  measured {}%  limit {}%  since {}\n    resumes: {}",
            halt.rule.as_str(),
            halt.measured,
            halt.limit,
            halt.since,
            halt.resume_text
        );
    }
    out
}

fn evaluation_block(evaluation: Option<&crate::policy::PolicyEvaluation>) -> String {
    use crate::policy::{ResultKind, Verdict};
    let Some(evaluation) = evaluation else {
        return "Latest evaluation  none yet\n".to_owned();
    };
    let verdict = match evaluation.verdict {
        Verdict::Approved => "approved",
        Verdict::Rejected => "rejected",
    };
    let mut out = format!(
        "Latest evaluation  {}  {verdict}\n",
        crate::clock::format_rfc3339(evaluation.evaluated_at)
    );
    let failed: Vec<_> = evaluation
        .results
        .iter()
        .filter(|r| r.result == ResultKind::Fail)
        .collect();
    if failed.is_empty() {
        let _ = writeln!(out, "  all {} rules passed", evaluation.results.len());
    }
    for result in failed {
        let measured = match &result.unavailable {
            Some(text) => text.clone(),
            None if result.measured.is_empty() => "measured none".to_owned(),
            None => format!(
                "measured {}",
                result
                    .measured
                    .iter()
                    .map(|(name, value)| format!("{name} {value}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let _ = writeln!(
            out,
            "  FAIL {}  {measured}  bound {}",
            result.rule.as_str(),
            result.limit
        );
    }
    out
}

/// The `risk` view for a person: limits, risk state, halts, the latest evaluation, and what the
/// guardrails do not cover, in the contract's fixed order.
pub fn render_risk_human(report: &RiskReport<'_>) -> String {
    let mut out = format!("Instance {}  {}\n", report.instance_id, report.state);
    out.push_str(&limits_block(report.limits));
    out.push_str(&risk_state_block(report.risk_state, report.limits));
    out.push_str(&halts_block(report.risk_state));
    out.push_str(&evaluation_block(report.latest_evaluation));
    out.push_str("Not covered by these guardrails\n");
    for sentence in crate::policy::explain::NOT_COVERED {
        let _ = writeln!(out, "  - {sentence}");
    }
    escape_controls(&out)
}

/// The `risk` view as one JSON document on one line.
pub fn render_risk_json(report: &RiskReport<'_>) -> String {
    use serde_json::{Value, json};
    let risk_state = report.risk_state.map(|state| {
        let s = state.summary();
        json!({
            "capital": s.capital.map(|c| c.normalize().to_string()),
            "equity": s.equity.normalize().to_string(),
            "peak_equity": s.peak_equity.normalize().to_string(),
            "drawdown_pct": short(s.drawdown_pct),
            "result_today": s.result_today.normalize().to_string(),
            "capital_day_start": s.capital_day_start.normalize().to_string(),
            "daily_loss_pct": short(s.daily_loss_pct),
            "entries_today": s.entries_today,
            "consecutive_losses": s.consecutive_losses,
            "cooldown_until": s.cooldown_until.map(crate::clock::format_rfc3339),
            "position": serde_json::to_value(&state.position).unwrap_or(Value::Null),
            "pending_entry": state.pending_entry,
        })
    });
    let halts: Vec<HaltView> = report
        .risk_state
        .map(|s| s.active_halts.iter().map(HaltView::of).collect())
        .unwrap_or_default();
    let document = json!({
        "instance_id": report.instance_id,
        "state": report.state.to_string(),
        "limits": report.limits.limits_map(),
        "risk_state": risk_state,
        "active_halts": halts,
        "latest_evaluation": report
            .latest_evaluation
            .and_then(|e| serde_json::to_value(e).ok()),
        "not_covered": crate::policy::explain::NOT_COVERED,
    });
    format!("{document}\n")
}

/// Control characters other than newline shown escaped, so stored agent or news text cannot
/// drive the terminal (C0 and C1; research B17).
pub fn escape_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c != '\n' && c.is_control() {
            let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

fn local_at(at: time::OffsetDateTime) -> String {
    local::format_system(at)
}

fn reason_text(reason: &crate::audit::record::OutcomeReason) -> String {
    let name = serde_json::to_value(reason.reason)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    if reason.detail.is_empty() {
        name
    } else {
        format!("{name} — {}", reason.detail)
    }
}

fn enum_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// One agent's usage as `record show` and the dashboard record page say it.
pub(crate) fn units(report_usage: Option<&crate::gateway::usage::ModelUsage>) -> String {
    let Some(u) = report_usage else {
        return "no usage".to_owned();
    };
    let spent = match (u.input_units, u.output_units) {
        (Some(i), Some(o)) => format!("{i} in / {o} out tokens, cost {}", u.cost),
        _ => format!("no response, cost {}", u.cost),
    };
    let provider = u.provider.as_deref().unwrap_or("not recorded");
    format!("{spent}, provider {provider}")
}

/// The format 4 part of `record show` (contracts/cli.md): what triggered the cycle, which
/// outcomes it allowed, why it was discarded, and what the Executor did with it, joined from the
/// `execution` entries that carry the record's cycle id.
pub fn record_show_v4_text(
    stored: &crate::audit::record::DecisionRecordV4,
    execution: &[crate::audit::execution_entry::ExecutionEntry],
) -> String {
    use crate::audit::execution_entry::{
        ExecutionEvent, OrderOperation, OrderPurpose, OrderStatus,
    };
    use crate::audit::record::{AllowedOutcomes, Trigger};
    let mut out = String::from("\n");
    let trigger = match (stored.base.base.trigger, stored.event_reference_bid) {
        (Trigger::Event, Some(bid)) => format!("event (reference bid {})", bid.normalize()),
        (Trigger::Event, None) => "event".to_owned(),
        (Trigger::Scheduled, _) => "scheduled".to_owned(),
        (Trigger::Requested, _) => "requested by the Operator".to_owned(),
        (Trigger::Operator, _) => "operator action".to_owned(),
        (Trigger::KillSwitch, _) => "kill switch".to_owned(),
    };
    let _ = writeln!(out, "Trigger:    {trigger}");
    let allowed = match stored.allowed_outcomes {
        AllowedOutcomes::All => "all",
        AllowedOutcomes::PositionActionsOnly => "position actions only",
    };
    let _ = writeln!(out, "Allowed:    {allowed}");
    if let Some(discard) = &stored.discard {
        let figures = match (discard.requested, discard.held) {
            (Some(r), Some(h)) => format!(" (requested {}, held {})", r.normalize(), h.normalize()),
            (None, Some(h)) => format!(" (held {})", h.normalize()),
            (Some(r), None) => format!(" (requested {})", r.normalize()),
            (None, None) => String::new(),
        };
        let _ = writeln!(out, "Discarded:  {}{figures}", discard.reason);
    }
    let mut lines = Vec::new();
    for entry in execution {
        match &entry.event {
            ExecutionEvent::OrderRequest(request)
                if request.operation == OrderOperation::Place
                    && request.order.purpose == OrderPurpose::Entry =>
            {
                lines.push(format!("order created {}", request.order.client_id));
            }
            ExecutionEvent::OrderUpdate(update)
                if update.status == OrderStatus::Cancelled
                    && update
                        .reason
                        .as_deref()
                        .is_some_and(|r| r.contains("not filled")) =>
            {
                lines.push("entry not filled".to_owned());
            }
            ExecutionEvent::ActionRefused(refused) => {
                lines.push(format!("refused ({})", refused.reason));
            }
            ExecutionEvent::ActionDiscarded(dropped) => {
                lines.push(format!("discarded at execution ({})", dropped.reason));
            }
            _ => {}
        }
    }
    if !lines.is_empty() {
        out.push_str("Execution\n");
        for line in lines {
            let _ = writeln!(out, "  {}", escape_controls(&line));
        }
    }
    out
}

/// The Approval section of `record show`: the request's figures, how it ended, and every re-check
/// rule result (feature 009, FR-027). Printed after the Policy Engine results and before the
/// orders. `running` says whether the Instance is still running, for the derived label of a
/// request nobody decided (never stored).
pub fn record_show_approval_text(
    outcome: &crate::approval::fold::ApprovalOutcome,
    running: bool,
) -> String {
    use crate::audit::record::OperatorActionKind;
    let request = &outcome.request;
    let mut out = String::from("Approval\n");
    let mut line = |text: String| {
        out.push_str("  ");
        out.push_str(&escape_controls(&text));
        out.push('\n');
    };
    line(format!("Request:    {}", request.request_id));
    let status = outcome.display_status(running);
    if status == crate::approval::fold::ENDED_WITHOUT_DECISION {
        line(
            "Status:     ended without a decision \u{2014} the Instance stopped running before \
             anyone decided; nothing was placed"
                .to_owned(),
        );
    } else {
        line(format!("Status:     {status}"));
    }
    let threshold = match request.threshold_at_creation {
        crate::approval::threshold::AutonomyThreshold::Unlimited => "unlimited".to_owned(),
        crate::approval::threshold::AutonomyThreshold::Limit(limit) => limit.to_string(),
    };
    line(format!("Threshold:  {threshold} when asked"));
    line(format!(
        "Entry:      buy {} {} at {} (order value {}, largest loss {})",
        request.quantity,
        request.pair,
        request.reference_price,
        request.order_value,
        request.max_loss_quote
    ));
    line(format!(
        "Asked:      {}  expires {}",
        local_at(request.created_at),
        local_at(request.expires_at)
    ));
    if let (Some(at), Some(session)) = (outcome.resolved_at, &outcome.session) {
        let action = match outcome.action {
            Some(OperatorActionKind::Approve) => "approved",
            Some(OperatorActionKind::ApproveReduced) => "approved a reduced quantity",
            Some(OperatorActionKind::Reject) => "rejected",
            None => "no Operator action",
        };
        line(format!(
            "Resolved:   {} \u{2014} {action} (session {session})",
            local_at(at)
        ));
    } else if let Some(at) = outcome.resolved_at {
        line(format!("Resolved:   {}", local_at(at)));
    }
    if let Some(quantity) = outcome.approved_quantity {
        line(format!("Approved quantity: {}", quantity.normalize()));
    }
    if let Some(note) = &outcome.note {
        line(format!("Note:       {note}"));
    }
    if let Some(reason) = outcome.reason {
        line(format!(
            "Cancelled:  {}",
            format!("{reason:?}").to_lowercase()
        ));
    }
    for check in &outcome.re_checks {
        line(format!(
            "Re-check {} \u{2014} {}",
            check.evaluation_id,
            if check.verdict == crate::policy::Verdict::Approved {
                "passed"
            } else {
                "failed"
            }
        ));
        for result in &check.results {
            let measured = result
                .measured
                .iter()
                .map(|(k, v)| format!("{k} = {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            line(format!(
                "  {} {}  limit {}  measured {measured}",
                if result.result == crate::policy::ResultKind::Pass {
                    "pass  "
                } else {
                    "FAILED"
                },
                result.rule.as_str(),
                result.limit,
            ));
        }
    }
    out
}

/// The `approval` member of `record show --json`: the request, how it ended and its re-checks.
pub fn record_show_approval_json(
    outcome: &crate::approval::fold::ApprovalOutcome,
    running: bool,
) -> serde_json::Value {
    serde_json::json!({
        "request": outcome.request,
        "status": outcome.status.as_str(),
        "display_status": outcome.display_status(running),
        "resolved_at": outcome.resolved_at.map(crate::clock::format_rfc3339),
        "session": outcome.session,
        "approved_quantity": outcome.approved_quantity.map(|q| q.to_string()),
        "note": outcome.note,
        "re_checks": outcome.re_checks,
        "failed_rules": outcome.failed_rules,
    })
}

/// The record as the Operator reads it (no colour; local times with the zone named).
pub fn record_show_text(
    instance_id: &str,
    seq: u64,
    format: u32,
    stored: &crate::audit::record::DecisionRecordV3,
) -> String {
    use crate::audit::record::Outcome;
    let record = &stored.base;
    let mut out = String::new();
    let line = |out: &mut String, text: String| {
        out.push_str(&escape_controls(&text));
        out.push('\n');
    };
    let interval = record
        .snapshot
        .series
        .first()
        .map_or("?", |s| s.interval.as_str());
    line(
        &mut out,
        format!(
            "Decision record {}  (seq {seq}, format v{format})",
            record.record_id
        ),
    );
    line(
        &mut out,
        format!(
            "Instance:   {instance_id}  {} {interval}",
            record.snapshot.pair
        ),
    );
    line(
        &mut out,
        format!("Candle:     {}", local_at(record.candle_close_time)),
    );
    let outcome = match record.outcome {
        Outcome::EntryProposed if record.pending_policy => {
            "entry proposed (pending policy check — not permitted, not executed)".to_owned()
        }
        Outcome::EntryProposed => match stored.policy_evaluations.first().map(|e| e.verdict) {
            Some(crate::policy::Verdict::Approved) => {
                "entry proposed (approved by policy — not executed)".to_owned()
            }
            _ => "entry proposed (rejected by policy — not executed)".to_owned(),
        },
        other => other.as_str().replace('_', " "),
    };
    line(&mut out, format!("Outcome:    {outcome}"));
    let reason = record
        .outcome_reason
        .as_ref()
        .map_or_else(|| "none".to_owned(), reason_text);
    line(&mut out, format!("Reason:     {reason}"));
    let deadline_s = (record.deadline - record.candle_close_time).whole_seconds();
    line(
        &mut out,
        format!(
            "Duration:   {:.1} s of {deadline_s} s deadline   Invocations: {} of {}   AI cost: {}",
            record.cycle_duration_ms as f64 / 1000.0,
            record.invocations,
            crate::audit::record::MAX_INVOCATIONS,
            record.ai_cost,
        ),
    );
    out.push('\n');

    let snap = &record.snapshot;
    // The market snapshot keeps the candle's volume; only the agents' snapshot has the 24h one.
    let volume = record
        .agent_snapshot
        .as_ref()
        .and_then(|s| s.get("volume_24h"))
        .and_then(|v| v.as_str())
        .map_or_else(
            || {
                format!(
                    "Candle volume: {}",
                    snap.recent_volume.as_deref().unwrap_or("none")
                )
            },
            |v| format!("24h volume: {v}"),
        );
    line(&mut out, "Market".to_owned());
    line(
        &mut out,
        format!(
            "  Best bid / ask:  {} / {}   Spread: {}   {volume}",
            snap.best_bid.as_deref().unwrap_or("none"),
            snap.best_ask.as_deref().unwrap_or("none"),
            snap.spread.as_deref().unwrap_or("none"),
        ),
    );
    let indicators: Vec<String> = snap
        .indicators
        .iter()
        .filter(|(name, _)| {
            name.contains("rsi_14") || name.contains("ema_12") || name.contains("sma_20")
        })
        .map(|(name, value)| format!("{name} {value}"))
        .collect();
    line(
        &mut out,
        format!(
            "  Indicators:      {}",
            if indicators.is_empty() {
                "none".to_owned()
            } else {
                indicators.join("  ")
            }
        ),
    );
    let truncation = record
        .agent_snapshot
        .as_ref()
        .and_then(|s| s.get("truncation"))
        .filter(|t| !t.is_null())
        .map_or_else(|| "none".to_owned(), truncation_text);
    line(&mut out, format!("  Truncation:      {truncation}"));
    out.push('\n');

    let items = record
        .agent_snapshot
        .as_ref()
        .and_then(|s| s.pointer("/news/items"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    line(
        &mut out,
        format!(
            "News ({} items, {} flagged)",
            items.len(),
            record.flagged_news.len()
        ),
    );
    // Flagged announcements first, so an attack on the agents is the first thing an Operator sees.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|i| !record.flagged_news.contains(i));
    for index in order {
        let item = &items[index];
        let flagged = if record.flagged_news.contains(&index) {
            "[FLAGGED: contains instructions addressed to agents] "
        } else {
            ""
        };
        let text = |key: &str| item.get(key).and_then(|v| v.as_str()).unwrap_or("");
        let note = item
            .get("note")
            .and_then(|v| v.as_str())
            .map_or_else(String::new, |n| format!("  ({n})"));
        line(
            &mut out,
            format!(
                "  {flagged}{}  \"{}\"  severity {}{note}",
                text("published_at"),
                text("headline"),
                text("severity")
            ),
        );
    }
    out.push('\n');

    if format == 1 {
        line(
            &mut out,
            "Agents: none (recorded before agents existed)".to_owned(),
        );
    } else if record.reports.is_empty() {
        line(&mut out, "Agents: none".to_owned());
    } else {
        line(&mut out, "Agents".to_owned());
    }
    for report in &record.reports {
        line(
            &mut out,
            format!(
                "  {}  ({}, instructions {})  attempt {}  {} → {}",
                report.role,
                report.model,
                report.instructions_version,
                report.attempt,
                local_at(report.started_at),
                local_at(report.finished_at),
            ),
        );
        if let Some(structured) = &report.structured_output {
            if let Some(view) = structured.get("view").and_then(|v| v.as_str()) {
                line(
                    &mut out,
                    format!(
                        "    View:        {view}, confidence {}",
                        report
                            .confidence
                            .map_or_else(|| "none".to_owned(), |c| enum_text(&c))
                    ),
                );
            }
            if let Some(decision) = structured.get("decision").and_then(|v| v.as_str()) {
                line(&mut out, format!("    Decision:    {decision}"));
            }
            if let Some(verdict) = structured.get("verdict").and_then(|v| v.as_str()) {
                line(&mut out, format!("    Verdict:     {verdict}"));
            }
        }
        if let Some(error) = &report.validation_error {
            line(
                &mut out,
                format!("    Validation:  {}", error.replace('\n', "; ")),
            );
        }
        if !report.reasoning.is_empty() {
            line(&mut out, format!("    Reasoning:   {}", report.reasoning));
        }
        if let Some(invalidation) = &report.invalidation {
            line(
                &mut out,
                format!("    Would change my mind: {invalidation}"),
            );
        }
        line(
            &mut out,
            format!(
                "    Usage:       {}",
                units(report.usage_ref.and_then(|i| record.usage.get(i)))
            ),
        );
    }
    out.push('\n');

    for proposal in &record.proposals {
        line(
            &mut out,
            format!("Proposal (revision {})", proposal.revision),
        );
        line(
            &mut out,
            format!(
                "  Buy, {}, reference {}, tolerance {}, stop {}, target {}",
                enum_text(&proposal.entry_method),
                proposal.effective_reference_price,
                proposal.tolerance,
                proposal.stop_price,
                proposal.target_price.as_deref().unwrap_or("none"),
            ),
        );
        line(
            &mut out,
            format!(
                "  Quantity {} (computed {}; requested {})  Order value {}  Max loss {}",
                proposal.quantity,
                proposal.computed_quantity,
                proposal.requested_quantity.as_deref().unwrap_or("none"),
                proposal.order_value,
                proposal.max_loss,
            ),
        );
        line(
            &mut out,
            format!(
                "  Reward-to-risk {}   Fee {}  Slippage {}  Risk fraction {}  Flags {}",
                proposal.reward_to_risk,
                proposal.fee_rate,
                proposal.slippage,
                proposal.risk_fraction,
                if proposal.flags.is_empty() {
                    "none".to_owned()
                } else {
                    proposal.flags.join(", ")
                },
            ),
        );
    }
    for verdict in &record.verdicts {
        line(
            &mut out,
            format!(
                "Risk verdict: {} — reasons: {}; concerns: {}",
                enum_text(&verdict.verdict),
                verdict.reasons.join("; "),
                if verdict.concerns.is_empty() {
                    "none".to_owned()
                } else {
                    verdict.concerns.join("; ")
                },
            ),
        );
    }
    if !record.proposals.is_empty() || !record.verdicts.is_empty() {
        out.push('\n');
    }
    let discrepancies = if record.discrepancies.is_empty() {
        "none".to_owned()
    } else {
        record
            .discrepancies
            .iter()
            .map(|d| {
                format!(
                    "{} {} stated {}, computed {}",
                    d.role, d.key, d.stated, d.computed
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    line(
        &mut out,
        format!("Discrepancies:              {discrepancies}"),
    );
    let disagreement = match &record.disagreement {
        Some(d) if d.present => format!(
            "{}market {} vs news {}",
            if d.strong { "strong: " } else { "" },
            enum_text(&d.market.view),
            enum_text(&d.news.view)
        ),
        _ => "none".to_owned(),
    };
    line(
        &mut out,
        format!("Disagreement:               {disagreement}"),
    );
    let ignored = if record.ignored_control_attempts.is_empty() {
        "none".to_owned()
    } else {
        record
            .ignored_control_attempts
            .iter()
            .map(|a| format!("{} {} = {}", a.role, a.key_path, a.attempted))
            .collect::<Vec<_>>()
            .join("; ")
    };
    line(&mut out, format!("Ignored control attempts:   {ignored}"));
    let validation = if record.validation_errors.is_empty() {
        "none".to_owned()
    } else {
        record
            .validation_errors
            .iter()
            .map(|e| {
                format!(
                    "{} (attempt {}): {}",
                    e.role,
                    e.attempt,
                    e.error.replace('\n', "; ")
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    line(
        &mut out,
        format!("Validation errors:          {validation}"),
    );
    out.push('\n');
    out.push_str(&render_policy_evaluation(stored));
    out
}

/// The "Policy evaluation" block of `record show`: the verdict and one line per rule with its
/// measured value, bound and explanation, or the note when nothing was evaluated (SC-006).
pub fn render_policy_evaluation(stored: &crate::audit::record::DecisionRecordV3) -> String {
    use crate::policy::{ResultKind, Verdict};
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&escape_controls(&text));
        out.push('\n');
    };
    line("Policy evaluation".to_owned());
    if stored.policy_evaluations.is_empty() {
        let note = stored
            .policy_note
            .as_deref()
            .unwrap_or("no policy evaluation recorded (written before the Policy Engine)");
        line(format!("  {note}"));
    }
    for evaluation in &stored.policy_evaluations {
        let verdict = match evaluation.verdict {
            Verdict::Approved => "approved",
            Verdict::Rejected => "rejected",
        };
        line(format!(
            "  Verdict: {verdict}   Action: {}   Evaluated: {}",
            evaluation.action.action_type.as_str(),
            local_at(evaluation.evaluated_at),
        ));
        for result in &evaluation.results {
            let mark = match result.result {
                ResultKind::Pass => "PASS",
                ResultKind::Fail => "FAIL",
            };
            let measured: Vec<String> = result
                .measured
                .iter()
                .map(|(name, value)| format!("{name} {value}"))
                .collect();
            let measured = if measured.is_empty() {
                "none".to_owned()
            } else {
                measured.join(", ")
            };
            line(format!(
                "    {mark}  {:<20} measured: {measured}   bound: {}",
                result.rule.as_str(),
                result.limit,
            ));
            line(format!("          {}", result.explanation));
        }
        if let Some(note) = &evaluation.note {
            line(format!("  Note: {note}"));
        }
    }
    out
}

/// `{instance_id, seq, format, record}` on one line.
pub fn record_show_json(
    instance_id: &str,
    seq: u64,
    format: u32,
    record: &crate::audit::record::DecisionRecordV3,
) -> String {
    record_show_json_with(instance_id, seq, format, record, None)
}

/// [`record_show_json`] with the `approval` member: `null` for a cycle that made no request.
pub fn record_show_json_with(
    instance_id: &str,
    seq: u64,
    format: u32,
    record: &crate::audit::record::DecisionRecordV3,
    approval: Option<serde_json::Value>,
) -> String {
    let mut body = record.to_value().unwrap_or(serde_json::Value::Null);
    // A record written before format 5 has no provider name: say so with `null`.
    if let Some(usage) = body.get_mut("usage").and_then(|u| u.as_array_mut()) {
        for entry in usage.iter_mut().filter_map(|u| u.as_object_mut()) {
            entry.entry("provider").or_insert(serde_json::Value::Null);
        }
    }
    let document = serde_json::json!({
        "instance_id": instance_id,
        "seq": seq,
        "format": format,
        "record": body,
        "approval": approval,
    });
    format!("{document}\n")
}

/// What the 64 KiB bound dropped from the agents' snapshot, in words (FR-010).
fn truncation_text(truncation: &serde_json::Value) -> String {
    let candles: Vec<String> = truncation
        .get("candles_dropped")
        .and_then(serde_json::Value::as_object)
        .map(|series| {
            series
                .iter()
                .map(|(interval, count)| format!("{interval} {count}"))
                .collect()
        })
        .unwrap_or_default();
    let total: u64 = truncation
        .get("candles_dropped")
        .and_then(serde_json::Value::as_object)
        .map_or(0, |series| {
            series.values().filter_map(serde_json::Value::as_u64).sum()
        });
    let news = truncation
        .get("news_dropped")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let mut parts = Vec::new();
    if total > 0 {
        parts.push(format!("{total} oldest candles ({})", candles.join(", ")));
    }
    if news > 0 {
        parts.push(format!("{news} oldest announcements"));
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        format!("dropped {}", parts.join(" and "))
    }
}

// ---- paper account and trades (feature 006, contracts/cli.md) -------------------------------

/// What `status` shows of the simulated account, read from `paper_account.json`.
pub struct PaperView {
    pub account: crate::execution::PaperAccount,
    pub position: Option<crate::execution::Position>,
    pub open_orders: Vec<crate::execution::Order>,
    pub last_event_cycle_at: Option<time::OffsetDateTime>,
    pub unprotected_reason: Option<String>,
    /// `quantity × (bid − average entry)` at the last published book; `None` without one.
    pub unrealized: Option<rust_decimal::Decimal>,
    /// How the Instance is watching the position.
    pub monitoring: String,
    /// The position valued at the same best bid as `unrealized`; `None` without a position or a
    /// bid (feature 007, FR-007).
    pub valuation: Option<PositionValuation>,
}

/// The position figures the dashboard shows beside `unrealized`, all exact `Decimal` at the same
/// best bid (no `f64`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionValuation {
    /// `quantity × bid`.
    pub current_value: rust_decimal::Decimal,
    /// `unrealized ÷ (quantity × average entry) × 100`.
    pub unrealized_pct: rust_decimal::Decimal,
    /// `bid − stop`.
    pub distance_to_stop: rust_decimal::Decimal,
    /// Relative to the bid, in percent.
    pub distance_to_stop_pct: rust_decimal::Decimal,
    /// `target − bid`; `None` when no target is set.
    pub distance_to_target: Option<rust_decimal::Decimal>,
    pub distance_to_target_pct: Option<rust_decimal::Decimal>,
}

impl PositionValuation {
    pub fn of(position: &crate::execution::Position, bid: rust_decimal::Decimal) -> Self {
        use rust_decimal::Decimal;
        let hundred = Decimal::ONE_HUNDRED;
        let cost = position.quantity * position.average_entry;
        let unrealized = position.quantity * (bid - position.average_entry);
        let pct = |part: Decimal, whole: Decimal| {
            if whole.is_zero() {
                Decimal::ZERO
            } else {
                part / whole * hundred
            }
        };
        let to_stop = bid - position.stop_price;
        let to_target = position.target_price.map(|t| t - bid);
        Self {
            current_value: position.quantity * bid,
            unrealized_pct: pct(unrealized, cost),
            distance_to_stop: to_stop,
            distance_to_stop_pct: pct(to_stop, bid),
            distance_to_target: to_target,
            distance_to_target_pct: to_target.map(|d| pct(d, bid)),
        }
    }
}

/// A money or price figure as `status` prints it (two decimals).
pub fn money_text(value: rust_decimal::Decimal) -> String {
    money(value)
}

/// A percentage as the dashboard prints it: two decimals and a `%` sign.
pub fn percent_text(value: rust_decimal::Decimal) -> String {
    format!("{:.2}%", value.round_dp(2))
}

impl PaperView {
    /// `None` when the Instance has no sidecar or it cannot be read.
    pub fn read(
        records_dir: &std::path::Path,
        bid: Option<rust_decimal::Decimal>,
        state: InstanceState,
    ) -> Option<Self> {
        let file = crate::audit::paper_account_file::read(records_dir)
            .ok()
            .flatten()?;
        let account = serde_json::from_value(file.account).ok()?;
        let position: Option<crate::execution::Position> = match file.position {
            Some(value) => Some(serde_json::from_value(value).ok()?),
            None => None,
        };
        let open_orders = file
            .open_orders
            .into_iter()
            .filter_map(|value| serde_json::from_value(value).ok())
            .collect();
        let position = position.filter(crate::execution::Position::is_open);
        let unrealized = position
            .as_ref()
            .zip(bid)
            .map(|(p, bid)| p.quantity * (bid - p.average_entry));
        let valuation = position
            .as_ref()
            .zip(bid)
            .map(|(p, bid)| PositionValuation::of(p, bid));
        let monitoring = if state.is_terminal() || !file.monitored {
            if position.is_some() {
                "not monitored — Instance stopped; the simulated position remains open as recorded"
            } else {
                "not running"
            }
        } else {
            "active"
        };
        Some(Self {
            account,
            position,
            open_orders,
            last_event_cycle_at: file.last_event_cycle_at,
            unprotected_reason: file.unprotected_reason,
            unrealized,
            monitoring: monitoring.to_owned(),
            valuation,
        })
    }

    /// What the live stop order still covers.
    fn stop_cover(&self) -> rust_decimal::Decimal {
        self.open_orders
            .iter()
            .filter(|o| o.purpose == crate::execution::OrderPurpose::ProtectiveStop)
            .map(crate::execution::Order::remaining)
            .sum()
    }
}

fn signed(value: rust_decimal::Decimal) -> String {
    let text = money(value);
    if value.is_sign_negative() || value.is_zero() {
        text
    } else {
        format!("+{text}")
    }
}

/// The block appended to `status`: the simulated account and its position.
pub fn paper_block(paper: &PaperView) -> String {
    let quote = &paper.account.quote_asset;
    let base = &paper.account.base_asset;
    let mut out =
        String::from("Paper account (simulated — internal simulator, no exchange orders)\n");
    let _ = writeln!(
        out,
        "  Cash            {} {quote} free, {} {quote} reserved",
        money(paper.account.cash_free),
        paper.account.cash_reserved.normalize()
    );
    match &paper.position {
        Some(p) => {
            let _ = writeln!(
                out,
                "  Position        open — {} {base} @ {} avg entry",
                p.quantity.normalize(),
                p.average_entry.round_dp(8).normalize()
            );
            let target = p
                .target_price
                .map_or_else(|| "none".to_owned(), |t| t.to_string());
            let _ = writeln!(
                out,
                "  Stop / target   {} / {target}   (stop covers {})",
                p.stop_price,
                paper.stop_cover().normalize()
            );
            if let Some(reason) = &paper.unprotected_reason {
                let _ = writeln!(
                    out,
                    "  Protection      UNPROTECTED — {reason}; action required: restore audit-trail writes, then review the open position"
                );
            }
            let unrealized = paper.unrealized.map_or_else(
                || "unknown (no book)".to_owned(),
                |u| format!("{} {quote}", signed(u)),
            );
            let _ = writeln!(out, "  Unrealized      {unrealized}");
        }
        None => {
            let _ = writeln!(out, "  Position        none");
        }
    }
    let purposes: Vec<&str> = paper
        .open_orders
        .iter()
        .map(|o| o.purpose.as_str())
        .collect();
    let _ = writeln!(
        out,
        "  Open orders     {}{}",
        purposes.len(),
        if purposes.is_empty() {
            String::new()
        } else {
            format!(" ({})", purposes.join(", "))
        }
    );
    let _ = writeln!(
        out,
        "  Residual dust   {} {base}",
        paper.account.dust.normalize()
    );
    let _ = writeln!(
        out,
        "  Last event cycle {}",
        paper
            .last_event_cycle_at
            .map_or_else(|| "none".to_owned(), crate::clock::format_rfc3339)
    );
    let _ = writeln!(out, "  Monitoring      {}\n", paper.monitoring);
    out
}

/// The `paper` object of `status --json`; `null` when there is no account.
pub fn paper_json(paper: Option<&PaperView>) -> serde_json::Value {
    use serde_json::{Value, json};
    let Some(paper) = paper else {
        return Value::Null;
    };
    let position = paper.position.as_ref().map(|p| {
        json!({
            "status": "open",
            "quantity": p.quantity.to_string(),
            "average_entry": p.average_entry.to_string(),
            "stop_price": p.stop_price.to_string(),
            "target_price": p.target_price.map(|t| t.to_string()),
            "unrealized": paper.unrealized.map(|u| u.to_string()),
            "opened_at": crate::clock::format_rfc3339(p.opened_at),
        })
    });
    let open_orders: Vec<Value> = paper
        .open_orders
        .iter()
        .map(|o| {
            json!({
                "client_id": o.client_id.to_string(),
                "purpose": o.purpose.as_str(),
                "status": o.status.as_str(),
                "quantity": o.quantity.to_string(),
                "stop_price": o.stop_price.map(|p| p.to_string()),
                "limit_price": o.limit_price.map(|p| p.to_string()),
            })
        })
        .collect();
    json!({
        "venue": "internal_simulator",
        "cash_free": paper.account.cash_free.to_string(),
        "cash_reserved": paper.account.cash_reserved.to_string(),
        "quote_asset": paper.account.quote_asset,
        "position": position,
        "open_orders": open_orders,
        "dust": paper.account.dust.to_string(),
        "last_event_cycle_at": paper.last_event_cycle_at.map(crate::clock::format_rfc3339),
        "monitored": paper.monitoring == "active",
        "unprotected_reason": paper.unprotected_reason,
    })
}

/// `status --json` with its `paper` object added to the one document.
pub fn with_paper_json(status: &str, paper: Option<&PaperView>) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(status) else {
        return status.to_owned();
    };
    if let Some(object) = value.as_object_mut() {
        object.insert("paper".to_owned(), paper_json(paper));
    }
    let mut text = serde_json::to_string_pretty(&value).expect("views always serialise");
    text.push('\n');
    text
}

fn zero_or(value: rust_decimal::Decimal) -> String {
    value.normalize().to_string()
}

/// `trades` for people (contracts/cli.md): newest position first, UTC times, no colour.
pub fn trades_text(trades: &crate::audit::trades::Trades) -> String {
    use crate::audit::execution_entry::OrderSide;
    use crate::clock::format_rfc3339;
    if trades.positions.is_empty() && trades.discarded.is_empty() {
        return "No trades yet.\n".to_owned();
    }
    let (quote, base) = (&trades.quote_asset, &trades.base_asset);
    let mut out = String::new();
    for trade in &trades.positions {
        let p = &trade.position;
        let status = match (&p.exit_type, p.closed_at) {
            (Some(exit), Some(_)) => format!("closed ({})", exit_label(exit)),
            _ => "open".to_owned(),
        };
        let _ = write!(
            out,
            "Position {} {status} opened {}",
            p.position_id,
            format_rfc3339(p.opened_at)
        );
        if let Some(closed) = p.closed_at {
            let _ = write!(out, " closed {}", format_rfc3339(closed));
        }
        out.push('\n');
        let sells: Vec<_> = trade
            .orders
            .iter()
            .filter(|o| o.order.side == OrderSide::Sell)
            .flat_map(|o| &o.fills)
            .collect();
        let sold: rust_decimal::Decimal = sells.iter().map(|f| f.quantity).sum();
        let exit_average = if sold.is_zero() {
            "-".to_owned()
        } else {
            let value: rust_decimal::Decimal = sells.iter().map(|f| f.quantity * f.price).sum();
            (value / sold).round_dp(8).normalize().to_string()
        };
        let bought: rust_decimal::Decimal = trade
            .orders
            .iter()
            .filter(|o| o.order.side == OrderSide::Buy)
            .flat_map(|o| &o.fills)
            .map(|f| f.quantity)
            .sum();
        let _ = writeln!(
            out,
            "  Entry   avg {}   Exit avg {exit_average}   Qty {} {base}",
            p.average_entry.round_dp(8).normalize(),
            zero_or(bought)
        );
        if p.closed_at.is_some() {
            let _ = writeln!(
                out,
                "  Gross   {} {quote}  Fees {} {quote}  Net {} {quote}  Gap risk {}",
                p.gross_result.normalize(),
                p.fees_quote.normalize(),
                p.net_result.normalize(),
                zero_or(p.gap_risk_quote)
            );
        }
        if !p.decision_refs.is_empty() {
            let refs: Vec<String> = p
                .decision_refs
                .iter()
                .map(|r| format!("{} (seq {})", r.cycle_id, r.record_seq))
                .collect();
            let _ = writeln!(out, "  Decision records: {}", refs.join(", "));
        }
        out.push_str("  Orders\n");
        for item in &trade.orders {
            let o = &item.order;
            let price = match (o.limit_price, o.stop_price) {
                (Some(limit), _) => format!("limit {limit}"),
                (None, Some(stop)) => format!("stop {stop}"),
                (None, None) => "market".to_owned(),
            };
            let bound = o
                .bound_price
                .map_or_else(String::new, |b| format!(" (bound {b})"));
            let _ = writeln!(
                out,
                "    {}  {:<15} {} {price}{bound}  qty {}  {}",
                o.client_id,
                enum_name(&o.purpose),
                match o.side {
                    OrderSide::Buy => "buy",
                    OrderSide::Sell => "sell",
                },
                o.quantity.normalize(),
                enum_name(&o.status)
            );
            for fill in &item.fills {
                let liquidity = enum_name(&fill.liquidity);
                let slip = if fill.slippage_quote.is_zero() {
                    "slip 0".to_owned()
                } else {
                    format!(
                        "slip {} {quote} ({}%)",
                        sign_prefix(fill.slippage_quote),
                        sign_prefix(
                            (fill.slippage_fraction * rust_decimal::Decimal::ONE_HUNDRED)
                                .round_dp(4)
                        )
                    )
                };
                let _ = writeln!(
                    out,
                    "             fill {} @ {} fee {} {} ({liquidity}) {slip} {}",
                    fill.quantity.normalize(),
                    fill.price,
                    fill.fee.normalize(),
                    fill.fee_asset,
                    format_rfc3339(fill.observed_at)
                );
            }
        }
    }
    if !trades.discarded.is_empty() {
        out.push_str("Refused or discarded actions\n");
        for d in &trades.discarded {
            let held = match (d.requested, d.held) {
                (Some(r), Some(h)) => {
                    format!(" (requested {}, held {})", r.normalize(), h.normalize())
                }
                (None, Some(h)) => format!(" (held {})", h.normalize()),
                _ => String::new(),
            };
            let _ = writeln!(
                out,
                "  {}  {} refused or discarded: {}{held}",
                format_rfc3339(d.at),
                d.action,
                d.reason
            );
        }
    }
    out
}

fn sign_prefix(value: rust_decimal::Decimal) -> String {
    if value.is_sign_negative() {
        value.normalize().to_string()
    } else {
        format!("+{}", value.normalize())
    }
}

/// The stored name of a unit-variant enum such as `protective_stop`.
fn enum_name<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn exit_label(exit: &crate::audit::execution_entry::ExitType) -> String {
    enum_name(exit)
}

/// `trades --json`: one document (contracts/cli.md).
pub fn trades_json(instance: &str, trades: &crate::audit::trades::Trades) -> String {
    use crate::clock::format_rfc3339;
    use serde_json::json;
    let positions: Vec<_> = trades
        .positions
        .iter()
        .map(crate::audit::trades::TradePosition::to_value)
        .collect();
    let discarded: Vec<_> = trades
        .discarded
        .iter()
        .map(|d| {
            json!({
                "at": format_rfc3339(d.at),
                "action": d.action,
                "reason": d.reason,
                "requested": d.requested.map(|v| v.to_string()),
                "held": d.held.map(|v| v.to_string()),
                "cycle_id": d.cycle_id.map(|id| id.to_string()),
            })
        })
        .collect();
    document(&json!({
        "instance": instance,
        "simulated": true,
        "positions": positions,
        "discarded_actions": discarded,
    }))
}

// --- kill and resume from the command line (feature 010, contracts/cli.md) ---

/// The position the Instance holds after a control, for the JSON document and the text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ControlPosition {
    pub quantity: rust_decimal::Decimal,
    pub average_entry: Option<rust_decimal::Decimal>,
    pub stop: Option<rust_decimal::Decimal>,
    pub target: Option<rust_decimal::Decimal>,
}

impl ControlPosition {
    pub fn of(position: Option<&crate::execution::Position>) -> Self {
        position.map_or_else(Self::default, |p| Self {
            quantity: p.quantity,
            average_entry: Some(p.average_entry),
            stop: Some(p.stop_price),
            target: p.target_price,
        })
    }
}

fn decimal_text(value: rust_decimal::Decimal) -> String {
    value.normalize().to_string()
}

fn origin_text(origin: &crate::control::request::Origin) -> String {
    match origin {
        crate::control::request::Origin::Dashboard { session } => {
            format!("dashboard, session {session}")
        }
        crate::control::request::Origin::CommandLine => "command line".to_owned(),
    }
}

fn kill_choice_text(choice: crate::control::request::KillChoice) -> &'static str {
    match choice {
        crate::control::request::KillChoice::KeepPositions => "keep_positions",
        crate::control::request::KillChoice::Flatten => "flatten",
    }
}

fn outcome_text(outcome: crate::control::request::Outcome) -> &'static str {
    use crate::control::request::Outcome;
    match outcome {
        Outcome::Done => "done",
        Outcome::NoChange => "no_change",
        Outcome::Refused => "refused",
        Outcome::Pending => "pending",
        Outcome::CancelledPending => "cancelled_pending",
    }
}

fn control_status_json(
    status: &crate::control::request::ControlStatus,
    position: &ControlPosition,
) -> serde_json::Value {
    let kill = status.kill.as_ref().map(|k| {
        serde_json::json!({
            "choice": kill_choice_text(k.choice),
            "at": format_rfc3339(k.at),
            "origin": match &k.origin {
                crate::control::request::Origin::Dashboard { .. } => "dashboard",
                crate::control::request::Origin::CommandLine => "command_line",
            },
            "flatten": k.flatten,
            "unconfirmed": serde_json::Value::Null,
            "residual": k.residual.map(decimal_text),
        })
    });
    serde_json::json!({
        "state": status.state.to_string(),
        "kill": kill,
        "position": {
            "quantity": decimal_text(status.position_qty.unwrap_or(position.quantity)),
            "average_entry": position.average_entry.map(decimal_text),
            "stop": position.stop.map(decimal_text),
            "target": position.target.map(decimal_text),
        },
        "open_orders": status.open_orders.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "halts": status.halts.iter().map(|h| serde_json::json!({
            "rule": h.rule,
            "measured": h.measured,
            "limit": h.limit,
        })).collect::<Vec<_>>(),
    })
}

/// `kill --json` / `resume --json` for an answered request: exactly one document.
pub fn control_answer_json(
    answer: &crate::control::request::ControlAnswer,
    position: &ControlPosition,
) -> String {
    document(&serde_json::json!({
        "request_id": answer.request_id.to_string(),
        "outcome": outcome_text(answer.outcome),
        "reason": answer.reason,
        "status": control_status_json(&answer.status, position),
    }))
}

/// `kill --json` / `resume --json` when no answer came in time: the request stays queued.
pub fn control_pending_json(request_id: uuid::Uuid, state: InstanceState) -> String {
    document(&serde_json::json!({
        "request_id": request_id.to_string(),
        "outcome": "pending",
        "reason": serde_json::Value::Null,
        "status": { "state": state.to_string() },
    }))
}

/// The human text of an answered request. `restated` is the effect the Operator confirmed.
pub fn control_answer_text(
    answer: &crate::control::request::ControlAnswer,
    restated: &str,
    position: &ControlPosition,
) -> String {
    use crate::control::request::Outcome;
    let status = &answer.status;
    let mut out = String::new();
    match (answer.outcome, &status.kill) {
        (Outcome::NoChange, Some(kill)) => {
            let _ = writeln!(
                out,
                "already Killed ({}, {}, {}); nothing was changed",
                kill_choice_text(kill.choice),
                format_rfc3339(kill.at),
                origin_text(&kill.origin)
            );
        }
        (Outcome::NoChange, None) => {
            let _ = writeln!(out, "nothing was changed");
        }
        _ => {
            let _ = writeln!(out, "{restated}");
            let _ = writeln!(out, "done");
        }
    }
    let _ = writeln!(out, "state: {}", status.state);
    if let Some(kill) = &status.kill {
        let _ = write!(
            out,
            "Killed — {} by {} at {}; flatten {}",
            kill_choice_text(kill.choice),
            origin_text(&kill.origin),
            format_rfc3339(kill.at),
            kill.flatten
        );
        if let Some(residual) = kill.residual {
            let _ = write!(out, "; residual {}", decimal_text(residual));
        }
        out.push('\n');
    }
    let quantity = status.position_qty.unwrap_or(position.quantity);
    if quantity.is_zero() {
        let _ = writeln!(out, "position: none");
    } else {
        let price =
            |v: Option<rust_decimal::Decimal>| v.map_or_else(|| "none".to_owned(), decimal_text);
        let _ = writeln!(
            out,
            "position: {} (average entry {}, stop {}, target {})",
            decimal_text(quantity),
            price(position.average_entry),
            price(position.stop),
            price(position.target)
        );
    }
    let _ = writeln!(out, "open orders: {}", status.open_orders.len());
    for halt in &status.halts {
        let _ = writeln!(
            out,
            "halt {}: measured {}, limit {}",
            halt.rule,
            halt.measured.as_deref().unwrap_or("-"),
            halt.limit.as_deref().unwrap_or("-")
        );
    }
    out
}

/// A refused control: what happened, what the system did, what to do (exit 1).
pub fn control_refusal(reason: &crate::control::request::RefusalReason) -> AppError {
    AppError::runtime(reason.what.clone(), reason.did.clone(), reason.next.clone())
}

/// The control targets an Instance that has ended (exit 1).
pub fn control_not_running(record: &Record) -> AppError {
    AppError::runtime(
        format!(
            "{} is not running ({}: {})",
            record.id, record.state, record.state_reason
        ),
        "nothing was cancelled or sold",
        "in paper mode an ended Instance's position cannot be changed; start a new Instance",
    )
}

/// No answer within the wait (exit 3): the request stays queued.
pub fn control_no_answer(id: &InstanceId) -> AppError {
    AppError::not_found(
        "no answer yet",
        "the request stays queued and will be applied once when the Instance reads it",
        format!("check 'actrader status {id}'"),
    )
}

// ---- Restart and recovery (feature 014, contracts/cli.md) ---------------------------------

/// The recovery summary as `start` prints it, before the usual startup summary: the four fixed
/// lines, then the detail lines. Typed fields only; never a credential or a balance.
pub fn recovery_summary(
    summary: &crate::audit::record::RecoverySummary,
    offline: Option<&crate::audit::record::OfflinePeriod>,
) -> String {
    crate::recovery::summary::render(summary, offline)
}

/// The reason `list` and `status` give for a derived Failed Instance.
pub const STOPPED_UNEXPECTEDLY: &str = "stopped unexpectedly";

/// The latest recovery summary as `status` shows it (`status --json` `recovery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryBlock {
    pub summary_id: String,
    pub state_reached: InstanceState,
    pub action_needed: Option<String>,
    pub pending: Vec<String>,
    pub unreconciled: Vec<String>,
    pub dismissed: bool,
}

/// An offline period that has not ended yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenOffline {
    pub since: time::OffsetDateTime,
    pub reason: crate::audit::record::OfflineReason,
}

/// What `list` and `status` add for restart and recovery, read without writing anything: no
/// crash is recorded, no lock is taken for good and nothing is created.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecoveryView {
    /// A non-terminal state, a free lifecycle lock and no orderly stop: stopped unexpectedly.
    pub derived_failed: bool,
    /// The last time the Instance is known to have been alive.
    pub last_liveness_at: Option<time::OffsetDateTime>,
    /// Set for a derived Failed Instance: when it went offline.
    pub offline_since: Option<time::OffsetDateTime>,
    pub superseded_by: Option<InstanceId>,
    /// An offline period still open: derived Failed, or a running Instance without connectivity
    /// (set by the caller that knows it).
    pub open_offline: Option<OpenOffline>,
    pub offline_periods: Vec<crate::audit::record::OfflinePeriod>,
    pub recovery: Option<RecoveryBlock>,
}

impl RecoveryView {
    /// The light form `list` uses: liveness and supersession only, no trail is read. `liveness` is
    /// what [`crate::store::Store::peek`] reports.
    pub fn read(
        paths: &crate::paths::Paths,
        record: &Record,
        liveness: crate::dashboard::source::Liveness,
    ) -> Self {
        use crate::dashboard::source::Liveness;
        // A crash is shown as Failed "stopped unexpectedly" whether or not a reader has already
        // recorded it (crash detection in `list` and `status` writes `Failed`, as in 001).
        let derived_failed = (!record.state.is_terminal()
            && liveness == Liveness::NotAlive
            && record.orderly_stop.is_none())
            || (record.state == InstanceState::Failed
                && record.orderly_stop.is_none()
                && record.state_reason == crate::store::CRASH_REASON);
        let last = if derived_failed || record.state == InstanceState::Failed {
            crate::recovery::liveness::last_liveness(
                &paths.liveness_dir(&record.id),
                record.last_liveness_at.as_deref(),
                || trail_last_entry_at(&paths.trail_file(&record.id)),
            )
            .ok()
            .flatten()
            .map(|l| l.at)
        } else {
            record
                .last_liveness_at
                .as_deref()
                .and_then(|t| crate::clock::parse_rfc3339(t).ok())
        };
        Self {
            derived_failed,
            last_liveness_at: last,
            offline_since: if derived_failed { last } else { None },
            superseded_by: record.superseded_by,
            open_offline: if derived_failed {
                last.map(|since| OpenOffline {
                    since,
                    reason: crate::audit::record::OfflineReason::InstanceNotRunning,
                })
            } else if record.state == InstanceState::Running {
                // A living Instance without connectivity or after a sleep wrote it (FR-017).
                crate::dashboard::recovery_view::read_open_offline(
                    &paths.offline_open_file(&record.id),
                )
                .map(|(since, reason)| OpenOffline { since, reason })
            } else {
                None
            },
            ..Self::default()
        }
    }

    /// The full form `status` uses: also the offline periods and the latest recovery summary,
    /// read from the Instance's trail.
    pub fn with_history(mut self, paths: &crate::paths::Paths, record: &Record) -> Self {
        let trail = paths.trail_file(&record.id);
        self.offline_periods =
            crate::recovery::summary::offline_periods(&trail).unwrap_or_default();
        self.recovery =
            crate::recovery::summary::latest(&trail)
                .ok()
                .flatten()
                .map(|(summary, _)| RecoveryBlock {
                    summary_id: summary.summary_id.to_string(),
                    state_reached: summary.state_reached,
                    action_needed: summary.action_needed,
                    pending: summary.pending,
                    unreconciled: summary.unreconciled,
                    dismissed: record.recovery.as_ref().is_some_and(|r| r.dismissed),
                });
        self
    }

    /// `stopped unexpectedly, offline since 2026-12-30 09:00:15 UTC`.
    fn failed_reason(&self) -> String {
        match self.offline_since {
            Some(at) => format!(
                "{STOPPED_UNEXPECTEDLY}, offline since {}",
                crate::recovery::summary::utc_text(at)
            ),
            None => STOPPED_UNEXPECTEDLY.to_owned(),
        }
    }

    /// What follows the state in `list`: the reason a derived Failed Instance is Failed, that it
    /// was superseded, or that it is running offline. `None` leaves the plain state.
    fn state_cell(&self, record: &Record) -> Option<String> {
        if self.derived_failed {
            return Some(format!("Failed  {}", self.failed_reason()));
        }
        if let Some(by) = self.superseded_by {
            return Some(format!(
                "{}  superseded by {by} (fresh start)",
                record.state
            ));
        }
        match self.open_offline {
            Some(open) if record.state == InstanceState::Running => Some(format!(
                "Running  offline since {} ({}), entries held",
                crate::recovery::summary::utc_text(open.since),
                offline_reason_phrase(open.reason)
            )),
            _ => None,
        }
    }

    fn json_offline_since(&self) -> serde_json::Value {
        match self
            .offline_since
            .or(self.open_offline.map(|open| open.since))
        {
            Some(at) => format_rfc3339(at).into(),
            None => serde_json::Value::Null,
        }
    }
}

fn offline_reason_phrase(reason: crate::audit::record::OfflineReason) -> String {
    enum_text(&reason).replace('_', " ")
}

/// The time of the trail's last entry, for an Instance with no liveness log (read-only).
fn trail_last_entry_at(trail: &std::path::Path) -> Option<time::OffsetDateTime> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    const WINDOW: u64 = 64 * 1024;
    let mut file = std::fs::File::open(trail).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(WINDOW);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut window = Vec::new();
    file.take(WINDOW).read_to_end(&mut window).ok()?;
    let end = window.iter().rposition(|b| *b == b'\n')?;
    let body = &window[..end];
    let from = body.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let envelope =
        crate::audit::envelope::Envelope::parse(std::str::from_utf8(&body[from..]).ok()?).ok()?;
    let at = crate::audit::formats::peek_identity(envelope.entry_bytes()).1?;
    crate::clock::parse_rfc3339(&at).ok()
}

/// [`list_table`] with the recovery state of each row (`views` run parallel to `records`): a
/// derived Failed Instance reads `Failed  stopped unexpectedly, offline since ...`, a superseded
/// one `Stopped  superseded by ... (fresh start)`. Other rows are exactly as [`list_table`].
pub fn list_table_recovery(records: &[Record], views: &[RecoveryView]) -> String {
    if records.is_empty() {
        return "No Instances.\n".to_owned();
    }
    let rows: Vec<[String; 6]> = records
        .iter()
        .enumerate()
        .map(|(n, r)| {
            let state = views
                .get(n)
                .and_then(|v| v.state_cell(r))
                .unwrap_or_else(|| r.state.to_string());
            [
                r.id.to_string(),
                r.pair.to_string(),
                r.interval.to_string(),
                r.mode.to_string(),
                state,
                dashboard_cell(r),
            ]
        })
        .collect();
    table(
        ["ID", "PAIR", "INTERVAL", "MODE", "STATE", "DASHBOARD"],
        &rows,
    )
}

/// [`list_json`] with `superseded_by`, `offline_since` and `derived_failed` on every row; a
/// derived Failed row also reads `"state": "Failed"`.
pub fn list_json_recovery(
    records: &[Record],
    errors: &[RecordError],
    views: &[RecoveryView],
) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(&list_json(records, errors)).expect("list is a JSON document");
    if let Some(rows) = value["instances"].as_array_mut() {
        for (row, view) in rows.iter_mut().zip(views) {
            if view.derived_failed {
                row["state"] = "Failed".into();
            }
            row["superseded_by"] = view.superseded_by.map(|id| id.to_string()).into();
            row["offline_since"] = view.json_offline_since();
            row["derived_failed"] = view.derived_failed.into();
        }
    }
    document(&value)
}

/// `status` with the recovery lines before `Started:`; a derived Failed Instance reads
/// `State:     Failed (stopped unexpectedly, offline since ...) since ...`.
pub fn with_recovery_text(status: &str, view: &RecoveryView) -> String {
    let mut status = status.to_owned();
    if view.derived_failed
        && let Some(from) = status.find("\nState:     ")
    {
        let from = from + 1;
        let to = status[from..].find('\n').map_or(status.len(), |n| from + n);
        let tail = status[from..to]
            .rfind(" since ")
            .map(|n| status[from + n..to].to_owned())
            .unwrap_or_default();
        let line = format!("State:     Failed ({}){tail}", view.failed_reason());
        status.replace_range(from..to, &line);
    }
    let mut lines = String::new();
    if let Some(by) = view.superseded_by {
        let _ = writeln!(lines, "Superseded: by {by} (fresh start)");
    }
    if let Some(open) = view.open_offline.filter(|_| !view.derived_failed) {
        let _ = writeln!(
            lines,
            "Offline:   since {} ({}), entries held",
            crate::recovery::summary::utc_text(open.since),
            offline_reason_phrase(open.reason)
        );
    }
    if let Some(last) = view.offline_periods.last() {
        let _ = writeln!(
            lines,
            "Offline history: {}, last {} to {} ({}s, {})",
            plural(view.offline_periods.len() as u64, "period", "periods"),
            crate::recovery::summary::utc_text(last.since),
            crate::recovery::summary::utc_text(last.until),
            last.duration_s,
            offline_reason_phrase(last.reason)
        );
    }
    if let Some(recovery) = &view.recovery {
        let _ = writeln!(
            lines,
            "Recovery:  {} after restart; action needed: {}{}",
            recovery.state_reached,
            recovery.action_needed.as_deref().unwrap_or("none"),
            if recovery.dismissed {
                " (dismissed)"
            } else {
                ""
            }
        );
    }
    if lines.is_empty() {
        return status;
    }
    status.replacen("\nStarted:   ", &format!("\n{lines}Started:   "), 1)
}

/// `status --json` with the additive top-level `liveness`, `offline`, `offline_periods`,
/// `recovery` and `superseded_by`; a derived Failed Instance also reads `Failed` in `instance`.
pub fn with_recovery_json(status: &str, view: &RecoveryView) -> String {
    let mut value: serde_json::Value =
        serde_json::from_str(status).expect("status is a JSON document");
    // A crash already recorded as Failed keeps its recorded reason (001); only an Instance that
    // is still non-terminal on disk is shown as Failed here.
    if view.derived_failed && value["instance"]["state"] != "Failed" {
        value["instance"]["state"] = "Failed".into();
        value["instance"]["state_reason"] = view.failed_reason().into();
    }
    value["liveness"] = serde_json::json!({
        "last_at": view.last_liveness_at.map(format_rfc3339),
        "derived_failed": view.derived_failed,
        "offline_since": view.json_offline_since(),
    });
    value["offline"] = match view.open_offline {
        Some(open) => serde_json::json!({
            "since": format_rfc3339(open.since),
            "reason": enum_text(&open.reason),
            "open": true,
        }),
        None => serde_json::Value::Null,
    };
    value["offline_periods"] = view
        .offline_periods
        .iter()
        .map(|p| {
            serde_json::json!({
                "since": format_rfc3339(p.since),
                "until": format_rfc3339(p.until),
                "duration_s": p.duration_s,
                "reason": enum_text(&p.reason),
                "missed_cycles": p.missed_cycles,
            })
        })
        .collect::<Vec<_>>()
        .into();
    value["recovery"] = match &view.recovery {
        Some(r) => serde_json::json!({
            "summary_id": r.summary_id,
            "state_reached": r.state_reached,
            "action_needed": r.action_needed,
            "pending": r.pending,
            "unreconciled": r.unreconciled,
            "dismissed": r.dismissed,
        }),
        None => serde_json::Value::Null,
    };
    value["superseded_by"] = view.superseded_by.map(|id| id.to_string()).into();
    document(&value)
}

#[cfg(test)]
mod kill_view_tests {
    use super::*;
    use crate::control::fold::{FlattenState, KillProgress};
    use crate::control::request::{KillChoice, Origin};
    use crate::policy::risk_state::{Halt, HaltRule, ResumeCondition};
    use time::macros::datetime;

    fn kill() -> KillView {
        KillView::of(&KillProgress {
            choice: KillChoice::Flatten,
            origin: Origin::CommandLine,
            at: datetime!(2026-12-28 10:15:03 UTC),
            flatten: Some(FlattenState::Confirmed {
                residual: Some("0.00001".parse().unwrap()),
            }),
            cancelled: Vec::new(),
        })
    }

    fn halt() -> HaltView {
        HaltView::of(&Halt {
            rule: HaltRule::InstanceDrawdown,
            measured: "9.2".to_owned(),
            limit: "8".to_owned(),
            since: datetime!(2026-12-28 09:00:00 UTC),
            resume: ResumeCondition::Operator,
        })
    }

    #[test]
    fn the_kill_line_names_choice_origin_time_flatten_and_residual() {
        assert_eq!(
            kill().line(),
            "Killed — flatten by command line at 2026-12-28T10:15:03Z; flatten confirmed; residual 0.00001"
        );
    }

    #[test]
    fn status_text_gains_the_kill_line_only_when_killed() {
        let status = "Instance x\nState:     Killed (r) since t\nStarted:   s\n";
        assert!(with_kill_text(status, Some(&kill())).contains("\nKilled — flatten by"));
        assert_eq!(with_kill_text(status, None), status);
        let risk = with_kill_risk_text("Instance x  Killed\nLimits\n", Some(&kill()));
        assert!(risk.starts_with("Instance x  Killed\nKilled — "), "{risk}");
    }

    #[test]
    fn json_gains_kill_and_halts_with_the_resume_condition() {
        let text =
            with_kill_and_halts_json("{\"state\":\"Killed\"}", Some(&kill()), &[halt()], false);
        assert!(text.ends_with('\n') && !text[..text.len() - 1].contains('\n'));
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["kill"]["choice"], "flatten");
        assert_eq!(v["kill"]["origin"], "command line");
        assert_eq!(v["kill"]["residual"], "0.00001");
        assert_eq!(v["halts"][0]["rule"], "instance-drawdown");
        assert_eq!(v["halts"][0]["measured"], "9.2");
        assert_eq!(v["halts"][0]["limit"], "8");
        assert_eq!(
            v["halts"][0]["resume_condition"],
            "needs_resume_peak_choice"
        );
        let none = with_kill_and_halts_json("{}", None, &[], true);
        let v: serde_json::Value = serde_json::from_str(&none).unwrap();
        assert!(v["kill"].is_null());
        assert_eq!(v["halts"], serde_json::json!([]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ResolvedConfig;
    use crate::domain::interval::Interval;
    use crate::domain::state::InstanceState;
    use crate::ids::{IdGenerator, SequenceIdGenerator};
    use crate::market::snapshot::WarmUpSeriesView;
    use crate::store::SCHEMA_VERSION;

    fn record() -> Record {
        let config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1);
        Record {
            schema_version: SCHEMA_VERSION,
            id: SequenceIdGenerator::new().next_id(),
            exchange: config.exchange.value,
            pair: config.pair.value.clone(),
            interval: config.interval.value,
            mode: config.mode.value,
            allocation: config.allocation.value,
            settings: config.settings(),
            state: InstanceState::Running,
            state_reason: "startup complete".to_owned(),
            state_changed_at: "2026-12-20T12:00:00Z".to_owned(),
            transitions: Vec::new(),
            dashboard_address: Some("http://127.0.0.1:53817/".to_owned()),
            pid: 1,
            started_at: "2026-12-20T12:00:00Z".to_owned(),
            stopped_at: None,
            settings_snapshot: None,
            superseded_by: None,
            orderly_stop: None,
            last_liveness_at: None,
            recovery: None,
        }
    }

    #[test]
    fn summary_follows_the_contract() {
        let r = record();
        let text = startup_summary(&r, std::path::Path::new("/h/state/records/x"));
        assert!(text.starts_with(&format!(
            "Instance {} is Running (startup complete)\nDashboard: http://127.0.0.1:53817/\nRecords:    /h/state/records/x\n\n",
            r.id
        )));
        for label in [
            "exchange",
            "mode",
            "allocation",
            "port",
            "risk per trade",
            "position value cap",
            "minimum reward-to-risk",
            "liquidity fraction",
            "pair exposure",
            "placement window",
            "entries per day",
            "Instance daily loss",
            "Instance drawdown",
            "account daily loss",
            "account drawdown",
            "spread limit",
            "approval expiry",
        ] {
            assert!(
                text.lines()
                    .any(|l| l.starts_with(label) && l.ends_with("default")),
                "no default row for {label}"
            );
        }
        for label in ["pair", "interval"] {
            assert!(
                text.lines()
                    .any(|l| l.starts_with(label) && l.ends_with("command line")),
                "no command-line row for {label}"
            );
        }
        assert!(text.contains("1000 USDT"));
        assert!(text.contains("\nSetting"));
        assert!(text.contains("\nLimit "));
        assert!(
            text.contains("Limits are shown and validated only; nothing trades in this version.")
        );
        assert!(text.contains(&format!(
            "Press Ctrl-C or run `actrader stop {}` to stop.",
            r.id
        )));
    }

    #[test]
    fn summary_has_no_escape_codes() {
        assert!(!startup_summary(&record(), std::path::Path::new("/r")).contains('\u{1b}'));
    }

    #[test]
    fn stop_line_states_nothing_remains_open() {
        let mut r = record();
        r.state = InstanceState::Stopped;
        r.state_reason = "stopped by operator".to_owned();
        assert_eq!(
            stop_line(&r),
            format!(
                "Instance {} is Stopped (stopped by operator). No open positions or orders remain.\n",
                r.id
            )
        );
    }

    fn with_state(mut r: Record, state: InstanceState, reason: &str) -> Record {
        r.state = state;
        r.state_reason = reason.to_owned();
        if state.is_terminal() {
            r.dashboard_address = None;
            r.stopped_at = Some("2026-12-20T13:00:00Z".to_owned());
        }
        r
    }

    #[test]
    fn list_table_has_the_contract_header_rows_and_dash_for_terminal_states() {
        let running = record();
        let failed = with_state(
            record(),
            InstanceState::Failed,
            "process exited without a clean stop",
        );
        let text = list_table(&[running.clone(), failed.clone()]);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(
            lines[0].split_whitespace().collect::<Vec<_>>(),
            ["ID", "PAIR", "INTERVAL", "MODE", "STATE", "DASHBOARD"]
        );
        assert_eq!(
            lines[1].split_whitespace().collect::<Vec<_>>(),
            [
                running.id.to_string().as_str(),
                "BTC/USDT",
                "1h",
                "paper",
                "Running",
                "http://127.0.0.1:53817/"
            ]
        );
        assert!(lines[2].ends_with("Failed   -"), "{text}");
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn a_halted_instance_lists_its_address_and_status_gives_the_whole_reason() {
        let reason = "the audit trail could not be written: No space left on device (os error 28) (/t/trail.jsonl). No further cycles ran and nothing was changed. No automatic resume in this version: stop this Instance, fix the cause, and start a new Instance.";
        let halted = with_state(record(), InstanceState::Halted, reason);
        let table = list_table(std::slice::from_ref(&halted));
        let row = table.lines().nth(1).unwrap();
        assert!(row.contains("Halted"), "{table}");
        assert!(row.ends_with("http://127.0.0.1:53817/"), "{table}");
        let text = status_text(&halted, None);
        assert!(text.contains(&format!("Halted ({reason})")), "{text}");
        assert!(
            text.contains("Dashboard: http://127.0.0.1:53817/"),
            "{text}"
        );
        let json = status_json(&halted, None);
        assert!(
            json.contains("No automatic resume in this version"),
            "{json}"
        );
    }

    #[test]
    fn list_table_for_no_instances_says_so() {
        assert_eq!(list_table(&[]), "No Instances.\n");
    }

    #[test]
    fn status_view_shows_state_times_address_and_every_setting_with_source() {
        let text = status_text(&record(), None);
        assert!(text.contains("Running (startup complete)"), "{text}");
        assert!(text.contains("2026-12-20T12:00:00Z"), "{text}");
        assert!(
            text.contains("Dashboard: http://127.0.0.1:53817/"),
            "{text}"
        );
        assert!(text.contains("Stopped:   -"), "{text}");
        assert!(
            text.lines()
                .any(|l| l.starts_with("allocation") && l.contains("1000 USDT"))
        );
        assert!(
            text.lines()
                .any(|l| l.starts_with("risk per trade") && l.ends_with("default"))
        );
        assert!(!text.contains('\u{1b}'));
        let done = status_text(
            &with_state(record(), InstanceState::Stopped, "stopped by operator"),
            None,
        );
        assert!(done.contains("Dashboard: -"), "{done}");
        assert!(done.contains("Stopped:   2026-12-20T13:00:00Z"), "{done}");
    }

    #[test]
    fn list_json_matches_the_schema_shape() {
        let failed = with_state(record(), InstanceState::Failed, "boom");
        let errors = [RecordError {
            path: "/x/bad.json".into(),
            message: "not json".to_owned(),
        }];
        let out = list_json(&[record(), failed], &errors);
        assert!(out.ends_with('\n') && !out.contains('\u{1b}'));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 2);
        let first = v["instances"][0].as_object().unwrap();
        let mut keys: Vec<_> = first.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "dashboard_address",
                "id",
                "interval",
                "mode",
                "pair",
                "state"
            ]
        );
        assert_eq!(first["dashboard_address"], "http://127.0.0.1:53817/");
        assert_eq!(first["state"], "Running");
        assert_eq!(
            v["instances"][1]["dashboard_address"],
            serde_json::Value::Null
        );
        assert_eq!(v["errors"][0]["path"], "/x/bad.json");
        assert_eq!(v["errors"][0]["message"], "not json");
    }

    #[test]
    fn status_json_matches_the_schema_shape_with_exact_decimals() {
        let out = status_json(&record(), None);
        assert!(out.ends_with('\n') && !out.contains('\u{1b}'));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        // 003 adds the `audit` sibling of `instance` and `market`; null without a record store.
        // 004 adds `ai_credential`; null when the credential was not looked up, and
        // `agent_warnings`, always present (zero without a record store). 005 adds
        // `active_halts`, always present (empty when no halt is in force).
        assert_eq!(v.as_object().unwrap().len(), 6);
        assert_eq!(v["active_halts"], serde_json::json!([]));
        assert_eq!(v["agent_warnings"]["ignored_control_attempts"]["count"], 0);
        assert!(v["agent_warnings"]["ignored_control_attempts"]["latest"].is_null());
        assert!(v["market"].is_null() && v["audit"].is_null() && v["ai_credential"].is_null());
        let i = v["instance"].as_object().unwrap();
        let mut keys: Vec<_> = i.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "allocation",
                "dashboard_address",
                "exchange",
                "id",
                "interval",
                "mode",
                "pair",
                "settings",
                "started_at",
                "state",
                "state_changed_at",
                "state_reason",
                "stopped_at"
            ]
        );
        assert_eq!(i["allocation"], "1000");
        assert_eq!(i["exchange"], "binance");
        assert_eq!(i["stopped_at"], serde_json::Value::Null);
        let settings = i["settings"].as_array().unwrap();
        assert_eq!(settings.len(), 33);
        for s in settings {
            assert_eq!(s.as_object().unwrap().len(), 5);
            assert!(s["value"].is_string());
            assert!(s["source"]["kind"].is_string());
        }
    }

    #[test]
    fn one_line_outcomes_follow_the_contract() {
        let failed = with_state(record(), InstanceState::Failed, "boom");
        assert_eq!(
            not_running_line(&failed),
            format!("Instance {} is not running: Failed (boom).\n", failed.id)
        );
        assert_eq!(
            already_stopped_line(&failed),
            format!("Instance {} is already stopped.\n", failed.id)
        );
    }

    fn market(current: bool) -> MarketView {
        use crate::exchange::{FeeSchedule, FeeSource, TradingRules};
        use crate::market::driver::{DriverConfig, build_view};
        use rust_decimal::Decimal;
        let at = time::macros::datetime!(2026-12-20 16:31:07 UTC);
        let pair: Pair = "BTC/USDT".parse().unwrap();
        let rules = TradingRules {
            pair: pair.clone(),
            price_increment: Decimal::new(1, 2),
            quantity_increment: Decimal::new(1, 5),
            min_order_size: Decimal::new(1, 5),
            max_order_size: Decimal::from(9000),
            min_order_value: Decimal::from(5),
            fees: FeeSchedule {
                maker: Decimal::new(1, 3),
                taker: Decimal::new(1, 3),
                source: FeeSource::ExchangeDefaultTier,
            },
            fetched_at: at - time::Duration::minutes(12),
        };
        let config = DriverConfig::new(Exchange::Binance, pair, Interval::H1, "unused".into());
        let mut view = build_view(&config, &rules, at);
        view.current = current;
        view
    }

    #[test]
    fn startup_market_lines_follow_the_contract() {
        let text = market_summary(&market(true));
        assert_eq!(
            text,
            "\nMarket:     BTC/USDT on binance\n\
             Rules:      price step 0.01 · quantity step 0.00001 · order size 0.00001–9000 · min value 5 USDT\n\
             Fees:       maker 0.1% · taker 0.1% (exchange default tier)\n\
             Warm-up:    insufficient history — 1h: 200 remaining, 4h: 200 remaining; entries possible in about 800h\n"
        );
    }

    #[test]
    fn warm_up_lines_show_completion_or_the_countdown() {
        let mut view = market(true);
        view.warm_up = WarmUpView {
            complete: true,
            series: vec![
                WarmUpSeriesView {
                    interval: Interval::H1,
                    closed: 200,
                    remaining: 0,
                },
                WarmUpSeriesView {
                    interval: Interval::H4,
                    closed: 200,
                    remaining: 0,
                },
            ],
            estimate_seconds: None,
        };
        assert!(
            market_summary(&view)
                .ends_with("Warm-up:    complete (1h: 200, 4h: 200 closed candles)\n")
        );
        assert!(status_text(&record(), Some(&view)).contains("  Warm-up:       complete\n"));
        view.warm_up = WarmUpView {
            complete: false,
            series: vec![
                WarmUpSeriesView {
                    interval: Interval::H1,
                    closed: 40,
                    remaining: 160,
                },
                WarmUpSeriesView {
                    interval: Interval::H4,
                    closed: 10,
                    remaining: 190,
                },
            ],
            estimate_seconds: Some(760 * 3600),
        };
        assert!(market_summary(&view).ends_with(
            "Warm-up:    insufficient history — 1h: 160 remaining, 4h: 190 remaining; entries possible in about 760h\n"
        ));
        assert!(status_text(&record(), Some(&view)).contains(
            "  Warm-up:       1h: 160 remaining, 4h: 190 remaining · entries possible in about 760h\n"
        ));
    }

    #[test]
    fn status_market_section_shows_pair_rules_fees_and_age() {
        let text = status_text(&record(), Some(&market(true)));
        assert!(
            text.contains("\nMarket (as of 2026-12-20T16:31:07Z)\n"),
            "{text}"
        );
        assert!(text.contains("  Pair:          BTC/USDT on binance\n"));
        assert!(text.contains(
            "  Rules:         price step 0.01 · quantity step 0.00001 · order size 0.00001–9000 · min value 5 · fetched 12m ago\n"
        ));
        assert!(
            text.contains("  Fees:          maker 0.1% · taker 0.1% (exchange default tier)\n")
        );
        assert!(text.contains("  Entries:       will be blocked — "));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn status_shows_the_clock_offset_with_its_flag_and_what_it_blocks() {
        use crate::market::snapshot::BlockingReasonView;
        let line = |offset_ms: Option<i64>, blocking: bool| {
            let mut view = market(true);
            view.clock.offset_ms = offset_ms;
            view.clock.blocking = blocking;
            view.blocking_reasons = match (offset_ms, blocking) {
                (None, _) => vec![BlockingReasonView::ClockUnknown],
                (Some(_), true) => vec![BlockingReasonView::ClockBeyondTolerance],
                (Some(_), false) => Vec::new(),
            };
            view.entries_blocked = !view.blocking_reasons.is_empty();
            market_section(&view)
        };
        let beyond = line(Some(1500), true);
        assert!(
            beyond.contains("  Clock offset:  +1500 ms (BEYOND 1 s TOLERANCE)\n"),
            "{beyond}"
        );
        assert!(
            beyond.contains("  Entries:       will be blocked — clock offset beyond tolerance\n"),
            "{beyond}"
        );
        assert!(line(Some(-42), false).contains("  Clock offset:  -42 ms (ok)\n"));
        assert!(line(Some(1000), false).contains("  Entries:       allowed by market data\n"));
        let unknown = line(None, true);
        assert!(
            unknown.contains("  Clock offset:  unknown (BLOCKING)\n"),
            "{unknown}"
        );
        assert!(unknown.contains("clock offset unknown"), "{unknown}");
    }

    #[test]
    fn status_json_carries_the_clock_offset_flag_and_blocking_reason() {
        let mut view = market(true);
        view.clock.offset_ms = Some(1500);
        view.clock.blocking = true;
        view.blocking_reasons =
            vec![crate::market::snapshot::BlockingReasonView::ClockBeyondTolerance];
        let json: serde_json::Value =
            serde_json::from_str(&status_json(&record(), Some(&view))).unwrap();
        assert_eq!(json["market"]["clock"]["offset_ms"], 1500);
        assert_eq!(json["market"]["clock"]["blocking"], true);
        assert_eq!(
            json["market"]["blocking_reasons"][0],
            "clock offset beyond tolerance"
        );
    }

    #[test]
    fn status_market_section_shows_live_bid_ask_volume_and_last_data_times() {
        use rust_decimal::Decimal;
        let mut view = market(true);
        let text = status_text(&record(), Some(&view));
        assert!(text.contains("  Bid / ask:     no data yet\n"), "{text}");
        assert!(text.contains("  Volume:        current candle no data yet · 24h no data yet\n"));
        assert!(
            text.contains(
                "  Last data:     bid/ask none yet · candles none yet · volume none yet\n"
            )
        );
        view.book = Some(crate::market::snapshot::BookView {
            bid: "97012.10".parse().unwrap(),
            ask: "97012.11".parse().unwrap(),
            spread: "0.0000001".parse().unwrap(),
        });
        view.volume.current_candle = Some(Decimal::new(125321, 4));
        view.volume.last_24h = Some(Decimal::new(1823401, 2));
        let t = time::macros::datetime!(2026-12-20 16:31:06 UTC);
        view.last_received.bid_ask = Some(t);
        view.last_received.candles = Some(t);
        view.last_received.volume = Some(t);
        view.stale.stale = false;
        view.stale.reasons.clear();
        let text = status_text(&record(), Some(&view));
        assert!(
            text.contains("  Bid / ask:     97012.10 / 97012.11 · spread 0.0000001\n"),
            "{text}"
        );
        assert!(text.contains("  Volume:        current candle 12.5321 · 24h 18234.01\n"));
        assert!(text.contains(
            "  Last data:     bid/ask 2026-12-20T16:31:06Z · candles 2026-12-20T16:31:06Z · volume 2026-12-20T16:31:06Z\n"
        ));
        assert!(text.contains("  Data:          fresh\n"));
    }

    #[test]
    fn a_snapshot_that_is_not_current_says_so() {
        let text = status_text(&record(), Some(&market(false)));
        assert!(
            text.contains("\nMarket (not current — last written 2026-12-20T16:31:07Z)\n"),
            "{text}"
        );
        assert!(!status_text(&record(), None).contains("Market"));
    }

    #[test]
    fn status_json_has_an_additive_market_key_that_is_null_without_a_snapshot() {
        let none: serde_json::Value = serde_json::from_str(&status_json(&record(), None)).unwrap();
        assert!(none["market"].is_null());
        assert_eq!(none["instance"]["pair"], "BTC/USDT");
        let some: serde_json::Value =
            serde_json::from_str(&status_json(&record(), Some(&market(true)))).unwrap();
        assert_eq!(some["market"]["pair"], "BTC/USDT");
        assert_eq!(some["market"]["rules"]["price_increment"], "0.01");
        assert_eq!(some["market"]["current"], true);
        assert_eq!(some["instance"], none["instance"]);
    }

    fn valued_position(target: Option<&str>) -> crate::execution::Position {
        serde_json::from_value(serde_json::json!({
            "position_id": "00000000-0000-4000-8000-000000000001",
            "status": "open", "quantity": "0.01", "average_entry": "64000",
            "cost_basis": "640", "stop_price": "63000", "target_price": target,
            "stop_order_id": null, "target_order_id": null, "protection_generation": 0,
            "time_exit_at": null, "entry_order_id": "00000000-0000-4000-8000-000000000002",
            "opened_at": "2026-12-21T10:00:00Z", "closed_at": null, "exit_type": null,
            "gross_result": "0", "fees_quote": "0", "net_result": "0", "gap_risk_quote": "0",
            "decision_refs": [], "dust_quantity": "0", "bought_value": "640",
            "bought_quantity": "0.01", "sold_value": "0", "sold_quantity": "0"
        }))
        .expect("position json")
    }

    #[test]
    fn position_valuation_is_exact_decimal_at_the_bid() {
        use rust_decimal::Decimal;
        let dec = |t: &str| t.parse::<Decimal>().unwrap();
        let v = PositionValuation::of(&valued_position(Some("66000")), dec("64210"));
        assert_eq!(money_text(v.current_value), "642.10");
        assert_eq!(percent_text(v.unrealized_pct), "0.33%");
        assert_eq!(money_text(v.distance_to_stop), "1210.00");
        assert_eq!(percent_text(v.distance_to_stop_pct), "1.88%");
        assert_eq!(money_text(v.distance_to_target.unwrap()), "1790.00");
        assert_eq!(percent_text(v.distance_to_target_pct.unwrap()), "2.79%");
    }

    #[test]
    fn position_valuation_without_target_has_no_target_distance() {
        let v = PositionValuation::of(&valued_position(None), "64210".parse().unwrap());
        assert!(v.distance_to_target.is_none() && v.distance_to_target_pct.is_none());
    }

    #[test]
    fn paper_view_read_has_no_valuation_without_a_bid() {
        // `valuation` is derived from the same `zip(bid)` as `unrealized`.
        let position = Some(valued_position(None));
        let bid: Option<rust_decimal::Decimal> = None;
        let valuation = position
            .as_ref()
            .zip(bid)
            .map(|(p, bid)| PositionValuation::of(p, bid));
        assert!(valuation.is_none());
    }

    #[test]
    fn the_notifications_block_shows_only_the_masked_destination_and_never_appends() {
        let home = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::from_home(home.path());
        let url = "https://hooks.example.test/services/SECRET-TOKEN-71f3";

        let configured = NotificationsView::read(&paths, Some(url.into())).unwrap();
        let json = configured.json();
        assert_eq!(json["configured"], true);
        assert_eq!(json["masked"], "…71f3");
        assert_eq!(json["pending"], 0);
        assert!(json["failure"].is_null() && json["sender_instance"].is_null());
        let status = with_notifications_json("{\"state\":\"Running\"}", &configured);
        assert!(status.contains("\"notifications\"") && !status.contains("SECRET-TOKEN"));
        let text = with_notifications_text("Instance\nStarted:   now\n", &configured);
        assert!(
            text.contains("\nNotifications: configured (…71f3), nothing sent yet\nStarted:   now"),
            "{text}"
        );
        assert!(!text.contains("SECRET-TOKEN"));

        let none = NotificationsView::read(&paths, None).unwrap();
        assert_eq!(none.json()["configured"], false);
        assert!(none.json().get("masked").is_none());
        assert_eq!(
            none.text(),
            "Notifications: No channel configured; alerts are shown in the dashboard only\n"
        );
        assert!(
            !paths.account_store_file().exists(),
            "a read creates nothing"
        );
    }

    fn derived_failed_view() -> RecoveryView {
        RecoveryView {
            derived_failed: true,
            last_liveness_at: Some(time::macros::datetime!(2026-12-30 09:00:15 UTC)),
            offline_since: Some(time::macros::datetime!(2026-12-30 09:00:15 UTC)),
            open_offline: Some(OpenOffline {
                since: time::macros::datetime!(2026-12-30 09:00:15 UTC),
                reason: crate::audit::record::OfflineReason::InstanceNotRunning,
            }),
            ..RecoveryView::default()
        }
    }

    #[test]
    fn list_shows_derived_failed_and_leaves_other_rows_as_they_were() {
        let running = record();
        let mut dead = record();
        dead.id = SequenceIdGenerator::new().next_id();
        let plain = list_table(std::slice::from_ref(&running));
        assert_eq!(
            list_table_recovery(std::slice::from_ref(&running), &[RecoveryView::default()]),
            plain
        );
        let text = list_table_recovery(
            &[running, dead],
            &[RecoveryView::default(), derived_failed_view()],
        );
        assert!(
            text.contains("Failed  stopped unexpectedly, offline since 2026-12-30 09:00:15 UTC"),
            "{text}"
        );
        let json = list_json_recovery(
            &[record(), record()],
            &[],
            &[RecoveryView::default(), derived_failed_view()],
        );
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["instances"][0]["state"], "Running");
        assert_eq!(v["instances"][0]["derived_failed"], false);
        assert!(v["instances"][0]["offline_since"].is_null());
        assert!(v["instances"][0]["superseded_by"].is_null());
        assert_eq!(v["instances"][1]["state"], "Failed");
        assert_eq!(v["instances"][1]["derived_failed"], true);
        assert_eq!(v["instances"][1]["offline_since"], "2026-12-30T09:00:15Z");
    }

    #[test]
    fn status_shows_derived_failed_and_the_recovery_blocks() {
        let r = record();
        let base = status_text(&r, None);
        let text = with_recovery_text(&base, &derived_failed_view());
        assert!(
            text.contains(
                "State:     Failed (stopped unexpectedly, offline since 2026-12-30 09:00:15 UTC) since 2026-12-20T12:00:00Z\n"
            ),
            "{text}"
        );
        assert_eq!(with_recovery_text(&base, &RecoveryView::default()), base);
        let json: serde_json::Value = serde_json::from_str(&with_recovery_json(
            &status_json(&r, None),
            &derived_failed_view(),
        ))
        .unwrap();
        assert_eq!(json["instance"]["state"], "Failed");
        assert_eq!(json["liveness"]["derived_failed"], true);
        assert_eq!(json["liveness"]["last_at"], "2026-12-30T09:00:15Z");
        assert_eq!(json["offline"]["reason"], "instance_not_running");
        assert_eq!(json["offline"]["open"], true);
        assert_eq!(json["offline_periods"], serde_json::json!([]));
        assert!(json["recovery"].is_null());
        assert!(json["superseded_by"].is_null());
    }

    #[test]
    fn a_superseded_instance_reads_superseded_in_list_and_status() {
        let r = record();
        let by = SequenceIdGenerator::new().next_id();
        let view = RecoveryView {
            superseded_by: Some(by),
            ..RecoveryView::default()
        };
        let text = list_table_recovery(std::slice::from_ref(&r), std::slice::from_ref(&view));
        assert!(
            text.contains(&format!("superseded by {by} (fresh start)")),
            "{text}"
        );
        let status = with_recovery_text(&status_text(&r, None), &view);
        assert!(status.contains(&format!("Superseded: by {by} (fresh start)\nStarted:")));
    }

    #[test]
    fn read_derives_failed_only_for_a_dead_non_terminal_record_without_an_orderly_stop() {
        use crate::dashboard::source::Liveness;
        let home = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::from_home(home.path());
        let mut r = record();
        r.last_liveness_at = Some("2026-12-30T09:00:15Z".to_owned());
        let dead = RecoveryView::read(&paths, &r, Liveness::NotAlive);
        assert!(dead.derived_failed);
        assert_eq!(
            dead.offline_since,
            Some(time::macros::datetime!(2026-12-30 09:00:15 UTC))
        );
        assert!(!RecoveryView::read(&paths, &r, Liveness::Alive).derived_failed);
        r.state = InstanceState::Stopped;
        assert!(!RecoveryView::read(&paths, &r, Liveness::NotAlive).derived_failed);
        r.state = InstanceState::Running;
        r.orderly_stop = Some(crate::store::OrderlyStop {
            at: "2026-12-30T09:00:15Z".to_owned(),
            reason: "stopped".to_owned(),
        });
        assert!(!RecoveryView::read(&paths, &r, Liveness::NotAlive).derived_failed);
        assert!(
            !home.path().join("state").exists()
                || std::fs::read_dir(home.path().join("state"))
                    .unwrap()
                    .next()
                    .is_none(),
            "reading writes nothing"
        );
    }
}
