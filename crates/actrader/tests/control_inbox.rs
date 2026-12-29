//! CLI request inbox (feature 010, T012/T027): temp name + rename writes, name-order reads,
//! answer-then-delete ordering, legacy `<id>.resume.json` translation, and rejection of bad
//! files without a panic. Hermetic: temp directories, manual clock, no network.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use actrader::clock::ManualClock;
use actrader::config::ResolvedConfig;
use actrader::control::inbox::{self, Pending};
use actrader::control::request::{
    ControlAction, ControlAnswer, ControlRequest, ControlStatus, KillChoice, Origin, Outcome,
    PeakFlag,
};
use actrader::domain::interval::Interval;
use actrader::domain::state::InstanceState;
use actrader::ids::SequenceIdGenerator;
use actrader::paths::Paths;
use actrader::policy::risk_state::PeakChoice;
use actrader::store::{
    LEGACY_RESUME_CONFIRMATION, OwnedInstance, ResumeRequest, Store, legacy_resume_to_request,
};
use time::OffsetDateTime;
use time::macros::datetime;
use uuid::Uuid;

const T0: OffsetDateTime = datetime!(2026-12-20 12:00:00 UTC);

fn id_at(millis: u64) -> Uuid {
    uuid::Builder::from_unix_timestamp_millis(1_700_000_000_000 + millis, &[7; 10]).into_uuid()
}

fn request(id: Uuid) -> ControlRequest {
    ControlRequest {
        format: 1,
        request_id: id,
        origin: Origin::CommandLine,
        requested_at: T0,
        action: ControlAction::Kill {
            choice: KillChoice::KeepPositions,
        },
        confirmation_text: "Kill and keep positions".to_owned(),
        confirmed: true,
    }
}

fn answer(id: Uuid) -> ControlAnswer {
    ControlAnswer {
        request_id: id,
        outcome: Outcome::Done,
        reason: None,
        status: ControlStatus {
            state: InstanceState::Killed,
            kill: None,
            position_qty: None,
            open_orders: Vec::new(),
            halts: Vec::new(),
        },
        answered_at: T0,
    }
}

fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn inbox_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("abc.control");
    (tmp, dir)
}

#[test]
fn a_written_request_is_private_whole_and_leaves_no_temporary_file() {
    let (_tmp, dir) = inbox_dir();
    let id = id_at(1);
    let path = inbox::write_request(&dir, &request(id)).unwrap();

    assert_eq!(path, dir.join(format!("{id}.json")));
    assert_eq!(names(&dir), vec![format!("{id}.json")]);
    assert_eq!(mode_of(&path), 0o600);
    assert_eq!(mode_of(&dir), 0o700);
    assert_eq!(
        ControlRequest::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap(),
        request(id)
    );
}

#[test]
fn a_temporary_file_is_never_read_as_a_request() {
    let (_tmp, dir) = inbox_dir();
    let id = id_at(1);
    inbox::write_request(&dir, &request(id)).unwrap();
    // What a half-finished write looks like to a reader.
    std::fs::write(dir.join(format!(".{}.json.tmp", id_at(2))), b"{\"for").unwrap();
    std::fs::write(dir.join("0193.tmp"), b"{").unwrap();

    let pending = inbox::read_pending(&dir);
    assert_eq!(pending, vec![Pending::Request(request(id))]);
}

#[test]
fn requests_are_read_in_name_order_whatever_the_write_order() {
    let (_tmp, dir) = inbox_dir();
    let ids = [id_at(30), id_at(10), id_at(50), id_at(20), id_at(40)];
    for id in ids {
        inbox::write_request(&dir, &request(id)).unwrap();
    }
    let mut sorted = ids;
    sorted.sort();
    assert_eq!(
        sorted,
        [id_at(10), id_at(20), id_at(30), id_at(40), id_at(50)]
    );

    let read: Vec<Uuid> = inbox::read_pending(&dir)
        .iter()
        .map(|p| p.request_id().unwrap())
        .collect();
    assert_eq!(read, sorted);
}

#[test]
fn the_answer_is_written_before_the_request_is_removed() {
    let (_tmp, dir) = inbox_dir();
    let id = id_at(1);
    inbox::write_request(&dir, &request(id)).unwrap();

    // The Instance crashes after the answer and before the delete: both files are on disk and
    // the request is still pending, to be answered again from the desk's remembered outcome.
    let path = inbox::write_answer(&dir, &answer(id)).unwrap();
    assert_eq!(path, dir.join(format!("{id}.answer.json")));
    assert_eq!(mode_of(&path), 0o600);
    assert_eq!(
        names(&dir),
        vec![format!("{id}.answer.json"), format!("{id}.json")]
    );
    assert_eq!(
        inbox::read_pending(&dir),
        vec![Pending::Request(request(id))]
    );

    // Writing the same answer again is harmless.
    inbox::write_answer(&dir, &answer(id)).unwrap();
    inbox::remove_request(&dir, id).unwrap();
    assert_eq!(names(&dir), vec![format!("{id}.answer.json")]);
    assert!(inbox::read_pending(&dir).is_empty());
    // Removing again is not an error.
    inbox::remove_request(&dir, id).unwrap();

    // The CLI reads the answer and removes it.
    assert_eq!(inbox::read_answer(&dir, id).unwrap(), Some(answer(id)));
    inbox::remove_answer(&dir, id).unwrap();
    assert_eq!(inbox::read_answer(&dir, id).unwrap(), None);
    inbox::remove_answer(&dir, id).unwrap();
    assert!(names(&dir).is_empty());
}

#[test]
fn an_unparseable_answer_is_an_error_not_a_panic() {
    let (_tmp, dir) = inbox_dir();
    let id = id_at(1);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{id}.answer.json")), b"nope").unwrap();
    let error = inbox::read_answer(&dir, id).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn answers_and_other_files_are_not_returned_as_requests() {
    let (_tmp, dir) = inbox_dir();
    inbox::write_answer(&dir, &answer(id_at(1))).unwrap();
    std::fs::write(dir.join("notes.txt"), b"hello").unwrap();
    std::fs::create_dir(dir.join(format!("{}.json", id_at(2)))).unwrap();
    assert!(inbox::read_pending(&dir).is_empty());
}

#[test]
fn bad_files_are_rejected_with_the_id_from_the_name_and_never_panic() {
    let (_tmp, dir) = inbox_dir();
    std::fs::create_dir_all(&dir).unwrap();

    let unconfirmed = id_at(1);
    let mut req = request(unconfirmed);
    req.confirmed = false;
    inbox::write_request(&dir, &req).unwrap();

    let unknown_field = id_at(2);
    let mut value = serde_json::to_value(request(unknown_field)).unwrap();
    value["surprise"] = serde_json::json!(true);
    std::fs::write(
        dir.join(format!("{unknown_field}.json")),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();

    let garbage = id_at(3);
    std::fs::write(dir.join(format!("{garbage}.json")), b"\xff\xfe not json").unwrap();

    let empty = id_at(4);
    std::fs::write(dir.join(format!("{empty}.json")), b"").unwrap();

    let mismatch = id_at(5);
    std::fs::write(
        dir.join(format!("{mismatch}.json")),
        serde_json::to_vec(&request(id_at(99))).unwrap(),
    )
    .unwrap();

    let nameless = dir.join("0000-not-a-uuid.json");
    std::fs::write(&nameless, serde_json::to_vec(&request(id_at(6))).unwrap()).unwrap();

    let good = id_at(7);
    inbox::write_request(&dir, &request(good)).unwrap();

    let pending = inbox::read_pending(&dir);
    assert_eq!(pending.len(), 7);
    let mut rejected: Vec<(Option<Uuid>, &str)> = Vec::new();
    for item in &pending {
        if let Pending::Rejected {
            request_id, error, ..
        } = item
        {
            rejected.push((*request_id, error.field));
        }
    }
    assert_eq!(
        rejected,
        vec![
            (None, "request_id"),
            (Some(unconfirmed), "confirmed"),
            (Some(unknown_field), "request"),
            (Some(garbage), "request"),
            (Some(empty), "request"),
            (Some(mismatch), "request_id"),
        ]
    );
    assert_eq!(pending[6], Pending::Request(request(good)));

    // A rejected file with no usable id can be discarded; one with an id is answered and removed.
    match &pending[0] {
        Pending::Rejected { file, .. } => {
            assert_eq!(file, &nameless);
            inbox::discard(file).unwrap();
            assert!(!nameless.exists());
        }
        other => panic!("expected a rejection, got {other:?}"),
    }
}

#[test]
fn an_oversized_file_is_rejected_unparsed() {
    let (_tmp, dir) = inbox_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let id = id_at(1);
    std::fs::write(dir.join(format!("{id}.json")), vec![b' '; 70 * 1024]).unwrap();
    let pending = inbox::read_pending(&dir);
    assert!(matches!(
        pending.as_slice(),
        [Pending::Rejected { request_id: Some(found), .. }] if *found == id
    ));
}

#[test]
fn a_legacy_resume_file_translates_to_a_drawdown_request() {
    let id = id_at(1);
    for (peak, flag) in [
        (PeakChoice::Reset, PeakFlag::ResetPeak),
        (PeakChoice::Keep, PeakFlag::KeepPeak),
    ] {
        let legacy = ResumeRequest {
            format: 1,
            peak,
            acknowledged: true,
            requested_at: "2026-12-20T12:00:00Z".to_owned(),
        };
        let translated = legacy_resume_to_request(&legacy, id);
        assert_eq!(translated.request_id, id);
        assert_eq!(translated.origin, Origin::CommandLine);
        assert_eq!(translated.requested_at, T0);
        assert!(translated.confirmed);
        assert_eq!(translated.confirmation_text, LEGACY_RESUME_CONFIRMATION);
        assert!(translated.confirmation_text.contains("legacy"));
        assert_eq!(
            translated.action,
            ControlAction::ResumeDrawdown {
                peak: flag,
                acknowledged: true
            }
        );
        translated.validate().unwrap();
    }
}

#[test]
fn the_owner_takes_the_legacy_resume_file_as_a_request_and_clears_it() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(home.path());
    let clock = Arc::new(ManualClock::new(T0));
    let ids = SequenceIdGenerator::new();
    let config = ResolvedConfig::with_defaults("BTC/USDT".parse().unwrap(), Interval::H1);
    let owned = OwnedInstance::create(&paths, clock.clone(), &ids, &config, None).unwrap();
    owned
        .persist_transition(InstanceState::Running, "startup complete")
        .unwrap();
    let id = owned.snapshot().id;

    // The inbox exists from the start, private.
    assert_eq!(owned.control_dir(), paths.control_dir(&id));
    assert_eq!(mode_of(owned.control_dir()), 0o700);
    assert!(owned.pending_control_requests().is_empty());
    assert!(owned.take_legacy_resume_request(&ids).is_none());

    let store = Store::new(paths.clone(), clock);
    assert!(
        store
            .request_resume(&owned.snapshot(), PeakChoice::Reset)
            .unwrap()
    );
    // The legacy file is not an inbox request.
    assert!(owned.pending_control_requests().is_empty());

    let taken = owned.take_legacy_resume_request(&ids).expect("a request");
    assert_eq!(taken.origin, Origin::CommandLine);
    assert_eq!(taken.request_id.get_version_num(), 7);
    assert_eq!(
        taken.action,
        ControlAction::ResumeDrawdown {
            peak: PeakFlag::ResetPeak,
            acknowledged: true
        }
    );
    taken.validate().unwrap();
    assert_eq!(owned.resume_request(), None, "the legacy file is cleared");
    assert!(owned.take_legacy_resume_request(&ids).is_none());

    // Requests written to the Instance's inbox are seen through the owner.
    let wanted = id_at(5);
    inbox::write_request(owned.control_dir(), &request(wanted)).unwrap();
    assert_eq!(
        owned.pending_control_requests(),
        vec![Pending::Request(request(wanted))]
    );
}
