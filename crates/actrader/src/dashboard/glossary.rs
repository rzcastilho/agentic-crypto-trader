//! Plain-language help for the terms the two pages use (research D15, FR-019). Keyed by stable
//! term ids; the limit and halt-rule entries use the configuration names of `LimitKey`.

/// `(term id, one-to-two-sentence help)`.
pub const TERMS: &[(&str, &str)] = &[
    (
        "stop",
        "The price at which a position is closed automatically to cap the loss. It is set when the position opens.",
    ),
    (
        "target",
        "The price at which a position is closed automatically to take the profit. It is set when the position opens.",
    ),
    (
        "slippage",
        "The difference between the price expected for an order and the price it actually fills at. Paper trading simulates it.",
    ),
    (
        "drawdown",
        "How far the value of the Instance has fallen from its highest point so far, as a share of that point.",
    ),
    (
        "reward-to-risk",
        "How much profit the target would bring for each unit of loss the stop would cost. 2 means the target is twice as far as the stop.",
    ),
    (
        "position",
        "The amount of the asset the Instance currently holds after an entry, until an exit closes it.",
    ),
    (
        "entry",
        "An order that opens a position: the Instance buys the asset.",
    ),
    (
        "exit",
        "An order that closes a position: the stop, the target, or a decision to leave early.",
    ),
    (
        "paper-trading",
        "Trading with simulated money against real market prices. No real order is sent and no real money is at risk.",
    ),
    (
        "closeness",
        "How near the current price is to the stop or the target, as a distance and as a share of the entry price.",
    ),
    (
        "risk_per_trade",
        "The most a single trade may lose if its stop is hit, as a share of the allocation.",
    ),
    (
        "position_value_cap",
        "The largest value a single position may have, as a share of the allocation.",
    ),
    (
        "min_reward_to_risk",
        "The smallest reward-to-risk ratio an entry must offer to be allowed.",
    ),
    (
        "liquidity_fraction",
        "The largest share of recent market volume a single order may take, so the order does not move the price.",
    ),
    (
        "pair_exposure",
        "The most of the allocation that may be held in this pair at one time.",
    ),
    (
        "placement_window",
        "How soon after the candle closes an entry order may still be placed.",
    ),
    (
        "entries_per_day",
        "The most entries the Instance may open in one day (universal time).",
    ),
    (
        "instance_daily_loss",
        "The most this Instance may lose in one day. When it is reached, new entries halt until the daily reset; exits keep working.",
    ),
    (
        "instance_drawdown",
        "The largest fall from its highest value this Instance may suffer. When it is reached, new entries halt until the Operator resumes; exits keep working.",
    ),
    (
        "account_daily_loss",
        "The most all Instances on the account together may lose in one day.",
    ),
    (
        "account_drawdown",
        "The largest fall from its highest value the whole account may suffer.",
    ),
    (
        "spread_limit",
        "The widest gap between the best buy and sell price at which an entry is still allowed.",
    ),
    (
        "loss_cooldown",
        "A pause on new entries after repeated losses. Exits keep working while it lasts.",
    ),
    (
        "approval_expiry",
        "How long an approved entry stays valid before it is dropped because the market has moved on.",
    ),
    (
        "autonomy_threshold",
        "The largest order value the Instance may place without asking you. A larger entry waits for your approval; raising the threshold asks you to confirm.",
    ),
    (
        "order_value",
        "What an entry would cost before fees: its quantity times its reference price, in the quote currency.",
    ),
    (
        "approval_request",
        "An entry that passed the Policy Engine but is above your autonomy threshold, so it waits for you. Nothing is placed until you approve it.",
    ),
    (
        "reduced_quantity",
        "Approving a smaller quantity than proposed. Only the quantity changes; the price, stop, and target stay as proposed.",
    ),
    (
        "expired",
        "A request nobody decided in time. It ends at the next candle close or after 30 minutes, whichever comes first, and nothing is placed.",
    ),
    (
        "kill-switch",
        "A control that stops all trading on this Instance at once. Pending entries are cancelled and no new cycle runs; you choose whether an open position is kept or sold.",
    ),
    (
        "killed",
        "The Instance is stopped by you and stays quiet: nothing is entered and no cycle runs until you resume it. A kept position still has its stop and target.",
    ),
    (
        "keep-positions",
        "Kill the Instance but leave an open position as it is, with its stop and target at full size. You decide later what to do with it.",
    ),
    (
        "flatten",
        "Sell the whole open position at the market price now. It ends when the sale is confirmed; until then the position is not yet sold.",
    ),
    (
        "dust",
        "A small amount left over that is below the exchange's minimum order size, so it cannot be sold. It is reported and left alone.",
    ),
    (
        "peak",
        "The highest value the Instance has reached so far. A drawdown is measured from it, so resuming after a drawdown halt asks whether to reset it.",
    ),
    (
        "resume-condition",
        "What has to happen before a halted or killed Instance may trade again, such as the daily reset or your explicit resume.",
    ),
    (
        "operator-initiated",
        "Marks a record that came from your own control on the position or a cycle, not from the agents' decision. Kill switch marks a kill.",
    ),
    (
        "strategy-profile",
        "The named way the Strategist approaches a trade: trend following, mean reversion, breakout, or discretionary, where it picks one of those itself. The risk limits apply the same under every profile.",
    ),
    (
        "model-tier",
        "How capable, and how costly, the AI model for one agent role is: fast, balanced, or advanced. A different tier changes what each cycle costs, not what the Policy Engine allows.",
    ),
    (
        "configuration-profile",
        "A saved set of the fifteen settings you can start another Instance with. Saving it does not change the Instance you are looking at.",
    ),
    (
        "pending-change",
        "A change you confirmed that has not taken effect yet. It starts at the next candle close, or when the next cycle begins, whichever comes first.",
    ),
    (
        "loosening",
        "A change that lets the Instance risk more than before, such as a higher loss limit. You are asked to confirm it, and the confirmation states what it can cost in the quote currency.",
    ),
];

/// The help text of `term`, if it has one.
pub fn lookup(term: &str) -> Option<&'static str> {
    TERMS
        .iter()
        .find(|(id, _)| *id == term)
        .map(|(_, text)| *text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::limits::LimitKey;
    use crate::policy::risk_state::HaltRule;

    const REQUIRED: [&str; 10] = [
        "stop",
        "target",
        "slippage",
        "drawdown",
        "reward-to-risk",
        "position",
        "entry",
        "exit",
        "paper-trading",
        "closeness",
    ];

    fn sentences(text: &str) -> usize {
        text.split(['.', '!', '?'])
            .filter(|s| !s.trim().is_empty())
            .count()
    }

    #[test]
    fn every_required_term_limit_and_halt_rule_has_a_short_entry() {
        let mut wanted: Vec<&str> = REQUIRED.to_vec();
        wanted.extend(LimitKey::ALL.into_iter().map(LimitKey::key));
        for rule in [HaltRule::InstanceDailyLoss, HaltRule::InstanceDrawdown] {
            wanted.push(match rule {
                HaltRule::InstanceDailyLoss => "instance_daily_loss",
                HaltRule::InstanceDrawdown => "instance_drawdown",
                HaltRule::AiSpendDailyCap => "ai_spend_daily_cap",
                HaltRule::AiSpend30Day => "ai_spend_30_day",
                HaltRule::Unreconciled { .. } => "unreconciled",
            });
        }
        for term in wanted {
            let text = lookup(term).unwrap_or_else(|| panic!("no help text for {term}"));
            assert!(
                (1..=2).contains(&sentences(text)),
                "{term}: {} sentences",
                sentences(text)
            );
        }
    }

    #[test]
    fn the_approval_terms_have_a_short_entry() {
        for term in [
            "autonomy_threshold",
            "order_value",
            "approval_request",
            "reduced_quantity",
            "expired",
        ] {
            let text = lookup(term).unwrap_or_else(|| panic!("no help text for {term}"));
            assert!((1..=2).contains(&sentences(text)), "{term}");
        }
    }

    #[test]
    fn the_operator_control_terms_have_a_short_entry() {
        // "drawdown" predates feature 010; the rest are its new terms.
        for term in [
            "kill-switch",
            "killed",
            "keep-positions",
            "flatten",
            "dust",
            "peak",
            "drawdown",
            "resume-condition",
            "operator-initiated",
        ] {
            let text = lookup(term).unwrap_or_else(|| panic!("no help text for {term}"));
            assert!(
                (1..=2).contains(&sentences(text)),
                "{term}: {} sentences",
                sentences(text)
            );
        }
    }

    #[test]
    fn the_settings_and_profile_terms_have_a_short_entry() {
        for term in [
            "strategy-profile",
            "model-tier",
            "configuration-profile",
            "pending-change",
            "loosening",
        ] {
            let text = lookup(term).unwrap_or_else(|| panic!("no help text for {term}"));
            assert!(
                (1..=2).contains(&sentences(text)),
                "{term}: {} sentences",
                sentences(text)
            );
        }
    }

    #[test]
    fn unknown_terms_have_no_entry_and_ids_are_unique() {
        assert_eq!(lookup("no-such-term"), None);
        let mut ids: Vec<_> = TERMS.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(before, ids.len());
    }
}
