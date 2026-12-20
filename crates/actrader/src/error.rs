//! Typed application errors and their rendering (research R16, contracts/cli.md "Error message
//! shape"). Every error says what happened, what the program did, and what the Operator should do.

use std::fmt::Write as _;
use std::path::Path;

use thiserror::Error;

use crate::domain::interval::Interval;
use crate::domain::mode::Exchange;
use crate::domain::pair::Pair;

/// A problem with a single value, before it is tied to a setting and the source that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueError {
    pub problem: String,
    pub fix: String,
}

impl ValueError {
    pub fn new(problem: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            problem: problem.into(),
            fix: fix.into(),
        }
    }

    /// Attach the setting label, the source label, and what the program did (exit code 2).
    pub fn into_app_error(
        self,
        setting: impl Into<String>,
        source: impl Into<String>,
        done: impl Into<String>,
    ) -> AppError {
        AppError::invalid(self.problem, done, self.fix).with_setting(setting, source)
    }
}

impl std::fmt::Display for ValueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.problem)
    }
}

impl std::error::Error for ValueError {}

/// One `setting:` line: the setting label and where its value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingRef {
    pub label: String,
    pub source: String,
}

/// The three-part message shared by every [`AppError`] variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorDetail {
    pub what: String,
    pub settings: Vec<SettingRef>,
    pub done: String,
    pub fix: String,
}

impl ErrorDetail {
    fn new(what: impl Into<String>, done: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            settings: Vec::new(),
            done: done.into(),
            fix: fix.into(),
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AppError {
    /// Runtime failure: port in use, storage error, stop not confirmed in time (exit 1).
    #[error("{}", .0.what)]
    Runtime(ErrorDetail),
    /// Invalid input or configuration (exit 2).
    #[error("{}", .0.what)]
    Invalid(ErrorDetail),
    /// Instance identifier not found (exit 3).
    #[error("{}", .0.what)]
    NotFound(ErrorDetail),
    /// Several invalid-input problems reported together, in the order found (exit 2).
    #[error("{} problems were found", .0.len())]
    Multiple(Vec<ErrorDetail>),
}

impl AppError {
    pub fn runtime(
        what: impl Into<String>,
        done: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self::Runtime(ErrorDetail::new(what, done, fix))
    }

    pub fn invalid(
        what: impl Into<String>,
        done: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self::Invalid(ErrorDetail::new(what, done, fix))
    }

    pub fn not_found(
        what: impl Into<String>,
        done: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self::NotFound(ErrorDetail::new(what, done, fix))
    }

    /// The exchange could not be reached while starting (exit 1, no record).
    pub fn exchange_unreachable(exchange: Exchange, cause: &str) -> Self {
        Self::runtime(
            format!("cannot reach the exchange ({exchange}): {cause}"),
            "no Instance was started",
            "check the network connection and try again in a minute",
        )
    }

    /// The exchange does not offer the requested interval (exit 2, no record).
    pub fn interval_not_offered(interval: Interval, offered: &[Interval]) -> Self {
        let offered: Vec<_> = offered.iter().map(|i| i.as_str()).collect();
        Self::invalid(
            format!("interval \"{interval}\" is not offered by the exchange for spot"),
            "no Instance was started",
            format!("use one of {}", offered.join(", ")),
        )
        .with_setting("interval", "command line")
    }

    /// The pair is not on the exchange's list (exit 2, no record). `suggestions` are at most the
    /// five closest tradable pairs.
    pub fn pair_not_listed(pair: &Pair, suggestions: &[Pair]) -> Self {
        Self::pair_problem(
            format!("pair {pair} is not listed on the exchange"),
            suggestions,
        )
    }

    /// The pair is listed but cannot be traded on spot (exit 2, no record).
    pub fn pair_not_tradable(pair: &Pair, suggestions: &[Pair]) -> Self {
        Self::pair_problem(
            format!("pair {pair} is listed but not tradable on spot"),
            suggestions,
        )
    }

    fn pair_problem(what: String, suggestions: &[Pair]) -> Self {
        let fix = if suggestions.is_empty() {
            "no close matches found; check the pair on the exchange".to_owned()
        } else {
            let names: Vec<_> = suggestions.iter().map(Pair::to_string).collect();
            format!("did you mean one of: {}", names.join(", "))
        };
        Self::invalid(what, "no Instance was started", fix).with_setting("pair", "command line")
    }

    /// Market history was not loaded in time; the Instance exists and ends Failed (exit 1).
    pub fn history_timeout(cause: &str) -> Self {
        Self::runtime(
            format!("market history could not be loaded within 60 seconds ({cause})"),
            "the Instance was stopped and marked Failed",
            "wait a minute and start again; if other Instances are running, stop one first",
        )
    }

    /// An exchange address override is unusable (exit 2, no record). `variable` is the
    /// environment variable that carried it.
    pub fn invalid_endpoint_override(variable: &str, reason: &str) -> Self {
        Self::invalid(
            format!("the exchange address in {variable} cannot be used: {reason}"),
            "no Instance was started",
            "use an https:// or wss:// address, or a loopback address (127.0.0.1, ::1, localhost) for a local test server",
        )
        .with_setting("exchange address", format!("environment variable {variable}"))
    }

    /// Add a `setting:` block; call repeatedly for errors that involve several settings.
    #[must_use]
    pub fn with_setting(mut self, label: impl Into<String>, source: impl Into<String>) -> Self {
        self.detail_mut().settings.push(SettingRef {
            label: label.into(),
            source: source.into(),
        });
        self
    }

    /// Turn every problem found into one result: nothing found is `Ok`, a single problem is
    /// returned unchanged, several are rendered together (exit 2, each as its own block).
    pub fn combine(mut errors: Vec<AppError>) -> Result<(), AppError> {
        match errors.len() {
            0 => Ok(()),
            1 => Err(errors.remove(0)),
            _ => Err(Self::Multiple(
                errors
                    .into_iter()
                    .flat_map(|e| match e {
                        Self::Multiple(details) => details,
                        Self::Runtime(d) | Self::Invalid(d) | Self::NotFound(d) => vec![d],
                    })
                    .collect(),
            )),
        }
    }

    /// The first (for [`AppError::Multiple`]) or only message.
    pub fn detail(&self) -> &ErrorDetail {
        match self {
            Self::Runtime(d) | Self::Invalid(d) | Self::NotFound(d) => d,
            Self::Multiple(all) => &all[0],
        }
    }

    fn detail_mut(&mut self) -> &mut ErrorDetail {
        match self {
            Self::Runtime(d) | Self::Invalid(d) | Self::NotFound(d) => d,
            Self::Multiple(all) => &mut all[0],
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Runtime(_) => 1,
            Self::Invalid(_) | Self::Multiple(_) => 2,
            Self::NotFound(_) => 3,
        }
    }

    /// The stderr text. Control characters (including ANSI escapes carried in by user input)
    /// are shown as escapes, so the output never contains an escape sequence.
    pub fn render(&self) -> String {
        match self {
            Self::Multiple(all) => all.iter().map(render_detail).collect(),
            _ => render_detail(self.detail()),
        }
    }
}

/// What a trail check found (data-model.md §6 `FailureKind`), with the numbers its phrase needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyFailure {
    ContentAltered,
    EntryMissing,
    OutOfOrderOrInserted,
    TrailTruncated { expected: u64, found: u64 },
    BadCorrectionReference,
    UnreadableEntry,
    UnsupportedFormatVersion { version: u32 },
    InterruptedFinalWrite,
    TrailNotFound { path: String },
    CheckpointMissing { path: String },
}

/// Where the first failing entry sits. `at` is already rendered for display (local time + zone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyLocation {
    pub position: u64,
    pub record_id: Option<String>,
    pub at: Option<String>,
}

impl VerifyFailure {
    pub fn phrase(&self) -> String {
        match self {
            Self::ContentAltered => "content altered".into(),
            Self::EntryMissing => "the entry before this one is missing".into(),
            Self::OutOfOrderOrInserted => "entry out of order or inserted".into(),
            Self::TrailTruncated { expected, found } => format!(
                "end of trail truncated (checkpoint expects {expected} entries, trail has {found})"
            ),
            Self::BadCorrectionReference => "correction refers to an unknown or later entry".into(),
            Self::UnreadableEntry => "entry cannot be read".into(),
            Self::UnsupportedFormatVersion { version } => format!(
                "written by a newer record-format version (v{version}) that this version cannot read - this is not tampering"
            ),
            Self::InterruptedFinalWrite => {
                "final entry was only partly written (probable crash)".into()
            }
            Self::TrailNotFound { path } => format!("no audit trail found at {path}"),
            Self::CheckpointMissing { path } => {
                format!("the trail has entries but its checkpoint {path} is missing")
            }
        }
    }

    fn fix(&self) -> &'static str {
        match self {
            Self::UnsupportedFormatVersion { .. } => "upgrade actrader and verify again",
            Self::InterruptedFinalWrite => {
                "keep the files as they are; the earlier entries are intact"
            }
            Self::TrailNotFound { .. } => {
                "check the Instance identifier, or restore the trail from a backup"
            }
            Self::CheckpointMissing { .. } => {
                "keep the files as they are and restore the checkpoint from a backup"
            }
            _ => {
                "keep the files as they are, do not run this Instance further, and restore the trail from a backup"
            }
        }
    }

    fn is_located(&self) -> bool {
        !matches!(
            self,
            Self::TrailNotFound { .. } | Self::CheckpointMissing { .. }
        )
    }
}

impl AppError {
    /// The record store could not be created while starting (exit 1, no record).
    pub fn record_store_creation_failed(path: &Path, cause: &str) -> Self {
        let dir = path.parent().unwrap_or(path);
        Self::runtime(
            format!(
                "the record store could not be created at {}: {cause}",
                path.display()
            ),
            "no Instance was started",
            format!(
                "make {} writable by your user (or set ACTRADER_HOME) and start again",
                dir.display()
            ),
        )
    }

    /// Another process already writes this trail (exit 1, no record).
    pub fn trail_already_locked(path: &Path) -> Self {
        Self::runtime(
            format!(
                "the audit trail {} is already being written by another process",
                path.display()
            ),
            "no second writer was opened and the trail was not changed",
            "stop the other process that uses this trail, then try again",
        )
    }

    /// The trail could not be written while the Instance was running (US3): the block printed to
    /// stderr when it halts. `what` is the cause in the words of `TrailError`'s display. Not
    /// returned from `main`: the process keeps serving and exits 0 on a clean stop.
    pub fn instance_halted(what: &str) -> Self {
        Self::runtime(
            what,
            "the Instance is Halted; no further cycles ran and nothing was changed",
            "no automatic resume in this version: stop this Instance, fix the cause, and start a new Instance",
        )
    }

    /// A trail check found a problem (exit 1). Nothing is changed by a check.
    pub fn verify_finding(failure: &VerifyFailure, at: Option<&VerifyLocation>) -> Self {
        let what = match at {
            Some(loc) if failure.is_located() => {
                let detail = match (&loc.record_id, &loc.at) {
                    (Some(id), Some(time)) => format!(" (record {id}; {time})"),
                    (Some(id), None) => format!(" (record {id})"),
                    (None, Some(time)) => format!(" ({time})"),
                    (None, None) => String::new(),
                };
                format!(
                    "audit trail check failed at entry {}{detail}: {}",
                    loc.position,
                    failure.phrase()
                )
            }
            _ => format!("audit trail check failed: {}", failure.phrase()),
        };
        let done = match at {
            Some(loc) if failure.is_located() => format!(
                "nothing was changed; {} earlier entries are intact",
                loc.position.saturating_sub(1)
            ),
            _ => "nothing was changed".to_owned(),
        };
        Self::runtime(what, done, failure.fix())
    }
}

fn render_detail(d: &ErrorDetail) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "error: {}", plain(&d.what));
    for s in &d.settings {
        let _ = writeln!(
            out,
            "  setting: {} (from {})",
            plain(&s.label),
            plain(&s.source)
        );
    }
    let _ = writeln!(out, "  done: {}", plain(&d.done));
    let _ = writeln!(out, "  fix: {}", plain(&d.fix));
    out
}

/// Replace every control character with its `\u{..}` escape.
fn plain(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AppError {
        AppError::invalid(
            "interval \"2m\" is not supported",
            "no Instance was started",
            "use one of 5m, 15m, 30m, 1h, 4h, 1d",
        )
        .with_setting("interval", "command line")
    }

    #[test]
    fn renders_error_setting_done_fix_in_order() {
        let text = sample().render();
        assert_eq!(
            text,
            "error: interval \"2m\" is not supported\n  setting: interval (from command line)\n  done: no Instance was started\n  fix: use one of 5m, 15m, 30m, 1h, 4h, 1d\n"
        );
    }

    #[test]
    fn omits_setting_block_when_no_setting_is_involved() {
        let text =
            AppError::runtime("cannot bind", "nothing was created", "free the port").render();
        assert_eq!(
            text,
            "error: cannot bind\n  done: nothing was created\n  fix: free the port\n"
        );
    }

    #[test]
    fn renders_one_setting_block_per_setting() {
        let text = AppError::invalid("inconsistent", "no Instance was started", "lower it")
            .with_setting("approval expiry", "profile fast (/p/fast.toml)")
            .with_setting("interval", "command line")
            .render();
        assert_eq!(text.matches("  setting: ").count(), 2);
        let first = text
            .find("approval expiry (from profile fast (/p/fast.toml))")
            .unwrap();
        let second = text.find("interval (from command line)").unwrap();
        assert!(first < second);
    }

    #[test]
    fn every_variant_renders_all_parts() {
        for e in [
            AppError::invalid("w", "d", "f"),
            AppError::runtime("w", "d", "f"),
            AppError::not_found("w", "d", "f"),
        ] {
            let text = e.render();
            assert!(text.starts_with("error: w\n"));
            assert!(text.contains("\n  done: d\n"));
            assert!(text.ends_with("\n  fix: f\n"));
        }
    }

    #[test]
    fn maps_variants_to_exit_codes() {
        assert_eq!(AppError::runtime("w", "d", "f").exit_code(), 1);
        assert_eq!(AppError::invalid("w", "d", "f").exit_code(), 2);
        assert_eq!(AppError::not_found("w", "d", "f").exit_code(), 3);
    }

    #[test]
    fn rendered_text_never_contains_ansi_escapes() {
        let text = AppError::invalid("pair \"\u{1b}[31mBTC\u{1b}[0m\" bad", "d\u{1b}[1m", "f")
            .with_setting("pa\u{1b}ir", "command line")
            .render();
        assert!(!text.contains('\u{1b}'));
        assert!(text.contains("BTC"));
    }

    #[test]
    fn combine_of_nothing_is_ok_and_of_one_is_unchanged() {
        assert_eq!(AppError::combine(Vec::new()), Ok(()));
        assert_eq!(AppError::combine(vec![sample()]), Err(sample()));
    }

    #[test]
    fn combine_of_several_renders_every_block_in_order_with_exit_2() {
        let second = AppError::invalid(
            "allocation \"0\" is not valid",
            "no Instance was started",
            "use more",
        )
        .with_setting("allocation", "command line");
        let err = AppError::combine(vec![sample(), second.clone()]).unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert_eq!(
            err.render(),
            format!("{}{}", sample().render(), second.render())
        );
        assert_eq!(err.render().matches("error: ").count(), 2);
        assert_eq!(err.to_string(), "2 problems were found");
    }

    #[test]
    fn combined_blocks_are_still_free_of_escapes() {
        let a = AppError::invalid("bad \u{1b}[31mone", "d", "f");
        let b = AppError::invalid("bad two", "d", "f").with_setting("x\u{1b}", "command line");
        let text = AppError::combine(vec![a, b]).unwrap_err().render();
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn record_store_creation_failure_names_the_path_and_cause() {
        let e = AppError::record_store_creation_failed(
            Path::new("/h/state/records/abc"),
            "permission denied",
        );
        assert_eq!(e.exit_code(), 1);
        assert_eq!(
            e.render(),
            "error: the record store could not be created at /h/state/records/abc: permission denied\n  done: no Instance was started\n  fix: make /h/state/records writable by your user (or set ACTRADER_HOME) and start again\n"
        );
    }

    #[test]
    fn trail_already_locked_names_the_trail_and_is_exit_1() {
        let e = AppError::trail_already_locked(Path::new("/h/state/records/abc/trail.jsonl"));
        assert_eq!(e.exit_code(), 1);
        assert!(e.render().starts_with(
            "error: the audit trail /h/state/records/abc/trail.jsonl is already being written by another process\n"
        ));
        assert!(e.render().contains("\n  done: "));
        assert!(e.render().contains("\n  fix: "));
    }

    #[test]
    fn instance_halted_says_what_happened_what_was_done_and_that_nothing_resumes() {
        let e = AppError::instance_halted(
            "the audit trail could not be written: No space left on device (os error 28) (/h/t.jsonl)",
        );
        assert_eq!(
            e.render(),
            "error: the audit trail could not be written: No space left on device (os error 28) (/h/t.jsonl)\n  done: the Instance is Halted; no further cycles ran and nothing was changed\n  fix: no automatic resume in this version: stop this Instance, fix the cause, and start a new Instance\n"
        );
    }

    fn location() -> VerifyLocation {
        VerifyLocation {
            position: 57,
            record_id: Some("0193f1d2-7c4e-7a10-9b55-2f1e3c4d5a6b".into()),
            at: Some("2026-12-19 11:00:00 -03 (America/Sao_Paulo)".into()),
        }
    }

    #[test]
    fn verify_finding_matches_the_contract_example() {
        let e = AppError::verify_finding(&VerifyFailure::ContentAltered, Some(&location()));
        assert_eq!(e.exit_code(), 1);
        assert_eq!(
            e.render(),
            "error: audit trail check failed at entry 57 (record 0193f1d2-7c4e-7a10-9b55-2f1e3c4d5a6b; 2026-12-19 11:00:00 -03 (America/Sao_Paulo)): content altered\n  done: nothing was changed; 56 earlier entries are intact\n  fix: keep the files as they are, do not run this Instance further, and restore the trail from a backup\n"
        );
    }

    #[test]
    fn verify_finding_has_one_phrase_per_kind() {
        let cases = [
            (VerifyFailure::ContentAltered, "content altered"),
            (
                VerifyFailure::EntryMissing,
                "the entry before this one is missing",
            ),
            (
                VerifyFailure::OutOfOrderOrInserted,
                "entry out of order or inserted",
            ),
            (
                VerifyFailure::TrailTruncated {
                    expected: 10,
                    found: 8,
                },
                "end of trail truncated (checkpoint expects 10 entries, trail has 8)",
            ),
            (
                VerifyFailure::BadCorrectionReference,
                "correction refers to an unknown or later entry",
            ),
            (VerifyFailure::UnreadableEntry, "entry cannot be read"),
            (
                VerifyFailure::UnsupportedFormatVersion { version: 2 },
                "written by a newer record-format version (v2) that this version cannot read",
            ),
            (
                VerifyFailure::InterruptedFinalWrite,
                "final entry was only partly written (probable crash)",
            ),
        ];
        for (failure, phrase) in cases {
            let text = AppError::verify_finding(&failure, Some(&location())).render();
            assert!(text.contains(phrase), "{phrase}: {text}");
            assert!(text.contains("at entry 57"), "{text}");
        }
        let newer = AppError::verify_finding(
            &VerifyFailure::UnsupportedFormatVersion { version: 2 },
            Some(&location()),
        )
        .render();
        assert!(newer.contains("not tampering"));
        assert!(newer.contains("fix: upgrade actrader"));
        let partial =
            AppError::verify_finding(&VerifyFailure::InterruptedFinalWrite, Some(&location()))
                .render();
        assert!(
            partial.contains("fix: keep the files as they are; the earlier entries are intact")
        );
    }

    #[test]
    fn verify_finding_without_an_entry_names_the_path() {
        let missing = AppError::verify_finding(
            &VerifyFailure::TrailNotFound {
                path: "/h/state/records/abc/trail.jsonl".into(),
            },
            None,
        );
        assert_eq!(missing.exit_code(), 1);
        assert!(missing.render().starts_with(
            "error: audit trail check failed: no audit trail found at /h/state/records/abc/trail.jsonl\n"
        ));
        assert!(!missing.render().contains("at entry"));
        let checkpoint = AppError::verify_finding(
            &VerifyFailure::CheckpointMissing {
                path: "/h/state/instances/abc.checkpoint.json".into(),
            },
            None,
        )
        .render();
        assert!(checkpoint.contains(
            "the trail has entries but its checkpoint /h/state/instances/abc.checkpoint.json is missing"
        ));
    }

    #[test]
    fn verify_finding_omits_missing_location_parts_and_stays_escape_free() {
        let only_id = VerifyLocation {
            position: 1,
            record_id: Some("r".into()),
            at: None,
        };
        let text =
            AppError::verify_finding(&VerifyFailure::UnreadableEntry, Some(&only_id)).render();
        assert!(text.contains("at entry 1 (record r): entry cannot be read"));
        assert!(text.contains("0 earlier entries are intact"));
        let bare = VerifyLocation {
            position: 2,
            record_id: None,
            at: None,
        };
        let text = AppError::verify_finding(&VerifyFailure::EntryMissing, Some(&bare)).render();
        assert!(text.contains("at entry 2: the entry"));
    }

    #[test]
    fn display_is_the_what_text() {
        assert_eq!(sample().to_string(), "interval \"2m\" is not supported");
    }

    #[test]
    fn value_error_converts_with_setting_and_done() {
        let e = ValueError::new("bad value", "use a good one").into_app_error(
            "pair",
            "command line",
            "no Instance was started",
        );
        assert_eq!(e.exit_code(), 2);
        assert_eq!(
            e.render(),
            "error: bad value\n  setting: pair (from command line)\n  done: no Instance was started\n  fix: use a good one\n"
        );
    }

    fn pairs(names: &[&str]) -> Vec<Pair> {
        names.iter().map(|n| n.parse().unwrap()).collect()
    }

    #[test]
    fn exchange_unreachable_is_exit_1_with_the_contract_text() {
        let e = AppError::exchange_unreachable(Exchange::Binance, "connection timed out");
        assert_eq!(e.exit_code(), 1);
        assert_eq!(
            e.render(),
            "error: cannot reach the exchange (binance): connection timed out\n  done: no Instance was started\n  fix: check the network connection and try again in a minute\n"
        );
    }

    #[test]
    fn interval_not_offered_is_exit_2_and_lists_the_offered_intervals() {
        let offered = [
            Interval::M5,
            Interval::M15,
            Interval::M30,
            Interval::H1,
            Interval::D1,
        ];
        let e = AppError::interval_not_offered(Interval::H4, &offered);
        assert_eq!(e.exit_code(), 2);
        assert_eq!(
            e.render(),
            "error: interval \"4h\" is not offered by the exchange for spot\n  setting: interval (from command line)\n  done: no Instance was started\n  fix: use one of 5m, 15m, 30m, 1h, 1d\n"
        );
    }

    #[test]
    fn pair_not_listed_suggests_close_matches() {
        let bad: Pair = "BTC/USDX".parse().unwrap();
        let e = AppError::pair_not_listed(&bad, &pairs(&["BTC/USDT", "BTC/USDC"]));
        assert_eq!(e.exit_code(), 2);
        assert_eq!(
            e.render(),
            "error: pair BTC/USDX is not listed on the exchange\n  setting: pair (from command line)\n  done: no Instance was started\n  fix: did you mean one of: BTC/USDT, BTC/USDC\n"
        );
    }

    #[test]
    fn pair_without_close_matches_says_so() {
        let bad: Pair = "ZZZ/QQQ".parse().unwrap();
        let e = AppError::pair_not_listed(&bad, &[]);
        assert!(
            e.render()
                .ends_with("  fix: no close matches found; check the pair on the exchange\n")
        );
    }

    #[test]
    fn listed_but_not_tradable_pair_has_its_own_wording_and_the_same_shape() {
        let pair: Pair = "XYZ/USDT".parse().unwrap();
        let e = AppError::pair_not_tradable(&pair, &pairs(&["XYZ/USDC"]));
        assert_eq!(e.exit_code(), 2);
        assert_eq!(
            e.render(),
            "error: pair XYZ/USDT is listed but not tradable on spot\n  setting: pair (from command line)\n  done: no Instance was started\n  fix: did you mean one of: XYZ/USDC\n"
        );
    }

    #[test]
    fn history_timeout_is_exit_1_and_says_the_instance_failed() {
        let e = AppError::history_timeout("exchange is rate limiting requests");
        assert_eq!(e.exit_code(), 1);
        assert_eq!(
            e.render(),
            "error: market history could not be loaded within 60 seconds (exchange is rate limiting requests)\n  done: the Instance was stopped and marked Failed\n  fix: wait a minute and start again; if other Instances are running, stop one first\n"
        );
    }

    #[test]
    fn invalid_endpoint_override_is_exit_2_and_names_the_variable() {
        let e = AppError::invalid_endpoint_override(
            "ACTRADER_BINANCE_REST_URL",
            "cleartext http:// is only allowed for loopback hosts",
        );
        assert_eq!(e.exit_code(), 2);
        assert_eq!(
            e.render(),
            "error: the exchange address in ACTRADER_BINANCE_REST_URL cannot be used: cleartext http:// is only allowed for loopback hosts\n  setting: exchange address (from environment variable ACTRADER_BINANCE_REST_URL)\n  done: no Instance was started\n  fix: use an https:// or wss:// address, or a loopback address (127.0.0.1, ::1, localhost) for a local test server\n"
        );
    }
}
