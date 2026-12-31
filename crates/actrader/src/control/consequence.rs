//! Consequence of a settings change: what it affects and when (feature 011).
//!
//! Pure: the desk gathers the figures, this module turns a loosening into the text the Operator
//! reads before confirming, with every amount in the quote currency (data-model.md §7). No I/O, no
//! clock, no provider import.

use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;

use crate::config::limits::{self, LimitKey};
use crate::domain::interval::Interval;

/// The Instance's figures a consequence is worked out from. Percent values are in percent (3 means
/// 3 %); money is in the quote currency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsequenceFigures {
    pub quote_asset: String,
    pub allocation: Decimal,
    /// Allocation less net realised losses, at most the allocation.
    pub capital: Decimal,
    /// Capital at the start of the current UTC day.
    pub capital_day_start: Decimal,
    pub peak_equity: Decimal,
    pub loss_today: Decimal,
    pub drawdown_now: Decimal,
    pub entries_today: u32,
    pub last_price: Option<Decimal>,
    pub avg_traded_value_per_interval: Option<Decimal>,
    pub interval: Interval,
    /// The limits in force that other limits are measured with (percent).
    pub risk_per_trade_pct: Decimal,
    pub position_value_cap_pct: Decimal,
    pub daily_loss_pct: Decimal,
    pub drawdown_pct: Decimal,
}

/// What a change costs, in words and figures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consequence {
    pub old_amount: Option<Decimal>,
    /// Quote currency, rounded down to cents.
    pub new_amount: Decimal,
    /// The exact text shown and recorded.
    pub text: String,
    /// The rule that still holds whatever the value is.
    pub floor_rule: String,
    /// Label → value of every figure the text was worked out from.
    pub figures_used: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

const UNAVAILABLE: &str = "current figure unavailable";

fn round(amount: Decimal) -> Decimal {
    amount
        .round_dp_with_strategy(2, RoundingStrategy::ToZero)
        .normalize()
}

fn pct_of(pct: Decimal, base: Decimal) -> Decimal {
    round(pct / Decimal::ONE_HUNDRED * base)
}

/// What `key` set to `value` means in the quote currency, and the sentence that says so.
struct Worked {
    amount: Decimal,
    /// "Each trade may lose up to {amount}" — the amount is put in by the caller.
    sentence: fn(&str) -> String,
    figures: Vec<(String, String)>,
    note: Option<String>,
}

fn money(amount: Decimal, quote: &str) -> String {
    format!("{} {quote}", amount.normalize())
}

fn work(key: LimitKey, value: Decimal, f: &ConsequenceFigures) -> Worked {
    let q = f.quote_asset.as_str();
    let capital = ("Instance capital".to_owned(), money(f.capital, q));
    let largest_order = pct_of(f.position_value_cap_pct, f.capital);
    match key {
        LimitKey::RiskPerTrade => Worked {
            amount: pct_of(value, f.capital),
            sentence: |a| format!("A single trade may lose up to {a}"),
            figures: vec![capital],
            note: None,
        },
        LimitKey::PositionValueCap | LimitKey::PairExposure => Worked {
            amount: pct_of(value, f.capital),
            sentence: |a| format!("The Instance may hold up to {a} in one position"),
            figures: vec![capital],
            note: None,
        },
        LimitKey::InstanceDailyLoss => Worked {
            amount: pct_of(value, f.capital_day_start),
            sentence: |a| format!("The Instance may lose up to {a} in a day before it halts"),
            figures: vec![(
                "Instance capital at start of UTC day".to_owned(),
                money(f.capital_day_start, q),
            )],
            note: None,
        },
        LimitKey::InstanceDrawdown => Worked {
            amount: pct_of(value, f.peak_equity),
            sentence: |a| format!("The Instance may fall up to {a} from its peak before it halts"),
            figures: vec![("Equity peak".to_owned(), money(f.peak_equity, q))],
            note: None,
        },
        LimitKey::MinRewardToRisk => {
            let risk = pct_of(f.risk_per_trade_pct, f.capital);
            Worked {
                amount: round(value * risk),
                sentence: |a| {
                    format!("A trade that risks the most is accepted with a reward of only {a}")
                },
                figures: vec![
                    capital,
                    ("Risk per trade in force".to_owned(), money(risk, q)),
                ],
                note: None,
            }
        }
        LimitKey::LiquidityFraction => match f.avg_traded_value_per_interval {
            Some(traded) => Worked {
                amount: pct_of(value, traded),
                sentence: |a| {
                    format!("One entry may be worth up to {a} per candle of traded value")
                },
                figures: vec![(
                    "Average traded value per candle".to_owned(),
                    money(round(traded), q),
                )],
                note: None,
            },
            None => Worked {
                amount: largest_order,
                sentence: |a| format!("One entry may be worth up to {a}"),
                figures: vec![capital],
                note: Some(format!(
                    "{UNAVAILABLE}: traded volume is not known, so the largest value the position cap permits is shown"
                )),
            },
        },
        LimitKey::EntriesPerDay => {
            let each = pct_of(f.risk_per_trade_pct, f.capital);
            let total = round(value * each);
            let daily = pct_of(f.daily_loss_pct, f.capital_day_start);
            Worked {
                amount: total,
                sentence: |a| format!("Entries in a day may risk up to {a} in all"),
                figures: vec![
                    capital,
                    ("Risk per trade in force".to_owned(), money(each, q)),
                ],
                note: Some(format!(
                    "the daily loss limit of {} still caps the day's loss",
                    money(daily, q)
                )),
            }
        }
        LimitKey::SpreadLimit => Worked {
            amount: pct_of(value, largest_order),
            sentence: |a| format!("On the largest order the spread may cost up to {a}"),
            figures: vec![("Largest order value".to_owned(), money(largest_order, q))],
            note: None,
        },
        LimitKey::PlacementWindow => Worked {
            amount: largest_order,
            sentence: |a| format!("The largest position, {a}, may stay unprotected"),
            figures: vec![("Largest position value".to_owned(), money(largest_order, q))],
            note: None,
        },
        LimitKey::ApprovalExpiry => Worked {
            amount: largest_order,
            sentence: |a| format!("An approval for an order of up to {a} stays open"),
            figures: vec![("Largest order value".to_owned(), money(largest_order, q))],
            note: None,
        },
        LimitKey::AccountDailyLoss | LimitKey::AccountDrawdown => Worked {
            amount: pct_of(value, f.capital_day_start),
            sentence: |a| format!("The account may lose up to {a}"),
            figures: vec![capital],
            note: None,
        },
    }
}

/// The time part of a window or expiry limit, in words.
fn duration_phrase(key: LimitKey, value: Decimal) -> Option<String> {
    match key {
        LimitKey::PlacementWindow => Some(format!("for {}", limits::format_limit(key, value))),
        LimitKey::ApprovalExpiry => Some(format!(
            "for {} or until the next candle close, whichever is first",
            limits::format_limit(key, value)
        )),
        _ => None,
    }
}

/// The rule that keeps holding whatever `key` is set to.
fn floor_rule(key: LimitKey, f: &ConsequenceFigures) -> String {
    let q = f.quote_asset.as_str();
    let daily = pct_of(f.daily_loss_pct, f.capital_day_start);
    let drawdown = pct_of(f.drawdown_pct, f.peak_equity);
    match key {
        LimitKey::InstanceDailyLoss => format!(
            "The drawdown limit still halts the Instance at {}, and stops can only be tightened.",
            money(drawdown, q)
        ),
        LimitKey::InstanceDrawdown => format!(
            "The daily loss limit still halts the Instance at {}, and stops can only be tightened.",
            money(daily, q)
        ),
        _ => format!(
            "The daily loss limit still halts the Instance at {}, the drawdown limit at {}, and stops can only be tightened.",
            money(daily, q),
            money(drawdown, q)
        ),
    }
}

/// Warnings for a limit that is tighter than what the Instance has already reached.
fn warnings(
    key: LimitKey,
    value: Decimal,
    new_amount: Decimal,
    f: &ConsequenceFigures,
) -> Vec<String> {
    let q = f.quote_asset.as_str();
    let mut out = Vec::new();
    match key {
        LimitKey::InstanceDailyLoss if f.loss_today >= new_amount => out.push(format!(
            "today's loss of {} is already beyond the new limit of {}; the Instance will halt at the next evaluation",
            money(round(f.loss_today), q),
            money(new_amount, q)
        )),
        LimitKey::InstanceDrawdown if f.drawdown_now >= new_amount => out.push(format!(
            "the drawdown of {} is already beyond the new limit of {}; the Instance will halt at the next evaluation",
            money(round(f.drawdown_now), q),
            money(new_amount, q)
        )),
        LimitKey::EntriesPerDay if Decimal::from(f.entries_today) >= value => out.push(format!(
            "{} entries were already made today, which is at or beyond the new limit of {}; no more entries will be made today",
            f.entries_today,
            value.normalize()
        )),
        _ => {}
    }
    out
}

/// The cost of starting with `key` at `value` rather than at its `default`, in one sentence for
/// the startup summary: worked out from the allocation as capital, with no market figures.
pub fn startup_phrase(
    key: LimitKey,
    default: Decimal,
    value: Decimal,
    figures: &ConsequenceFigures,
) -> String {
    let after = work(key, value, figures);
    let before = work(key, default, figures);
    let q = figures.quote_asset.as_str();
    let mut text = format!(
        "{} (default {})",
        (after.sentence)(&money(after.amount, q)),
        money(before.amount, q)
    );
    if let Some(phrase) = duration_phrase(key, value) {
        text.push(' ');
        text.push_str(&phrase);
    }
    text
}

/// What moving `key` from `old` to `new` means, in the quote currency.
pub fn consequence(
    key: LimitKey,
    old: Decimal,
    new: Decimal,
    figures: &ConsequenceFigures,
) -> Consequence {
    let before = work(key, old, figures);
    let after = work(key, new, figures);
    let q = figures.quote_asset.as_str();
    let (old_text, new_text) = (
        limits::format_limit(key, old),
        limits::format_limit(key, new),
    );
    let new_money = money(after.amount, q);
    let old_money = money(before.amount, q);
    let label = key.spec().label;
    let mut text = format!(
        "{label} from {old_text} to {new_text}. {} (previously {old_money})",
        (after.sentence)(&new_money)
    );
    if let Some(phrase) = duration_phrase(key, new) {
        text.push(' ');
        text.push_str(&phrase);
    }
    text.push('.');
    if let Some(note) = &after.note {
        text.push_str(&format!(" Note: {note}."));
    }
    let floor_rule = floor_rule(key, figures);
    text.push(' ');
    text.push_str(&floor_rule);
    text.push_str(" It takes effect at the next candle close.");

    let mut figures_used = after.figures;
    figures_used.push(("Quote currency".to_owned(), q.to_owned()));
    Consequence {
        old_amount: Some(before.amount),
        new_amount: after.amount,
        text,
        floor_rule,
        figures_used,
        warnings: warnings(key, new, after.amount, figures),
    }
}

/// The confirmation a raised daily AI spend cap needs (feature 012, FR-009): the old and new cap,
/// the most the Instance may then spend per day, and that amount as a share of the allocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapRaise {
    pub text: String,
    /// The most that can be spent on AI per day with the new cap.
    pub max_per_day: Decimal,
    /// `max_per_day` as a percentage of the allocation, two decimal places; `0` with no
    /// allocation.
    pub pct_of_allocation: Decimal,
    pub figures_used: Vec<(String, String)>,
}

/// Words and figures for raising the daily AI spend cap from `old` to `new` on `allocation`, in
/// `quote`. A change takes effect at the next promotion, after the pending cap rules of 011.
pub fn cap_raise(old: Decimal, new: Decimal, allocation: Decimal, quote: &str) -> CapRaise {
    let pct = if allocation > Decimal::ZERO {
        (new * Decimal::ONE_HUNDRED / allocation).round_dp(2)
    } else {
        Decimal::ZERO
    };
    let show = |value: Decimal| format!("{} {quote}", value.normalize());
    let text = format!(
        "Daily AI spend cap from {} to {}. The Instance may then spend up to {} per day on AI, \
         which is {} % of the allocation of {}. It takes effect at the next candle close, and a \
         cap that was already reached clears only then.",
        show(old),
        show(new),
        show(new),
        pct.normalize(),
        show(allocation),
    );
    CapRaise {
        text,
        max_per_day: new,
        pct_of_allocation: pct,
        figures_used: vec![
            ("Previous cap".to_owned(), show(old)),
            ("New cap".to_owned(), show(new)),
            ("Most spent per day".to_owned(), show(new)),
            (
                "Share of the allocation".to_owned(),
                format!("{} %", pct.normalize()),
            ),
            ("Allocation".to_owned(), show(allocation)),
        ],
    }
}

/// What the Operator reads before resuming after the 30-day AI spend halt (feature 012,
/// FR-016): the spend, the limit, the allocation, whether the spend is above or below the limit,
/// and when the halt can trip again.
pub fn resume_ai_spend_text(
    facts: &crate::control::validate::AiSpendHaltFacts,
    quote: &str,
) -> String {
    let show = |value: Decimal| format!("{} {quote}", value.normalize());
    let limit = facts.threshold_pct;
    let position = if facts.above {
        format!("above the {limit} % limit")
    } else {
        format!("at or below the {limit} % limit")
    };
    let retrip = if facts.above {
        format!(
            "Because it is still above the limit, the halt will not trip again at once: it can \
             trip again only after the spend has fallen to {limit} % or below and then passes \
             {limit} % again."
        )
    } else {
        format!("The halt trips again if the spend passes {limit} % of the allocation.")
    };
    format!(
        "Resume entries after the 30-day AI spend halt. AI spend over the last 30 days is {} \
         ({} % of the allocation of {}), {position}. {retrip} Entries are allowed again as soon \
         as you confirm.",
        show(facts.rolling_30d),
        facts.pct.round_dp(2).normalize(),
        show(facts.allocation),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cap_raise_states_old_new_the_most_per_day_and_its_share_of_the_allocation() {
        let raise = cap_raise(
            "3".parse().unwrap(),
            "5.50".parse().unwrap(),
            "1000".parse().unwrap(),
            "USDT",
        );
        assert_eq!(raise.max_per_day, "5.50".parse::<Decimal>().unwrap());
        assert_eq!(raise.pct_of_allocation, "0.55".parse::<Decimal>().unwrap());
        for part in [
            "from 3 USDT to 5.5 USDT",
            "up to 5.5 USDT per day",
            "0.55 % of the allocation of 1000 USDT",
        ] {
            assert!(raise.text.contains(part), "{part}: {}", raise.text);
        }
    }

    fn dec(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    fn figures() -> ConsequenceFigures {
        ConsequenceFigures {
            quote_asset: "USDT".to_owned(),
            allocation: dec("500"),
            capital: dec("500"),
            capital_day_start: dec("500"),
            peak_equity: dec("500"),
            loss_today: dec("0"),
            drawdown_now: dec("0"),
            entries_today: 0,
            last_price: Some(dec("100")),
            avg_traded_value_per_interval: Some(dec("20000")),
            interval: Interval::M15,
            risk_per_trade_pct: dec("1"),
            position_value_cap_pct: dec("100"),
            daily_loss_pct: dec("3"),
            drawdown_pct: dec("8"),
        }
    }

    fn amounts(key: LimitKey, old: &str, new: &str) -> (Decimal, Decimal) {
        let c = consequence(key, dec(old), dec(new), &figures());
        (c.old_amount.unwrap(), c.new_amount)
    }

    #[test]
    fn daily_loss_three_to_five_percent_of_500_is_fifteen_to_twenty_five() {
        let c = consequence(LimitKey::InstanceDailyLoss, dec("3"), dec("5"), &figures());
        assert_eq!(c.old_amount, Some(dec("15")));
        assert_eq!(c.new_amount, dec("25"));
        assert!(c.text.contains("25 USDT"), "{}", c.text);
        assert!(c.text.contains("15 USDT"), "{}", c.text);
        assert!(c.text.contains(&c.floor_rule));
    }

    #[test]
    fn risk_per_trade_is_a_share_of_capital() {
        assert_eq!(
            amounts(LimitKey::RiskPerTrade, "1", "2"),
            (dec("5"), dec("10"))
        );
    }

    #[test]
    fn position_cap_and_pair_exposure_are_a_share_of_capital() {
        assert_eq!(
            amounts(LimitKey::PositionValueCap, "50", "100"),
            (dec("250"), dec("500"))
        );
        assert_eq!(
            amounts(LimitKey::PairExposure, "50", "100"),
            (dec("250"), dec("500"))
        );
    }

    #[test]
    fn drawdown_is_a_share_of_the_equity_peak() {
        let mut f = figures();
        f.peak_equity = dec("600");
        let c = consequence(LimitKey::InstanceDrawdown, dec("8"), dec("10"), &f);
        assert_eq!((c.old_amount, c.new_amount), (Some(dec("48")), dec("60")));
    }

    #[test]
    fn reward_to_risk_is_the_ratio_times_the_money_risked_per_trade() {
        // 1 % of 500 is 5 USDT at risk; ratio 1.5 → 7.5, ratio 1 → 5
        assert_eq!(
            amounts(LimitKey::MinRewardToRisk, "1.5", "1"),
            (dec("7.5"), dec("5"))
        );
    }

    #[test]
    fn liquidity_is_a_share_of_the_average_traded_value() {
        assert_eq!(
            amounts(LimitKey::LiquidityFraction, "1", "5"),
            (dec("200"), dec("1000"))
        );
    }

    #[test]
    fn without_volume_the_largest_permitted_value_is_shown_and_said_unavailable() {
        let mut f = figures();
        f.avg_traded_value_per_interval = None;
        f.last_price = None;
        let c = consequence(LimitKey::LiquidityFraction, dec("1"), dec("5"), &f);
        assert_eq!(c.new_amount, dec("500"));
        assert!(c.text.contains("current figure unavailable"), "{}", c.text);
    }

    #[test]
    fn entries_per_day_is_the_count_times_the_risk_per_trade_and_names_the_daily_cap() {
        let c = consequence(LimitKey::EntriesPerDay, dec("4"), dec("8"), &figures());
        assert_eq!((c.old_amount, c.new_amount), (Some(dec("20")), dec("40")));
        assert!(c.text.contains("daily loss limit of 15 USDT"), "{}", c.text);
    }

    #[test]
    fn spread_is_a_share_of_the_largest_order() {
        assert_eq!(
            amounts(LimitKey::SpreadLimit, "0.1", "0.5"),
            (dec("0.5"), dec("2.5"))
        );
    }

    #[test]
    fn placement_window_and_approval_expiry_name_the_largest_value_and_the_time() {
        let c = consequence(LimitKey::PlacementWindow, dec("60"), dec("120"), &figures());
        assert_eq!(c.new_amount, dec("500"));
        assert!(c.text.contains("for 120s"), "{}", c.text);
        let c = consequence(LimitKey::ApprovalExpiry, dec("5"), dec("10"), &figures());
        assert!(
            c.text.contains("500 USDT") && c.text.contains("10m"),
            "{}",
            c.text
        );
        assert!(c.text.contains("next candle close"), "{}", c.text);
    }

    #[test]
    fn amounts_round_down_to_cents() {
        let mut f = figures();
        f.capital = dec("333.33");
        let c = consequence(LimitKey::RiskPerTrade, dec("1"), dec("1.5"), &f);
        // 1.5 % of 333.33 is 4.99995
        assert_eq!(c.new_amount, dec("4.99"));
    }

    #[test]
    fn a_figure_used_is_listed_for_every_amount() {
        let c = consequence(LimitKey::InstanceDailyLoss, dec("3"), dec("5"), &figures());
        assert!(
            c.figures_used
                .iter()
                .any(|(l, v)| l == "Instance capital at start of UTC day" && v == "500 USDT")
        );
    }

    #[test]
    fn a_tightening_warns_when_the_instance_is_already_beyond_the_new_limit() {
        let mut f = figures();
        f.loss_today = dec("14");
        let c = consequence(LimitKey::InstanceDailyLoss, dec("3"), dec("2"), &f);
        assert_eq!(c.new_amount, dec("10"));
        assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
        assert!(c.warnings[0].contains("14 USDT") && c.warnings[0].contains("10 USDT"));

        f.drawdown_now = dec("45");
        let c = consequence(LimitKey::InstanceDrawdown, dec("10"), dec("8"), &f);
        assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);

        f.entries_today = 3;
        let c = consequence(LimitKey::EntriesPerDay, dec("4"), dec("3"), &f);
        assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);

        let quiet = consequence(LimitKey::InstanceDailyLoss, dec("3"), dec("2"), &figures());
        assert!(quiet.warnings.is_empty());
    }
}
