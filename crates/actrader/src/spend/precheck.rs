//! The pre-check that lets a quiet market cost less (data-model.md §10, FR-019).
//!
//! Pure: it reads the closed candles as the agents are shown them, a summary of the previous cycle
//! and a few flags, and returns a verdict. No AI call, no exchange type and no clock.

use std::collections::BTreeSet;

use rust_decimal::Decimal;
use serde_json::Value;

use crate::agents::roles::NewsStatus;
use crate::audit::spend_entry::{PrecheckNews, PrecheckRecord, PrecheckVerdict};

/// Closed candles the average range and volume are taken over, not counting the current one.
pub const PRIOR_CANDLES: usize = 14;

/// The price moved less than this share of the average candle range to count as quiet.
const PRICE_QUIET_SHARE: Decimal = Decimal::from_parts(5, 0, 0, false, 1);

/// The volume, as a multiple of its average, stays within these bounds to count as quiet.
const VOLUME_LOW: Decimal = Decimal::from_parts(5, 0, 0, false, 1);
const VOLUME_HIGH: Decimal = Decimal::TWO;

/// A cycle may be reduced only when fewer than this many in a row were (the seventh is full).
pub const MAX_CONSECUTIVE_REDUCED: u8 = 6;

/// The parts of a closed candle the pre-check uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    pub volume: Decimal,
}

impl Bar {
    /// A candle as the agents are shown it; `None` when a figure is missing or not a number.
    pub fn from_json(candle: &Value) -> Option<Self> {
        let field = |name: &str| candle.get(name)?.as_str()?.parse::<Decimal>().ok();
        Some(Self {
            high: field("high")?,
            low: field("low")?,
            close: field("close")?,
            volume: field("volume")?,
        })
    }
}

/// The bars of `candles` (oldest first); a candle that cannot be read starts the series over after
/// it, so a gap is never bridged.
pub fn bars(candles: &[Value]) -> Vec<Bar> {
    let mut out = Vec::with_capacity(candles.len());
    for candle in candles {
        match Bar::from_json(candle) {
            Some(bar) => out.push(bar),
            None => out.clear(),
        }
    }
    out
}

/// What the pre-check remembers of the cycle before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousCycle {
    /// Its record id.
    pub cycle: String,
    /// The close it evaluated.
    pub evaluated_close: Decimal,
    /// It ended with no action, and not because of a spend cap.
    pub quiet: bool,
    /// What the news showed, as one key per item.
    pub news: BTreeSet<String>,
}

/// Everything the pre-check reads.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    /// The closed candles, oldest first, the one just closed last.
    pub bars: &'a [Bar],
    pub previous: Option<&'a PreviousCycle>,
    pub news: NewsStatus,
    /// One key per news item the cycle is shown.
    pub news_keys: &'a BTreeSet<String>,
    pub position_open: bool,
    pub pending_order: bool,
    /// The Instance is running normally: not halted, not killed.
    pub running_normally: bool,
    /// The first cycle after a start, a resume or a restart.
    pub first_after_start: bool,
    /// Reduced cycles in a row so far.
    pub consecutive_reduced: u8,
}

/// The pre-check's findings (data-model.md §10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckResult {
    /// Absolute change of the close against the previous cycle's evaluated close.
    pub price_move: Decimal,
    /// Mean high-low range of the 14 candles before the current one; `None` when fewer exist.
    pub avg_range_14: Option<Decimal>,
    pub price_quiet: bool,
    pub volume_ratio: Option<Decimal>,
    pub volume_quiet: bool,
    pub news: PrecheckNews,
    pub state_quiet: bool,
    pub first_after_start: bool,
    pub consecutive_reduced: u8,
    /// The previous cycle the move was measured against; empty when there is none.
    pub compared_cycle: String,
    pub verdict: PrecheckVerdict,
}

impl PrecheckResult {
    /// Whether the cycle may run reduced.
    pub fn reduces(&self) -> bool {
        self.verdict == PrecheckVerdict::Reduce
    }

    /// The stored form.
    pub fn into_record(self) -> PrecheckRecord {
        PrecheckRecord {
            price_move: self.price_move.normalize().to_string(),
            avg_range_14: self.avg_range_14.map(|d| d.normalize().to_string()),
            price_quiet: self.price_quiet,
            volume_ratio: self
                .volume_ratio
                .map(|d| d.round_dp(4).normalize().to_string()),
            volume_quiet: self.volume_quiet,
            news: self.news,
            state_quiet: self.state_quiet,
            first_after_start: self.first_after_start,
            consecutive_reduced: self.consecutive_reduced,
            compared_cycle: self.compared_cycle,
            verdict: self.verdict,
        }
    }
}

/// Decide whether the cycle may run reduced: only when every signal is quiet (FR-019).
pub fn evaluate(inputs: &Inputs<'_>) -> PrecheckResult {
    let (current, prior) = match inputs.bars.split_last() {
        Some((current, rest)) if rest.len() >= PRIOR_CANDLES => {
            (Some(*current), &rest[rest.len() - PRIOR_CANDLES..])
        }
        _ => (None, &[][..]),
    };
    let count = Decimal::from(PRIOR_CANDLES);
    let avg_range_14 =
        current.map(|_| prior.iter().map(|b| b.high - b.low).sum::<Decimal>() / count);
    let avg_volume = current.map(|_| prior.iter().map(|b| b.volume).sum::<Decimal>() / count);
    let price_move = match (current, inputs.previous) {
        (Some(bar), Some(previous)) => (bar.close - previous.evaluated_close).abs(),
        _ => Decimal::ZERO,
    };
    let price_quiet = avg_range_14.is_some_and(|avg| price_move < PRICE_QUIET_SHARE * avg);
    let volume_ratio = match (current, avg_volume) {
        (Some(bar), Some(avg)) if avg > Decimal::ZERO => Some(bar.volume / avg),
        _ => None,
    };
    let volume_quiet = volume_ratio.is_some_and(|r| (VOLUME_LOW..=VOLUME_HIGH).contains(&r));
    let news = match inputs.news {
        NewsStatus::Unavailable => PrecheckNews::FetchFailed,
        _ => {
            let seen = inputs.previous.map(|p| &p.news);
            if inputs
                .news_keys
                .iter()
                .any(|key| !seen.is_some_and(|seen| seen.contains(key)))
            {
                PrecheckNews::NewItem
            } else {
                PrecheckNews::Quiet
            }
        }
    };
    let previous_quiet = inputs.previous.is_some_and(|p| p.quiet);
    let state_quiet =
        !inputs.position_open && !inputs.pending_order && previous_quiet && inputs.running_normally;

    let mut reasons: Vec<&str> = Vec::new();
    if avg_range_14.is_none() {
        reasons.push("insufficient_history");
    }
    if avg_range_14.is_some() && !price_quiet {
        reasons.push("price_move");
    }
    if avg_range_14.is_some() && !volume_quiet {
        reasons.push("volume");
    }
    match news {
        PrecheckNews::NewItem => reasons.push("news_new_item"),
        PrecheckNews::FetchFailed => reasons.push("news_fetch_failed"),
        PrecheckNews::Quiet | PrecheckNews::Disabled => {}
    }
    if inputs.position_open {
        reasons.push("position_open");
    }
    if inputs.pending_order {
        reasons.push("pending_order");
    }
    if !previous_quiet {
        reasons.push("previous_cycle_not_quiet");
    }
    if !inputs.running_normally {
        reasons.push("not_running_normally");
    }
    if inputs.first_after_start {
        reasons.push("first_after_start");
    }
    if inputs.consecutive_reduced >= MAX_CONSECUTIVE_REDUCED {
        reasons.push("consecutive_reduced_limit");
    }
    let verdict = if reasons.is_empty() {
        PrecheckVerdict::Reduce
    } else {
        PrecheckVerdict::Full {
            reasons: reasons.into_iter().map(str::to_owned).collect(),
        }
    };
    PrecheckResult {
        price_move,
        avg_range_14,
        price_quiet,
        volume_ratio,
        volume_quiet,
        news,
        state_quiet,
        first_after_start: inputs.first_after_start,
        consecutive_reduced: inputs.consecutive_reduced,
        compared_cycle: inputs.previous.map(|p| p.cycle.clone()).unwrap_or_default(),
        verdict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Fifteen flat candles of range 2 and volume 10, the last closing at `close`/`volume`.
    fn series(close: &str, volume: &str) -> Vec<Bar> {
        let mut bars: Vec<Bar> = (0..15)
            .map(|_| Bar {
                high: dec("101"),
                low: dec("99"),
                close: dec("100"),
                volume: dec("10"),
            })
            .collect();
        let last = bars.last_mut().unwrap();
        last.close = dec(close);
        last.volume = dec(volume);
        bars
    }

    fn previous() -> PreviousCycle {
        PreviousCycle {
            cycle: "c1".to_owned(),
            evaluated_close: dec("100"),
            quiet: true,
            news: BTreeSet::new(),
        }
    }

    fn run(bars: &[Bar], tweak: impl FnOnce(&mut Inputs<'_>)) -> PrecheckResult {
        let previous = previous();
        let keys = BTreeSet::new();
        let mut inputs = Inputs {
            bars,
            previous: Some(&previous),
            news: NewsStatus::Empty,
            news_keys: &keys,
            position_open: false,
            pending_order: false,
            running_normally: true,
            first_after_start: false,
            consecutive_reduced: 0,
        };
        tweak(&mut inputs);
        evaluate(&inputs)
    }

    #[test]
    fn everything_quiet_reduces() {
        let result = run(&series("100.5", "10"), |_| {});
        assert!(result.reduces(), "{result:?}");
        assert_eq!(result.avg_range_14, Some(dec("2")));
        assert_eq!(result.compared_cycle, "c1");
    }

    #[test]
    fn a_price_move_of_half_the_average_range_is_not_quiet() {
        assert!(run(&series("100.99", "10"), |_| {}).reduces());
        assert!(!run(&series("101", "10"), |_| {}).reduces());
    }

    #[test]
    fn the_volume_bounds_are_inclusive() {
        assert!(run(&series("100", "5"), |_| {}).reduces());
        assert!(run(&series("100", "20"), |_| {}).reduces());
        assert!(!run(&series("100", "4.99"), |_| {}).reduces());
        assert!(!run(&series("100", "20.01"), |_| {}).reduces());
    }

    #[test]
    fn fewer_than_fourteen_prior_candles_is_never_reduced() {
        let bars = series("100", "10");
        let result = run(&bars[1..], |_| {});
        assert_eq!(result.avg_range_14, None);
        assert!(!result.reduces());
    }

    #[test]
    fn the_seventh_in_a_row_is_full() {
        assert!(run(&series("100", "10"), |i| i.consecutive_reduced = 5).reduces());
        assert!(!run(&series("100", "10"), |i| i.consecutive_reduced = 6).reduces());
    }

    #[test]
    fn each_other_signal_alone_forces_a_full_cycle() {
        let bars = series("100", "10");
        assert!(!run(&bars, |i| i.position_open = true).reduces());
        assert!(!run(&bars, |i| i.pending_order = true).reduces());
        assert!(!run(&bars, |i| i.first_after_start = true).reduces());
        assert!(!run(&bars, |i| i.running_normally = false).reduces());
        assert!(!run(&bars, |i| i.news = NewsStatus::Unavailable).reduces());
        assert!(!run(&bars, |i| i.previous = None).reduces());
        let keys: BTreeSet<String> = ["a".to_owned()].into();
        let previous = previous();
        let new_item = evaluate(&Inputs {
            bars: &bars,
            previous: Some(&previous),
            news: NewsStatus::Available,
            news_keys: &keys,
            position_open: false,
            pending_order: false,
            running_normally: true,
            first_after_start: false,
            consecutive_reduced: 0,
        });
        assert_eq!(new_item.news, PrecheckNews::NewItem);
        assert!(!new_item.reduces());
    }
}
