//! The webhook destination: read from the secret store or the environment, never from the
//! dashboard or a flag, never written, never logged (contracts/notification-channel.md
//! "Destination").

use std::ffi::OsString;
use std::path::Path;
use std::sync::{Arc, Mutex};

use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};

use super::channel::{ChannelSource, ChannelStatus, ChannelView, NotificationChannel};
use super::webhook::WebhookChannel;
use crate::paths::Paths;
use crate::secrets::{NOTIFICATION_DESTINATION_ENV_VAR, NOTIFICATION_DESTINATION_KEY};

/// A usable destination. The value is only reachable through [`Destination::expose`].
pub struct Destination {
    value: SecretString,
    masked: String,
    fingerprint: String,
}

impl std::fmt::Debug for Destination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Destination")
            .field("value", &"<redacted>")
            .field("masked", &self.masked)
            .finish()
    }
}

/// `…abcd`: the last four characters only.
pub fn mask(value: &str) -> String {
    let tail: Vec<char> = value.chars().rev().take(4).collect();
    format!("…{}", tail.into_iter().rev().collect::<String>())
}

/// SHA-256 of the destination (lower-case hex), to notice a change at re-read.
pub fn fingerprint(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Destination {
    fn new(value: String) -> Self {
        Self {
            masked: mask(&value),
            fingerprint: fingerprint(&value),
            value: SecretString::from(value),
        }
    }

    pub fn expose(&self) -> &str {
        self.value.expose_secret()
    }

    pub fn masked(&self) -> &str {
        &self.masked
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// What the secret store and the environment say about the destination.
#[derive(Debug)]
pub enum Resolved {
    NotConfigured,
    /// The text names the file and key to edit; it never contains the value.
    Invalid(String),
    Configured(Destination),
}

impl Resolved {
    pub fn status(&self) -> ChannelStatus {
        match self {
            Self::NotConfigured => ChannelStatus::NotConfigured,
            Self::Invalid(problem) => ChannelStatus::Invalid(problem.clone()),
            Self::Configured(d) => ChannelStatus::Configured {
                masked: d.masked.clone(),
                fingerprint: d.fingerprint.clone(),
            },
        }
    }
}

fn from_file(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    // A parse error's text can quote the file, so it is never shown.
    let table = text.parse::<toml::Table>().ok()?;
    table
        .get(NOTIFICATION_DESTINATION_KEY)
        .and_then(toml::Value::as_str)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// The destination: `secrets.toml` key first, else `env` (the value of the environment variable).
pub fn resolve(paths: &Paths, env: Option<OsString>) -> Resolved {
    let file = paths.secrets_file();
    let value = from_file(&file).or_else(|| {
        env.and_then(|v| v.into_string().ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    });
    match value {
        None => Resolved::NotConfigured,
        Some(v) if v.starts_with("https://") => Resolved::Configured(Destination::new(v)),
        Some(_) => Resolved::Invalid(format!(
            "not configured: destination must start with https:// (edit {NOTIFICATION_DESTINATION_KEY} in {}, or {NOTIFICATION_DESTINATION_ENV_VAR})",
            file.display()
        )),
    }
}

/// The startup `Notifications:` line (contracts/cli.md "Startup summary").
pub fn startup_line(paths: &Paths, env: Option<OsString>, min: crate::alerts::Severity) -> String {
    match resolve(paths, env) {
        Resolved::NotConfigured => {
            "Notifications: No channel configured; alerts are shown in the dashboard only\n"
                .to_owned()
        }
        Resolved::Invalid(problem) => format!("Notifications: {problem}\n"),
        Resolved::Configured(d) => format!(
            "Notifications: configured ({}), minimum {}\n",
            d.masked(),
            min.text()
        ),
    }
}

/// The production source: re-reads the secret store and the environment at every call and builds
/// a fresh [`WebhookChannel`] only when the destination changed.
pub struct SecretChannelSource {
    paths: Paths,
    cached: Mutex<Option<(String, Arc<dyn NotificationChannel>)>>,
}

impl SecretChannelSource {
    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            cached: Mutex::new(None),
        }
    }
}

impl ChannelSource for SecretChannelSource {
    fn current(&self) -> ChannelView {
        let env = std::env::var_os(NOTIFICATION_DESTINATION_ENV_VAR);
        match resolve(&self.paths, env) {
            Resolved::Configured(d) => {
                let mut cached = self.cached.lock().unwrap_or_else(|e| e.into_inner());
                let channel = match cached.as_ref() {
                    Some((fp, channel)) if fp == d.fingerprint() => Some(Arc::clone(channel)),
                    _ => WebhookChannel::new(d.expose()).ok().map(|c| {
                        let c: Arc<dyn NotificationChannel> = Arc::new(c);
                        *cached = Some((d.fingerprint().to_owned(), Arc::clone(&c)));
                        c
                    }),
                };
                ChannelView {
                    secret: Some(Arc::new(SecretString::from(d.expose().to_owned()))),
                    status: Resolved::Configured(d).status(),
                    channel,
                }
            }
            other => ChannelView {
                status: other.status(),
                channel: None,
                secret: None,
            },
        }
    }
}
