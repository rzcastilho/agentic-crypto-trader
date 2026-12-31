//! Shared helpers for account-level tests (feature 013): several Instances over one temporary data
//! directory, a manual clock and sequence ids shared by all of them, reuse of the loopback exchange
//! and model-provider stubs, and a reader for the account log.
//!
//! Everything here works on types that exist before feature 013's own (`Paths`, `ManualClock`,
//! `SequenceIdGenerator`, the stubs); helpers that need the alert store or fold are added with the
//! tasks that introduce them. Hermetic: manual clock, no network beyond loopback.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use actrader::clock::ManualClock;
use actrader::ids::{IdGenerator, InstanceId, SequenceIdGenerator};
use actrader::paths::Paths;
use serde_json::Value;
use tempfile::TempDir;
use time::OffsetDateTime;
use time::macros::datetime;

/// The loopback exchange stub every test in the binary shares.
pub fn shared_exchange() -> &'static super::fake_binance::FakeBinance {
    super::fake_binance::shared()
}

/// The loopback model-provider stub every test in the binary shares.
pub fn shared_provider() -> &'static super::fake_anthropic::FakeAnthropic {
    super::fake_anthropic::shared()
}

/// The wall time every harness starts at (a UTC midnight, so daily-summary tests start clean).
pub const START: OffsetDateTime = datetime!(2026-12-30 00:00:00 UTC);

/// One data directory shared by every Instance in a test, as one account sees them.
pub struct AccountHarness {
    dir: TempDir,
    pub paths: Paths,
    pub clock: Arc<ManualClock>,
    pub ids: Arc<SequenceIdGenerator>,
    instances: Vec<InstanceId>,
}

impl AccountHarness {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp data directory");
        let paths = Paths::from_home(dir.path());
        Self {
            dir,
            paths,
            clock: Arc::new(ManualClock::new(START)),
            ids: Arc::new(SequenceIdGenerator::new()),
            instances: Vec::new(),
        }
    }

    pub fn home(&self) -> &Path {
        self.dir.path()
    }

    /// Register another Instance over the same data directory; its id comes from the shared
    /// generator, so ids are deterministic and time-ordered across Instances.
    pub fn add_instance(&mut self) -> InstanceId {
        let id = self.ids.next_id();
        self.instances.push(id);
        id
    }

    pub fn instances(&self) -> &[InstanceId] {
        &self.instances
    }

    /// Time passes for every Instance at once.
    pub fn advance(&self, by: Duration) {
        self.clock.advance(by);
    }

    /// Write the notification destination into the test home's secret store (the product never
    /// does; the Operator does).
    pub fn write_destination(&self, url: &str) {
        let file = self.paths.secrets_file();
        std::fs::create_dir_all(file.parent().expect("secrets dir")).expect("config dir");
        std::fs::write(
            &file,
            format!(
                "{} = \"{url}\"\n",
                actrader::secrets::NOTIFICATION_DESTINATION_KEY
            ),
        )
        .expect("write secrets");
        actrader::paths::tighten_permissions(&file).expect("owner-only secrets");
    }

    pub fn account_store_file(&self) -> PathBuf {
        self.paths.account_store_file()
    }

    /// Every entry of the account log, in order; empty when the log does not exist yet.
    pub fn read_account_log(&self) -> Vec<Value> {
        read_account_log(&self.account_store_file())
    }

    /// The entries of one kind (the envelope's `kind`), in order.
    pub fn account_entries(&self, kind: &str) -> Vec<Value> {
        self.read_account_log()
            .into_iter()
            .filter(|entry| entry["kind"] == kind)
            .collect()
    }
}

/// Every line of the account log at `path` parsed as JSON; empty when the file is absent.
pub fn read_account_log(path: &Path) -> Vec<Value> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("an account log line is JSON"))
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => panic!("read {}: {e}", path.display()),
    }
}
