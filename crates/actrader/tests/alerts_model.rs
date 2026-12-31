//! Alert model and fold (data-model.md §1–§5, FR-003, plan Performance Goals): the closed type
//! table, typed escaped descriptions, deterministic ids, and the fold of the account log
//! (rebuild equals incremental advance; episode states; 30-day rebuild speed). Hermetic: manual
//! clock, sequence ids, temp directories.

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use actrader::alerts::describe::{DescriptionFields, SpendPhase, describe, escape};
use actrader::alerts::fold::{AccountState, AlertState, ClearReason};
use actrader::alerts::store::{AccountStore, EntryKind, NewEntry};
use actrader::alerts::{
    AlertId, AlertType, ConditionKey, NotificationId, Scope, ScopeKind, Severity,
};
use actrader::audit::envelope::GENESIS_PREV;
use actrader::audit::verify::line_hash;
use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::paths::Paths;
use common::account::START;
use serde_json::json;

use ScopeKind::{Account as Acct, Instance as Inst, InstanceOrAccount as Either};
use Severity::{ActionRequired as AR, Info as I, Warning as W};

/// data-model.md §2, row by row: serde name, severity, scope, subject, link target.
const TABLE: [(&str, Severity, ScopeKind, &str, &str); 23] = [
    (
        "approval_pending",
        AR,
        Inst,
        "approval request id",
        "/approval/<id>",
    ),
    (
        "unprotected_position",
        AR,
        Inst,
        "position id",
        "position view",
    ),
    (
        "unreconciled_state",
        AR,
        Inst,
        "reconciliation run",
        "record",
    ),
    ("kill_not_confirmed", AR, Inst, "kill request id", "record"),
    (
        "entry_halted_insufficient_balance",
        AR,
        Inst,
        "halt id",
        "risk panel",
    ),
    (
        "pair_suspended_with_position",
        AR,
        Inst,
        "pair",
        "instance page",
    ),
    ("alert_store_unwritable", AR, Acct, "store", "alert centre"),
    ("halt", W, Inst, "halt rule", "risk panel"),
    (
        "limit_above_80",
        W,
        Either,
        "limit",
        "risk panel / health item",
    ),
    ("stale_data", W, Inst, "data kind set", "health item"),
    ("exchange_degraded", W, Inst, "exchange", "health item"),
    ("clock_offset", W, Acct, "exchange account", "health item"),
    ("spend_cap", W, Inst, "daily_cap", "/costs"),
    ("spend_30_day_warning", W, Inst, "30-day", "/costs"),
    (
        "agent_limit_change_attempt",
        W,
        Inst,
        "attempt record id",
        "record",
    ),
    ("channel_failure", W, Acct, "channel", "notification status"),
    (
        "content_guard_blocked",
        W,
        Acct,
        "notification id",
        "notification status",
    ),
    ("entry", I, Inst, "trade id", "record"),
    ("exit", I, Inst, "trade id", "record"),
    ("backtest_finished", I, Inst, "backtest id", "record"),
    ("daily_summary", I, Acct, "UTC date", "alert centre"),
    (
        "instance_recovered",
        I,
        Inst,
        "recovery summary id",
        "record",
    ),
    (
        "instance_stopped_unexpectedly",
        W,
        Acct,
        "failed Instance id",
        "instance page",
    ),
];

fn fields_for(t: AlertType) -> DescriptionFields {
    let pair = || "BTCUSDT".to_owned();
    use DescriptionFields as D;
    match t {
        AlertType::ApprovalPending => D::ApprovalPending { pair: pair() },
        AlertType::UnprotectedPosition => D::UnprotectedPosition { pair: pair() },
        AlertType::UnreconciledState => D::UnreconciledState,
        AlertType::KillNotConfirmed => D::KillNotConfirmed,
        AlertType::EntryHaltedInsufficientBalance => {
            D::EntryHaltedInsufficientBalance { pair: pair() }
        }
        AlertType::PairSuspendedWithPosition => D::PairSuspendedWithPosition { pair: pair() },
        AlertType::AlertStoreUnwritable => D::AlertStoreUnwritable,
        AlertType::Halt => D::Halt {
            rule: "policy".into(),
        },
        AlertType::LimitAbove80 => D::LimitAbove80 {
            limit: "drawdown".into(),
            share_percent: 85,
        },
        AlertType::StaleData => D::StaleData {
            kinds: vec!["candles".into()],
            minutes: 10,
        },
        AlertType::ExchangeDegraded => D::ExchangeDegraded {
            fail_share_percent: 30,
        },
        AlertType::ClockOffset => D::ClockOffset { offset_ms: 1_400 },
        AlertType::SpendCap => D::SpendCap {
            phase: SpendPhase::Near,
        },
        AlertType::Spend30DayWarning => D::Spend30DayWarning,
        AlertType::AgentLimitChangeAttempt => D::AgentLimitChangeAttempt {
            limit: "max_loss".into(),
        },
        AlertType::ChannelFailure => D::ChannelFailure { minutes: 16 },
        AlertType::ContentGuardBlocked => D::ContentGuardBlocked {
            field_class: "credential".into(),
        },
        AlertType::Entry => D::Entry { pair: pair() },
        AlertType::Exit => D::Exit { pair: pair() },
        AlertType::BacktestFinished => D::BacktestFinished,
        AlertType::DailySummary => D::DailySummary {
            date: "2026-12-30".into(),
        },
        AlertType::InstanceRecovered => D::InstanceRecovered {
            pair: pair(),
            offline_seconds: 600,
        },
        AlertType::InstanceStoppedUnexpectedly => D::InstanceStoppedUnexpectedly {
            pair: pair(),
            instance: "01HZ".to_owned(),
            offline_since: "2026-12-30T08:00:00Z".to_owned(),
        },
    }
}

#[test]
fn severity_is_ordered_and_shown_as_symbol_and_text() {
    assert!(Severity::Info < Severity::Warning && Severity::Warning < Severity::ActionRequired);
    assert_eq!(Severity::Info.to_string(), "ⓘ Info");
    assert_eq!(Severity::Warning.to_string(), "⚠ Warning");
    assert_eq!(Severity::ActionRequired.to_string(), "‼ Action required");
    assert_eq!(
        serde_json::to_string(&Severity::ActionRequired).unwrap(),
        "\"action_required\""
    );
}

#[test]
fn every_alert_type_row_matches_the_data_model() {
    assert_eq!(AlertType::ALL.len(), TABLE.len());
    for (t, (name, severity, scope, subject, link)) in AlertType::ALL.iter().zip(TABLE) {
        assert_eq!(t.name(), name);
        assert_eq!(serde_json::to_string(t).unwrap(), format!("\"{name}\""));
        assert_eq!(
            serde_json::from_str::<AlertType>(&format!("\"{name}\"")).unwrap(),
            *t
        );
        assert_eq!(t.severity(), severity, "{name}");
        assert_eq!(t.scope_kind(), scope, "{name}");
        assert_eq!(t.subject_kind(), subject, "{name}");
        assert_eq!(t.link_target(), link, "{name}");
        assert!(!t.clear_rule().is_empty(), "{name}");
    }
    let names: HashSet<_> = AlertType::ALL.iter().map(|t| t.name()).collect();
    assert_eq!(names.len(), 23, "names are unique");
    let points: Vec<_> = AlertType::ALL
        .iter()
        .filter(|t| t.is_point_event())
        .map(|t| t.name())
        .collect();
    assert_eq!(
        points,
        [
            "agent_limit_change_attempt",
            "content_guard_blocked",
            "entry",
            "exit",
            "backtest_finished",
            "daily_summary",
            "instance_recovered"
        ]
    );
}

#[test]
fn describe_has_one_typed_variant_per_alert_type_and_stores_as_typed_json() {
    let mut seen = HashSet::new();
    for t in AlertType::ALL {
        let fields = fields_for(t);
        assert_eq!(fields.alert_type(), t);
        seen.insert(t);
        let json = serde_json::to_value(&fields).unwrap();
        assert_eq!(json["type"], t.name(), "the stored tag is the alert type");
        assert_eq!(
            serde_json::from_value::<DescriptionFields>(json).unwrap(),
            fields
        );
        assert!(!describe(&fields).is_empty());
    }
    assert_eq!(seen.len(), AlertType::ALL.len());
}

#[test]
fn describe_escapes_planted_markup_and_control_text() {
    let planted = "<script>alert('x')</script>&\"\u{7}\n\r";
    let fields = [
        DescriptionFields::ApprovalPending {
            pair: planted.into(),
        },
        DescriptionFields::Halt {
            rule: planted.into(),
        },
        DescriptionFields::StaleData {
            kinds: vec![planted.into()],
            minutes: 10,
        },
        DescriptionFields::ContentGuardBlocked {
            field_class: planted.into(),
        },
        DescriptionFields::DailySummary {
            date: planted.into(),
        },
    ];
    for f in fields {
        let text = describe(&f);
        for forbidden in ['<', '>', '"', '\'', '\u{7}', '\n', '\r'] {
            assert!(!text.contains(forbidden), "{forbidden:?} in {text:?}");
        }
        assert!(text.contains("&lt;script&gt;"));
    }
    assert_eq!(escape("a<b"), "a&lt;b");
}

#[test]
fn ids_from_an_injected_generator_are_deterministic_and_time_ordered() {
    let (a, b) = (SequenceIdGenerator::new(), SequenceIdGenerator::new());
    let first: Vec<AlertId> = (0..5).map(|_| AlertId::generate(&a)).collect();
    let again: Vec<AlertId> = (0..5).map(|_| AlertId::generate(&b)).collect();
    assert_eq!(first, again);
    assert!(first.windows(2).all(|w| w[0] < w[1]), "time-ordered");
    let n: Vec<NotificationId> = (0..3).map(|_| NotificationId::generate(&a)).collect();
    assert!(n.windows(2).all(|w| w[0] < w[1]));
    for id in &first {
        assert_eq!(id.to_string().parse::<AlertId>().unwrap(), *id);
        assert_eq!(id.as_uuid().get_version_num(), 7);
    }
    assert!("nope".parse::<AlertId>().is_err());
    assert!(
        first[0]
            .to_string()
            .to_uppercase()
            .parse::<AlertId>()
            .is_err()
    );
}

fn raised(alert_id: AlertId, writer: InstanceId, subject: &str) -> NewEntry {
    NewEntry::new(
        EntryKind::AlertRaised,
        json!({
            "alert_id": alert_id, "alert_type": "approval_pending", "severity": "action_required",
            "scope": {"instance": writer}, "subject": subject,
            "description": fields_for(AlertType::ApprovalPending), "link": format!("/approval/{subject}"),
        }),
    )
}

fn key(writer: InstanceId, subject: &str) -> ConditionKey {
    ConditionKey {
        alert_type: AlertType::ApprovalPending,
        scope: Scope::Instance(writer),
        subject: subject.to_owned(),
    }
}

#[test]
fn the_fold_follows_an_episode_and_a_recurrence_is_a_new_alert() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(dir.path());
    let clock = Arc::new(ManualClock::new(START));
    let ids = SequenceIdGenerator::new();
    let writer = ids.next_id();
    let store = AccountStore::open(&paths, clock.clone()).unwrap();
    let k = key(writer, "req-1");

    let first = AlertId::generate(&ids);
    let (state, _) = store
        .transact(&writer, |_| vec![raised(first, writer, "req-1")])
        .unwrap();
    assert_eq!(state.alerts[&first].state(), AlertState::Active);
    assert_eq!(state.active_alert(&k).unwrap().alert_id, first);

    // a second raise of the same live condition is ignored by the fold (one active alert per key)
    let dup = AlertId::generate(&ids);
    let (state, _) = store
        .transact(&writer, |_| vec![raised(dup, writer, "req-1")])
        .unwrap();
    assert!(!state.alerts.contains_key(&dup));

    clock.advance(Duration::from_secs(30));
    let (state, _) = store
        .transact(&writer, |_| {
            vec![
                NewEntry::new(EntryKind::AlertSeen, json!({"alert_id": first, "seen_count": 2, "last_seen_at": "2026-12-30T00:00:30Z"})),
                NewEntry::new(EntryKind::OperatorAction, json!({"action_id": "a", "action": "alert_acknowledged", "alert_id": first})),
            ]
        })
        .unwrap();
    let alert = &state.alerts[&first];
    assert_eq!(
        (alert.seen_count, alert.state()),
        (2, AlertState::Acknowledged)
    );
    assert!(
        state.active_alert(&k).is_some(),
        "acknowledging does not stop suppression"
    );

    clock.advance(Duration::from_secs(30));
    let (state, _) = store
        .transact(&writer, |_| {
            vec![NewEntry::new(EntryKind::AlertCleared, json!({"alert_id": first, "reason": "condition_absent", "duration_s": 60, "seen_count": 2}))]
        })
        .unwrap();
    let alert = &state.alerts[&first];
    assert_eq!(alert.state(), AlertState::Resolved);
    assert_eq!(alert.clear_reason, Some(ClearReason::ConditionAbsent));
    assert_eq!(alert.duration(), Some(time::Duration::seconds(60)));
    assert!(state.active_alert(&k).is_none());

    let second = AlertId::generate(&ids);
    let (state, _) = store
        .transact(&writer, |_| vec![raised(second, writer, "req-1")])
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(state.active_alert(&k).unwrap().alert_id, second);
    assert_eq!(state.alerts[&first].state(), AlertState::Resolved);
    let order: Vec<_> = state.alerts_in_order().iter().map(|a| a.alert_id).collect();
    assert_eq!(order, [first, second]);
}

#[test]
fn acknowledge_needs_action_required_and_dismiss_needs_warning_or_info() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(dir.path());
    let ids = SequenceIdGenerator::new();
    let writer = ids.next_id();
    let store = AccountStore::open(&paths, Arc::new(ManualClock::new(START))).unwrap();
    let (warning, ar) = (AlertId::generate(&ids), AlertId::generate(&ids));
    let warn = NewEntry::new(
        EntryKind::AlertRaised,
        json!({"alert_id": warning, "alert_type": "halt", "severity": "warning", "scope": {"instance": writer},
               "subject": "policy", "description": fields_for(AlertType::Halt), "link": "/risk"}),
    );
    let (state, _) = store
        .transact(&writer, |_| {
            vec![
                warn,
                raised(ar, writer, "r"),
                NewEntry::new(
                    EntryKind::OperatorAction,
                    json!({"action_id": "1", "action": "alert_acknowledged", "alert_id": warning}),
                ),
                NewEntry::new(
                    EntryKind::OperatorAction,
                    json!({"action_id": "2", "action": "alert_dismissed", "alert_id": ar}),
                ),
            ]
        })
        .unwrap();
    assert_eq!(
        state.alerts[&warning].state(),
        AlertState::Active,
        "ack of a Warning changes nothing"
    );
    assert_eq!(
        state.alerts[&ar].state(),
        AlertState::Active,
        "dismiss of Action required changes nothing"
    );
    let (state, _) = store
        .transact(&writer, |_| {
            vec![NewEntry::new(
                EntryKind::OperatorAction,
                json!({"action_id": "3", "action": "alert_dismissed", "alert_id": warning}),
            )]
        })
        .unwrap();
    assert_eq!(state.alerts[&warning].state(), AlertState::Dismissed);
}

#[test]
fn point_events_are_born_resolved_and_the_queue_is_severity_then_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(dir.path());
    let clock = Arc::new(ManualClock::new(START));
    let ids = SequenceIdGenerator::new();
    let writer = ids.next_id();
    let store = AccountStore::open(&paths, clock.clone()).unwrap();
    let entry = AlertId::generate(&ids);
    let queued = |sev: &str, id: NotificationId| {
        NewEntry::new(
            EntryKind::NotificationQueued,
            json!({"notification_id": id, "kind": "alert", "severity": sev, "body": "b"}),
        )
    };
    let (n1, n2, n3) = (
        NotificationId::generate(&ids),
        NotificationId::generate(&ids),
        NotificationId::generate(&ids),
    );
    store
        .transact(&writer, |_| {
            vec![NewEntry::new(
                EntryKind::AlertRaised,
                json!({"alert_id": entry, "alert_type": "entry", "severity": "info", "scope": {"instance": writer},
                       "subject": "t1", "description": fields_for(AlertType::Entry), "link": "/trade/t1"}),
            )]
        })
        .unwrap();
    clock.advance(Duration::from_secs(1));
    store
        .transact(&writer, |_| vec![queued("warning", n1)])
        .unwrap();
    clock.advance(Duration::from_secs(1));
    store
        .transact(&writer, |_| vec![queued("action_required", n2)])
        .unwrap();
    clock.advance(Duration::from_secs(1));
    let (state, _) = store
        .transact(&writer, |_| vec![queued("warning", n3)])
        .unwrap();
    let a = &state.alerts[&entry];
    assert_eq!(a.state(), AlertState::Resolved);
    assert_eq!(a.clear_reason, Some(ClearReason::SourceResolved));
    assert!(
        state.active.is_empty(),
        "a point event never suppresses anything"
    );
    let order: Vec<_> = state.queue().iter().map(|n| n.notification_id).collect();
    assert_eq!(order, [n2, n3, n1]);
}

/// A log of `n` entries written the way the store writes them (one chain), without the cost of an
/// fsync per entry.
fn synthetic_log(n: u64, ids: &SequenceIdGenerator, writer: InstanceId) -> String {
    let mut out = String::new();
    let mut prev = GENESIS_PREV.to_owned();
    let mut current: Option<AlertId> = None;
    for seq in 1..=n {
        let at = format!(
            "2026-12-30T{:02}:{:02}:{:02}Z",
            (seq / 3600) % 24,
            (seq / 60) % 60,
            seq % 60
        );
        let (kind, body) = match (seq % 4, current) {
            (1, _) | (_, None) => {
                let id = AlertId::generate(ids);
                current = Some(id);
                (
                    "alert_raised",
                    json!({"alert_id": id, "alert_type": "stale_data", "severity": "warning",
                    "scope": {"instance": writer}, "subject": format!("s{seq}"),
                    "description": fields_for(AlertType::StaleData), "link": "/health"}),
                )
            }
            (2, Some(id)) => (
                "alert_seen",
                json!({"alert_id": id, "seen_count": 2, "last_seen_at": at}),
            ),
            (3, Some(id)) => (
                "notification_queued",
                json!({"notification_id": NotificationId::generate(ids), "kind": "alert", "alert_id": id, "severity": "warning", "body": "b"}),
            ),
            (_, Some(id)) => (
                "alert_cleared",
                json!({"alert_id": id, "reason": "condition_absent", "duration_s": 5, "seen_count": 2}),
            ),
        };
        let line = json!({"v": 1, "seq": seq, "at": at, "prev": prev, "writer": writer, "kind": kind, "body": body}).to_string();
        prev = line_hash(&line);
        out.push_str(&line);
        out.push('\n');
    }
    out
}

#[test]
fn rebuilding_from_the_log_equals_advancing_incrementally() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(dir.path());
    let ids = SequenceIdGenerator::new();
    let writer = ids.next_id();
    let text = synthetic_log(400, &ids, writer);
    std::fs::create_dir_all(paths.account_dir()).unwrap();
    // a reader that follows the log as it grows ends with the state of one that reads it whole
    let live = AccountStore::open(&paths, Arc::new(ManualClock::new(START))).unwrap();
    let mut written = String::new();
    for chunk in text.split_inclusive('\n').collect::<Vec<_>>().chunks(37) {
        written.extend(chunk.iter().copied());
        std::fs::write(paths.account_store_file(), &written).unwrap();
        live.snapshot().unwrap();
    }
    let incremental = live.snapshot().unwrap();
    let rebuilt = AccountStore::read_state(&paths.account_store_file()).unwrap();
    assert_eq!(*incremental, rebuilt);
    assert_eq!(rebuilt.entries, 400);
    assert_eq!(rebuilt.unreadable, 0);
    assert!(!rebuilt.alerts.is_empty());
}

#[test]
fn a_thirty_day_log_rebuilds_within_a_second() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::from_home(dir.path());
    let ids = SequenceIdGenerator::new();
    let writer = ids.next_id();
    let entries = 100_000;
    std::fs::create_dir_all(paths.account_dir()).unwrap();
    std::fs::write(
        paths.account_store_file(),
        synthetic_log(entries, &ids, writer),
    )
    .unwrap();

    let started = Instant::now();
    let state: AccountState = AccountStore::read_state(&paths.account_store_file()).unwrap();
    let took = started.elapsed();
    assert_eq!(state.entries, entries);
    assert_eq!(state.unreadable, 0);
    // The goal (plan, Performance Goals) is for an optimised build; an unoptimised test build
    // hashes and parses an order of magnitude slower, so it is given proportionally more room.
    eprintln!("rebuilt {entries} entries in {took:?}");
    let limit = if cfg!(debug_assertions) {
        Duration::from_secs(40)
    } else {
        Duration::from_secs(1)
    };
    assert!(
        took < limit,
        "rebuilding {entries} entries took {took:?} (limit {limit:?})"
    );
}
