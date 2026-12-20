//! HTTP status / exchange error code → the six neutral categories (research M7, FR-008).
//! Messages are neutral: no exchange symbol, URL, or numeric code reaches the caller.

use serde::Deserialize;

use crate::exchange::error::{ErrorCategory, ErrorReason, ExchangeError};

#[derive(Debug, Deserialize)]
struct ErrorBody {
    code: i64,
    #[serde(default)]
    msg: String,
}

/// Classify a failed response. `retry_after_secs` comes from the response header, if any.
pub fn from_response(status: u16, body: &str) -> ExchangeError {
    if matches!(status, 418 | 429) {
        return ExchangeError::new(
            ErrorCategory::RateLimited,
            "the exchange is limiting requests",
        );
    }
    if matches!(status, 401 | 403) {
        return auth_failure();
    }
    if let Ok(parsed) = serde_json::from_str::<ErrorBody>(body)
        && let Some(error) = from_code(parsed.code, &parsed.msg)
    {
        return error;
    }
    if status >= 500 {
        return ExchangeError::new(
            ErrorCategory::TemporarilyUnavailable,
            "the exchange reported a temporary failure",
        );
    }
    ExchangeError::new(
        ErrorCategory::TemporarilyUnavailable,
        "the exchange answered with an unrecognised error",
    )
}

/// Classify an exchange error code; `None` when the code is not recognised.
pub fn from_code(code: i64, msg: &str) -> Option<ExchangeError> {
    Some(match code {
        // Unknown / invalid symbol.
        -1121 => ExchangeError::pair_not_trading("the exchange does not know this pair"),
        // Invalid interval.
        -1120 => ExchangeError::new(
            ErrorCategory::RejectedByRule,
            "the exchange does not offer this interval",
        )
        .with_reason(ErrorReason::InvalidInterval),
        // Too many requests.
        -1003 | -1015 => ExchangeError::new(
            ErrorCategory::RateLimited,
            "the exchange is limiting requests",
        ),
        // Invalid API key, signature, or permissions.
        -2014 | -2015 | -1022 | -1002 => auth_failure(),
        // Order rejected for lack of funds (not reachable from public endpoints).
        -2010 if msg.to_ascii_lowercase().contains("insufficient balance") => {
            ExchangeError::new(ErrorCategory::InsufficientBalance, "the balance is too low")
        }
        // Rejected by an exchange rule (filters, bad parameters, disabled symbol).
        -2010 | -1013 | -1119..=-1100 | -1136..=-1122 => ExchangeError::new(
            ErrorCategory::RejectedByRule,
            "the exchange rejected the request",
        ),
        // The outcome of the request is not known.
        -1006 | -1007 => ExchangeError::new(
            ErrorCategory::UnknownOutcome,
            "the exchange did not confirm the outcome of the request",
        ),
        // Internal error, service unavailable, disconnected.
        -1000 | -1001 | -1016 => ExchangeError::new(
            ErrorCategory::TemporarilyUnavailable,
            "the exchange reported a temporary failure",
        ),
        _ => return None,
    })
}

fn auth_failure() -> ExchangeError {
    ExchangeError::new(
        ErrorCategory::AuthenticationFailure,
        "the exchange refused the credentials",
    )
}

/// A transport failure: no usable answer arrived.
pub fn transport(timed_out: bool) -> ExchangeError {
    ExchangeError::unreachable(if timed_out {
        "connection timed out"
    } else {
        "connection failed"
    })
}

/// A body that is not what the exchange documents.
pub fn unreadable_body() -> ExchangeError {
    ExchangeError::malformed("the exchange sent an unreadable answer")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(status: u16, body: &str) -> (ErrorCategory, Option<ErrorReason>) {
        let e = from_response(status, body);
        (e.category, e.reason)
    }

    #[test]
    fn each_of_the_six_categories_is_reachable() {
        use ErrorCategory::*;
        assert_eq!(
            classify(400, r#"{"code":-1121,"msg":"Invalid symbol."}"#).0,
            RejectedByRule
        );
        assert_eq!(
            classify(
                400,
                r#"{"code":-2010,"msg":"Account has insufficient balance for requested action."}"#
            )
            .0,
            InsufficientBalance
        );
        assert_eq!(classify(429, "").0, RateLimited);
        assert_eq!(classify(503, "").0, TemporarilyUnavailable);
        assert_eq!(
            classify(401, r#"{"code":-2015,"msg":"Invalid API-key"}"#).0,
            AuthenticationFailure
        );
        assert_eq!(
            classify(
                503,
                r#"{"code":-1007,"msg":"Timeout waiting for response from backend server."}"#
            )
            .0,
            UnknownOutcome
        );
    }

    #[test]
    fn pair_and_interval_reasons() {
        assert_eq!(
            classify(400, r#"{"code":-1121,"msg":"Invalid symbol."}"#),
            (
                ErrorCategory::RejectedByRule,
                Some(ErrorReason::PairNotTrading)
            )
        );
        assert_eq!(
            classify(400, r#"{"code":-1120,"msg":"Invalid interval."}"#),
            (
                ErrorCategory::RejectedByRule,
                Some(ErrorReason::InvalidInterval)
            )
        );
    }

    #[test]
    fn address_ban_and_too_many_requests_are_rate_limited() {
        assert_eq!(classify(418, "").0, ErrorCategory::RateLimited);
        assert_eq!(
            classify(400, r#"{"code":-1003,"msg":"Too many requests."}"#).0,
            ErrorCategory::RateLimited
        );
    }

    #[test]
    fn unrecognised_failures_are_temporarily_unavailable() {
        for (status, body) in [
            (400, r#"{"code":-99999,"msg":"???"}"#),
            (404, "not json"),
            (418 + 1, ""),
            (302, "<html>"),
        ] {
            let e = from_response(status, body);
            assert_eq!(
                e.category,
                ErrorCategory::TemporarilyUnavailable,
                "{status}"
            );
        }
    }

    #[test]
    fn transport_and_body_failures_carry_neutral_reasons() {
        assert_eq!(transport(true).reason, Some(ErrorReason::Unreachable));
        assert_eq!(transport(false).message, "connection failed");
        assert_eq!(unreadable_body().reason, Some(ErrorReason::Malformed));
    }

    #[test]
    fn messages_never_leak_codes_or_symbols() {
        for body in [
            r#"{"code":-1121,"msg":"Invalid symbol BTCUSDX."}"#,
            r#"{"code":-1003,"msg":"Way too many requests; IP banned"}"#,
            r#"{"code":-1007,"msg":"Timeout"}"#,
        ] {
            let m = from_response(400, body).message;
            assert!(
                !m.contains("BTCUSDX") && !m.chars().any(|c| c.is_ascii_digit()),
                "{m}"
            );
        }
    }
}
