//! News source seam (feature 004, contracts/model-provider.md §6).
//!
//! A source only fetches. Relevance, severity, trust and instruction flagging are applied where
//! the Agent Snapshot is built, so every source (and the scripted fake) is treated alike.

pub mod binance;
pub mod flags;

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use time::OffsetDateTime;

/// One announcement as a source gave it, before any assessment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawNews {
    pub source: String,
    pub published_at: OffsetDateTime,
    pub headline: String,
    pub excerpt: String,
    pub assets: Vec<String>,
}

/// Why a source gave nothing. Never carries a credential or a response body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsError(pub String);

impl fmt::Display for NewsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the news source is unavailable: {}", self.0)
    }
}

impl std::error::Error for NewsError {}

pub type NewsFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<RawNews>, NewsError>> + Send + 'a>>;

pub trait NewsSource: Send + Sync {
    /// Announcements published at or after `since`.
    fn recent(&self, since: OffsetDateTime) -> NewsFuture<'_>;
}

/// No source at all: the snapshot states `news.status = unavailable`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoNews;

impl NewsSource for NoNews {
    fn recent(&self, _since: OffsetDateTime) -> NewsFuture<'_> {
        Box::pin(async { Err(NewsError("no news source is configured".to_owned())) })
    }
}

/// A source that answers with what a test gave it.
#[derive(Debug, Default)]
pub struct ScriptedNews {
    answer: Mutex<Option<Result<Vec<RawNews>, NewsError>>>,
}

impl ScriptedNews {
    pub fn items(items: Vec<RawNews>) -> Self {
        Self {
            answer: Mutex::new(Some(Ok(items))),
        }
    }

    pub fn failing(why: &str) -> Self {
        Self {
            answer: Mutex::new(Some(Err(NewsError(why.to_owned())))),
        }
    }
}

impl NewsSource for ScriptedNews {
    fn recent(&self, since: OffsetDateTime) -> NewsFuture<'_> {
        let answer = self
            .answer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or(Ok(Vec::new()));
        Box::pin(async move {
            answer.map(|items| {
                items
                    .into_iter()
                    .filter(|n| n.published_at >= since)
                    .collect()
            })
        })
    }
}
