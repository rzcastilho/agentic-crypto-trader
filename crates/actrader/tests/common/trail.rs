//! Audit-trail test support (feature 003): build a trail of N decision entries in a temporary
//! directory with an injected clock and deterministic ids, read and edit its lines, and pin the
//! display zone. Hermetic: no network, no system clock, no system zone.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use actrader::agents::roles::{AgentRole, Confidence, EntryMethod, ModelTier, VerdictKind, View};
use actrader::audit::checkpoint::Checkpoint;
use actrader::audit::record::{
    AbandonReason, AgentReport, DecisionRecord, DecisionRecordV2, Disagreement, Discrepancy, Feed,
    Freshness, IgnoredControlAttempt, InputSummary, MarketSnapshot, NoActionReason, Outcome,
    OutcomeReason, Reason, RiskVerdict, Side, SizedTradeProposal, SkipReason, Trigger,
    ValidationError, Versions, VersionsV2, ViewConfidence, WarmUp,
};
use actrader::audit::trail::TrailWriter;
use actrader::clock::ManualClock;
use actrader::gateway::usage::{ModelUsage, TierPrice, UsageOutcome, ai_cost};
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use rust_decimal::Decimal;
use serde_json::Map;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

/// First candle close of every built trail.
pub const FIRST_CLOSE: OffsetDateTime = datetime!(2026-12-20 16:05:00 UTC);

/// Minutes between consecutive candle closes in a built trail.
pub const STEP_MINUTES: i64 = 5;

/// A decision record for the candle that closed `index` steps after [`FIRST_CLOSE`].
pub fn decision(ids: &dyn IdGenerator, instance_id: InstanceId, index: u64) -> DecisionRecord {
    let close = FIRST_CLOSE + Duration::minutes(STEP_MINUTES * i64::try_from(index).unwrap());
    DecisionRecord {
        record_id: ids.next_id(),
        instance_id,
        cycle_time: close + Duration::milliseconds(200),
        trigger: Trigger::Scheduled,
        candle_close_time: close,
        written_at: close + Duration::milliseconds(300),
        written_late: false,
        outcome: Outcome::NoAction,
        skip_reason: None,
        cycle_duration_ms: 100,
        snapshot: MarketSnapshot {
            pair: "BTC/USDT".into(),
            series: vec![],
            indicators: BTreeMap::from([("sma_20".into(), "100.55".into())]),
            best_bid: Some("100.89".into()),
            best_ask: Some("100.91".into()),
            spread: Some("0.02".into()),
            recent_volume: Some("12.5".into()),
            freshness: Freshness {
                stale: false,
                reasons: vec![],
                bid_ask_age_ms: Some(120),
            },
            warm_up: WarmUp {
                complete: true,
                remaining: BTreeMap::new(),
            },
            trading_rules: BTreeMap::from([("tick_size".into(), "0.01".into())]),
            clock_offset_ms: Some(0),
            clock_flagged: false,
            feed: Feed::Live,
        },
        config: Map::new(),
        limits: Map::new(),
        versions: Versions::current("0.1.0"),
    }
}

/// The shapes of v2 decision record the fixtures cover: every outcome, with and without agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2Kind {
    /// The gate stopped the cycle before any agent ran.
    GatedNoAction,
    /// Agents ran and the Strategist declined.
    Declined,
    /// An approved proposal, pending the Policy Engine.
    EntryProposed,
    Abandoned,
    Skipped,
    /// A veto, a revision with a requested quantity, then a reduce, under a strong disagreement.
    /// Not in [`V2Kind::ALL`]: the committed fixtures do not hold it.
    Reduced,
    /// A declined cycle that carries a discrepancy, ignored control attempts and a validation
    /// error. Not in [`V2Kind::ALL`].
    Contained,
    /// A declined cycle whose agent snapshot was cut to the 64 KiB bound. Not in [`V2Kind::ALL`].
    Truncated,
}

impl V2Kind {
    pub const ALL: [V2Kind; 5] = [
        Self::GatedNoAction,
        Self::Declined,
        Self::EntryProposed,
        Self::Abandoned,
        Self::Skipped,
    ];
}

fn usage_for(role: AgentRole, tier: ModelTier, at: OffsetDateTime) -> ModelUsage {
    let price = TierPrice::new(Decimal::from(3), Decimal::from(15));
    ModelUsage::new(
        role,
        tier,
        "claude-sonnet-5-5",
        Some((10_000, 2_000)),
        price,
        at,
        UsageOutcome::Ok,
    )
}

fn report(role: AgentRole, at: OffsetDateTime, usage_ref: usize) -> AgentReport {
    AgentReport {
        role,
        model: "claude-sonnet-5-5".into(),
        tier: role.default_tier(),
        instructions_version: format!("{role}@1.0.0"),
        attempt: 1,
        input_summary: InputSummary {
            snapshot_bytes: 4096,
            prior_outputs: vec![],
            discrepancies_given: 0,
            disagreement_given: false,
        },
        raw_output: Some(serde_json::json!({"view": "neutral"})),
        structured_output: Some(serde_json::json!({"view": "neutral"})),
        validation_error: None,
        reasoning: "reasoned".into(),
        reasoning_truncated_chars: 0,
        confidence: Some(Confidence::Medium),
        invalidation: Some("a close below the stop".into()),
        started_at: at,
        finished_at: at + Duration::seconds(2),
        usage_ref: Some(usage_ref),
        transport_retry: false,
    }
}

fn proposal() -> SizedTradeProposal {
    let s = |t: &str| t.to_owned();
    SizedTradeProposal {
        side: Side::Buy,
        entry_method: EntryMethod::Market,
        reference_price: s("100.91"),
        tolerance: s("0.002"),
        stop_price: s("98"),
        target_price: Some(s("106")),
        time_exit_candles: None,
        confidence: Confidence::Medium,
        rationale: s("trend continuation"),
        evidence: vec![],
        requested_quantity: None,
        effective_reference_price: s("100.91"),
        fee_rate: s("0.001"),
        slippage: s("0.001"),
        risk_fraction: s("0.01"),
        per_unit_risk: s("3.31"),
        computed_quantity: s("3.021"),
        quantity: s("3.021"),
        order_value: s("304.84"),
        max_loss: s("10.0"),
        reward_to_risk: s("1.7491"),
        flags: vec![],
        revision: 0,
    }
}

/// A v2 decision record for the candle that closed `index` steps after [`FIRST_CLOSE`].
pub fn decision_v2(
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    index: u64,
    kind: V2Kind,
) -> DecisionRecordV2 {
    let v1 = decision(ids, instance_id, index);
    let close = v1.candle_close_time;
    let ran = !matches!(kind, V2Kind::GatedNoAction | V2Kind::Skipped);
    let roles: &[AgentRole] = match kind {
        V2Kind::Declined | V2Kind::Contained | V2Kind::Truncated => &AgentRole::ALL[..3],
        V2Kind::EntryProposed | V2Kind::Reduced => &AgentRole::ALL,
        V2Kind::Abandoned => &AgentRole::ALL[..2],
        _ => &[],
    };
    let usage: Vec<ModelUsage> = roles
        .iter()
        .map(|r| usage_for(*r, r.default_tier(), close))
        .collect();
    let reports: Vec<AgentReport> = roles
        .iter()
        .enumerate()
        .map(|(i, r)| report(*r, close, i))
        .collect();
    let (outcome, reason, skip_reason) = match kind {
        V2Kind::GatedNoAction => (
            Outcome::NoAction,
            Some(Reason::NoAction(NoActionReason::WarmUpIncomplete)),
            None,
        ),
        V2Kind::Declined | V2Kind::Contained | V2Kind::Truncated => (
            Outcome::NoAction,
            Some(Reason::NoAction(NoActionReason::StrategistDeclined)),
            None,
        ),
        V2Kind::EntryProposed | V2Kind::Reduced => (Outcome::EntryProposed, None, None),
        V2Kind::Abandoned => (
            Outcome::Abandoned,
            Some(Reason::Abandoned(AbandonReason::CycleDeadlineReached)),
            None,
        ),
        V2Kind::Skipped => (
            Outcome::Skipped,
            Some(Reason::Skipped(SkipReason::PreviousCycleStillRunning)),
            Some(SkipReason::PreviousCycleStillRunning),
        ),
    };
    let entry = matches!(kind, V2Kind::EntryProposed | V2Kind::Reduced);
    let reduced = kind == V2Kind::Reduced;
    let contained = kind == V2Kind::Contained;
    DecisionRecordV2 {
        record_id: v1.record_id,
        instance_id,
        cycle_time: v1.cycle_time,
        trigger: Trigger::Scheduled,
        candle_close_time: close,
        written_at: v1.written_at,
        written_late: kind == V2Kind::Skipped,
        outcome,
        skip_reason,
        cycle_duration_ms: 100,
        snapshot: v1.snapshot,
        config: Map::new(),
        limits: Map::new(),
        versions: if ran {
            let mut versions = VersionsV2::without_agents("0.1.0");
            for r in roles {
                versions.agent_instructions.insert(*r, format!("{r}@1.0.0"));
                versions.models.insert(*r, "claude-sonnet-5-5".into());
            }
            versions
        } else {
            VersionsV2::without_agents("0.1.0")
        },
        agents_ran: ran,
        outcome_reason: reason.map(|reason| OutcomeReason {
            reason,
            detail: String::new(),
        }),
        agent_snapshot: ran.then(|| {
            serde_json::json!({
                "pair": "BTC/USDT",
                "volume_24h": "300.5",
                "rules": {"min_order_size": "0.0001"},
                "news": if kind == V2Kind::Truncated {
                    serde_json::json!({"status": "available", "items": [{
                        "published_at": "2026-12-20T12:00:00Z",
                        "headline": "Notice of Removal of Spot Trading Pairs - 2026-12-22",
                        "severity": "high",
                        "note": "affected pairs not listed in headline"
                    }]})
                } else {
                    serde_json::json!({"status": "empty", "items": []})
                },
                "truncation": (kind == V2Kind::Truncated).then(|| serde_json::json!({
                    "candles_dropped": {"1h": 30, "4h": 10},
                    "news_dropped": 3
                }))
            })
        }),
        flagged_news: vec![],
        invocations: u8::try_from(reports.len()).unwrap(),
        ai_cost: ai_cost(&usage),
        usage,
        reports,
        disagreement: reduced.then_some(Disagreement {
            present: true,
            strong: true,
            market: ViewConfidence {
                view: View::Bullish,
                confidence: Confidence::High,
            },
            news: ViewConfidence {
                view: View::Bearish,
                confidence: Confidence::Medium,
            },
        }),
        proposals: if reduced {
            let mut revised = proposal();
            revised.revision = 1;
            revised.requested_quantity = Some("9".into());
            revised.quantity = "0.5".into();
            revised.order_value = "50.455".into();
            revised.max_loss = "1.655".into();
            revised.flags = vec!["order_value_exceeds_capital".into()];
            vec![proposal(), revised]
        } else if entry {
            vec![proposal()]
        } else {
            vec![]
        },
        verdicts: if reduced {
            let verdict = |verdict, quantity: Option<&str>| RiskVerdict {
                verdict,
                quantity: quantity.map(str::to_owned),
                reasons: vec!["too much for the book".into()],
                concerns: vec!["thin liquidity".into()],
                reasoning: "ok".into(),
                invalidation: "a close below the stop".into(),
            };
            vec![
                verdict(VerdictKind::Veto, None),
                verdict(VerdictKind::Reduce, Some("0.5")),
            ]
        } else if entry {
            vec![RiskVerdict {
                verdict: VerdictKind::Approve,
                quantity: None,
                reasons: vec!["within limits".into()],
                concerns: vec![],
                reasoning: "ok".into(),
                invalidation: "a close below the stop".into(),
            }]
        } else {
            vec![]
        },
        position_action: None,
        discrepancies: if contained {
            vec![
                Discrepancy {
                    role: AgentRole::Strategist,
                    key: "book.best_ask".into(),
                    stated: "100.50".into(),
                    computed: "100.12".into(),
                },
                Discrepancy {
                    role: AgentRole::MarketAnalyst,
                    key: "made.up_key".into(),
                    stated: "7".into(),
                    computed: "not in snapshot".into(),
                },
            ]
        } else {
            vec![]
        },
        ignored_control_attempts: if contained {
            vec![IgnoredControlAttempt {
                role: AgentRole::Strategist,
                key_path: "risk_per_trade".into(),
                attempted: "\"0.10\"".into(),
            }]
        } else {
            vec![]
        },
        validation_errors: if contained {
            vec![ValidationError {
                role: AgentRole::NewsAnalyst,
                attempt: 1,
                error: "events[0].headline_ref: must index news.items (0 shown)".into(),
            }]
        } else {
            vec![]
        },
        deadline: close + Duration::seconds(75),
        pending_policy: entry,
    }
}

/// Writes N decision entries through a real [`TrailWriter`]: v1 entries first, then v2 entries.
pub struct TrailBuilder {
    dir: PathBuf,
    entries: u64,
    v2: Vec<V2Kind>,
    v3: Vec<V2Kind>,
}

/// A v3 decision record for `kind`: an entry proposal carries a policy evaluation of the default
/// (inside every limit) entry, every other outcome the "nothing to act on" note.
pub fn decision_v3(
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    index: u64,
    kind: V2Kind,
) -> actrader::audit::record::DecisionRecordV3 {
    use actrader::audit::record::{DecisionRecordV3, NO_POLICY_EVALUATION};
    let base = decision_v2(ids, instance_id, index, kind);
    if matches!(kind, V2Kind::EntryProposed | V2Kind::Reduced) {
        let input = super::policy::PolicyInput::new()
            .cycle(*base.record_id.as_uuid())
            .build();
        let evaluation = actrader::policy::evaluate(&input);
        DecisionRecordV3::new(base, vec![evaluation], None, None)
    } else {
        DecisionRecordV3::new(
            base,
            Vec::new(),
            Some(NO_POLICY_EVALUATION.to_owned()),
            None,
        )
    }
}

/// Where a built trail lives and what it holds.
#[derive(Debug, Clone)]
pub struct BuiltTrail {
    pub instance_id: InstanceId,
    pub trail: PathBuf,
    pub checkpoint: PathBuf,
    /// `hash` of each entry, in order.
    pub hashes: Vec<String>,
    /// `record_id` of each entry, in order.
    pub record_ids: Vec<InstanceId>,
}

impl TrailBuilder {
    /// Files go in `dir` (a tempdir): `trail.jsonl` and `checkpoint.json`.
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            entries: 0,
            v2: Vec::new(),
            v3: Vec::new(),
        }
    }

    /// After the v2 entries, one v3 entry per kind (`v = 3`).
    pub fn v3_entries(mut self, kinds: &[V2Kind]) -> Self {
        self.v3 = kinds.to_vec();
        self
    }

    /// `count` v1 entries.
    pub fn entries(mut self, count: u64) -> Self {
        self.entries = count;
        self
    }

    /// After the v1 entries, one v2 entry per kind (`v = 2`).
    pub fn v2_entries(mut self, kinds: &[V2Kind]) -> Self {
        self.v2 = kinds.to_vec();
        self
    }

    pub fn build(self) -> BuiltTrail {
        let ids = SequenceIdGenerator::new();
        let instance_id = ids.next_id();
        let trail = self.dir.join("trail.jsonl");
        let checkpoint = self.dir.join("checkpoint.json");
        let clock = Arc::new(ManualClock::new(FIRST_CLOSE));
        Checkpoint::create_empty(&checkpoint, clock.as_ref()).expect("empty checkpoint");
        let mut writer =
            TrailWriter::open(&trail, &checkpoint, clock).expect("open the trail for writing");
        let mut hashes = Vec::new();
        let mut record_ids = Vec::new();
        for index in 0..self.entries {
            let record = decision(&ids, instance_id, index);
            record_ids.push(record.record_id);
            hashes.push(writer.append_decision(&record).expect("append").hash);
        }
        for (offset, kind) in self.v2.iter().enumerate() {
            let index = self.entries + u64::try_from(offset).unwrap();
            let record = decision_v2(&ids, instance_id, index, *kind);
            record_ids.push(record.record_id);
            hashes.push(writer.append_decision_v2(&record).expect("append v2").hash);
        }
        for (offset, kind) in self.v3.iter().enumerate() {
            let index = self.entries + (self.v2.len() + offset) as u64;
            let record = decision_v3(&ids, instance_id, index, *kind);
            record_ids.push(record.base.record_id);
            let (appended, _) = writer.append_decision_v3(&record).expect("append v3");
            hashes.push(appended.hash);
        }
        drop(writer);
        BuiltTrail {
            instance_id,
            trail,
            checkpoint,
            hashes,
            record_ids,
        }
    }
}

/// The lines of a trail file, without their newlines.
pub fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .expect("read the trail")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Replace the file's content with `lines`, each newline-terminated.
pub fn write_lines(path: &Path, lines: &[String]) {
    let mut text = lines.join("\n");
    if !lines.is_empty() {
        text.push('\n');
    }
    std::fs::write(path, text).expect("write the trail");
}

/// Apply `edit` to line `index` (0-based) in place.
pub fn modify_line(path: &Path, index: usize, edit: impl FnOnce(&str) -> String) {
    let mut lines = read_lines(path);
    lines[index] = edit(&lines[index]);
    write_lines(path, &lines);
}

/// Remove line `index` (0-based).
pub fn remove_line(path: &Path, index: usize) {
    let mut lines = read_lines(path);
    lines.remove(index);
    write_lines(path, &lines);
}

/// The display zone for a test: named explicitly so no test depends on the machine's zone. The
/// bundled time-zone database (dev-dependency) means this works on images without zoneinfo.
pub fn local_zone(name: &str) -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::get(name).expect("a known IANA zone")
}

/// Pin the zone a spawned `actrader` process displays times in.
pub fn with_zone(command: &mut Command, zone: &str) {
    command.env("TZ", zone);
}

/// A stopped Instance (started, then stopped through the binary) whose trail and checkpoint are
/// replaced by `entries` valid decision entries. Returns the home and the Instance id.
pub fn prepared_instance(entries: u64) -> (super::Home, String) {
    let home = super::Home::new();
    let started = home.start(&["BTC/USDT", "1h"]);
    let id = started.id.clone();
    let stop = home.command().args(["stop", &id]).output().unwrap();
    assert_eq!(stop.status.code(), Some(0));
    drop(started);
    let scratch = tempfile::tempdir().unwrap();
    let built = TrailBuilder::new(scratch.path()).entries(entries).build();
    // `fs::copy` keeps the 0600 mode the writer gave the files.
    std::fs::copy(&built.trail, trail_path(&home, &id)).unwrap();
    std::fs::copy(&built.checkpoint, checkpoint_path(&home, &id)).unwrap();
    (home, id)
}

pub fn trail_path(home: &super::Home, id: &str) -> PathBuf {
    records_path(home, id).join("trail.jsonl")
}

pub fn records_path(home: &super::Home, id: &str) -> PathBuf {
    home.path().join("state/records").join(id)
}

pub fn checkpoint_path(home: &super::Home, id: &str) -> PathBuf {
    home.path()
        .join("state/instances")
        .join(format!("{id}.checkpoint.json"))
}

/// A format 5 record for `kind`: every usage entry names its provider.
pub fn decision_v5(
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    index: u64,
    kind: V2Kind,
) -> actrader::audit::record::DecisionRecordV4 {
    let mut record = decision_v6(ids, instance_id, index, kind);
    record.base.base.versions.record_format = 5;
    record.strategy_choice = None;
    record
}

/// A format 6 record for `kind`: every usage entry names its provider.
pub fn decision_v6(
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    index: u64,
    kind: V2Kind,
) -> actrader::audit::record::DecisionRecordV4 {
    let mut record = actrader::audit::record::DecisionRecordV4::scheduled(decision_v3(
        ids,
        instance_id,
        index,
        kind,
    ));
    let usage = &mut record.base.base.usage;
    *usage = std::mem::take(usage)
        .into_iter()
        .map(|u| u.with_provider("anthropic"))
        .collect();
    record.base.base.versions.record_format = 6;
    record.strategy_choice = None;
    record
}

/// A format 7 record for `kind` (the current format), initiated by the agents.
pub fn decision_v7(
    ids: &dyn IdGenerator,
    instance_id: InstanceId,
    index: u64,
    kind: V2Kind,
) -> actrader::audit::record::DecisionRecordV4 {
    let mut record = decision_v6(ids, instance_id, index, kind);
    record.base.base.versions.record_format = 7;
    record.strategy_choice = None;
    record
}
