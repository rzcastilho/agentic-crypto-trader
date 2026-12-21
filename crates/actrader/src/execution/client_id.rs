//! Deterministic client order ids (data-model.md `Order.client_id`, research E6).
//!
//! `act-` followed by 32 lowercase hex characters of a SHA-256 over the request's identity, 36
//! characters in all, so a retried request maps to the same id and the scheme fits a live
//! exchange's limit later.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::order::OrderPurpose;

const PREFIX: &str = "act-";
const HEX_LEN: usize = 32;
/// Length of every client id.
pub const CLIENT_ID_LEN: usize = PREFIX.len() + HEX_LEN;

/// The cycle part of the identity: an agent cycle, or `sys` for system-rule orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleKey {
    Cycle(Uuid),
    System,
}

/// A client-generated order identifier, unique per Instance.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct ClientOrderId(String);

impl ClientOrderId {
    /// Derives the id from (instance, cycle-or-`sys`, action digest, purpose, seq).
    pub fn derive(
        instance: &str,
        cycle: CycleKey,
        action_digest: &str,
        purpose: OrderPurpose,
        seq: u32,
    ) -> Self {
        let mut hasher = Sha256::new();
        // Length-prefix each part so no two inputs can concatenate to the same byte string.
        let cycle_text = match cycle {
            CycleKey::Cycle(id) => id.to_string(),
            CycleKey::System => "sys".to_owned(),
        };
        for part in [
            instance,
            cycle_text.as_str(),
            action_digest,
            purpose.as_str(),
            seq.to_string().as_str(),
        ] {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part.as_bytes());
        }
        let hex: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Self::from_digest_hex(&hex[..HEX_LEN])
    }

    /// Builds an id from exactly 32 hex characters; panics otherwise (a programming error).
    pub fn from_digest_hex(hex: &str) -> Self {
        assert_eq!(hex.len(), HEX_LEN, "client id digest must be {HEX_LEN} hex");
        Self(format!("{PREFIX}{hex}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Parses a stored id, refusing anything that is not `act-` plus 32 lowercase hex.
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix(PREFIX)?;
        let valid = hex.len() == HEX_LEN
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        valid.then(|| Self(text.to_owned()))
    }
}

impl fmt::Display for ClientOrderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ClientOrderId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom("malformed client order id"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTANCE: &str = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";
    const DIGEST: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    fn cycle(n: u128) -> CycleKey {
        CycleKey::Cycle(Uuid::from_u128(n))
    }

    fn base() -> ClientOrderId {
        ClientOrderId::derive(INSTANCE, cycle(1), DIGEST, OrderPurpose::Entry, 0)
    }

    #[test]
    fn the_same_inputs_give_the_same_id() {
        assert_eq!(base(), base());
    }

    #[test]
    fn any_input_change_gives_a_different_id() {
        let variants = [
            ClientOrderId::derive("other", cycle(1), DIGEST, OrderPurpose::Entry, 0),
            ClientOrderId::derive(INSTANCE, cycle(2), DIGEST, OrderPurpose::Entry, 0),
            ClientOrderId::derive(INSTANCE, CycleKey::System, DIGEST, OrderPurpose::Entry, 0),
            ClientOrderId::derive(INSTANCE, cycle(1), "other", OrderPurpose::Entry, 0),
            ClientOrderId::derive(INSTANCE, cycle(1), DIGEST, OrderPurpose::ProtectiveStop, 0),
            ClientOrderId::derive(INSTANCE, cycle(1), DIGEST, OrderPurpose::Entry, 1),
        ];
        for (i, variant) in variants.iter().enumerate() {
            assert_ne!(*variant, base(), "variant {i}");
        }
        for (i, a) in variants.iter().enumerate() {
            for b in &variants[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn concatenation_cannot_collide_across_fields() {
        let a = ClientOrderId::derive("ab", cycle(1), "c", OrderPurpose::Entry, 0);
        let b = ClientOrderId::derive("a", cycle(1), "bc", OrderPurpose::Entry, 0);
        assert_ne!(a, b);
    }

    #[test]
    fn the_id_is_act_prefixed_36_lowercase_hex_characters() {
        let id = base();
        assert_eq!(id.as_str().len(), CLIENT_ID_LEN);
        assert_eq!(CLIENT_ID_LEN, 36);
        assert!(id.as_str().starts_with("act-"));
        assert!(
            id.as_str()[4..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }

    #[test]
    fn parse_accepts_derived_ids_and_refuses_malformed_ones() {
        let id = base();
        assert_eq!(ClientOrderId::parse(id.as_str()), Some(id.clone()));
        assert_eq!(ClientOrderId::parse("act-xyz"), None);
        assert_eq!(ClientOrderId::parse(&id.as_str().to_uppercase()), None);
        assert_eq!(ClientOrderId::parse(&id.as_str()[4..]), None);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<ClientOrderId>(&json).unwrap(), id);
        assert!(serde_json::from_str::<ClientOrderId>("\"nope\"").is_err());
    }
}
