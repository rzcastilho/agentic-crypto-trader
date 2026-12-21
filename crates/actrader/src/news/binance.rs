//! Binance announcements over the public CMS list endpoint (research B11).
//!
//! Unauthenticated, so paper mode needs no exchange key. The endpoint carries headlines and
//! release dates but no body: the excerpt is the headline. Binance-specific parsing stays here.
//! Any failure is a [`NewsError`] that names the cause and never carries the response body.

use std::time::Duration;

use serde_json::Value;
use time::OffsetDateTime;

use super::{NewsError, NewsFuture, NewsSource, RawNews};

/// The environment variable that points the source at another address (a loopback stub in tests).
pub const URL_VAR: &str = "ACTRADER_ANNOUNCEMENTS_URL";
const DEFAULT_URL: &str = "https://www.binance.com";
const PATH: &str = "/bapi/composite/v1/public/cms/article/list/query?type=1&pageNo=1&pageSize=50";
const TIMEOUT: Duration = Duration::from_secs(5);
/// The fixed `NewsItem.source` of everything this source returns.
pub const SOURCE: &str = "binance-announcements";

pub struct BinanceAnnouncements {
    client: reqwest::Client,
    endpoint: String,
}

impl BinanceAnnouncements {
    pub fn new(base_url: Option<&str>) -> Self {
        let base = base_url.unwrap_or(DEFAULT_URL).trim_end_matches('/');
        Self {
            client: reqwest::Client::new(),
            endpoint: format!("{base}{PATH}"),
        }
    }

    /// Use `ACTRADER_ANNOUNCEMENTS_URL` when set; it must be `https://` or a loopback address.
    pub fn from_env(url: Option<String>) -> Result<Self, NewsError> {
        let url = url.filter(|u| !u.trim().is_empty());
        if let Some(url) = &url
            && !allowed(url)
        {
            return Err(NewsError(format!(
                "the address in {URL_VAR} is not https:// or loopback"
            )));
        }
        Ok(Self::new(url.as_deref()))
    }

    async fn fetch(&self, since: OffsetDateTime) -> Result<Vec<RawNews>, NewsError> {
        let response = self
            .client
            .get(&self.endpoint)
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|e| NewsError(describe(&e)))?;
        let status = response.status();
        if !status.is_success() {
            return Err(NewsError(format!(
                "the source answered {}",
                status.as_u16()
            )));
        }
        let body = response.text().await.map_err(|e| NewsError(describe(&e)))?;
        let mut items = parse(&body)?;
        items.retain(|n| n.published_at >= since);
        Ok(items)
    }
}

impl NewsSource for BinanceAnnouncements {
    fn recent(&self, since: OffsetDateTime) -> NewsFuture<'_> {
        Box::pin(self.fetch(since))
    }
}

fn allowed(url: &str) -> bool {
    url.starts_with("https://")
        || ["127.0.0.1", "localhost", "[::1]"].iter().any(|host| {
            url.strip_prefix("http://").is_some_and(|rest| {
                rest.strip_prefix(host)
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with([':', '/']))
            })
        })
}

/// A transport failure in words that cannot carry the request URL or any text of the answer.
fn describe(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "the source did not answer within 5 seconds".to_owned()
    } else if error.is_connect() {
        "the source could not be reached".to_owned()
    } else if error.is_decode() || error.is_body() {
        "the source's answer could not be read".to_owned()
    } else {
        "the request to the source failed".to_owned()
    }
}

/// Articles of a CMS list answer: `data.catalogs[].articles[]` (or `data.articles[]`), each with
/// `title` and `releaseDate` in epoch milliseconds. Malformed JSON or shape is an error; an
/// article missing either field is skipped.
pub fn parse(body: &str) -> Result<Vec<RawNews>, NewsError> {
    let malformed =
        || NewsError("the source's answer was not the expected announcement list".to_owned());
    let root: Value = serde_json::from_str(body).map_err(|_| malformed())?;
    let data = root
        .get("data")
        .filter(|d| d.is_object())
        .ok_or_else(malformed)?;
    let mut lists: Vec<&Value> = data
        .get("catalogs")
        .and_then(Value::as_array)
        .map(|catalogs| catalogs.iter().filter_map(|c| c.get("articles")).collect())
        .unwrap_or_default();
    lists.extend(data.get("articles"));
    if lists.is_empty() {
        return Err(malformed());
    }
    let mut items = Vec::new();
    for article in lists.into_iter().filter_map(Value::as_array).flatten() {
        let (Some(title), Some(millis)) = (
            article.get("title").and_then(Value::as_str),
            article.get("releaseDate").and_then(Value::as_i64),
        ) else {
            continue;
        };
        let Ok(published_at) =
            OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
        else {
            continue;
        };
        items.push(RawNews {
            source: SOURCE.to_owned(),
            published_at,
            headline: title.to_owned(),
            excerpt: title.to_owned(),
            assets: tickers(title),
        });
    }
    Ok(items)
}

/// Words of `title` that look like tickers: 2 to 10 upper-case letters or digits, with a letter.
fn tickers(title: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for word in title.split(|c: char| !c.is_ascii_alphanumeric()) {
        let ticker = (2..=10).contains(&word.len())
            && word
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && word.bytes().any(|b| b.is_ascii_uppercase());
        if ticker && !found.iter().any(|f| f == word) {
            found.push(word.to_owned());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickers_are_upper_case_words() {
        assert_eq!(
            tickers("Binance Will Delist XYZ and BTC/USDT 2026"),
            ["XYZ", "BTC", "USDT"]
        );
    }

    #[test]
    fn override_must_be_https_or_loopback() {
        assert!(allowed("https://example.com"));
        assert!(allowed("http://127.0.0.1:9000"));
        assert!(!allowed("http://example.com"));
        assert!(!allowed("http://127.0.0.1.evil.com"));
    }
}
