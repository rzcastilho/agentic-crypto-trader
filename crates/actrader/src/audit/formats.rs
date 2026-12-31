//! Read-side decoders of the stored record formats (research A7).
//!
//! The chain covers the stored bytes, so a trail is never rewritten when the format moves on:
//! each supported version keeps one decoder here, and newer versions add a decoder plus an
//! upgrade on read. A line from a version newer than this program knows is reported before any
//! hash check, so it is never mistaken for tampering (SC-009).
//!
//! # Read-side upgrade path (FR-034, FR-035)
//!
//! `v1 → v2`: [`decode_envelope`] and [`decode_entry`] dispatch on `Envelope.v` to `entry_v1` or
//! `entry_v2`; [`decode_decision`] gives a reader one in-memory type (`DecisionRecordV2`) for
//! both, upgrading a v1 record on read. Trails already on disk are never rewritten, because the
//! hash chain covers their stored bytes. The committed `tests/fixtures/audit/trail-v1/` fixture
//! and its tests stay green: it is the proof that an old trail still verifies. It is never
//! regenerated. `v2 → v3` (feature 005) repeats the pattern: `mod entry_v3` and an upgrade in
//! [`decode_decision_v3`], which gives a v1/v2 decision empty policy fields. A `risk_event` entry
//! (`v = 1`) is read by `entry_v3`. `v3 → v4` (feature 006) adds `mod entry_v4` and
//! [`decode_decision_v4`], which gives a v1-v3 decision `trigger = scheduled`, no reference bid,
//! `allowed_outcomes = all` and no discard; an `execution` entry (`v = 1`) is read by `entry_v4`.

use std::fmt;

use serde::Deserialize;

use super::RECORD_FORMAT_VERSION;
use super::approval_entry::{APPROVAL_ENTRY_VERSION, APPROVAL_ENVELOPE_VERSION, ApprovalEntry};
use super::envelope::{EntryKind, Envelope};
use super::operator_action::{
    OPERATOR_ACTION_ENTRY_V1, OPERATOR_ACTION_ENTRY_V2, OPERATOR_ACTION_ENTRY_V4,
    OPERATOR_ACTION_ENTRY_VERSION, OPERATOR_ACTION_ENVELOPE_VERSION,
    OPERATOR_ACTION_ENVELOPE_VERSION_V2, OPERATOR_ACTION_ENVELOPE_VERSION_V3,
    OPERATOR_ACTION_ENVELOPE_VERSION_V4, OperatorActionEntry, RecoveryActionEntry,
};
use super::record::{
    Correction, DecisionRecord, DecisionRecordV2, DecisionRecordV3, DecisionRecordV4,
    ExecutionEntry, RECOVERY_ENTRY_VERSION, RECOVERY_ENVELOPE_VERSION, RecoveryEntry,
    RiskEventEntry,
};
use super::spend_entry::{AiSpendEventEntry, AiSpendSkipEntry, SPEND_ENTRY_VERSION};
use crate::clock::format_rfc3339;

/// Why a trail line cannot be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Not valid text, not JSON, or not an envelope this program understands.
    Unreadable(String),
    /// Written by a newer record format than [`RECORD_FORMAT_VERSION`].
    Unsupported { version: u32 },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(why) => f.write_str(why),
            Self::Unsupported { version } => {
                write!(f, "record format version {version} is not supported")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// Only the format version of a line: readable whatever else a newer format added.
#[derive(Deserialize)]
struct VersionProbe {
    v: u32,
}

/// What the chain check needs from a decoded entry, whichever kind it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryFacts {
    pub record_id: String,
    /// `written_at` as UTC RFC 3339 with `Z`.
    pub written_at: String,
    /// For a correction: `(corrects_seq, corrects_record_id)`.
    pub corrects: Option<(u64, String)>,
}

/// Decode one line (without its newline) into an envelope. The format version is checked before
/// anything else, so a newer format is told apart from damage.
pub fn decode_envelope(line: &[u8]) -> Result<Envelope, DecodeError> {
    let text = std::str::from_utf8(line)
        .map_err(|_| DecodeError::Unreadable("the entry is not valid text".into()))?;
    let probe: VersionProbe = serde_json::from_str(text)
        .map_err(|e| DecodeError::Unreadable(format!("the entry is not an envelope: {e}")))?;
    if probe.v > RECORD_FORMAT_VERSION {
        return Err(DecodeError::Unsupported { version: probe.v });
    }
    let envelope = entry_v1::envelope(text)?;
    envelope
        .validate_shape()
        .map_err(|e| DecodeError::Unreadable(format!("the envelope is invalid: {e}")))?;
    Ok(envelope)
}

/// Decode the `entry` of an envelope whose hash and chain position already checked out.
pub fn decode_entry(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
    match envelope.v {
        _ if envelope.kind == EntryKind::Execution => entry_v4::facts(envelope),
        _ if envelope.kind == EntryKind::Approval => entry_v6::facts(envelope),
        _ if envelope.kind == EntryKind::OperatorAction => entry_v7::facts(envelope),
        _ if envelope.kind == EntryKind::Recovery => entry_v10::facts(envelope),
        _ if matches!(
            envelope.kind,
            EntryKind::AiSpendEvent | EntryKind::AiSpendSkip
        ) =>
        {
            entry_v9::facts(envelope)
        }
        1 if envelope.kind == EntryKind::RiskEvent => entry_v3::facts(envelope),
        1 => entry_v1::facts(envelope),
        2 => entry_v2::facts(envelope),
        3 => entry_v3::facts(envelope),
        _ => entry_v4::facts(envelope),
    }
}

/// The `execution` entry of a `kind = "execution"` envelope (envelope `v = 1`, body `v = 1`).
pub fn decode_execution(envelope: &Envelope) -> Result<ExecutionEntry, DecodeError> {
    if envelope.kind != EntryKind::Execution || envelope.v != 1 {
        return Err(DecodeError::Unreadable(
            "the entry is not an execution entry".into(),
        ));
    }
    ExecutionEntry::from_json(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))
}

/// The `approval` entry of a `kind = "approval"` envelope (envelope `v = 1`, body `v = 1`). A
/// body from a newer version is [`DecodeError::Unsupported`], never mistaken for damage.
pub fn decode_approval(envelope: &Envelope) -> Result<ApprovalEntry, DecodeError> {
    if envelope.kind != EntryKind::Approval || envelope.v != APPROVAL_ENVELOPE_VERSION {
        return Err(DecodeError::Unreadable(
            "the entry is not an approval entry".into(),
        ));
    }
    let probe: VersionProbe = serde_json::from_str(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
    if probe.v > APPROVAL_ENTRY_VERSION {
        return Err(DecodeError::Unsupported { version: probe.v });
    }
    ApprovalEntry::from_json(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))
}

/// The `ai_spend_event` entry of a `kind = "ai_spend_event"` envelope (envelope `v = 9`, body
/// `v = 9`). A body from a newer version is [`DecodeError::Unsupported`], never damage.
pub fn decode_ai_spend_event(envelope: &Envelope) -> Result<AiSpendEventEntry, DecodeError> {
    spend_body(envelope, EntryKind::AiSpendEvent)?;
    AiSpendEventEntry::from_json(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))
}

/// The `ai_spend_skip` entry of a `kind = "ai_spend_skip"` envelope (envelope `v = 9`).
pub fn decode_ai_spend_skip(envelope: &Envelope) -> Result<AiSpendSkipEntry, DecodeError> {
    spend_body(envelope, EntryKind::AiSpendSkip)?;
    AiSpendSkipEntry::from_json(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))
}

/// The shared checks of the two spend entry kinds: right kind, envelope `v = 9`, body `v` known.
fn spend_body(envelope: &Envelope, kind: EntryKind) -> Result<(), DecodeError> {
    if envelope.kind != kind || envelope.v != SPEND_ENTRY_VERSION {
        return Err(DecodeError::Unreadable(format!(
            "the entry is not a {kind} entry"
        )));
    }
    let probe: VersionProbe = serde_json::from_str(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
    if probe.v > SPEND_ENTRY_VERSION {
        return Err(DecodeError::Unsupported { version: probe.v });
    }
    Ok(())
}

/// The `operator_action` entry of a `kind = "operator_action"` envelope (envelope `v = 1` with
/// body `v = 1`, envelope `v = 8` with body `v = 2`, or envelope `v = 9` with body `v = 3`; a v1
/// or v2 body reads unchanged, with `ai_spend` absent). A body from a newer version is
/// [`DecodeError::Unsupported`], never damage.
pub fn decode_operator_action(envelope: &Envelope) -> Result<OperatorActionEntry, DecodeError> {
    let body_v = match envelope.v {
        OPERATOR_ACTION_ENVELOPE_VERSION => OPERATOR_ACTION_ENTRY_V1,
        OPERATOR_ACTION_ENVELOPE_VERSION_V2 => OPERATOR_ACTION_ENTRY_V2,
        OPERATOR_ACTION_ENVELOPE_VERSION_V3 => OPERATOR_ACTION_ENTRY_VERSION,
        _ => 0,
    };
    if envelope.kind != EntryKind::OperatorAction || body_v == 0 {
        return Err(DecodeError::Unreadable(
            "the entry is not an operator_action entry".into(),
        ));
    }
    let probe: VersionProbe = serde_json::from_str(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
    if probe.v > OPERATOR_ACTION_ENTRY_VERSION {
        return Err(DecodeError::Unsupported { version: probe.v });
    }
    if probe.v != body_v {
        return Err(DecodeError::Unreadable(format!(
            "the entry body is version {} inside a version {} envelope",
            probe.v, envelope.v
        )));
    }
    OperatorActionEntry::from_json(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))
}

/// The recovery action of a `kind = "operator_action"` envelope of envelope `v = 10` with body
/// `v = 4` (feature 014). A body from a newer version is [`DecodeError::Unsupported`], never
/// damage.
pub fn decode_recovery_action(envelope: &Envelope) -> Result<RecoveryActionEntry, DecodeError> {
    if envelope.kind != EntryKind::OperatorAction
        || envelope.v != OPERATOR_ACTION_ENVELOPE_VERSION_V4
    {
        return Err(DecodeError::Unreadable(
            "the entry is not a recovery action entry".into(),
        ));
    }
    let probe: VersionProbe = serde_json::from_str(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
    if probe.v > OPERATOR_ACTION_ENTRY_V4 {
        return Err(DecodeError::Unsupported { version: probe.v });
    }
    RecoveryActionEntry::from_json(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))
}

/// The `recovery` entry of a `kind = "recovery"` envelope (envelope `v = 10`, body `v = 10`). A
/// body from a newer version is [`DecodeError::Unsupported`], never damage; an unknown `event` in
/// a version this program knows is damage.
pub fn decode_recovery(envelope: &Envelope) -> Result<RecoveryEntry, DecodeError> {
    if envelope.kind != EntryKind::Recovery || envelope.v != RECOVERY_ENVELOPE_VERSION {
        return Err(DecodeError::Unreadable(
            "the entry is not a recovery entry".into(),
        ));
    }
    let probe: VersionProbe = serde_json::from_str(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
    if probe.v > RECOVERY_ENTRY_VERSION {
        return Err(DecodeError::Unsupported { version: probe.v });
    }
    RecoveryEntry::from_json(envelope.entry_bytes())
        .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))
}

/// The decision of a `kind = "decision"` envelope as the format 2 view: a v2 entry as stored, a
/// v1 entry upgraded on read (no agents ran, empty lists, `ai_cost = "0"`), a v3 entry without its
/// policy fields (see [`decode_decision_v3`]). The stored bytes are never rewritten (research B16).
pub fn decode_decision(envelope: &Envelope) -> Result<DecisionRecordV2, DecodeError> {
    decode_decision_v3(envelope).map(|r| r.base)
}

/// The decision of a `kind = "decision"` envelope as the current in-memory type: a v3 entry as
/// stored, a v1 or v2 entry upgraded on read (empty `policy_evaluations`, `policy_note` and
/// `risk_state` null; FR-036).
pub fn decode_decision_v3(envelope: &Envelope) -> Result<DecisionRecordV3, DecodeError> {
    decode_decision_v4(envelope).map(|r| r.base)
}

/// The decision of a `kind = "decision"` envelope as the current in-memory type: a v4 entry as
/// stored, a v1-v3 entry upgraded on read (`trigger = scheduled`, `event_reference_bid` null,
/// `allowed_outcomes = all`, `discard` null; feature 006).
pub fn decode_decision_v4(envelope: &Envelope) -> Result<DecisionRecordV4, DecodeError> {
    if envelope.kind != EntryKind::Decision {
        return Err(DecodeError::Unreadable(
            "the entry is not a decision".into(),
        ));
    }
    match envelope.v {
        1 => entry_v1::decision(envelope).map(|r| {
            DecisionRecordV4::upgrade(DecisionRecordV3::upgrade(DecisionRecordV2::upgrade_v1(&r)))
        }),
        2 => entry_v2::decision(envelope)
            .map(|r| DecisionRecordV4::upgrade(DecisionRecordV3::upgrade(r))),
        3 => entry_v3::decision(envelope).map(DecisionRecordV4::upgrade),
        _ => entry_v4::decision(envelope),
    }
}

/// Best-effort `(record_id, written_at)` of an entry whose bytes cannot be trusted, for naming it
/// in a report. Never fails.
pub fn peek_identity(entry_bytes: &str) -> (Option<String>, Option<String>) {
    #[derive(Deserialize)]
    struct Peek {
        record_id: Option<String>,
        written_at: Option<String>,
        /// An `approval` entry names its time `at`.
        at: Option<String>,
    }
    serde_json::from_str::<Peek>(entry_bytes).map_or((None, None), |p| {
        (
            p.record_id,
            p.written_at.or(p.at).and_then(|t| normalise_time(&t)),
        )
    })
}

/// `record_id` of a stored line, whatever else it holds; `None` when it has none.
pub fn peek_record_id(line: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Line {
        entry: Entry,
    }
    #[derive(Deserialize)]
    struct Entry {
        record_id: String,
    }
    serde_json::from_slice::<Line>(line)
        .ok()
        .map(|l| l.entry.record_id)
}

fn normalise_time(text: &str) -> Option<String> {
    crate::clock::parse_rfc3339(text).ok().map(format_rfc3339)
}

/// Decoder for record format 1 (data-model.md §2-§4); unknown fields are an error.
mod entry_v1 {
    use super::{
        Correction, DecisionRecord, DecodeError, EntryFacts, EntryKind, Envelope, format_rfc3339,
    };

    pub(super) fn envelope(text: &str) -> Result<Envelope, DecodeError> {
        Envelope::parse(text)
            .map_err(|e| DecodeError::Unreadable(format!("the entry is not an envelope: {e}")))
    }

    pub(super) fn decision(envelope: &Envelope) -> Result<DecisionRecord, DecodeError> {
        let r: DecisionRecord = serde_json::from_str(envelope.entry_bytes())
            .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
        Ok(r)
    }

    pub(super) fn facts(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
        let bytes = envelope.entry_bytes();
        let unreadable =
            |e: serde_json::Error| DecodeError::Unreadable(format!("the entry body: {e}"));
        match envelope.kind {
            EntryKind::Decision => {
                let r: DecisionRecord = serde_json::from_str(bytes).map_err(unreadable)?;
                Ok(EntryFacts {
                    record_id: r.record_id.to_string(),
                    written_at: format_rfc3339(r.written_at),
                    corrects: None,
                })
            }
            EntryKind::Correction => {
                let c: Correction = serde_json::from_str(bytes).map_err(unreadable)?;
                Ok(EntryFacts {
                    record_id: c.record_id.to_string(),
                    written_at: format_rfc3339(c.written_at),
                    corrects: Some((c.corrects_seq, c.corrects_record_id.to_string())),
                })
            }
            EntryKind::RiskEvent
            | EntryKind::Execution
            | EntryKind::Approval
            | EntryKind::OperatorAction
            | EntryKind::AiSpendEvent
            | EntryKind::AiSpendSkip
            | EntryKind::Recovery => Err(DecodeError::Unreadable(
                "a risk event is not a format 1 entry".into(),
            )),
        }
    }
}

/// Decoder for record format 2 (data-model.md §10). A decision must also satisfy
/// `DecisionRecordV2::validate`; a correction keeps the v1 shape.
mod entry_v2 {
    use super::{
        Correction, DecisionRecordV2, DecodeError, EntryFacts, EntryKind, Envelope, format_rfc3339,
    };

    pub(super) fn decision(envelope: &Envelope) -> Result<DecisionRecordV2, DecodeError> {
        let record: DecisionRecordV2 = serde_json::from_str(envelope.entry_bytes())
            .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
        record
            .validate()
            .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
        Ok(record)
    }

    pub(super) fn facts(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
        match envelope.kind {
            EntryKind::Decision => {
                let r = decision(envelope)?;
                Ok(EntryFacts {
                    record_id: r.record_id.to_string(),
                    written_at: format_rfc3339(r.written_at),
                    corrects: None,
                })
            }
            EntryKind::Correction => {
                let c: Correction = serde_json::from_str(envelope.entry_bytes())
                    .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
                Ok(EntryFacts {
                    record_id: c.record_id.to_string(),
                    written_at: format_rfc3339(c.written_at),
                    corrects: Some((c.corrects_seq, c.corrects_record_id.to_string())),
                })
            }
            EntryKind::RiskEvent
            | EntryKind::Execution
            | EntryKind::Approval
            | EntryKind::OperatorAction
            | EntryKind::AiSpendEvent
            | EntryKind::AiSpendSkip
            | EntryKind::Recovery => Err(DecodeError::Unreadable(
                "a risk event is not a format 2 entry".into(),
            )),
        }
    }
}

/// Decoder for record format 3 (contracts/trail-entries-v3.md): a decision is the format 2 body
/// plus the policy fields; a correction keeps the v1 shape; a `risk_event` is read here too.
mod entry_v3 {
    use super::{
        Correction, DecisionRecordV3, DecodeError, EntryFacts, EntryKind, Envelope, RiskEventEntry,
        format_rfc3339,
    };

    pub(super) fn decision(envelope: &Envelope) -> Result<DecisionRecordV3, DecodeError> {
        DecisionRecordV3::from_json(envelope.entry_bytes())
            .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))
    }

    pub(super) fn facts(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
        let unreadable =
            |e: serde_json::Error| DecodeError::Unreadable(format!("the entry body: {e}"));
        match envelope.kind {
            EntryKind::Decision => {
                let r = decision(envelope)?;
                Ok(EntryFacts {
                    record_id: r.base.record_id.to_string(),
                    written_at: format_rfc3339(r.base.written_at),
                    corrects: None,
                })
            }
            EntryKind::Correction => {
                let c: Correction =
                    serde_json::from_str(envelope.entry_bytes()).map_err(unreadable)?;
                Ok(EntryFacts {
                    record_id: c.record_id.to_string(),
                    written_at: format_rfc3339(c.written_at),
                    corrects: Some((c.corrects_seq, c.corrects_record_id.to_string())),
                })
            }
            EntryKind::RiskEvent => {
                let e: RiskEventEntry =
                    serde_json::from_str(envelope.entry_bytes()).map_err(unreadable)?;
                Ok(EntryFacts {
                    record_id: e.event_id.to_string(),
                    written_at: format_rfc3339(e.at),
                    corrects: None,
                })
            }
            EntryKind::Execution
            | EntryKind::Approval
            | EntryKind::OperatorAction
            | EntryKind::AiSpendEvent
            | EntryKind::AiSpendSkip
            | EntryKind::Recovery => Err(DecodeError::Unreadable(
                "an execution, approval or operator_action entry is not a format 3 entry".into(),
            )),
        }
    }
}

/// Decoder for record formats 4 and 5 (contracts/trail-entries-v4.md, trail-entry-v5.md): a decision is the format 3 body
/// plus the event-cycle fields; a correction keeps the v1 shape; a `risk_event` keeps the v3
/// shape; an `execution` entry (envelope `v = 1`) is read here.
mod entry_v4 {
    use super::{
        Correction, DecisionRecordV4, DecodeError, EntryFacts, EntryKind, Envelope, RiskEventEntry,
        format_rfc3339,
    };

    pub(super) fn decision(envelope: &Envelope) -> Result<DecisionRecordV4, DecodeError> {
        let record = DecisionRecordV4::from_json(envelope.entry_bytes())
            .map_err(|e| DecodeError::Unreadable(format!("the entry body: {e}")))?;
        if record.base.base.versions.record_format != envelope.v {
            return Err(DecodeError::Unreadable(
                "the entry body: versions.record_format differs from the envelope".into(),
            ));
        }
        Ok(record)
    }

    pub(super) fn facts(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
        let unreadable =
            |e: serde_json::Error| DecodeError::Unreadable(format!("the entry body: {e}"));
        match envelope.kind {
            EntryKind::Decision => {
                let r = decision(envelope)?;
                Ok(EntryFacts {
                    record_id: r.base.base.record_id.to_string(),
                    written_at: format_rfc3339(r.base.base.written_at),
                    corrects: None,
                })
            }
            EntryKind::Correction => {
                let c: Correction =
                    serde_json::from_str(envelope.entry_bytes()).map_err(unreadable)?;
                Ok(EntryFacts {
                    record_id: c.record_id.to_string(),
                    written_at: format_rfc3339(c.written_at),
                    corrects: Some((c.corrects_seq, c.corrects_record_id.to_string())),
                })
            }
            EntryKind::RiskEvent => {
                let e: RiskEventEntry =
                    serde_json::from_str(envelope.entry_bytes()).map_err(unreadable)?;
                Ok(EntryFacts {
                    record_id: e.event_id.to_string(),
                    written_at: format_rfc3339(e.at),
                    corrects: None,
                })
            }
            EntryKind::Execution => {
                let e = super::decode_execution(envelope)?;
                Ok(EntryFacts {
                    record_id: e.record_id.to_string(),
                    written_at: format_rfc3339(e.written_at),
                    corrects: None,
                })
            }
            EntryKind::Approval => Err(DecodeError::Unreadable(
                "an approval entry is read by the format 6 decoder".into(),
            )),
            EntryKind::OperatorAction => Err(DecodeError::Unreadable(
                "an operator_action entry is read by the format 7 decoder".into(),
            )),
            EntryKind::AiSpendEvent | EntryKind::AiSpendSkip => Err(DecodeError::Unreadable(
                "a spend entry is read by the format 9 decoder".into(),
            )),
            EntryKind::Recovery => Err(DecodeError::Unreadable(
                "a recovery entry is read by the format 10 decoder".into(),
            )),
        }
    }
}

/// Decoder for the `approval` entry (contracts/trail-entries-v6.md). Decisions of format 6 share
/// the format 4 and 5 body (`entry_v4`), so only this entry kind needs its own reader.
mod entry_v6 {
    use super::{DecodeError, EntryFacts, EntryKind, Envelope, format_rfc3339};

    pub(super) fn facts(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
        if envelope.kind != EntryKind::Approval {
            return Err(DecodeError::Unreadable(
                "the entry is not an approval entry".into(),
            ));
        }
        let e = super::decode_approval(envelope)?;
        Ok(EntryFacts {
            record_id: e.record_id.to_string(),
            written_at: format_rfc3339(e.at),
            corrects: None,
        })
    }
}

/// Decoder for the `operator_action` entry (contracts/trail-entries-v7.md). Decision Records of
/// format 7 share the format 4 body (`entry_v4`), so only this entry kind needs its own reader.
mod entry_v7 {
    use super::{DecodeError, EntryFacts, EntryKind, Envelope, format_rfc3339};

    pub(super) fn facts(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
        if envelope.kind != EntryKind::OperatorAction {
            return Err(DecodeError::Unreadable(
                "the entry is not an operator_action entry".into(),
            ));
        }
        if envelope.v == super::OPERATOR_ACTION_ENVELOPE_VERSION_V4 {
            let e = super::decode_recovery_action(envelope)?;
            return Ok(EntryFacts {
                record_id: e.record_id.to_string(),
                written_at: format_rfc3339(e.at),
                corrects: None,
            });
        }
        let e = super::decode_operator_action(envelope)?;
        Ok(EntryFacts {
            record_id: e.record_id.to_string(),
            written_at: format_rfc3339(e.at),
            corrects: None,
        })
    }
}

/// Decoder for the `ai_spend_event` and `ai_spend_skip` entries (contracts/trail-entries-v9.md).
/// Decision Records of format 9 share the format 4 body (`entry_v4`, with the optional `ai_spend`
/// block), so only these entry kinds need their own reader. A format 1-8 decision reads with no
/// `ai_spend` block (feature 012); stored bytes are never rewritten.
mod entry_v9 {
    use super::{DecodeError, EntryFacts, EntryKind, Envelope, format_rfc3339};

    pub(super) fn facts(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
        let (record_id, at) = match envelope.kind {
            EntryKind::AiSpendEvent => {
                let e = super::decode_ai_spend_event(envelope)?;
                (e.record_id, e.at)
            }
            EntryKind::AiSpendSkip => {
                let e = super::decode_ai_spend_skip(envelope)?;
                (e.record_id, e.at)
            }
            _ => {
                return Err(DecodeError::Unreadable(
                    "the entry is not a spend entry".into(),
                ));
            }
        };
        Ok(EntryFacts {
            record_id: record_id.to_string(),
            written_at: format_rfc3339(at),
            corrects: None,
        })
    }
}

/// Decoder for the `recovery` entry (contracts/record-formats.md). Decision Records of format 10
/// share the format 4 body (`entry_v4`), so only this entry kind needs its own reader. A format
/// 1-9 trail holds none, and reads unchanged.
mod entry_v10 {
    use super::{DecodeError, EntryFacts, EntryKind, Envelope, format_rfc3339};

    pub(super) fn facts(envelope: &Envelope) -> Result<EntryFacts, DecodeError> {
        if envelope.kind != EntryKind::Recovery {
            return Err(DecodeError::Unreadable(
                "the entry is not a recovery entry".into(),
            ));
        }
        let e = super::decode_recovery(envelope)?;
        Ok(EntryFacts {
            record_id: e.record_id.to_string(),
            written_at: format_rfc3339(e.at),
            corrects: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::envelope::GENESIS_PREV;

    fn line(v: u32, entry: &str) -> String {
        let hash = "a".repeat(64);
        format!(
            r#"{{"v":{v},"seq":1,"kind":"decision","prev":"{GENESIS_PREV}","entry":{entry},"hash":"{hash}"}}"#
        )
    }

    #[test]
    fn a_newer_version_is_reported_even_when_it_added_fields() {
        let text = line(11, "{}").replace("\"seq\":1", "\"seq\":1,\"extra\":true");
        assert_eq!(
            decode_envelope(text.as_bytes()).unwrap_err(),
            DecodeError::Unsupported { version: 11 }
        );
    }

    #[test]
    fn damage_is_unreadable_not_unsupported() {
        for bad in [
            &b"not json"[..],
            b"{\"v\":1}",
            b"\xff\xfe",
            b"{\"v\":\"x\"}",
            b"",
        ] {
            assert!(matches!(
                decode_envelope(bad),
                Err(DecodeError::Unreadable(_))
            ));
        }
        let zero = line(0, "{}");
        assert!(matches!(
            decode_envelope(zero.as_bytes()),
            Err(DecodeError::Unreadable(_))
        ));
    }

    #[test]
    fn a_current_envelope_decodes_and_a_bad_body_is_unreadable() {
        let text = line(1, "{}");
        let envelope = decode_envelope(text.as_bytes()).unwrap();
        assert!(matches!(
            decode_entry(&envelope),
            Err(DecodeError::Unreadable(_))
        ));
    }

    /// The committed v1 fixture (`tests/fixtures/audit/trail-v1/`) decodes entry by entry through
    /// the read side, with no rewrite: the `v1 → current` path (FR-034, FR-035).
    #[test]
    fn every_entry_of_the_committed_v1_fixture_decodes() {
        let trail = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/audit/trail-v1/trail.jsonl");
        let text = std::fs::read_to_string(trail).unwrap();
        let mut count = 0;
        for line in text.lines() {
            let envelope = decode_envelope(line.as_bytes()).unwrap();
            assert_eq!(envelope.v, 1);
            let facts = decode_entry(&envelope).unwrap();
            assert!(!facts.record_id.is_empty() && facts.corrects.is_none());
            count += 1;
        }
        assert_eq!(count, 12);
    }

    #[test]
    fn identity_is_read_best_effort() {
        assert_eq!(peek_identity("garbage"), (None, None));
        let (id, at) =
            peek_identity(r#"{"record_id":"r","written_at":"2026-12-20T13:05:00-03:00","x":1}"#);
        assert_eq!(id.as_deref(), Some("r"));
        assert_eq!(at.as_deref(), Some("2026-12-20T16:05:00Z"));
        assert_eq!(
            peek_record_id(br#"{"v":1,"entry":{"record_id":"abc","z":2}}"#).as_deref(),
            Some("abc")
        );
        assert_eq!(peek_record_id(b"nope"), None);
    }
}
