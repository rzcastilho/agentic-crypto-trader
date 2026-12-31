//! Trail envelope: one line of `trail.jsonl` and its SHA-256 chain hash (research A1, A2).

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

/// `prev` of the first entry: 64 zeros (data-model.md §2).
pub const GENESIS_PREV: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const DOMAIN: &str = "actrader-trail";

/// Which schema the `entry` value follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Decision,
    Correction,
    #[serde(rename = "risk_event")]
    RiskEvent,
    /// A paper-execution event (feature 006); always envelope `v = 1`.
    Execution,
    /// A threshold change or an Approval Request event (feature 009); always envelope `v = 1`.
    Approval,
    /// An Operator control: kill, resume, manual position action (feature 010); always envelope
    /// `v = 1`.
    #[serde(rename = "operator_action")]
    OperatorAction,
    /// A spend event: cap reached, warning, halt, settings at start (feature 012); envelope
    /// `v = 9`.
    #[serde(rename = "ai_spend_event")]
    AiSpendEvent,
    /// A cycle skipped by the daily spend cap (feature 012); envelope `v = 9`.
    #[serde(rename = "ai_spend_skip")]
    AiSpendSkip,
    /// A restart or recovery event: offline period, reconciliation, summary, skipped aggregate,
    /// discarded partial record, superseded marker, abandonment by a fresh start (feature 014);
    /// envelope `v = 10`.
    Recovery,
}

impl EntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Decision => "decision",
            Self::Correction => "correction",
            Self::RiskEvent => "risk_event",
            Self::Execution => "execution",
            Self::Approval => "approval",
            Self::OperatorAction => "operator_action",
            Self::AiSpendEvent => "ai_spend_event",
            Self::AiSpendSkip => "ai_spend_skip",
            Self::Recovery => "recovery",
        }
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One line of the trail. `entry` keeps the exact stored bytes, so the hash never depends on how
/// a later version of this program would serialise the same value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub v: u32,
    pub seq: u64,
    pub kind: EntryKind,
    pub prev: String,
    pub entry: Box<RawValue>,
    pub hash: String,
}

/// Why an envelope's own fields are not acceptable (before any chain check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShapeError {
    Version,
    Sequence,
    Prev,
    Hash,
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Version => "`v` must be at least 1",
            Self::Sequence => "`seq` must be at least 1",
            Self::Prev => "`prev` must be 64 lower-case hex digits",
            Self::Hash => "`hash` must be 64 lower-case hex digits",
        })
    }
}

impl std::error::Error for ShapeError {}

/// `SHA256("actrader-trail\n" ‖ v ‖ "\n" ‖ seq ‖ "\n" ‖ kind ‖ "\n" ‖ prev ‖ "\n" ‖ entry_bytes)`,
/// lower-case hex (research A2).
pub fn compute_hash(v: u32, seq: u64, kind: EntryKind, prev: &str, entry_bytes: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(DOMAIN.as_bytes());
    digest.update(b"\n");
    digest.update(v.to_string().as_bytes());
    digest.update(b"\n");
    digest.update(seq.to_string().as_bytes());
    digest.update(b"\n");
    digest.update(kind.as_str().as_bytes());
    digest.update(b"\n");
    digest.update(prev.as_bytes());
    digest.update(b"\n");
    digest.update(entry_bytes.as_bytes());
    hex(&digest.finalize())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Envelope {
    /// Build the envelope that follows `prev`, hashing the exact bytes of `entry_json`.
    /// `entry_json` must be one JSON value; it is stored unchanged.
    pub fn seal(
        v: u32,
        seq: u64,
        kind: EntryKind,
        prev: &str,
        entry_json: String,
    ) -> Result<Self, serde_json::Error> {
        let entry = RawValue::from_string(entry_json)?;
        let hash = compute_hash(v, seq, kind, prev, entry.get());
        Ok(Self {
            v,
            seq,
            kind,
            prev: prev.to_owned(),
            entry,
            hash,
        })
    }

    /// Parse one trail line. A trailing `\n` is accepted.
    pub fn parse(line: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(line.strip_suffix('\n').unwrap_or(line))
    }

    /// The line as stored: compact JSON followed by `\n`.
    pub fn to_line(&self) -> String {
        let mut line = serde_json::to_string(self).expect("an envelope always serialises");
        line.push('\n');
        line
    }

    /// The exact stored bytes of `entry`.
    pub fn entry_bytes(&self) -> &str {
        self.entry.get()
    }

    /// The hash this envelope's fields and stored entry bytes should carry.
    pub fn recompute_hash(&self) -> String {
        compute_hash(self.v, self.seq, self.kind, &self.prev, self.entry_bytes())
    }

    pub fn hash_matches(&self) -> bool {
        self.recompute_hash() == self.hash
    }

    /// Field rules of data-model.md §2 that do not need the rest of the chain.
    pub fn validate_shape(&self) -> Result<(), ShapeError> {
        if self.v < 1 {
            return Err(ShapeError::Version);
        }
        if self.seq < 1 {
            return Err(ShapeError::Sequence);
        }
        if !is_hex64(&self.prev) {
            return Err(ShapeError::Prev);
        }
        if !is_hex64(&self.hash) {
            return Err(ShapeError::Hash);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `printf 'actrader-trail\n1\n1\ndecision\n<64 zeros>\n{"a":1}' | sha256sum`
    const KNOWN_ANSWER: &str = "669b77c9f047909b62f2b60e3b2710798f2ae3697f8290866f2caeb9db8970f1";

    fn first() -> Envelope {
        Envelope::seal(1, 1, EntryKind::Decision, GENESIS_PREV, r#"{"a":1}"#.into()).unwrap()
    }

    #[test]
    fn genesis_prev_is_64_zeros() {
        assert_eq!(GENESIS_PREV.len(), 64);
        assert!(GENESIS_PREV.bytes().all(|b| b == b'0'));
    }

    #[test]
    fn digest_layout_matches_the_known_answer() {
        assert_eq!(
            compute_hash(1, 1, EntryKind::Decision, GENESIS_PREV, r#"{"a":1}"#),
            KNOWN_ANSWER
        );
        assert_eq!(first().hash, KNOWN_ANSWER);
    }

    #[test]
    fn every_hashed_field_changes_the_hash() {
        let base = compute_hash(1, 1, EntryKind::Decision, GENESIS_PREV, r#"{"a":1}"#);
        let other_prev = "1".repeat(64);
        for changed in [
            compute_hash(2, 1, EntryKind::Decision, GENESIS_PREV, r#"{"a":1}"#),
            compute_hash(1, 2, EntryKind::Decision, GENESIS_PREV, r#"{"a":1}"#),
            compute_hash(1, 1, EntryKind::Correction, GENESIS_PREV, r#"{"a":1}"#),
            compute_hash(1, 1, EntryKind::Decision, &other_prev, r#"{"a":1}"#),
            compute_hash(1, 1, EntryKind::Decision, GENESIS_PREV, r#"{"a":2}"#),
        ] {
            assert_ne!(changed, base);
        }
        assert!(is_hex64(&base));
    }

    #[test]
    fn a_line_round_trips_and_ends_with_a_newline() {
        let e = first();
        let line = e.to_line();
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
        assert_eq!(
            line,
            format!(
                "{{\"v\":1,\"seq\":1,\"kind\":\"decision\",\"prev\":\"{GENESIS_PREV}\",\"entry\":{{\"a\":1}},\"hash\":\"{KNOWN_ANSWER}\"}}\n"
            )
        );
        let back = Envelope::parse(&line).unwrap();
        assert_eq!(back.seq, 1);
        assert_eq!(back.kind, EntryKind::Decision);
        assert_eq!(back.entry_bytes(), r#"{"a":1}"#);
        assert!(back.hash_matches());
        back.validate_shape().unwrap();
    }

    #[test]
    fn hash_covers_the_exact_stored_entry_bytes() {
        // Same JSON value, different spelling: the stored spelling is what is hashed, so a line
        // written with spaces still verifies and is not "re-serialised" into a mismatch.
        let spaced = r#"{ "a" : 1 }"#;
        let e = Envelope::seal(1, 1, EntryKind::Decision, GENESIS_PREV, spaced.into()).unwrap();
        assert_ne!(e.hash, KNOWN_ANSWER);
        let back = Envelope::parse(&e.to_line()).unwrap();
        assert_eq!(back.entry_bytes(), spaced);
        assert!(back.hash_matches());
    }

    #[test]
    fn editing_a_stored_entry_breaks_the_hash() {
        let line = first().to_line().replace(r#"{"a":1}"#, r#"{"a":2}"#);
        assert!(!Envelope::parse(&line).unwrap().hash_matches());
    }

    #[test]
    fn editing_seq_kind_or_prev_breaks_the_hash() {
        let line = first().to_line();
        for edited in [
            line.replace("\"seq\":1", "\"seq\":2"),
            line.replace("\"kind\":\"decision\"", "\"kind\":\"correction\""),
            line.replace(GENESIS_PREV, &"f".repeat(64)),
            line.replace("\"v\":1", "\"v\":2"),
        ] {
            assert!(
                !Envelope::parse(&edited).unwrap().hash_matches(),
                "{edited}"
            );
        }
    }

    #[test]
    fn unknown_fields_and_bad_kinds_are_rejected() {
        let line = first().to_line();
        let extra = line.replace("\"seq\":1", "\"seq\":1,\"extra\":true");
        assert!(Envelope::parse(&extra).is_err());
        let kind = line.replace("\"decision\"", "\"other\"");
        assert!(Envelope::parse(&kind).is_err());
        assert!(Envelope::parse("{not json").is_err());
        assert!(Envelope::parse(r#"{"v":1}"#).is_err());
    }

    #[test]
    fn sealing_rejects_an_entry_that_is_not_json() {
        assert!(Envelope::seal(1, 1, EntryKind::Decision, GENESIS_PREV, "{oops".into()).is_err());
    }

    #[test]
    fn shape_rules_follow_the_data_model() {
        let mut e = first();
        e.validate_shape().unwrap();
        e.seq = 0;
        assert_eq!(e.validate_shape(), Err(ShapeError::Sequence));
        e.seq = 1;
        e.v = 0;
        assert_eq!(e.validate_shape(), Err(ShapeError::Version));
        e.v = 1;
        e.prev = "ABC".into();
        assert_eq!(e.validate_shape(), Err(ShapeError::Prev));
        e.prev = GENESIS_PREV.into();
        e.hash = "F".repeat(64);
        assert_eq!(e.validate_shape(), Err(ShapeError::Hash));
    }

    #[test]
    fn chain_links_through_prev() {
        let one = first();
        let two =
            Envelope::seal(1, 2, EntryKind::Decision, &one.hash, r#"{"a":2}"#.into()).unwrap();
        assert_eq!(two.prev, one.hash);
        assert!(two.hash_matches());
    }
}
