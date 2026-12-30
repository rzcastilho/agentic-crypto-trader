//! The notification channel seam (contracts/notification-channel.md). No other module calls
//! `reqwest` for notifications.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub type ChannelFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Accepted, SendFailure>> + Send + 'a>>;

/// The destination accepted the message (2xx). Nothing of its response is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepted;

/// Why one attempt failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendFailure {
    CouldNotConnect,
    TimedOut,
    Refused { http: u16 },
    RateLimited,
}

impl SendFailure {
    /// The plain reason shown to the Operator.
    pub fn text(self) -> String {
        match self {
            Self::CouldNotConnect => "could not connect".to_owned(),
            Self::TimedOut => "timed out".to_owned(),
            Self::Refused { http } => format!("refused by the destination (HTTP {http})"),
            Self::RateLimited => "rate-limited by the destination".to_owned(),
        }
    }
}

/// One message to send: plain text only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundMessage {
    pub text: String,
}

pub trait NotificationChannel: Send + Sync {
    /// One attempt. Never retries internally; never reads the response body into a record.
    fn send(&self, message: &OutboundMessage, timeout: Duration) -> ChannelFuture<'_>;
}

/// What the channel currently is, as the Operator configured it (re-read by the sender).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelStatus {
    NotConfigured,
    /// A destination is present but unusable; the text names the file and key.
    Invalid(String),
    Configured {
        /// `…abcd`.
        masked: String,
        /// SHA-256 of the destination, to notice a change.
        fingerprint: String,
    },
}

impl ChannelStatus {
    pub fn is_configured(&self) -> bool {
        matches!(self, Self::Configured { .. })
    }
}

/// The channel and what is known of it right now.
#[derive(Clone)]
pub struct ChannelView {
    pub status: ChannelStatus,
    pub channel: Option<Arc<dyn NotificationChannel>>,
    /// The destination value, for the content guard only (it must never appear in a message).
    pub secret: Option<Arc<secrecy::SecretString>>,
}

/// Where the sender finds its channel, asked again at every tick so a changed or removed
/// destination takes effect without a restart.
pub trait ChannelSource: Send + Sync {
    fn current(&self) -> ChannelView;
}

/// A scripted channel for tests: scripted outcomes, captured messages, optional delay.
#[derive(Clone)]
pub struct FakeChannel {
    inner: Arc<Mutex<FakeInner>>,
}

struct FakeInner {
    script: std::collections::VecDeque<Result<Accepted, SendFailure>>,
    default: Result<Accepted, SendFailure>,
    sent: Vec<String>,
    attempts: u32,
    delay: Duration,
}

impl Default for FakeChannel {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeChannel {
    /// Accepts everything until told otherwise.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeInner {
                script: Default::default(),
                default: Ok(Accepted),
                sent: Vec::new(),
                attempts: 0,
                delay: Duration::ZERO,
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The next attempts get these outcomes, in order; afterwards the default applies.
    pub fn script(&self, outcomes: impl IntoIterator<Item = Result<Accepted, SendFailure>>) {
        self.lock().script.extend(outcomes);
    }

    /// Every attempt without a scripted outcome fails with `failure` (or is accepted).
    pub fn set_default(&self, outcome: Result<Accepted, SendFailure>) {
        self.lock().default = outcome;
    }

    /// Each attempt takes this long (virtual time under `tokio::time::pause`).
    pub fn set_delay(&self, delay: Duration) {
        self.lock().delay = delay;
    }

    /// Texts of the messages the destination accepted, in order.
    pub fn sent(&self) -> Vec<String> {
        self.lock().sent.clone()
    }

    /// How many attempts were made, accepted or not.
    pub fn attempts(&self) -> u32 {
        self.lock().attempts
    }
}

impl NotificationChannel for FakeChannel {
    fn send(&self, message: &OutboundMessage, _timeout: Duration) -> ChannelFuture<'_> {
        let text = message.text.clone();
        Box::pin(async move {
            let delay = self.lock().delay;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let mut inner = self.lock();
            inner.attempts += 1;
            let outcome = inner.script.pop_front().unwrap_or(inner.default);
            if outcome.is_ok() {
                inner.sent.push(text);
            }
            outcome
        })
    }
}

/// A source that always answers with the same view; tests change it with [`Self::set`].
#[derive(Clone)]
pub struct FixedChannelSource {
    view: Arc<Mutex<ChannelView>>,
}

impl FixedChannelSource {
    pub fn with_channel(channel: Arc<dyn NotificationChannel>) -> Self {
        Self::new(ChannelView {
            status: ChannelStatus::Configured {
                masked: "…test".to_owned(),
                fingerprint: "test".to_owned(),
            },
            channel: Some(channel),
            secret: None,
        })
    }

    pub fn none() -> Self {
        Self::new(ChannelView {
            status: ChannelStatus::NotConfigured,
            channel: None,
            secret: None,
        })
    }

    pub fn new(view: ChannelView) -> Self {
        Self {
            view: Arc::new(Mutex::new(view)),
        }
    }

    pub fn set(&self, view: ChannelView) {
        *self.view.lock().unwrap_or_else(|e| e.into_inner()) = view;
    }
}

impl ChannelSource for FixedChannelSource {
    fn current(&self) -> ChannelView {
        self.view.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}
