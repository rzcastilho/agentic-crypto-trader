//! Typed application errors and their rendering (research R16, contracts/cli.md "Error message
//! shape"). Every error says what happened, what the program did, and what the Operator should do.

use std::fmt::Write as _;

use thiserror::Error;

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
}
