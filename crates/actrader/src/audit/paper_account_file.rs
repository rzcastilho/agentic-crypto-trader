//! The derived paper-account sidecar `records/<id>/paper_account.json` (feature 006, research E8,
//! data-model.md §9): the account, the open position and the resting orders as of the last state
//! change, so `status` stays fast without folding the trail.
//!
//! The trail is the source of truth. The file is replaced atomically and owner-only (like
//! `risk_state.json`), and rebuilt by folding the `execution` entries when it is missing
//! ([`load_or_rebuild`]). The account, position and order values are held as JSON so this module
//! does not depend on `crate::execution`, which writes them.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::envelope::EntryKind;
use super::formats;
use super::record::{
    ExecutionEntry, ExecutionEvent, OrderPurpose, OrderRecord, OrderSide, OrderUpdate,
    PositionRecord, StatusChange,
};
use crate::paths::write_private_file_atomic;

/// The only sidecar format version of this feature.
pub const FORMAT: u32 = 1;

const FILE_NAME: &str = "paper_account.json";

/// `unprotected_reason` while a protection-path append keeps failing (spec FR-014).
pub const TRAIL_UNWRITABLE_UNPROTECTED: &str = "trail unwritable — position unprotected";

/// The sidecar's content (data-model.md §9). `account` is a `PaperAccount`, `position` a
/// `Position`, `open_orders` the non-terminal `Order`s, each as the JSON of its type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaperAccountFile {
    /// Always [`FORMAT`].
    pub format: u32,
    pub account: Value,
    pub position: Option<Value>,
    pub open_orders: Vec<Value>,
    /// The close of the last candle that started an event cycle; not derivable from the trail,
    /// so a rebuilt file has none.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_event_cycle_at: Option<OffsetDateTime>,
    /// `false` after `actrader stop` with a position open.
    pub monitored: bool,
    pub unprotected_reason: Option<String>,
    /// `seq` of the last trail entry this content reflects.
    pub trail_seq: u64,
}

/// Where the sidecar of the Instance whose record store is `records_dir` lives.
pub fn file(records_dir: &Path) -> PathBuf {
    records_dir.join(FILE_NAME)
}

/// Replace the sidecar with `content`, atomically and owner-only.
pub fn write(records_dir: &Path, content: &PaperAccountFile) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(content).map_err(io::Error::other)?;
    bytes.push(b'\n');
    write_private_file_atomic(&file(records_dir), &bytes)
}

/// The content on file, or `None` when there is no file. A file in an unknown `format`, or one
/// that cannot be read, is an error.
pub fn read(records_dir: &Path) -> io::Result<Option<PaperAccountFile>> {
    let bytes = match std::fs::read(file(records_dir)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let content: PaperAccountFile = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{FILE_NAME}: {e}")))?;
    if content.format != FORMAT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{FILE_NAME}: unknown format {} (this version reads {FORMAT})",
                content.format
            ),
        ));
    }
    Ok(Some(content))
}

/// The content on file; when there is no file, the content folded from the trail at `trail`
/// (written back), or `None` when the trail has no `account_opened` entry yet.
pub fn load_or_rebuild(records_dir: &Path, trail: &Path) -> io::Result<Option<PaperAccountFile>> {
    if let Some(content) = read(records_dir)? {
        return Ok(Some(content));
    }
    let rebuilt = rebuild_from_trail(trail)?;
    if let Some(content) = &rebuilt {
        write(records_dir, content)?;
    }
    Ok(rebuilt)
}

/// Fold every `execution` entry of the trail at `trail`, in order. Reads the file only; entries
/// that cannot be decoded are skipped (`verify` is what reports them).
pub fn rebuild_from_trail(trail: &Path) -> io::Result<Option<PaperAccountFile>> {
    let reader = match File::open(trail) {
        Ok(file) => BufReader::new(file),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut fold = Fold::new();
    for line in reader.split(b'\n') {
        let line = line?;
        let Ok(envelope) = formats::decode_envelope(&line) else {
            continue;
        };
        if envelope.kind != EntryKind::Execution {
            continue;
        }
        if let Ok(entry) = formats::decode_execution(&envelope) {
            fold.apply(envelope.seq, &entry);
        }
    }
    Ok(fold.finish())
}

/// The account as the fold keeps it (data-model.md §1).
#[derive(Debug, Clone, PartialEq, Eq)]
struct AccountState {
    quote_asset: String,
    base_asset: String,
    cash_free: Decimal,
    cash_reserved: Decimal,
    base_held: Decimal,
    dust: Decimal,
    fees_paid_quote: Decimal,
}

/// Folds `execution` entries into the sidecar content, to the extent the entries carry it:
/// `account_opened`, `order_request`, `order_update`, `fill`, `position_*` and
/// `monitoring_stopped`. `last_event_cycle_at` and `unprotected_reason` are not derivable.
#[derive(Debug, Default)]
pub struct Fold {
    account: Option<AccountState>,
    /// Remaining cash reserved per entry order, by client id.
    reservations: HashMap<String, Decimal>,
    /// Non-terminal orders, in the order they were requested.
    orders: Vec<OrderRecord>,
    position: Option<PositionRecord>,
    monitored: bool,
    trail_seq: u64,
}

impl Fold {
    pub fn new() -> Self {
        Self {
            monitored: true,
            ..Self::default()
        }
    }

    /// Apply the entry that sits at trail position `seq`.
    pub fn apply(&mut self, seq: u64, entry: &ExecutionEntry) {
        match &entry.event {
            ExecutionEvent::AccountOpened(opened) => {
                *self = Self::new();
                self.account = Some(AccountState {
                    quote_asset: opened.quote_asset.clone(),
                    base_asset: opened.base_asset.clone(),
                    cash_free: opened.allocation,
                    cash_reserved: Decimal::ZERO,
                    base_held: Decimal::ZERO,
                    dust: Decimal::ZERO,
                    fees_paid_quote: Decimal::ZERO,
                });
            }
            ExecutionEvent::OrderRequest(request) => {
                self.request(&request.order, request.operation)
            }
            ExecutionEvent::OrderUpdate(update) => self.update(update),
            ExecutionEvent::Fill(fill) => self.fill(&fill.fill),
            ExecutionEvent::PositionOpened(opened) => {
                self.position = Some(opened.position.clone());
                self.monitored = true;
            }
            ExecutionEvent::PositionChanged(changed) => {
                if let Some(position) = &mut self.position {
                    position.quantity = changed.quantity;
                    position.stop_price = changed.stop_price;
                    position.target_price = changed.target_price;
                }
            }
            ExecutionEvent::PositionClosed(closed) => {
                if let Some(account) = &mut self.account {
                    account.base_held -= closed.dust_quantity;
                    account.dust += closed.dust_quantity;
                }
                self.position = None;
                self.monitored = true;
            }
            ExecutionEvent::MonitoringStopped(_) => self.monitored = false,
            ExecutionEvent::ProtectionCorrected(_)
            | ExecutionEvent::Residual(_)
            | ExecutionEvent::FlattenAttempt(_)
            | ExecutionEvent::ProtectionRestored(_)
            | ExecutionEvent::OrderIntent(_)
            | ExecutionEvent::IntentResolved(_)
            | ExecutionEvent::ActionRefused(_)
            | ExecutionEvent::ActionDiscarded(_) => {}
        }
        self.trail_seq = seq;
    }

    fn request(&mut self, order: &OrderRecord, operation: super::record::OrderOperation) {
        if operation != super::record::OrderOperation::Place {
            return;
        }
        if let Some(account) = &mut self.account
            && order.side == OrderSide::Buy
            && order.purpose == OrderPurpose::Entry
        {
            account.cash_free -= order.reservation;
            account.cash_reserved += order.reservation;
            self.reservations
                .insert(order.client_id.clone(), order.reservation);
        }
        self.orders.push(order.clone());
    }

    fn update(&mut self, update: &OrderUpdate) {
        let Some(index) = self
            .orders
            .iter()
            .position(|o| o.client_id == update.client_id)
        else {
            return;
        };
        let order = &mut self.orders[index];
        order.status = update.status;
        order.status_history.push(StatusChange {
            status: update.status,
            at: update.at,
        });
        if update.status.is_terminal() {
            self.orders.remove(index);
            // Whatever is still reserved goes back to free cash.
            if let (Some(account), Some(rest)) = (
                &mut self.account,
                self.reservations.remove(&update.client_id),
            ) {
                account.cash_reserved -= rest;
                account.cash_free += rest;
            }
        }
    }

    fn fill(&mut self, fill: &super::record::FillRecord) {
        if let Some(order) = self
            .orders
            .iter_mut()
            .find(|o| o.client_id == fill.client_id)
        {
            order.filled_quantity += fill.quantity;
        }
        let Some(account) = &mut self.account else {
            return;
        };
        account.fees_paid_quote += fill.fee_quote;
        let notional = fill.quantity * fill.price;
        let is_buy = self
            .orders
            .iter()
            .find(|o| o.client_id == fill.client_id)
            .is_none_or(|o| o.side == OrderSide::Buy);
        if is_buy {
            let spent = notional + fill.fee;
            let reserved = self
                .reservations
                .get_mut(&fill.client_id)
                .map_or(Decimal::ZERO, |r| {
                    let used = spent.min(*r);
                    *r -= used;
                    used
                });
            account.cash_reserved -= reserved;
            account.cash_free -= spent - reserved;
            account.base_held += fill.quantity;
        } else {
            account.cash_free += notional - fill.fee;
            account.base_held -= fill.quantity;
        }
    }

    /// The content so far, or `None` before `account_opened`.
    pub fn finish(&self) -> Option<PaperAccountFile> {
        let account = self.account.as_ref()?;
        // Quantity covered by resting non-protective sells (data-model.md §1 `base_committed`).
        let committed: Decimal = self
            .orders
            .iter()
            .filter(|o| o.side == OrderSide::Sell && o.purpose == OrderPurpose::Exit)
            .map(|o| o.quantity - o.filled_quantity)
            .sum();
        let account = json!({
            "quote_asset": account.quote_asset,
            "base_asset": account.base_asset,
            "cash_free": account.cash_free.normalize().to_string(),
            "cash_reserved": account.cash_reserved.normalize().to_string(),
            "base_held": account.base_held.normalize().to_string(),
            "base_committed": committed.normalize().to_string(),
            "dust": account.dust.normalize().to_string(),
            "fees_paid_quote": account.fees_paid_quote.normalize().to_string(),
        });
        Some(PaperAccountFile {
            format: FORMAT,
            account,
            position: self
                .position
                .as_ref()
                .map(|p| serde_json::to_value(p).expect("a position always serialises")),
            open_orders: self
                .orders
                .iter()
                .map(|o| serde_json::to_value(o).expect("an order always serialises"))
                .collect(),
            last_event_cycle_at: None,
            monitored: self.monitored,
            unprotected_reason: None,
            trail_seq: self.trail_seq,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Arc;

    use time::macros::datetime;
    use uuid::Uuid;

    use super::*;
    use crate::audit::checkpoint::Checkpoint;
    use crate::audit::record::{
        AccountOpened, EntryMethodRecord, ExecOrigin, FillEvent, FillRecord, FillTrigger,
        Liquidity, OrderKind, OrderOperation, OrderRequest, OrderStatus, PositionClosed,
        PositionOpened, PositionStatus,
    };
    use crate::audit::trail::TrailWriter;
    use crate::clock::ManualClock;
    use crate::ids::{IdGenerator, InstanceId, SequenceIdGenerator};

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    const T0: OffsetDateTime = datetime!(2026-12-20 17:00:00 UTC);

    fn entry(
        ids: &SequenceIdGenerator,
        instance: InstanceId,
        event: ExecutionEvent,
    ) -> ExecutionEntry {
        ExecutionEntry::new(ids.next_id(), instance, T0, event)
    }

    fn entry_order() -> OrderRecord {
        OrderRecord {
            order_id: Uuid::from_u128(11),
            client_id: "act-entry".into(),
            purpose: OrderPurpose::Entry,
            side: OrderSide::Buy,
            kind: OrderKind::Limit,
            entry_method: Some(EntryMethodRecord::Limit),
            limit_price: Some(dec("100")),
            bound_price: Some(dec("100.5")),
            stop_price: None,
            reference_price: dec("100"),
            quantity: dec("1"),
            filled_quantity: Decimal::ZERO,
            status: OrderStatus::PendingSubmission,
            status_history: vec![StatusChange {
                status: OrderStatus::PendingSubmission,
                at: T0,
            }],
            origin: ExecOrigin::SystemRule("test".into()),
            oco_group: None,
            window_ends_at: None,
            last_seen_volume: None,
            reservation: dec("101"),
            simulated: true,
        }
    }

    fn entry_fill() -> FillRecord {
        FillRecord {
            fill_id: Uuid::from_u128(21),
            order_id: Uuid::from_u128(11),
            client_id: "act-entry".into(),
            price: dec("100"),
            quantity: dec("1"),
            fee: dec("0.1"),
            fee_asset: "USDT".into(),
            fee_quote: dec("0.1"),
            liquidity: Liquidity::Maker,
            reference_price: dec("100"),
            slippage_quote: Decimal::ZERO,
            slippage_fraction: Decimal::ZERO,
            gap_risk_quote: None,
            observed_at: T0,
            trigger: FillTrigger::Book,
        }
    }

    fn position() -> PositionRecord {
        PositionRecord {
            position_id: Uuid::from_u128(31),
            status: PositionStatus::Open,
            quantity: dec("1"),
            average_entry: dec("100"),
            cost_basis: dec("100.1"),
            stop_price: dec("98"),
            target_price: Some(dec("110")),
            stop_order_id: None,
            target_order_id: None,
            protection_generation: 0,
            time_exit_at: None,
            entry_order_id: Uuid::from_u128(11),
            opened_at: T0,
            closed_at: None,
            exit_type: None,
            gross_result: Decimal::ZERO,
            fees_quote: dec("0.1"),
            net_result: Decimal::ZERO,
            gap_risk_quote: Decimal::ZERO,
            decision_refs: vec![],
            dust_quantity: Decimal::ZERO,
        }
    }

    /// account_opened, entry request, open, fill, filled, position_opened.
    fn script(ids: &SequenceIdGenerator, instance: InstanceId) -> Vec<ExecutionEntry> {
        let update = |status| {
            ExecutionEvent::OrderUpdate(OrderUpdate {
                client_id: "act-entry".into(),
                status,
                reason: None,
                at: T0,
            })
        };
        [
            ExecutionEvent::AccountOpened(AccountOpened {
                quote_asset: "USDT".into(),
                base_asset: "BTC".into(),
                allocation: dec("1000"),
                slippage: dec("0.001"),
                event_move: dec("0.03"),
            }),
            ExecutionEvent::OrderRequest(OrderRequest {
                order: entry_order(),
                operation: OrderOperation::Place,
            }),
            update(OrderStatus::Open),
            ExecutionEvent::Fill(FillEvent { fill: entry_fill() }),
            update(OrderStatus::Filled),
            ExecutionEvent::PositionOpened(PositionOpened {
                position: position(),
            }),
        ]
        .into_iter()
        .map(|event| {
            let e = entry(ids, instance, event);
            if matches!(e.event, ExecutionEvent::PositionOpened(_)) {
                e.with_position(Uuid::from_u128(31))
            } else {
                e
            }
        })
        .collect()
    }

    fn folded(entries: &[ExecutionEntry]) -> PaperAccountFile {
        let mut fold = Fold::new();
        for (i, e) in entries.iter().enumerate() {
            fold.apply(i as u64 + 1, e);
        }
        fold.finish().unwrap()
    }

    #[test]
    fn the_fold_follows_the_account_rules() {
        let ids = SequenceIdGenerator::new();
        let entries = script(&ids, ids.next_id());
        let content = folded(&entries);
        let account = &content.account;
        assert_eq!(account["cash_free"], "899.9");
        assert_eq!(account["cash_reserved"], "0");
        assert_eq!(account["base_held"], "1");
        assert_eq!(account["base_committed"], "0");
        assert_eq!(account["fees_paid_quote"], "0.1");
        assert!(content.open_orders.is_empty());
        assert_eq!(content.position.as_ref().unwrap()["quantity"], "1");
        assert!(content.monitored);
        assert_eq!(content.trail_seq, 6);

        // The pending order holds its reservation until it ends.
        let mid = folded(&entries[..3]);
        assert_eq!(mid.account["cash_free"], "899");
        assert_eq!(mid.account["cash_reserved"], "101");
        assert_eq!(mid.open_orders.len(), 1);
        assert_eq!(mid.open_orders[0]["status"], "open");
    }

    #[test]
    fn closing_moves_the_remainder_to_dust_and_clears_the_position() {
        let ids = SequenceIdGenerator::new();
        let instance = ids.next_id();
        let mut entries = script(&ids, instance);
        entries.push(
            entry(
                &ids,
                instance,
                ExecutionEvent::PositionClosed(PositionClosed {
                    exit_type: crate::audit::record::ExitType::Stop,
                    gross_result: dec("-2"),
                    fees_quote: dec("0.2"),
                    net_result: dec("-2.2"),
                    gap_risk_quote: Decimal::ZERO,
                    dust_quantity: dec("0.0001"),
                    closed_at: T0,
                }),
            )
            .with_position(Uuid::from_u128(31)),
        );
        let content = folded(&entries);
        assert_eq!(content.position, None);
        assert_eq!(content.account["dust"], "0.0001");
        assert_eq!(content.account["base_held"], "0.9999");
    }

    #[test]
    fn the_shape_round_trips_and_the_file_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()).unwrap(), None);
        let ids = SequenceIdGenerator::new();
        let content = folded(&script(&ids, ids.next_id()));
        write(dir.path(), &content).unwrap();
        assert_eq!(read(dir.path()).unwrap(), Some(content));
        let mode = std::fs::metadata(file(dir.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let text = std::fs::read_to_string(file(dir.path())).unwrap();
        for key in [
            "\"format\":1",
            "\"account\"",
            "\"position\"",
            "\"open_orders\"",
            "\"last_event_cycle_at\":null",
            "\"monitored\":true",
            "\"unprotected_reason\":null",
            "\"trail_seq\":6",
        ] {
            assert!(text.contains(key), "{key} in {text}");
        }
    }

    #[test]
    fn a_replacement_is_atomic_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let ids = SequenceIdGenerator::new();
        let mut content = folded(&script(&ids, ids.next_id()));
        write(dir.path(), &content).unwrap();
        content.trail_seq = 7;
        content.unprotected_reason = Some(TRAIL_UNWRITABLE_UNPROTECTED.into());
        write(dir.path(), &content).unwrap();
        assert_eq!(read(dir.path()).unwrap().unwrap().trail_seq, 7);
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [FILE_NAME]);

        // A write that cannot complete (no such directory) changes nothing and leaves nothing.
        let gone = dir.path().join("missing");
        assert!(write(&gone, &content).is_err());
        assert!(!gone.exists());
        assert_eq!(read(dir.path()).unwrap().unwrap().trail_seq, 7);
    }

    #[test]
    fn an_unreadable_or_unknown_format_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(file(dir.path()), b"{\"nope\":1}").unwrap();
        assert_eq!(
            read(dir.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let ids = SequenceIdGenerator::new();
        let mut content = folded(&script(&ids, ids.next_id()));
        content.format = FORMAT + 1;
        write(dir.path(), &content).unwrap();
        assert!(
            read(dir.path())
                .unwrap_err()
                .to_string()
                .contains("unknown format")
        );
    }

    #[test]
    fn a_missing_file_is_rebuilt_from_the_trail_with_identical_content() {
        let dir = tempfile::tempdir().unwrap();
        let trail = dir.path().join("trail.jsonl");
        let checkpoint = dir.path().join("checkpoint.json");
        let clock = Arc::new(ManualClock::new(T0));
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).unwrap();
        let mut writer = TrailWriter::open(&trail, &checkpoint, clock).unwrap();
        let ids = SequenceIdGenerator::new();
        let entries = script(&ids, ids.next_id());
        for e in &entries {
            writer.append_execution(e).unwrap();
        }
        drop(writer);

        let content = folded(&entries);
        write(dir.path(), &content).unwrap();
        std::fs::remove_file(file(dir.path())).unwrap();
        assert_eq!(read(dir.path()).unwrap(), None);

        let rebuilt = load_or_rebuild(dir.path(), &trail).unwrap().unwrap();
        assert_eq!(rebuilt, content);
        assert_eq!(
            std::fs::read(file(dir.path())).unwrap(),
            {
                let mut bytes = serde_json::to_vec(&content).unwrap();
                bytes.push(b'\n');
                bytes
            },
            "the rebuilt file is written back with identical bytes"
        );
        // An empty trail has nothing to rebuild from.
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            load_or_rebuild(empty.path(), &empty.path().join("none.jsonl")).unwrap(),
            None
        );
    }
}
