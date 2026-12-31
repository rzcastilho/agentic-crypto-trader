//! Append-only audit trail (feature 003): hash-chained decision records, checkpoint,
//! verification, operational log and raw market-data store.

pub mod ai_availability_file;
pub mod approval_entry;
pub mod checkpoint;
pub mod cycle;
pub mod envelope;
pub mod execution_entry;
pub mod formats;
pub mod latest;
pub mod market_store;
pub mod operator_action;
pub mod oplog;
pub mod paper_account_file;
pub mod perms;
pub mod policy_inputs;
pub mod quarantine;
pub mod record;
pub mod records;
pub mod retention;
pub mod risk_state_file;
pub mod spend_entry;
pub mod summary;
pub mod trades;
pub mod trail;
pub mod verify;
pub mod warnings;

/// Newest version of the stored record format; new decisions are written with it into the
/// envelope (`Envelope.v`). Version 1 entries stay readable and verifiable.
pub const RECORD_FORMAT_VERSION: u32 = 10;

/// The first record format (feature 003): decision records without agents.
pub const RECORD_FORMAT_V1: u32 = 1;

use std::path::Path;
use std::sync::Arc;

use crate::clock::Clock;
use crate::error::AppError;
use crate::ids::InstanceId;
use crate::paths::Paths;

/// Create the Instance's record store (data-model.md §1): `records/<id>/` (0700) holding an empty
/// trail (0600, writer lock taken), `oplog.jsonl` (0600) and `market/` (0700), plus the checkpoint
/// of an empty trail beside the lifecycle record. Run before the Starting record is written; on
/// failure the half-created directory is removed and nothing is left behind (FR-010, FR-023).
pub fn create_record_store(
    paths: &Paths,
    id: &InstanceId,
    clock: Arc<dyn Clock>,
) -> Result<trail::TrailWriter, AppError> {
    let dir = paths.records_dir(id);
    let built = build_store(paths, id, &dir, clock);
    if built.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(paths.checkpoint_file(id));
    }
    built
}

fn build_store(
    paths: &Paths,
    id: &InstanceId,
    dir: &Path,
    clock: Arc<dyn Clock>,
) -> Result<trail::TrailWriter, AppError> {
    let failed = |path: &Path, cause: &dyn std::fmt::Display| {
        AppError::record_store_creation_failed(path, &cause.to_string())
    };
    perms::create_dir_owner_only(dir).map_err(|e| failed(dir, &e))?;
    let market = paths.market_store_dir(id);
    perms::create_dir_owner_only(&market).map_err(|e| failed(&market, &e))?;
    let oplog = paths.oplog_file(id);
    perms::create_file_owner_only(&oplog).map_err(|e| failed(&oplog, &e))?;
    let checkpoint = paths.checkpoint_file(id);
    checkpoint::Checkpoint::create_empty(&checkpoint, clock.as_ref())
        .map_err(|e| failed(&checkpoint, &e))?;
    let trail_path = paths.trail_file(id);
    trail::TrailWriter::open(&trail_path, &checkpoint, clock).map_err(|e| match e {
        trail::TrailError::Locked { .. } => e.into_app_error(),
        other => failed(&trail_path, &other),
    })
}
