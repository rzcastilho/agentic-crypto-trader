//! Superseded and abandoned-by-fresh-start markers (research R14).
//!
//! A fresh start creates a new Instance as any start does, then marks the earlier one of the same
//! key as replaced: `recovery/superseded` (and `recovery/abandoned_by_fresh_start` for a position
//! it left open) on its trail, `Record.superseded_by` on its record. Nothing of the earlier
//! Instance is rewritten or deleted; its simulated position realises no P&L and is not counted in
//! the new Instance's figures, which start from a new simulated account.

use std::sync::Arc;

use rust_decimal::Decimal;
use uuid::Uuid;

use crate::audit::operator_action::{RecoveryAction, RecoveryActionEntry};
use crate::audit::paper_account_file;
use crate::audit::record::{AbandonedByFreshStart, RecoveryEntry, RecoveryEvent, Superseded};
use crate::audit::trail::TrailWriter;
use crate::clock::Clock;
use crate::control::request::Origin;
use crate::error::AppError;
use crate::ids::{IdGenerator, InstanceId};
use crate::paths::Paths;
use crate::store::{Record, mark_superseded};

/// What a fresh start left behind of the earlier Instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftBehind {
    pub prior: InstanceId,
    /// The simulated position it left open, if any.
    pub abandoned: Option<AbandonedByFreshStart>,
    /// The base asset of its pair, for the output line.
    pub base: String,
}

impl LeftBehind {
    /// The line the start prints (contracts/cli.md "Fresh start").
    pub fn line(&self) -> String {
        match &self.abandoned {
            Some(position) => format!(
                "Earlier Instance {} superseded; open simulated position {} {} left behind \
                 (abandoned by fresh start, not closed, not counted).",
                self.prior,
                position.quantity.normalize(),
                self.base
            ),
            None => format!(
                "Earlier Instance {} superseded; its records stay readable.",
                self.prior
            ),
        }
    }
}

/// The position the Instance left open, from its paper account (the sidecar, or the trail when
/// the sidecar is missing).
fn open_position(paths: &Paths, prior: &Record) -> Option<AbandonedByFreshStart> {
    let account = paper_account_file::load_or_rebuild(
        &paths.records_dir(&prior.id),
        &paths.trail_file(&prior.id),
    )
    .ok()
    .flatten()?;
    let position = account.position?;
    if position.get("status").and_then(|v| v.as_str()) != Some("open") {
        return None;
    }
    let decimal = |key: &str| -> Option<Decimal> { position.get(key)?.as_str()?.parse().ok() };
    let quantity = decimal("quantity").filter(|q| !q.is_zero())?;
    Some(AbandonedByFreshStart {
        position_id: position
            .get("position_id")?
            .as_str()?
            .parse::<Uuid>()
            .ok()?,
        quantity,
        avg_entry: decimal("average_entry")?,
        last_price_display: "not available".to_owned(),
    })
}

/// Mark `prior` superseded by `by`. The caller holds the lifecycle lock of `prior`. Writes, in
/// this order, to the prior trail: the `start_fresh` Operator Action, `recovery/superseded` and
/// (with a position open) `recovery/abandoned_by_fresh_start`; then sets `superseded_by` on its
/// record. A prior trail that cannot be written leaves the prior un-superseded and the start
/// refused, so a later start never finds a half-marked Instance.
pub fn supersede(
    paths: &Paths,
    clock: &Arc<dyn Clock>,
    ids: &dyn IdGenerator,
    prior: &Record,
    by: InstanceId,
    base: &str,
) -> Result<LeftBehind, AppError> {
    let abandoned = open_position(paths, prior);
    let mut trail = TrailWriter::open_with_ids(
        &paths.trail_file(&prior.id),
        &paths.checkpoint_file(&prior.id),
        Arc::clone(clock),
        ids,
        Some(prior.id),
    )
    .map_err(|e| e.into_app_error())?;
    let now = clock.now();
    let action = RecoveryActionEntry::new(
        ids.next_id(),
        prior.id,
        *ids.next_id().as_uuid(),
        Origin::CommandLine,
        RecoveryAction::StartFresh {
            prior_instance: Some(prior.id),
        },
        now,
    );
    trail
        .append_recovery_action(&action)
        .map_err(|e| e.into_app_error())?;
    let mut events = vec![RecoveryEvent::Superseded(Superseded { by })];
    if let Some(position) = &abandoned {
        events.push(RecoveryEvent::AbandonedByFreshStart(position.clone()));
    }
    for event in events {
        let entry = RecoveryEntry::new(ids.next_id(), prior.id, now, event);
        trail
            .append_recovery(&entry)
            .map_err(|e| e.into_app_error())?;
    }
    mark_superseded(paths, &prior.id, by)?;
    Ok(LeftBehind {
        prior: prior.id,
        abandoned,
        base: base.to_owned(),
    })
}

/// Append the recovery Operator Action `action` to `trail`, under the Instance `instance`.
pub fn record_action(
    trail: &mut TrailWriter,
    ids: &dyn IdGenerator,
    now: time::OffsetDateTime,
    instance: InstanceId,
    action: RecoveryAction,
) -> Result<(), AppError> {
    let entry = RecoveryActionEntry::new(
        ids.next_id(),
        instance,
        *ids.next_id().as_uuid(),
        Origin::CommandLine,
        action,
        now,
    );
    trail
        .append_recovery_action(&entry)
        .map(|_| ())
        .map_err(|e| e.into_app_error())
}
