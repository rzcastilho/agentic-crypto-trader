//! A torn final record is set aside, never edited and never fatal (feature 014, quickstart,
//! FR-009, FR-021, research R7): the trail, the venue log and the liveness log open after a crash
//! in the middle of an append; the torn bytes sit unchanged in an owner-only quarantine file; the
//! chain verifies and the next append chains to the last complete record. A complete line that
//! does not chain is damage, not a torn write: it is never quarantined and the open refuses
//! (the start code halts as `Unreconciled{integrity_failed}`, FR-021).

use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use actrader::audit::envelope::{EntryKind, Envelope, GENESIS_PREV};
use actrader::audit::quarantine::{self, LastValid, QuarantineError, Store};
use actrader::audit::record::{RecoveryEntry, RecoveryEvent, Superseded};
use actrader::audit::trail::{TrailError, TrailWriter};
use actrader::audit::verify::{FailureKind, NoteKind, VerificationReport, VerifyResult, verify};
use actrader::clock::ManualClock;
use actrader::domain::state::InstanceState;
use actrader::exchange::types::{FeeSchedule, FeeSource, TradingRules};
use actrader::execution::venue_log::{VenueLog, VenueLogError, verify_chain};
use actrader::execution::{
    ClientOrderId, FaultPlan, IntentPurpose, NewOrder, Order, OrderKind, OrderPurpose, Origin,
};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::recovery::liveness::{Line, LivenessKind, LivenessLog};
use rust_decimal::Decimal;
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

const T0: OffsetDateTime = datetime!(2026-12-30 12:00:00 UTC);

/// What a crash in the middle of an append leaves behind.
const TORN: &[u8] = b"{\"v\":1,\"seq\":4,\"kind\":\"recovery\",\"prev\":\"ab";

struct Rig {
    dir: tempfile::TempDir,
    trail: PathBuf,
    checkpoint: PathBuf,
    clock: Arc<ManualClock>,
    ids: SequenceIdGenerator,
    instance: InstanceId,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ids = SequenceIdGenerator::new();
        let instance = ids.next_id();
        Self {
            trail: dir.path().join("trail.jsonl"),
            checkpoint: dir.path().join("checkpoint.json"),
            clock: Arc::new(ManualClock::new(T0)),
            dir,
            ids,
            instance,
        }
    }

    fn open(&self) -> Result<TrailWriter, TrailError> {
        TrailWriter::open(&self.trail, &self.checkpoint, self.clock.clone())
    }

    /// A trail of `n` complete `recovery/superseded` entries (any complete entry will do).
    fn with_entries(n: u64) -> Self {
        let rig = Self::new();
        let mut writer = rig.open().unwrap();
        for _ in 0..n {
            writer.append_recovery(&rig.entry()).unwrap();
        }
        rig
    }

    fn entry(&self) -> RecoveryEntry {
        RecoveryEntry::new(
            self.ids.next_id(),
            self.instance,
            T0,
            RecoveryEvent::Superseded(Superseded {
                by: self.ids.next_id(),
            }),
        )
    }

    fn verify(&self) -> VerificationReport {
        verify(&self.instance, &self.trail, &self.checkpoint, None)
    }

    fn tear(&self) {
        append_bytes(&self.trail, TORN);
    }

    fn quarantine_files(&self) -> Vec<PathBuf> {
        quarantine_files(self.dir.path())
    }
}

fn append_bytes(path: &Path, bytes: &[u8]) {
    OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

fn quarantine_files(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().contains(".quarantine-"))
        .collect();
    found.sort();
    found
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

// ---------------------------------------------------------------------------------------------
// The trail
// ---------------------------------------------------------------------------------------------

#[test]
fn a_torn_final_trail_line_opens_and_the_exact_bytes_are_quarantined() {
    let rig = Rig::with_entries(3);
    let before = std::fs::read(&rig.trail).unwrap();
    rig.tear();

    let writer = rig.open().expect("a torn tail does not stop the open");
    let found = rig.quarantine_files();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(std::fs::read(&found[0]).unwrap(), TORN);
    assert_eq!(mode(&found[0]), 0o600);
    let said = writer
        .quarantined()
        .expect("the writer says what it set aside");
    assert_eq!(said.store, Store::Trail);
    assert_eq!(said.byte_len, TORN.len() as u64);
    assert_eq!(said.quarantine_file, found[0]);
    assert!(matches!(said.last_valid, Some(LastValid::RecordId(_))));

    // Nothing before the tear was touched; one entry was added after it.
    let after = std::fs::read(&rig.trail).unwrap();
    assert_eq!(&after[..before.len()], &before[..]);
    assert!(after.ends_with(b"\n"));
    assert_eq!(writer.head().count, 4);
}

#[test]
fn the_discard_is_recorded_as_a_recovery_entry_and_verify_reports_it_as_information() {
    let rig = Rig::with_entries(3);
    rig.tear();
    drop(rig.open().unwrap());

    let text = std::fs::read_to_string(&rig.trail).unwrap();
    let last = Envelope::parse(text.lines().last().unwrap()).unwrap();
    assert_eq!(last.kind, EntryKind::Recovery);
    assert_eq!(last.v, 10);
    let body = last.entry_bytes();
    assert!(
        body.contains("\"event\":\"partial_record_discarded\""),
        "{body}"
    );
    assert!(body.contains("\"store\":\"trail\""), "{body}");
    assert!(
        body.contains(&format!("\"byte_len\":{}", TORN.len())),
        "{body}"
    );
    assert!(body.contains("trail.jsonl.quarantine-"), "{body}");

    let report = rig.verify();
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 4);
    assert!(report.failure.is_none());
    let notes: Vec<_> = report
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::PartialRecordDiscarded)
        .collect();
    assert_eq!(notes.len(), 1, "{report:#?}");
    assert_eq!(
        notes[0].path.as_deref().map(Path::new),
        Some(rig.quarantine_files()[0].as_path())
    );
}

#[test]
fn the_next_append_chains_to_the_last_complete_record() {
    let rig = Rig::with_entries(2);
    let last_complete = Envelope::parse(
        std::fs::read_to_string(&rig.trail)
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    rig.tear();

    let mut writer = rig.open().unwrap();
    // The discard entry is the first thing after the last complete record...
    let text = std::fs::read_to_string(&rig.trail).unwrap();
    let discard = Envelope::parse(text.lines().nth(2).unwrap()).unwrap();
    assert_eq!(discard.seq, last_complete.seq + 1);
    assert_eq!(discard.prev, last_complete.hash);
    // ...and a later append chains to it.
    let next = writer.append_recovery(&rig.entry()).unwrap();
    assert_eq!(next.seq, discard.seq + 1);
    drop(writer);
    let report = rig.verify();
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    assert_eq!(report.entries_checked, 4);
}

#[test]
fn a_torn_line_with_no_quarantine_entry_still_fails_verify_as_an_interrupted_write() {
    let rig = Rig::with_entries(3);
    rig.tear();
    let report = rig.verify();
    assert_eq!(report.result, VerifyResult::Fail, "{report:#?}");
    assert_eq!(
        report.failure.expect("a failure").kind,
        FailureKind::InterruptedFinalWrite
    );
    assert!(rig.quarantine_files().is_empty(), "verify never writes");
}

#[test]
fn a_quarantine_file_that_is_gone_or_changed_is_still_only_a_note() {
    let rig = Rig::with_entries(2);
    rig.tear();
    drop(rig.open().unwrap());
    let file = rig.quarantine_files().remove(0);
    std::fs::remove_file(&file).unwrap();
    let report = rig.verify();
    assert_eq!(report.result, VerifyResult::Pass, "{report:#?}");
    let note = report
        .notes
        .iter()
        .find(|n| n.kind == NoteKind::PartialRecordDiscarded)
        .expect("the discard is still reported");
    assert!(note.message.contains("cannot be found"), "{}", note.message);
}

#[test]
fn a_complete_line_that_does_not_chain_is_never_quarantined() {
    // In the middle of the store, and as the final complete line; with and without a torn tail
    // after it. Each: the open refuses, nothing is truncated, no quarantine file appears.
    for damaged in [2usize, 3] {
        for torn in [false, true] {
            let rig = Rig::with_entries(3);
            let text = std::fs::read_to_string(&rig.trail).unwrap();
            let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
            lines[damaged - 1] = lines[damaged - 1].replacen("superseded", "superseded ", 1);
            let mut bytes = (lines.join("\n") + "\n").into_bytes();
            if torn {
                bytes.extend_from_slice(TORN);
            }
            std::fs::write(&rig.trail, &bytes).unwrap();

            let err = rig.open().err().expect("an altered line refuses the open");
            assert!(
                matches!(err, TrailError::Unreadable { .. }),
                "damaged {damaged}, torn {torn}: {err}"
            );
            assert_eq!(
                std::fs::read(&rig.trail).unwrap(),
                bytes,
                "damaged {damaged}, torn {torn}: the store was truncated"
            );
            assert!(
                rig.quarantine_files().is_empty(),
                "damaged {damaged}, torn {torn}: a quarantine file was created"
            );
        }
    }
}

#[test]
fn a_wrong_prev_is_integrity_failure_too() {
    let rig = Rig::with_entries(3);
    let text = std::fs::read_to_string(&rig.trail).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    // Entry 2 removed: entry 3 no longer follows entry 1.
    let cut = format!("{}\n{}\n", lines[0], lines[2]);
    std::fs::write(&rig.trail, &cut).unwrap();
    assert!(matches!(
        rig.open().err().expect("must refuse"),
        TrailError::Unreadable { .. }
    ));
    assert_eq!(std::fs::read_to_string(&rig.trail).unwrap(), cut);
    assert!(rig.quarantine_files().is_empty());
}

// ---------------------------------------------------------------------------------------------
// The venue log
// ---------------------------------------------------------------------------------------------

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

fn rules() -> TradingRules {
    TradingRules {
        pair: "BTC/USDT".parse().unwrap(),
        price_increment: dec("0.01"),
        quantity_increment: dec("0.001"),
        min_order_size: dec("0.001"),
        max_order_size: dec("100"),
        min_order_value: dec("10"),
        fees: FeeSchedule {
            maker: dec("0.001"),
            taker: dec("0.002"),
            source: FeeSource::ExchangeDefaultTier,
        },
        fetched_at: T0,
    }
}

fn entry_order(n: u128) -> Order {
    Order::new(
        NewOrder {
            order_id: Uuid::from_u128(n),
            client_id: ClientOrderId::derive(
                "instance",
                &format!("cause-{n}"),
                IntentPurpose::Entry,
                0,
            ),
            purpose: OrderPurpose::Entry,
            kind: OrderKind::Limit,
            entry_method: None,
            limit_price: Some(dec("100")),
            bound_price: None,
            stop_price: None,
            reference_price: dec("100"),
            quantity: dec("1"),
            origin: Origin::SystemRule {
                rule: "test".into(),
                entry_order_id: Uuid::from_u128(99),
            },
            oco_group: None,
            window_ends_at: None,
            reservation: Decimal::ZERO,
        },
        T0,
    )
}

fn venue_log_with_two_lines(dir: &Path) -> PathBuf {
    let path = dir.join("venue.jsonl");
    let mut log = VenueLog::open(&path, FaultPlan::none(), T0).unwrap();
    log.place(entry_order(1), &rules(), T0).unwrap();
    log.place(entry_order(2), &rules(), T0).unwrap();
    path
}

#[test]
fn a_torn_final_venue_line_opens_and_the_chain_continues() {
    let dir = tempfile::tempdir().unwrap();
    let path = venue_log_with_two_lines(dir.path());
    let complete = std::fs::read(&path).unwrap();
    append_bytes(&path, b"{\"v\":1,\"seq\":3,\"at\":\"2026-12-30T12");

    let mut log = VenueLog::open(&path, FaultPlan::none(), T0).expect("a torn tail opens");
    let found = quarantine_files(dir.path());
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        std::fs::read(&found[0]).unwrap(),
        b"{\"v\":1,\"seq\":3,\"at\":\"2026-12-30T12"
    );
    assert_eq!(mode(&found[0]), 0o600);
    assert_eq!(std::fs::read(&path).unwrap(), complete);
    let said = log.take_discarded().expect("reported for the trail entry");
    assert_eq!(said.store, Store::Venue);
    assert_eq!(said.last_valid, Some(LastValid::Seq(2)));
    log.place(entry_order(3), &rules(), T0).unwrap();
    assert_eq!(verify_chain(&path).unwrap(), 3);
}

#[test]
fn a_venue_line_that_does_not_chain_is_never_quarantined() {
    for damaged in [1usize, 2] {
        let dir = tempfile::tempdir().unwrap();
        let path = venue_log_with_two_lines(dir.path());
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        lines[damaged - 1] = lines[damaged - 1].replacen("\"accepted\"", "\"rejected\"", 1);
        let mut bytes = (lines.join("\n") + "\n").into_bytes();
        bytes.extend_from_slice(b"{\"v\":1,\"seq\":3");
        std::fs::write(&path, &bytes).unwrap();

        let Err(err) = VenueLog::open(&path, FaultPlan::none(), T0) else {
            panic!("must refuse");
        };
        assert!(
            matches!(err, VenueLogError::IntegrityFailed { .. }),
            "{err}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(quarantine_files(dir.path()).is_empty());
    }
}

// ---------------------------------------------------------------------------------------------
// The liveness log
// ---------------------------------------------------------------------------------------------

/// The liveness log's chain rule as the shared helper takes it: each line decodes, carries its
/// position as `seq`, and names the line before it as `prev`.
fn liveness_check() -> impl FnMut(u64, &[u8]) -> Result<LastValid, String> {
    let mut prev = GENESIS_PREV.to_owned();
    move |position, bytes| {
        let line: Line = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if line.seq != position || line.prev != prev {
            return Err("it does not follow the line before it".to_owned());
        }
        prev = line.hash.clone();
        Ok(LastValid::Seq(line.seq))
    }
}

fn liveness_segment(dir: &Path) -> PathBuf {
    dir.join("2026-12-30.jsonl")
}

fn liveness_log_with_three_lines(dir: &Path) {
    let mut log = LivenessLog::open(dir, Uuid::from_u128(1)).unwrap();
    for n in 0..3 {
        log.append(
            LivenessKind::Tick,
            InstanceState::Running,
            T0 + time::Duration::seconds(15 * n),
            15_000 * n as u64,
        )
        .unwrap();
    }
}

#[test]
fn a_torn_final_liveness_line_is_quarantined_and_the_log_reopens() {
    let dir = tempfile::tempdir().unwrap();
    liveness_log_with_three_lines(dir.path());
    let segment = liveness_segment(dir.path());
    let complete = std::fs::read(&segment).unwrap();
    let torn = b"{\"v\":1,\"seq\":4,\"at\":\"2026-12-30T12:00:45Z\"";
    append_bytes(&segment, torn);

    let said =
        quarantine::quarantine_torn_tail(&segment, Store::Liveness, T0, &mut liveness_check())
            .unwrap()
            .expect("a torn tail");
    assert_eq!(said.store, Store::Liveness);
    assert_eq!(said.last_valid, Some(LastValid::Seq(3)));
    assert_eq!(std::fs::read(&said.quarantine_file).unwrap(), torn);
    assert_eq!(mode(&said.quarantine_file), 0o600);
    assert_eq!(std::fs::read(&segment).unwrap(), complete);

    // The log opens on the cut segment and the next line chains to the last complete one.
    let mut log = LivenessLog::open(dir.path(), Uuid::from_u128(2)).unwrap();
    let line = log
        .append(
            LivenessKind::Tick,
            InstanceState::Running,
            T0 + time::Duration::seconds(60),
            60_000,
        )
        .unwrap();
    assert_eq!(line.seq, 4);
    assert!(
        quarantine::quarantine_torn_tail(&segment, Store::Liveness, T0, &mut liveness_check())
            .unwrap()
            .is_none(),
        "the whole segment is one intact chain"
    );
}

#[test]
fn a_liveness_line_that_does_not_chain_is_never_quarantined() {
    let dir = tempfile::tempdir().unwrap();
    liveness_log_with_three_lines(dir.path());
    let segment = liveness_segment(dir.path());
    let text = std::fs::read_to_string(&segment).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    lines.remove(1);
    let mut bytes = (lines.join("\n") + "\n").into_bytes();
    bytes.extend_from_slice(b"{\"v\":1");
    std::fs::write(&segment, &bytes).unwrap();

    let err =
        quarantine::quarantine_torn_tail(&segment, Store::Liveness, T0, &mut liveness_check())
            .unwrap_err();
    assert!(
        matches!(err, QuarantineError::IntegrityFailed { line: 2, .. }),
        "{err}"
    );
    assert_eq!(std::fs::read(&segment).unwrap(), bytes);
    assert!(quarantine_files(dir.path()).is_empty());
}
