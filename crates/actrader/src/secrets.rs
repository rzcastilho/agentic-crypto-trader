//! Operator credential lookup: owner-only `secrets.toml`, then `ACTRADER_AI_API_KEY` (feature 004).
//!
//! The credential is a [`SecretString`]: it has no `Debug`/`Display` of its value, and the one
//! place that reads it out is the Anthropic adapter. Nothing here writes the secret store, and no
//! error text carries a value, a part of one, or file content (FR-029–FR-031, research B2/B3).

use std::ffi::OsString;
use std::fmt;
use std::path::Path;

use secrecy::SecretString;

use crate::error::AppError;
use crate::paths::Paths;

/// The key the secret store holds the credential under.
pub const STORE_KEY: &str = "ai_provider_api_key";
/// The environment variable that may carry the credential when the store has none.
pub const ENV_VAR: &str = "ACTRADER_AI_API_KEY";

/// The key the secret store holds the notification webhook destination under (feature 013). The
/// Operator writes it; the product never does.
pub const NOTIFICATION_DESTINATION_KEY: &str = "notification_destination";
/// The environment variable that may carry the destination when the store has none.
pub const NOTIFICATION_DESTINATION_ENV_VAR: &str = "ACTRADER_NOTIFICATION_DESTINATION";

/// Where the credential was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialSource {
    SecretStore,
    Environment,
}

impl CredentialSource {
    /// The phrase `status` shows: `found (secret store)` or `found (environment)`.
    pub fn label(self) -> &'static str {
        match self {
            Self::SecretStore => "secret store",
            Self::Environment => "environment",
        }
    }
}

/// The AI provider credential. Never printed: `Debug` shows the source only.
pub struct AiCredential {
    key: SecretString,
    pub source: CredentialSource,
}

impl AiCredential {
    pub fn new(key: impl Into<String>, source: CredentialSource) -> Self {
        Self {
            key: SecretString::from(key.into()),
            source,
        }
    }

    /// Hand the secret to the one adapter that sends it.
    pub fn into_secret(self) -> SecretString {
        self.key
    }
}

impl fmt::Debug for AiCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiCredential")
            .field("key", &"<redacted>")
            .field("source", &self.source)
            .finish()
    }
}

/// What the secret store held, without ever carrying file content.
enum Store {
    Absent(String),
    Key(String),
    NoKey,
}

/// Find the credential: the secret store first, then `ACTRADER_AI_API_KEY`. `env` is the
/// variable's value (so tests need not touch the process environment).
pub fn resolve(paths: &Paths, env: Option<OsString>) -> Result<AiCredential, AppError> {
    let file = paths.secrets_file();
    let store = read_store(&file)?;
    if let Store::Key(key) = store {
        return Ok(AiCredential::new(key, CredentialSource::SecretStore));
    }
    let from_env = env
        .and_then(|v| v.into_string().ok())
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    if let Some(key) = from_env {
        return Ok(AiCredential::new(key, CredentialSource::Environment));
    }
    let shown = file.display();
    let store_state = match store {
        Store::Absent(why) => why,
        _ => format!("no {STORE_KEY} in it"),
    };
    Err(AppError::runtime(
        format!(
            "the AI provider credential \"{STORE_KEY}\" was not found; looked in {shown} \
             ({store_state}) and in environment variable {ENV_VAR} (not set)"
        ),
        "nothing was started; no Instance was created",
        format!(
            "put {STORE_KEY} = \"<your Anthropic API key>\" in {shown} (then run: chmod 600 {shown}), \
             or set {ENV_VAR} in the environment that runs actrader"
        ),
    ))
}

fn read_store(file: &Path) -> Result<Store, AppError> {
    let meta = match std::fs::metadata(file) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Store::Absent("file not found".to_owned()));
        }
        Err(e) => return Ok(Store::Absent(format!("cannot be read: {}", e.kind()))),
    };
    check_mode(file, &meta)?;
    let Ok(text) = std::fs::read_to_string(file) else {
        return Ok(Store::Absent("cannot be read".to_owned()));
    };
    // A parse error's text can quote the file, so it is never shown.
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(Store::Absent("cannot be parsed".to_owned()));
    };
    Ok(table
        .get(STORE_KEY)
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map_or(Store::NoKey, |k| Store::Key(k.to_owned())))
}

#[cfg(unix)]
fn check_mode(file: &Path, meta: &std::fs::Metadata) -> Result<(), AppError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 == 0 {
        return Ok(());
    }
    let shown = file.display();
    Err(AppError::runtime(
        format!("{shown} is readable or writable by group or others (mode {mode:04o})"),
        "the file was not read; nothing was started",
        format!("run: chmod 600 {shown}"),
    ))
}

#[cfg(not(unix))]
fn check_mode(_file: &Path, _meta: &std::fs::Metadata) -> Result<(), AppError> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn paths(dir: &tempfile::TempDir) -> Paths {
        let paths = Paths::from_home(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        paths
    }

    fn store(paths: &Paths, text: &str, mode: u32) {
        let f = paths.secrets_file();
        std::fs::write(&f, text).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn store_beats_environment() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        store(&p, "ai_provider_api_key = \"from-store\"\n", 0o600);
        let c = resolve(&p, Some("from-env".into())).unwrap();
        assert_eq!(c.source, CredentialSource::SecretStore);
        assert_eq!(c.source, CredentialSource::SecretStore);
    }

    #[test]
    fn environment_is_used_without_a_store() {
        let dir = tempfile::tempdir().unwrap();
        let c = resolve(&paths(&dir), Some(" from-env ".into())).unwrap();
        assert_eq!(c.source, CredentialSource::Environment);
    }

    #[test]
    fn missing_credential_names_the_key_the_file_and_the_variable() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        let e = resolve(&p, None).unwrap_err();
        let text = e.render();
        assert_eq!(e.exit_code(), 1);
        assert!(text.contains("ai_provider_api_key"), "{text}");
        assert!(text.contains("ACTRADER_AI_API_KEY"), "{text}");
        assert!(
            text.contains(&p.secrets_file().display().to_string()),
            "{text}"
        );
        assert!(text.contains("done:"), "{text}");
    }

    #[test]
    fn group_readable_store_is_refused_unread_and_never_echoed() {
        let dir = tempfile::tempdir().unwrap();
        let p = paths(&dir);
        store(&p, "ai_provider_api_key = \"canary-123\"\n", 0o644);
        let e = resolve(&p, Some("from-env".into())).unwrap_err();
        let text = e.render();
        assert!(text.contains("0644"), "{text}");
        assert!(!text.contains("canary-123"), "{text}");
    }

    #[test]
    fn debug_never_shows_the_value() {
        let c = AiCredential::new("canary-xyz", CredentialSource::Environment);
        assert!(!format!("{c:?}").contains("canary-xyz"));
    }
}
