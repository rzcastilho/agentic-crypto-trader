//! The simulated venue's durable record (feature 014, research R5, data-model.md §3).
//!
//! [`VenueLog`] wraps [`PaperVenue`]: every accept, reject, fill, cancel and amend is appended to
//! `records/<id>/venue.jsonl` as one hash-chained line and `sync_data`'d **before** the venue
//! answers its caller, so "the request reached the venue" is a fact a restart can read back,
//! separately from the trail's "outcome recorded" (the persistence boundaries B1/B2). Opening
//! the file folds it back into the venue. A repeated client id returns the existing order and
//! writes nothing (FR-007).
//!
//! The line is `{v, seq, at, event, <event fields>, prev, hash}`; `hash` is the SHA-256 of the
//! canonical JSON of the line without it, `prev` the hash of the line before (genesis: 64
//! zeros). `accepted` and `rejected` also carry the full order as it stood, so the fold needs
//! nothing from the trail to rebuild the venue.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::ops::Deref;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::client_id::ClientOrderId;
use super::order::{IllegalTransition, Order, OrderKind, OrderPurpose, OrderStatus, Side};
use super::paper::{CancelOutcome, FaultPlan, PaperVenue, PlaceOutcome};
use crate::audit::quarantine::{self, LastValid, Quarantined, Store};
use crate::exchange::types::TradingRules;
use crate::paths;
use crate::policy::input::{decimal, decimal_opt};

/// The stored format of `venue.jsonl` lines.
pub const VENUE_FORMAT: u32 = 1;

/// `prev` of the first line: 64 zeros, as on the trail.
pub const GENESIS_PREV: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Why the venue log could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum VenueLogError {
    #[error("the venue log could not be read or written: {0}")]
    Io(#[from] io::Error),
    /// A complete line fails the chain or its own shape: the file is left as found (FR-021).
    #[error("venue log line {line} fails verification: {why}")]
    IntegrityFailed { line: u64, why: String },
    #[error(transparent)]
    Illegal(#[from] IllegalTransition),
    #[error("the venue has no order {0}")]
    UnknownOrder(ClientOrderId),
    #[error("the order is not resting, so it cannot be amended: {0}")]
    NotAmendable(ClientOrderId),
}

/// One venue mutation (data-model.md §3). `kind` is `market | limit | stop | target`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum VenueEvent {
    Accepted {
        client_id: ClientOrderId,
        purpose: OrderPurpose,
        kind: String,
        side: Side,
        #[serde(with = "decimal")]
        qty: Decimal,
        #[serde(default, skip_serializing_if = "Option::is_none", with = "decimal_opt")]
        price: Option<Decimal>,
        #[serde(default, skip_serializing_if = "Option::is_none", with = "decimal_opt")]
        trigger: Option<Decimal>,
        /// Seeded from a pre-feature Instance's account snapshot, not placed by this program.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        migrated: bool,
        order: Box<Order>,
    },
    Rejected {
        client_id: ClientOrderId,
        violation: String,
        order: Box<Order>,
    },
    Filled {
        client_id: ClientOrderId,
        #[serde(with = "decimal")]
        qty: Decimal,
        #[serde(with = "decimal")]
        price: Decimal,
        #[serde(with = "decimal")]
        fee: Decimal,
        #[serde(with = "time::serde::rfc3339")]
        simulated_at: OffsetDateTime,
        partial: bool,
    },
    Cancelled {
        client_id: ClientOrderId,
        reason: String,
    },
    Amended {
        client_id: ClientOrderId,
        #[serde(with = "decimal")]
        new_qty: Decimal,
        #[serde(default, skip_serializing_if = "Option::is_none", with = "decimal_opt")]
        new_trigger: Option<Decimal>,
    },
}

#[derive(Debug)]
struct Sink {
    file: File,
}

/// The paper venue with its durable record. Reads go through `Deref` to the [`PaperVenue`];
/// every mutation that is part of the venue's state goes through the methods here.
#[derive(Debug)]
pub struct VenueLog {
    venue: PaperVenue,
    sink: Option<Sink>,
    seq: u64,
    prev: String,
    discarded: Option<Quarantined>,
}

impl Deref for VenueLog {
    type Target = PaperVenue;

    fn deref(&self) -> &PaperVenue {
        &self.venue
    }
}

impl VenueLog {
    /// A venue with no file behind it: unit tests and an Instance with no records directory.
    pub fn in_memory(faults: FaultPlan) -> Self {
        Self {
            venue: PaperVenue::new(faults),
            sink: None,
            seq: 0,
            prev: GENESIS_PREV.to_owned(),
            discarded: None,
        }
    }

    /// Opens (creating it, owner-only, when missing) the log at `path` and folds it into the
    /// venue. A complete line that fails verification is [`VenueLogError::IntegrityFailed`] and
    /// leaves the file untouched; an unterminated final fragment is moved to a quarantine file
    /// (stamped `now`) and cut off by the shared helper (research R7); see [`Self::take_discarded`].
    pub fn open(
        path: &Path,
        faults: FaultPlan,
        now: OffsetDateTime,
    ) -> Result<Self, VenueLogError> {
        let mut log = Self::in_memory(faults);
        if path.exists() {
            log.discarded =
                quarantine::quarantine_torn_tail(path, Store::Venue, now, &mut venue_line_check())
                    .map_err(|error| match error {
                        quarantine::QuarantineError::IntegrityFailed { line, reason, .. } => {
                            VenueLogError::IntegrityFailed { line, why: reason }
                        }
                        quarantine::QuarantineError::Io { source, .. } => VenueLogError::Io(source),
                    })?;
            let scan = scan(&std::fs::read(path)?)?;
            for (event, at) in &scan.events {
                fold(&mut log.venue, event, *at);
            }
            log.seq = scan.lines;
            log.prev = scan.last_hash;
        } else {
            paths::create_new_private_file(path)?;
            sync_parent(path);
        }
        let file = OpenOptions::new().append(true).mode(0o600).open(path)?;
        log.sink = Some(Sink { file });
        Ok(log)
    }

    /// The venue, for the read-only views (`lookup`, `open_orders`, ...) that take one.
    pub fn venue(&self) -> &PaperVenue {
        &self.venue
    }

    /// The fault plan, for the crash points the executor checks.
    pub fn faults_mut(&mut self) -> &mut FaultPlan {
        self.venue.faults_mut()
    }

    /// What `open` cut off the file's end, once: for the `partial_record_discarded` entry.
    pub fn take_discarded(&mut self) -> Option<Quarantined> {
        self.discarded.take()
    }

    /// Lines written so far.
    pub fn len(&self) -> u64 {
        self.seq
    }

    pub fn is_empty(&self) -> bool {
        self.seq == 0
    }

    /// Places an order, idempotently on its client id: a repeat returns the existing order and
    /// writes nothing. The accepted or rejected line is on disk before this returns; when it
    /// cannot be written, the venue never saw the order.
    pub fn place(
        &mut self,
        order: Order,
        rules: &TradingRules,
        at: OffsetDateTime,
    ) -> Result<PlaceOutcome, VenueLogError> {
        let client_id = order.client_id.clone();
        if let Some(existing) = self.venue.lookup(&client_id) {
            return Ok(PlaceOutcome::Existing(Box::new(existing.clone())));
        }
        let outcome = self.venue.place(order, rules, at);
        let stored = self
            .venue
            .lookup(&client_id)
            .cloned()
            .map(Box::new)
            .ok_or_else(|| VenueLogError::UnknownOrder(client_id.clone()))?;
        let event = match &outcome {
            PlaceOutcome::Rejected(violation) => VenueEvent::Rejected {
                client_id: client_id.clone(),
                violation: violation.describe(),
                order: stored,
            },
            _ => accepted(stored, false),
        };
        if let Err(error) = self.append(at, &event) {
            self.venue.forget(&client_id);
            return Err(error);
        }
        Ok(outcome)
    }

    /// Records a fill of `quantity` at `price` (fee `fee`) on a resting order, simulated at `at`.
    pub fn apply_fill(
        &mut self,
        client_id: &ClientOrderId,
        quantity: Decimal,
        price: Decimal,
        fee: Decimal,
        at: OffsetDateTime,
    ) -> Result<&Order, VenueLogError> {
        let before = self
            .venue
            .lookup(client_id)
            .cloned()
            .ok_or_else(|| VenueLogError::UnknownOrder(client_id.clone()))?;
        let after = self.venue.apply_fill(client_id, quantity, at)?.clone();
        let event = VenueEvent::Filled {
            client_id: client_id.clone(),
            qty: quantity,
            price,
            fee,
            simulated_at: at,
            partial: after.status != OrderStatus::Filled,
        };
        if let Err(error) = self.append(at, &event) {
            self.venue.restore(before);
            return Err(error);
        }
        self.venue
            .lookup(client_id)
            .ok_or_else(|| VenueLogError::UnknownOrder(client_id.clone()))
    }

    /// Cancels a resting order; only an actual cancellation is written.
    pub fn cancel(
        &mut self,
        client_id: &ClientOrderId,
        reason: &str,
        at: OffsetDateTime,
    ) -> Result<CancelOutcome, VenueLogError> {
        let Some(before) = self.venue.lookup(client_id).cloned() else {
            return Ok(CancelOutcome::NotFound);
        };
        let outcome = self.venue.cancel(client_id, at);
        if outcome == CancelOutcome::Cancelled {
            let event = VenueEvent::Cancelled {
                client_id: client_id.clone(),
                reason: reason.to_owned(),
            };
            if let Err(error) = self.append(at, &event) {
                self.venue.restore(before);
                return Err(error);
            }
        }
        Ok(outcome)
    }

    /// Resizes a resting order and, when given, moves its trigger (a stop amendment).
    pub fn amend(
        &mut self,
        client_id: &ClientOrderId,
        new_quantity: Decimal,
        new_trigger: Option<Decimal>,
        at: OffsetDateTime,
    ) -> Result<&Order, VenueLogError> {
        let before = self
            .venue
            .lookup(client_id)
            .cloned()
            .ok_or_else(|| VenueLogError::UnknownOrder(client_id.clone()))?;
        if !self.venue.amend(client_id, new_quantity, new_trigger) {
            return Err(VenueLogError::NotAmendable(client_id.clone()));
        }
        let event = VenueEvent::Amended {
            client_id: client_id.clone(),
            new_qty: new_quantity,
            new_trigger,
        };
        if let Err(error) = self.append(at, &event) {
            self.venue.restore(before);
            return Err(error);
        }
        self.venue
            .lookup(client_id)
            .ok_or_else(|| VenueLogError::UnknownOrder(client_id.clone()))
    }

    /// Seeds one order of a pre-feature Instance's account snapshot as an `accepted` line marked
    /// `migrated: true` (data-model.md "Migration"). Nothing happens when the id is known.
    pub fn append_migrated(
        &mut self,
        order: Order,
        at: OffsetDateTime,
    ) -> Result<(), VenueLogError> {
        if self.venue.lookup(&order.client_id).is_some() {
            return Ok(());
        }
        let event = accepted(Box::new(order.clone()), true);
        self.append(at, &event)?;
        self.venue.restore(order);
        Ok(())
    }

    /// Bookkeeping on a resting order that is not a venue event (reservation, volume cursor).
    pub fn order_mut(&mut self, client_id: &ClientOrderId) -> Option<&mut Order> {
        self.venue.order_mut(client_id)
    }

    pub fn set_last_seen_volume(
        &mut self,
        client_id: &ClientOrderId,
        cursor: Option<(OffsetDateTime, Decimal)>,
    ) {
        self.venue.set_last_seen_volume(client_id, cursor);
    }

    /// Puts back an order known from the sidecar after a restart, as it was; not a venue event.
    pub fn restore(&mut self, order: Order) {
        self.venue.restore(order);
    }

    /// Writes one line and makes it durable. A failed write is cut back so the file never keeps
    /// a half line behind a later one.
    fn append(&mut self, at: OffsetDateTime, event: &VenueEvent) -> Result<(), VenueLogError> {
        let Some(sink) = &mut self.sink else {
            self.seq += 1;
            return Ok(());
        };
        let seq = self.seq + 1;
        let at_text = at.format(&Rfc3339).map_err(io::Error::other)?;
        let mut body = match serde_json::to_value(event).map_err(io::Error::other)? {
            Value::Object(map) => map,
            _ => return Err(io::Error::other("an event is a JSON object").into()),
        };
        body.insert("v".to_owned(), VENUE_FORMAT.into());
        body.insert("seq".to_owned(), seq.into());
        body.insert("at".to_owned(), at_text.into());
        body.insert("prev".to_owned(), self.prev.clone().into());
        let hash = line_hash(&body);
        body.insert("hash".to_owned(), hash.clone().into());
        let mut line = serde_json::to_string(&Value::Object(body)).map_err(io::Error::other)?;
        line.push('\n');

        let length = sink.file.metadata()?.len();
        let written = sink
            .file
            .write_all(line.as_bytes())
            .and_then(|()| sink.file.sync_data());
        if let Err(error) = written {
            let _ = sink.file.set_len(length);
            return Err(error.into());
        }
        self.seq = seq;
        self.prev = hash;
        Ok(())
    }
}

fn accepted(order: Box<Order>, migrated: bool) -> VenueEvent {
    let kind = match (order.purpose, order.kind) {
        (OrderPurpose::ProfitTarget, _) => "target",
        (_, OrderKind::Limit) => "limit",
        (_, OrderKind::StopMarket) => "stop",
        (_, OrderKind::Market) => "market",
    };
    VenueEvent::Accepted {
        client_id: order.client_id.clone(),
        purpose: order.purpose,
        kind: kind.to_owned(),
        side: order.side,
        qty: order.quantity,
        price: order.limit_price,
        trigger: order.stop_price,
        migrated,
        order,
    }
}

/// Applies one logged event to a venue: the fold that rebuilds it.
fn fold(venue: &mut PaperVenue, event: &VenueEvent, at: OffsetDateTime) {
    match event {
        VenueEvent::Accepted { order, .. } | VenueEvent::Rejected { order, .. } => {
            venue.restore((**order).clone());
        }
        VenueEvent::Filled {
            client_id,
            qty,
            simulated_at,
            ..
        } => {
            let _ = venue.apply_fill(client_id, *qty, *simulated_at);
        }
        VenueEvent::Cancelled { client_id, .. } => {
            venue.cancel(client_id, at);
        }
        VenueEvent::Amended {
            client_id,
            new_qty,
            new_trigger,
        } => {
            venue.amend(client_id, *new_qty, *new_trigger);
        }
    }
}

/// SHA-256 of the canonical JSON of the line without its `hash`.
fn line_hash(body: &Map<String, Value>) -> String {
    use std::fmt::Write as _;
    let canonical = serde_json::to_string(&Value::Object(body.clone())).unwrap_or_default();
    let digest = Sha256::digest(canonical.as_bytes());
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

struct Scan {
    events: Vec<(VenueEvent, OffsetDateTime)>,
    lines: u64,
    last_hash: String,
}

/// One complete line, checked against the chain so far: shape, `seq` (its position), `prev`, and
/// `hash`. Returns the decoded event, its time and its hash; `Err` is the reason it does not chain.
fn check_line(
    number: u64,
    raw: &[u8],
    prev: &str,
) -> Result<(VenueEvent, OffsetDateTime, String), String> {
    let Ok(Value::Object(mut body)) = serde_json::from_slice::<Value>(raw) else {
        return Err("not a JSON object".to_owned());
    };
    let Some(Value::String(hash)) = body.remove("hash") else {
        return Err("no hash".to_owned());
    };
    if body.get("v").and_then(Value::as_u64) != Some(u64::from(VENUE_FORMAT)) {
        return Err("unsupported format version".to_owned());
    }
    if body.get("seq").and_then(Value::as_u64) != Some(number) {
        return Err(format!("its seq is not its position {number}"));
    }
    if body.get("prev").and_then(Value::as_str) != Some(prev) {
        return Err("its prev is not the hash of the line before it".to_owned());
    }
    if line_hash(&body) != hash {
        return Err("its content does not match its hash".to_owned());
    }
    let at = body
        .get("at")
        .and_then(Value::as_str)
        .and_then(|text| OffsetDateTime::parse(text, &Rfc3339).ok())
        .ok_or("no readable time")?;
    let event: VenueEvent = serde_json::from_value(Value::Object(body))
        .map_err(|error| format!("unreadable event: {error}"))?;
    Ok((event, at, hash))
}

/// The venue log's chain rule for the shared quarantine helper.
fn venue_line_check() -> impl FnMut(u64, &[u8]) -> Result<LastValid, String> {
    let mut prev = GENESIS_PREV.to_owned();
    move |position, line| {
        let (_, _, hash) = check_line(position, line, &prev)?;
        prev = hash;
        Ok(LastValid::Seq(position))
    }
}

/// Verifies and decodes every complete line; bytes after the last newline are not a line.
fn scan(bytes: &[u8]) -> Result<Scan, VenueLogError> {
    let complete = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let mut scan = Scan {
        events: Vec::new(),
        lines: 0,
        last_hash: GENESIS_PREV.to_owned(),
    };
    if complete == 0 {
        return Ok(scan);
    }
    for raw in bytes[..complete - 1].split(|b| *b == b'\n') {
        let number = scan.lines + 1;
        let (event, at, hash) = check_line(number, raw, &scan.last_hash)
            .map_err(|why| VenueLogError::IntegrityFailed { line: number, why })?;
        scan.events.push((event, at));
        scan.lines = number;
        scan.last_hash = hash;
    }
    Ok(scan)
}

/// Checks the whole chain of the log at `path` without opening it for writing; the number of
/// complete lines. An unterminated final fragment is not counted and not an error here.
pub fn verify_chain(path: &Path) -> Result<u64, VenueLogError> {
    Ok(scan(&std::fs::read(path)?)?.lines)
}

fn sync_parent(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
}
