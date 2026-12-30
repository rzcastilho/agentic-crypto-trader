//! The exclusion guard (FR-024–FR-026): every message is checked before it is sent. A hit means
//! the message is not sent and the defect warning names only the field class.

use std::sync::OnceLock;

use regex::Regex;

/// Which kind of forbidden content was found. Never the content itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldClass {
    Credential,
    Destination,
    SessionToken,
    Balance,
    OrderIdentifier,
}

impl FieldClass {
    pub fn name(self) -> &'static str {
        match self {
            Self::Credential => "credential",
            Self::Destination => "destination",
            Self::SessionToken => "session token",
            Self::Balance => "balance",
            Self::OrderIdentifier => "order identifier",
        }
    }
}

fn patterns() -> &'static [(FieldClass, Regex)] {
    static PATTERNS: OnceLock<Vec<(FieldClass, Regex)>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let re = |s: &str| Regex::new(s).expect("a guard pattern is valid");
        vec![
            (
                FieldClass::Credential,
                re(r"(?i)sk-[a-z0-9_-]{8,}|api[_-]?key\s*[:=]|secret\s*[:=]|password\s*[:=]|bearer\s+[a-z0-9._-]{8,}"),
            ),
            (
                FieldClass::SessionToken,
                re(r"(?i)(session[_ -]?)?token\s*[:=]\s*\S+|[?&]token=\S+"),
            ),
            (
                FieldClass::Balance,
                re(r"(?i)(free\s+balance|total\s+equity|equity|allocation|balance)\s*[:=]\s*[0-9]"),
            ),
            (
                FieldClass::OrderIdentifier,
                re(r"(?i)(client[_ ]?order[_ ]?id|order[_ ]?id|orderid)\s*[:=#]?\s*[a-z0-9_-]*[0-9]"),
            ),
        ]
    })
}

/// `Err(class)` when `text` holds forbidden content; `destination` is the configured value, if
/// any, which must never appear in a message.
pub fn check(text: &str, destination: Option<&str>) -> Result<(), FieldClass> {
    if let Some(d) = destination
        && !d.is_empty()
        && text.contains(d)
    {
        return Err(FieldClass::Destination);
    }
    for (class, pattern) in patterns() {
        if pattern.is_match(text) {
            return Err(*class);
        }
    }
    Ok(())
}
