//! Approval binding: the canonical action digest that ties an approval to one cycle and one action.
//!
//! Pure: the digest is a function of the action alone. An approval can be issued only against a
//! receipt that the record store hands out after a durable append, so persisting the evaluation
//! always comes first.

use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::input::{Action, Phase};
use super::{PolicyEvaluation, Verdict};

/// First line of the canonical action form. Changing the form needs a new prefix version.
const DIGEST_PREFIX: &str = "actrader-action";

/// Proof that the record holding an evaluation is durably stored. Only the record store builds
/// one, on a successful append; nothing else in the program may.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendReceipt {
    seq: u64,
}

impl AppendReceipt {
    /// For the record store's append path only.
    pub(crate) fn from_append(seq: u64) -> Self {
        Self { seq }
    }

    /// The sequence number of the entry that was stored.
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

fn decimal(value: Option<Decimal>) -> String {
    value.map_or_else(|| "-".to_owned(), |d| d.normalize().to_string())
}

/// The canonical text of an action: one line per field, decimals normalized, `-` for absent.
fn canonical(action: &Action) -> String {
    let method = action.method.map_or("-", |m| match m {
        super::input::OrderMethod::Limit => "limit",
        super::input::OrderMethod::Market => "market",
    });
    format!(
        "{DIGEST_PREFIX}\n{}\n{method}\n{}\n{}\n{}\n{}\n",
        action.action_type.as_str(),
        decimal(action.reference_price),
        decimal(action.stop_price),
        decimal(action.target_price),
        decimal(action.quantity),
    )
}

/// Hex SHA-256 of the canonical form of `action`.
pub fn action_digest(action: &Action) -> String {
    let digest = Sha256::digest(canonical(action).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// An approval is not for this action or this cycle.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("approval not bound to this action")]
pub struct NotBound;

/// Permission to act on one action in one cycle. Held in memory only and dropped at the next
/// candle close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    cycle_id: Uuid,
    action_digest: String,
    evaluation_id: String,
    phase: Phase,
}

impl Approval {
    /// The approval for an approved evaluation whose record is durably stored; `None` for a
    /// rejected one.
    ///
    /// Operator and kill-switch evaluations (phases `operator_action` and `kill_switch`) are
    /// bound the same way, under the control cycle id: one approval per order command, so every
    /// retried sale and every re-protection is evaluated afresh and gets its own (feature 010,
    /// research R3/R4).
    pub fn issue(eval: &PolicyEvaluation, _appended: &AppendReceipt) -> Option<Self> {
        (eval.verdict == Verdict::Approved).then(|| Self {
            cycle_id: eval.cycle_id,
            action_digest: eval.action_digest.clone(),
            evaluation_id: eval.evaluation_id.clone(),
            phase: eval.phase,
        })
    }

    /// An approval of `action` in `cycle_id`, for unit tests of code that only reads approvals.
    #[cfg(test)]
    pub(crate) fn for_test(cycle_id: Uuid, action: &Action) -> Self {
        Self {
            cycle_id,
            action_digest: action_digest(action),
            evaluation_id: format!("{cycle_id}:0"),
            phase: Phase::Initial,
        }
    }

    pub fn cycle_id(&self) -> Uuid {
        self.cycle_id
    }

    pub fn evaluation_id(&self) -> &str {
        &self.evaluation_id
    }

    /// The phase of the evaluation this approval was issued for.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn action_digest(&self) -> &str {
        &self.action_digest
    }

    /// Whether this approval covers `action` in the cycle `current_cycle`.
    pub fn accepts(&self, action: &Action, current_cycle: Uuid) -> Result<(), NotBound> {
        if self.cycle_id == current_cycle && self.action_digest == action_digest(action) {
            Ok(())
        } else {
            Err(NotBound)
        }
    }
}
