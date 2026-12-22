//! Instance identifiers (research R7): UUID v7, lower-case hyphenated, matched as exact strings.

use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::ValueError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct InstanceId(Uuid);

impl InstanceId {
    pub fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.hyphenated())
    }
}

impl FromStr for InstanceId {
    type Err = ValueError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || {
            ValueError::new(
                format!("\"{s}\" is not an Instance identifier"),
                "copy the identifier from `actrader list`; it looks like 0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a",
            )
        };
        let uuid = Uuid::try_parse(s).map_err(|_| bad())?;
        let id = Self(uuid);
        if uuid.get_version_num() != 7 || id.to_string() != s {
            return Err(bad());
        }
        Ok(id)
    }
}

impl TryFrom<String> for InstanceId {
    type Error = ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<InstanceId> for String {
    fn from(id: InstanceId) -> Self {
        id.to_string()
    }
}

pub trait IdGenerator: Send + Sync {
    fn next_id(&self) -> InstanceId;
}

/// Production generator: time-ordered UUID v7.
#[derive(Debug, Clone, Copy, Default)]
pub struct UuidV7Generator;

impl IdGenerator for UuidV7Generator {
    fn next_id(&self) -> InstanceId {
        InstanceId(Uuid::now_v7())
    }
}

/// Deterministic generator for tests: valid v7 identifiers with an increasing timestamp field.
#[derive(Debug, Default)]
pub struct SequenceIdGenerator {
    counter: AtomicU64,
}

impl SequenceIdGenerator {
    pub fn new() -> Self {
        Self::default()
    }
}

impl IdGenerator for SequenceIdGenerator {
    fn next_id(&self) -> InstanceId {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let millis = 1_700_000_000_000 + n;
        let uuid = uuid::Builder::from_unix_timestamp_millis(millis, &[0; 10]).into_uuid();
        InstanceId(uuid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";

    #[test]
    fn parses_and_displays_lower_case_hyphenated() {
        let id: InstanceId = GOOD.parse().unwrap();
        assert_eq!(id.to_string(), GOOD);
    }

    #[test]
    fn rejects_everything_but_the_exact_canonical_form() {
        for bad in [
            "",
            "0193f2a4",
            &GOOD.to_uppercase(),
            &GOOD.replace('-', ""),
            &format!("{{{GOOD}}}"),
            &format!("urn:uuid:{GOOD}"),
            &format!(" {GOOD}"),
            &format!("{GOOD} "),
            &format!("{GOOD}x"),
            "not-a-uuid-at-all-not-a-uuid-at-all!",
        ] {
            assert!(bad.parse::<InstanceId>().is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn rejects_non_v7_uuids() {
        assert!(
            "550e8400-e29b-41d4-a716-446655440000"
                .parse::<InstanceId>()
                .is_err()
        );
    }

    #[test]
    fn parse_error_names_the_value_and_a_fix() {
        let e = "nope".parse::<InstanceId>().unwrap_err();
        assert!(e.problem.contains("nope"));
        assert!(!e.fix.is_empty());
    }

    #[test]
    fn serde_round_trips_as_a_string() {
        let id: InstanceId = GOOD.parse().unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{GOOD}\""));
        assert_eq!(serde_json::from_str::<InstanceId>(&json).unwrap(), id);
        assert!(serde_json::from_str::<InstanceId>("\"X\"").is_err());
    }

    #[test]
    fn uuid_v7_generator_yields_distinct_parseable_v7_ids() {
        let g = UuidV7Generator;
        let a = g.next_id();
        let b = g.next_id();
        assert_ne!(a, b);
        assert_eq!(a.to_string().parse::<InstanceId>().unwrap(), a);
        assert_eq!(a.as_uuid().get_version_num(), 7);
    }

    #[test]
    fn sequence_generator_is_deterministic_and_valid() {
        let a = SequenceIdGenerator::new();
        let b = SequenceIdGenerator::new();
        let first: Vec<_> = (0..3).map(|_| a.next_id()).collect();
        let again: Vec<_> = (0..3).map(|_| b.next_id()).collect();
        assert_eq!(first, again);
        assert_ne!(first[0], first[1]);
        assert_ne!(first[1], first[2]);
        for id in first {
            assert_eq!(id.to_string().parse::<InstanceId>().unwrap(), id);
        }
    }
}
