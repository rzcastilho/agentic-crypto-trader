//! The one production channel: an HTTPS JSON POST (contracts/notification-channel.md "Wire").

use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};

use super::channel::{Accepted, ChannelFuture, NotificationChannel, OutboundMessage, SendFailure};

pub struct WebhookChannel {
    http: reqwest::Client,
    destination: SecretString,
}

/// Why a channel could not be built. Never carries the destination.
#[derive(Debug, PartialEq, Eq)]
pub enum WebhookError {
    NotHttps,
    Client,
}

impl WebhookChannel {
    /// Production constructor: the destination must start with `https://`.
    pub fn new(destination: &str) -> Result<Self, WebhookError> {
        if !destination.starts_with("https://") {
            return Err(WebhookError::NotHttps);
        }
        Self::build(destination)
    }

    /// Tests only: a plain-HTTP loopback stub (plan assumption 6).
    pub fn for_loopback_test(destination: &str) -> Result<Self, WebhookError> {
        // The host is exactly `127.0.0.1` (not `127.0.0.10` or `127.0.0.1.example.com`).
        let on_loopback = destination
            .strip_prefix("http://127.0.0.1")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']));
        if !on_loopback {
            return Err(WebhookError::NotHttps);
        }
        Self::build(destination)
    }

    fn build(destination: &str) -> Result<Self, WebhookError> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .user_agent(concat!("actrader/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| WebhookError::Client)?;
        Ok(Self {
            http,
            destination: SecretString::from(destination.to_owned()),
        })
    }
}

impl NotificationChannel for WebhookChannel {
    fn send(&self, message: &OutboundMessage, timeout: Duration) -> ChannelFuture<'_> {
        let body = serde_json::json!({"text": message.text, "content": message.text});
        Box::pin(async move {
            let response = self
                .http
                .post(self.destination.expose_secret())
                .timeout(timeout)
                .json(&body)
                .send()
                .await
                .map_err(|e| {
                    if e.is_timeout() {
                        SendFailure::TimedOut
                    } else {
                        SendFailure::CouldNotConnect
                    }
                })?;
            // The response body is never read.
            let status = response.status();
            if status.is_success() {
                Ok(Accepted)
            } else if status.as_u16() == 429 {
                Err(SendFailure::RateLimited)
            } else {
                Err(SendFailure::Refused {
                    http: status.as_u16(),
                })
            }
        })
    }
}
