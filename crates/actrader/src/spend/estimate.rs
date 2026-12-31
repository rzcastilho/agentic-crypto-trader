//! The pre-start spend estimate and the proposed daily cap (feature 012, data-model.md §6).
//!
//! Pure arithmetic over exact decimals: the worst-case cost of one cycle from the prices of the
//! tiers in use, the measured mean of the last full cycles when enough exist, the cycles a day the
//! interval gives, and the cap proposed from them.

use rust_decimal::Decimal;

use crate::agents::roles::ModelTier;
use crate::domain::interval::Interval;
use crate::gateway::usage::PriceTable;

use super::{HALT_PCT, WORST_CASE_INPUT_UNITS, WORST_CASE_INVOCATIONS, WORST_CASE_OUTPUT_UNITS};

/// How many of the latest full cycles the measured mean looks at.
pub const MEASURED_WINDOW: usize = 20;

/// Fewest eligible full cycles a measured mean needs; fewer fall back to the worst case.
pub const MEASURED_MIN: usize = 5;

/// The proposal is this many times the expected daily spend, unless the 30-day halt comes first.
const PROPOSAL_HEADROOM: Decimal = Decimal::from_parts(15, 0, 0, false, 1);

/// Days in the rolling window the halt amount spreads over.
const WINDOW_DAYS: u32 = 30;

/// The smallest cap the form accepts.
const SMALLEST_CAP: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// What the expected cost of a cycle is based on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// The mean of the latest full cycles of this Instance.
    Measured,
    /// Six invocations of the largest allowed request at the highest price.
    WorstCase,
}

impl Basis {
    /// The wording of the startup summary.
    pub fn label(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::WorstCase => "worst-case estimate",
        }
    }
}

/// One earlier full cycle: its cost and how many of its requests had no computable cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CycleSample {
    pub cost: Decimal,
    pub unknown: u64,
}

/// The estimate shown in the startup summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendEstimate {
    pub basis: Basis,
    pub full_cycle_cost: Decimal,
    pub cycles_per_day: Decimal,
    pub expected_daily: Decimal,
    /// The cap proposed when none is given.
    pub proposal: Decimal,
    /// 5 % of the allocation: spend above it in 30 days halts the Instance.
    pub halt_amount: Decimal,
    /// Expected 30-day spend is above the halt amount.
    pub exceeds_halt: bool,
}

/// The cost of one cycle at its worst: [`WORST_CASE_INVOCATIONS`] requests of the largest input
/// and output, at the highest priced input and output price over `tiers`. `None` when no tier in
/// `tiers` is priced.
pub fn worst_case_cycle_cost(prices: &PriceTable, tiers: &[ModelTier]) -> Option<Decimal> {
    let priced: Vec<(Decimal, Decimal)> = tiers
        .iter()
        .filter_map(|tier| prices.for_tier(*tier).both())
        .collect();
    let input = priced.iter().map(|(input, _)| *input).max()?;
    let output = priced.iter().map(|(_, output)| *output).max()?;
    let one = Decimal::from(WORST_CASE_INPUT_UNITS) * input
        + Decimal::from(WORST_CASE_OUTPUT_UNITS) * output;
    Some(Decimal::from(WORST_CASE_INVOCATIONS) * one / Decimal::from(1_000_000))
}

/// The mean cost of the eligible cycles among the last [`MEASURED_WINDOW`] of `samples` (oldest
/// first). A cycle with a request of unknown cost is not eligible. `None` with fewer than
/// [`MEASURED_MIN`] eligible cycles.
pub fn measured_cycle_cost(samples: &[CycleSample]) -> Option<Decimal> {
    let start = samples.len().saturating_sub(MEASURED_WINDOW);
    let eligible: Vec<Decimal> = samples[start..]
        .iter()
        .filter(|s| s.unknown == 0)
        .map(|s| s.cost)
        .collect();
    if eligible.len() < MEASURED_MIN {
        return None;
    }
    Some(eligible.iter().sum::<Decimal>() / Decimal::from(eligible.len()))
}

/// How many cycles a day `interval` gives: one per candle close.
pub fn cycles_per_day(interval: Interval) -> Decimal {
    Decimal::from(24 * 60 * 60) / Decimal::from(interval.duration().as_secs())
}

/// Round up to two fractional digits.
fn ceil2(value: Decimal) -> Decimal {
    (value * Decimal::from(100)).ceil() / Decimal::from(100)
}

/// The halt amount: [`HALT_PCT`] percent of `allocation`.
pub fn halt_amount(allocation: Decimal) -> Decimal {
    allocation * Decimal::from(HALT_PCT) / Decimal::from(100)
}

/// The cap proposed for an expected daily spend: one and a half times it, but never more than
/// what would reach the 30-day halt in 30 days of spending the cap every day; two fractional digits,
/// rounded up, and at least the smallest cap the form accepts.
pub fn proposal(expected_daily: Decimal, allocation: Decimal) -> Decimal {
    let headroom = ceil2(PROPOSAL_HEADROOM * expected_daily);
    let halt_share = ceil2(halt_amount(allocation) / Decimal::from(WINDOW_DAYS));
    headroom.min(halt_share).max(SMALLEST_CAP)
}

/// The estimate for an Instance on `interval` with `allocation`, from `prices` for the tiers in
/// use and the earlier full cycles `samples`. `None` when no tier in use is priced (Claude Code).
pub fn estimate(
    prices: &PriceTable,
    tiers: &[ModelTier],
    interval: Interval,
    allocation: Decimal,
    samples: &[CycleSample],
) -> Option<SpendEstimate> {
    let worst = worst_case_cycle_cost(prices, tiers)?;
    let (basis, full_cycle_cost) = match measured_cycle_cost(samples) {
        Some(mean) => (Basis::Measured, mean),
        None => (Basis::WorstCase, worst),
    };
    let cycles_per_day = cycles_per_day(interval);
    let expected_daily = full_cycle_cost * cycles_per_day;
    let halt_amount = halt_amount(allocation);
    Some(SpendEstimate {
        basis,
        full_cycle_cost,
        cycles_per_day,
        expected_daily,
        proposal: proposal(expected_daily, allocation),
        halt_amount,
        exceeds_halt: expected_daily * Decimal::from(WINDOW_DAYS) > halt_amount,
    })
}

/// The full cycles recorded in the trail at `path`, oldest first. A missing trail has none; an
/// entry that cannot be decoded, or one written before format 9, is skipped.
pub fn samples_from_trail(path: &std::path::Path) -> Vec<CycleSample> {
    use crate::audit::envelope::EntryKind;
    use crate::audit::formats::{decode_decision_v4, decode_envelope};
    use crate::audit::spend_entry::CycleMode;

    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    bytes
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| decode_envelope(line).ok())
        .filter(|envelope| envelope.kind == EntryKind::Decision)
        .filter_map(|envelope| decode_decision_v4(&envelope).ok())
        .filter_map(|record| record.ai_spend)
        .filter(|block| block.cycle_mode == CycleMode::Full)
        .filter_map(|block| {
            Some(CycleSample {
                cost: block.cycle_cost.parse().ok()?,
                unknown: block.cycle_unknown,
            })
        })
        .collect()
}

/// `value` as text with two fractional digits, rounded half away from zero, for the summary.
pub fn money(value: Decimal) -> String {
    let mut shown = value.round_dp(2);
    shown.rescale(2);
    shown.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::usage::TierPrice;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    fn prices() -> PriceTable {
        PriceTable {
            standard: TierPrice::new(dec("1"), dec("4")),
            advanced: TierPrice::new(dec("5"), dec("25")),
        }
    }

    fn sample(cost: &str, unknown: u64) -> CycleSample {
        CycleSample {
            cost: dec(cost),
            unknown,
        }
    }

    #[test]
    fn worst_case_uses_the_highest_input_and_output_price_over_the_tiers_in_use() {
        let both = [ModelTier::Standard, ModelTier::Advanced];
        assert_eq!(
            worst_case_cycle_cost(&prices(), &both),
            Some(dec("4.36608"))
        );
        let standard = [ModelTier::Standard];
        // 6 × (65,536 × 1 + 16,000 × 4) / 1e6
        assert_eq!(
            worst_case_cycle_cost(&prices(), &standard),
            Some(dec("0.777216"))
        );
    }

    #[test]
    fn worst_case_ignores_unpriced_tiers_and_is_none_when_none_is_priced() {
        let mut table = prices();
        table.advanced = TierPrice::default();
        let both = [ModelTier::Standard, ModelTier::Advanced];
        assert_eq!(worst_case_cycle_cost(&table, &both), Some(dec("0.777216")));
        assert_eq!(worst_case_cycle_cost(&PriceTable::default(), &both), None);
        assert_eq!(worst_case_cycle_cost(&prices(), &[]), None);
    }

    #[test]
    fn measured_needs_five_eligible_cycles_of_the_last_twenty() {
        let four: Vec<_> = (0..4).map(|_| sample("0.10", 0)).collect();
        assert_eq!(measured_cycle_cost(&four), None);
        let five: Vec<_> = (0..5).map(|_| sample("0.10", 0)).collect();
        assert_eq!(measured_cycle_cost(&five), Some(dec("0.10")));
        // A cycle with an unknown-cost request is not eligible.
        let mut mixed = five.clone();
        mixed[2] = sample("9", 1);
        assert_eq!(measured_cycle_cost(&mixed), None);
        mixed.push(sample("0.20", 0));
        assert_eq!(measured_cycle_cost(&mixed), Some(dec("0.12")));
    }

    #[test]
    fn measured_looks_only_at_the_last_twenty() {
        let mut samples: Vec<_> = (0..10).map(|_| sample("100", 0)).collect();
        samples.extend((0..20).map(|_| sample("0.10", 0)));
        assert_eq!(measured_cycle_cost(&samples), Some(dec("0.10")));
    }

    #[test]
    fn cycles_per_day_follow_the_interval() {
        assert_eq!(cycles_per_day(Interval::H1), Decimal::from(24));
        assert_eq!(cycles_per_day(Interval::H4), Decimal::from(6));
        assert_eq!(cycles_per_day(Interval::M5), Decimal::from(288));
        assert_eq!(cycles_per_day(Interval::D1), Decimal::from(1));
    }

    #[test]
    fn the_proposal_is_the_smaller_of_headroom_and_the_halt_share() {
        // 1.5 × 2.40 = 3.60; 5 % of 10,000 / 30 = 16.67
        assert_eq!(proposal(dec("2.40"), dec("10000")), dec("3.60"));
        // 5 % of 1,000 / 30 = 1.6667, rounded up
        assert_eq!(proposal(dec("2.40"), dec("1000")), dec("1.67"));
        // never below the smallest cap
        assert_eq!(proposal(Decimal::ZERO, dec("1000")), dec("0.01"));
    }

    #[test]
    fn the_estimate_on_a_large_allocation_has_no_warning() {
        let samples: Vec<_> = (0..5).map(|_| sample("0.10", 0)).collect();
        let tiers = [ModelTier::Standard];
        let e = estimate(&prices(), &tiers, Interval::H1, dec("10000"), &samples).unwrap();
        assert_eq!(e.basis, Basis::Measured);
        assert_eq!(e.expected_daily, dec("2.40"));
        assert_eq!(e.proposal, dec("3.60"));
        assert_eq!(e.halt_amount, dec("500"));
        assert!(!e.exceeds_halt);
    }

    #[test]
    fn the_estimate_on_a_small_allocation_warns() {
        let samples: Vec<_> = (0..5).map(|_| sample("0.10", 0)).collect();
        let tiers = [ModelTier::Standard];
        let e = estimate(&prices(), &tiers, Interval::H1, dec("1000"), &samples).unwrap();
        assert_eq!(e.proposal, dec("1.67"));
        assert_eq!(e.halt_amount, dec("50"));
        assert!(e.exceeds_halt, "72 over 30 days is above 50");
    }

    #[test]
    fn without_enough_measured_cycles_the_basis_is_the_worst_case() {
        let tiers = [ModelTier::Standard, ModelTier::Advanced];
        let e = estimate(&prices(), &tiers, Interval::H4, dec("10000"), &[]).unwrap();
        assert_eq!(e.basis, Basis::WorstCase);
        assert_eq!(e.full_cycle_cost, dec("4.36608"));
        assert_eq!(e.expected_daily, dec("26.19648"));
    }

    #[test]
    fn no_priced_tier_gives_no_estimate() {
        let tiers = [ModelTier::Standard];
        assert!(
            estimate(
                &PriceTable::default(),
                &tiers,
                Interval::H1,
                dec("1000"),
                &[]
            )
            .is_none()
        );
    }

    #[test]
    fn money_shows_two_fractional_digits() {
        assert_eq!(money(dec("2.4")), "2.40");
        assert_eq!(money(dec("1.6667")), "1.67");
        assert_eq!(money(dec("3")), "3.00");
    }
}
