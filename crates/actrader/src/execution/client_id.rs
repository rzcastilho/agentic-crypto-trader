//! Deterministic client order ids (data-model.md `Order.client_id`, research E6).
//!
//! `act-` followed by 32 lowercase hex characters of a SHA-256 over the request's identity, 36
//! characters in all, so a retried request maps to the same id and the scheme fits a live
//! exchange's limit later. The identity is built only from values stored before the request
//! (feature 014, data-model.md §5), so a restart derives the id again unchanged.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::order::OrderPurpose;

const PREFIX: &str = "act-";
const HEX_LEN: usize = 32;
/// Length of every client id.
pub const CLIENT_ID_LEN: usize = PREFIX.len() + HEX_LEN;

/// Why a venue request is made: the `purpose` of an `order_intent` (data-model.md §4). Wider than
/// [`OrderPurpose`]: a stop is placed or amended, and an exit is the system's, the Operator's, or
/// the kill switch's, each with its own cause (§5). The trail's mirror is
/// `audit::execution_entry::IntentPurpose`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentPurpose {
    Entry,
    StopPlace,
    StopAmend,
    Cancel,
    Exit,
    ManualClose,
    KillFlatten,
}

/// Every purpose, for tests that must cover each.
pub const INTENT_PURPOSES: [IntentPurpose; 7] = [
    IntentPurpose::Entry,
    IntentPurpose::StopPlace,
    IntentPurpose::StopAmend,
    IntentPurpose::Cancel,
    IntentPurpose::Exit,
    IntentPurpose::ManualClose,
    IntentPurpose::KillFlatten,
];

/// The stored name of an intent purpose (data-model.md §4), the form hashed into the client id.
pub fn intent_purpose_name(purpose: IntentPurpose) -> &'static str {
    match purpose {
        IntentPurpose::Entry => "entry",
        IntentPurpose::StopPlace => "stop_place",
        IntentPurpose::StopAmend => "stop_amend",
        IntentPurpose::Cancel => "cancel",
        IntentPurpose::Exit => "exit",
        IntentPurpose::ManualClose => "manual_close",
        IntentPurpose::KillFlatten => "kill_flatten",
    }
}

/// The purpose an order of this kind is first requested under; an Operator close or a kill sale
/// names its own (`ManualClose`, `KillFlatten`) at the call site.
impl From<OrderPurpose> for IntentPurpose {
    fn from(purpose: OrderPurpose) -> Self {
        match purpose {
            OrderPurpose::Entry => Self::Entry,
            OrderPurpose::ProtectiveStop | OrderPurpose::ProfitTarget => Self::StopPlace,
            OrderPurpose::Exit | OrderPurpose::ForcedExit => Self::Exit,
        }
    }
}

/// The stored inputs a venue request's client id is derived from, and the `order_intent` fields
/// that persist them (data-model.md §4 `purpose`, `cause_record_id`, `cause_seq`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentSpec {
    pub purpose: IntentPurpose,
    /// The §5 cause: Decision Record id, `position_id:stop_rev`, Operator Action id, an order's
    /// client id, or `position_id:exit_seq`.
    pub cause: String,
    /// The stop revision or exit sequence of the cause, `0` where it has none.
    pub cause_seq: u32,
    /// The stored record the intent follows from: the Decision Record, the Operator Action, the
    /// position's entry order, or the order being cancelled.
    pub cause_record: Uuid,
}

impl IntentSpec {
    pub fn new(
        purpose: IntentPurpose,
        cause: impl Into<String>,
        cause_seq: u32,
        cause_record: Uuid,
    ) -> Self {
        Self {
            purpose,
            cause: cause.into(),
            cause_seq,
            cause_record,
        }
    }

    /// The client id these inputs derive for `instance`.
    pub fn client_id(&self, instance: &str) -> ClientOrderId {
        ClientOrderId::derive(instance, &self.cause, self.purpose, self.cause_seq)
    }
}

/// A client-generated order identifier, unique per Instance.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct ClientOrderId(String);

impl ClientOrderId {
    /// Derives the id from (instance, cause, purpose, cause sequence), every one a value stored
    /// before the request is made (data-model.md §5): the same stored inputs give the same id, and
    /// two distinct operations differ in at least one input.
    ///
    /// `cause` is the Decision Record id (entry), `position_id:stop_rev` (stop place or amend),
    /// the Operator Action id (manual close, kill flatten), the order's client id (cancel), or
    /// `position_id:exit_seq` (system exit).
    pub fn derive(
        instance: &str,
        cause: &str,
        purpose: impl Into<IntentPurpose>,
        cause_seq: u32,
    ) -> Self {
        let purpose = purpose.into();
        let mut hasher = Sha256::new();
        // Length-prefix each part so no two inputs can concatenate to the same byte string.
        for part in [
            instance,
            cause,
            intent_purpose_name(purpose),
            cause_seq.to_string().as_str(),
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
    use proptest::prelude::*;

    const INSTANCE: &str = "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a";
    const CAUSE: &str = "0193f2a4-7c1e-7b52-9a3d-000000000001";

    fn base() -> ClientOrderId {
        ClientOrderId::derive(INSTANCE, CAUSE, IntentPurpose::Entry, 0)
    }

    #[test]
    fn the_same_inputs_give_the_same_id() {
        assert_eq!(base(), base());
    }

    #[test]
    fn any_input_change_gives_a_different_id() {
        let variants = [
            ClientOrderId::derive("other", CAUSE, IntentPurpose::Entry, 0),
            ClientOrderId::derive(INSTANCE, "other", IntentPurpose::Entry, 0),
            ClientOrderId::derive(INSTANCE, CAUSE, IntentPurpose::StopPlace, 0),
            ClientOrderId::derive(INSTANCE, CAUSE, IntentPurpose::Entry, 1),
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
        let a = ClientOrderId::derive("ab", "c", IntentPurpose::Entry, 0);
        let b = ClientOrderId::derive("a", "bc", IntentPurpose::Entry, 0);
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
    fn every_purpose_gives_its_own_id_for_the_same_cause() {
        let ids: std::collections::BTreeSet<_> = INTENT_PURPOSES
            .iter()
            .map(|p| ClientOrderId::derive(INSTANCE, CAUSE, *p, 0))
            .collect();
        assert_eq!(ids.len(), INTENT_PURPOSES.len());
    }

    #[test]
    fn an_order_purpose_maps_to_the_purpose_it_is_requested_under() {
        assert_eq!(
            IntentPurpose::from(OrderPurpose::Entry),
            IntentPurpose::Entry
        );
        assert_eq!(
            IntentPurpose::from(OrderPurpose::ProtectiveStop),
            IntentPurpose::StopPlace
        );
        assert_eq!(IntentPurpose::from(OrderPurpose::Exit), IntentPurpose::Exit);
        assert_eq!(
            IntentPurpose::from(OrderPurpose::ForcedExit),
            IntentPurpose::Exit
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

    fn purpose() -> impl Strategy<Value = IntentPurpose> {
        proptest::sample::select(INTENT_PURPOSES.to_vec())
    }

    proptest! {
        #[test]
        fn the_same_stored_inputs_always_give_the_same_id(
            instance in "[a-z0-9-]{1,40}",
            cause in "[a-z0-9:-]{1,60}",
            purpose in purpose(),
            seq in any::<u32>(),
        ) {
            prop_assert_eq!(
                ClientOrderId::derive(&instance, &cause, purpose, seq),
                ClientOrderId::derive(&instance, &cause, purpose, seq)
            );
        }

        #[test]
        fn two_operations_differing_in_any_input_never_share_an_id(
            a in ("[a-z0-9-]{1,12}", "[a-z0-9:-]{1,20}", purpose(), 0u32..8),
            b in ("[a-z0-9-]{1,12}", "[a-z0-9:-]{1,20}", purpose(), 0u32..8),
        ) {
            prop_assume!(a != b);
            prop_assert_ne!(
                ClientOrderId::derive(&a.0, &a.1, a.2, a.3),
                ClientOrderId::derive(&b.0, &b.1, b.2, b.3)
            );
        }
    }
}
