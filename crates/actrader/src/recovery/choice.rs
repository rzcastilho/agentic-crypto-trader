//! Explicit-value differences, the interactive prompt and `--on-difference` (research R11).
//!
//! A resumed Instance keeps the settings it ran under. Only a value the Operator passes on the
//! command line (`--allocation`, `--profile`, `--strategy-profile`) can differ from them: an
//! omitted value never asks a question. A difference is settled by the Operator, at a terminal or
//! with `--on-difference`; with neither the start exits 2 and changes nothing.

use std::io::{BufRead, IsTerminal, Write};

use crate::audit::operator_action::{HowGiven, StartChoice, StartDifference};
use crate::audit::record::SettingNotApplied;
use crate::config::{Allocation, ResolvedConfig, Source};
use crate::error::AppError;
use crate::ids::InstanceId;
use crate::store::Record;

/// What a start decided about the Instance it matched (the closure of
/// [`crate::instance::StartOptions::decide`] returns it).
#[derive(Debug, Clone)]
pub enum Plan {
    /// Resume it under `config` (the previous settings); `not_applied` lists the requested values
    /// left out, `choice` is the `start_choice` action to record when a difference was settled.
    Resume {
        config: Box<ResolvedConfig>,
        not_applied: Vec<SettingNotApplied>,
        choice: Option<crate::audit::operator_action::RecoveryAction>,
    },
    /// Start a new Instance and supersede it; `choice` as above.
    Fresh {
        choice: Option<crate::audit::operator_action::RecoveryAction>,
    },
}

/// `--fresh` is for paper (and backtest) only.
pub fn check_fresh_allowed(mode: crate::domain::mode::Mode) -> Result<(), AppError> {
    if mode != crate::domain::mode::Mode::Live {
        Ok(())
    } else {
        Err(AppError::invalid(
            "the fresh option is not available in live mode",
            "nothing was started",
            "start without --fresh to resume the earlier Instance, or use paper mode",
        ))
    }
}

/// The `start_choice` action of a settled difference (data-model.md §11).
pub fn start_choice_action(
    settled: &Settled,
    differences: &[StartDifference],
    previous: &Previous,
    requested: &Requested,
    quote: &str,
) -> crate::audit::operator_action::RecoveryAction {
    use std::collections::BTreeMap;
    let mut previous_settings = BTreeMap::new();
    previous_settings.insert(
        "allocation".to_owned(),
        format!("{} {quote}", previous.allocation),
    );
    previous_settings.insert(
        "strategy_profile".to_owned(),
        previous
            .strategy_profile
            .clone()
            .unwrap_or_else(|| "unknown".to_owned()),
    );
    if let Some(name) = &previous.config_profile {
        previous_settings.insert("config_profile".to_owned(), name.clone());
    }
    let mut requested_settings = BTreeMap::new();
    if let Some(value) = requested.allocation {
        requested_settings.insert("allocation".to_owned(), format!("{value} {quote}"));
    }
    if let Some(value) = &requested.strategy_profile {
        requested_settings.insert("strategy_profile".to_owned(), value.clone());
    }
    if let Some(name) = &requested.config_profile {
        requested_settings.insert("config_profile".to_owned(), name.clone());
    }
    crate::audit::operator_action::RecoveryAction::StartChoice {
        choice: settled.choice,
        how_given: settled.how_given,
        differences: differences.to_vec(),
        previous_settings,
        requested_settings,
    }
}

/// The `--on-difference` values, as the command line spells them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
#[value(rename_all = "kebab-case")]
pub enum OnDifference {
    ResumePrevious,
    StartFresh,
}

impl OnDifference {
    fn choice(self) -> StartChoice {
        match self {
            Self::ResumePrevious => StartChoice::ResumePrevious,
            Self::StartFresh => StartChoice::StartFresh,
        }
    }
}

/// The values the Operator passed explicitly on this start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requested {
    pub allocation: Option<Allocation>,
    pub config_profile: Option<String>,
    pub strategy_profile: Option<String>,
}

impl Requested {
    /// What `config` holds of the options that were given (`profile` is the `--profile` name).
    pub fn of(
        config: &ResolvedConfig,
        allocation_given: bool,
        profile: Option<&str>,
        strategy_given: bool,
    ) -> Self {
        Self {
            allocation: allocation_given.then_some(config.allocation.value),
            config_profile: profile.map(str::to_owned),
            strategy_profile: strategy_given
                .then(|| config.strategy_profile.value.name().to_owned()),
        }
    }
}

/// The settings a stopped Instance ran under, as its record holds them (changes made on the
/// dashboard are in the record's snapshot, so they count as the previous settings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Previous {
    pub allocation: Allocation,
    pub config_profile: Option<String>,
    pub strategy_profile: Option<String>,
}

impl Previous {
    pub fn of(record: &Record) -> Self {
        let snapshot = record.settings_snapshot.as_ref();
        let strategy_profile = snapshot
            .and_then(|s| s.in_force.iter().find(|row| row.key == "strategy_profile"))
            .map(|row| strategy_name(&row.value));
        let config_profile = snapshot.and_then(|s| {
            s.in_force.iter().find_map(|row| match &row.source {
                Source::Profile { name, .. } => Some(name.to_string()),
                _ => None,
            })
        });
        Self {
            allocation: record.allocation,
            config_profile,
            strategy_profile,
        }
    }
}

/// The profile name of a stored row (`breakout@1` or `breakout`).
fn strategy_name(text: &str) -> String {
    text.split('@').next().unwrap_or(text).to_owned()
}

/// The explicit values that differ from the previous settings, in the order of the contract.
pub fn differences(
    previous: &Previous,
    requested: &Requested,
    quote: &str,
) -> Vec<StartDifference> {
    let mut found = Vec::new();
    if let Some(value) = requested.allocation
        && value != previous.allocation
    {
        found.push(StartDifference {
            field: "allocation".to_owned(),
            previous: format!("{} {quote}", previous.allocation),
            requested: format!("{value} {quote}"),
        });
    }
    if let Some(name) = &requested.config_profile
        && previous.config_profile.as_deref() != Some(name.as_str())
    {
        found.push(StartDifference {
            field: "config_profile".to_owned(),
            previous: previous
                .config_profile
                .clone()
                .unwrap_or_else(|| "none".to_owned()),
            requested: name.clone(),
        });
    }
    if let Some(value) = &requested.strategy_profile
        && previous.strategy_profile.as_ref() != Some(value)
    {
        found.push(StartDifference {
            field: "strategy_profile".to_owned(),
            previous: previous
                .strategy_profile
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
            requested: value.clone(),
        });
    }
    found
}

/// Put the previous allocation and strategy profile into `config`: a resumed Instance keeps
/// the settings it ran under, whatever the command line or the files now say.
pub fn apply_previous(config: &mut ResolvedConfig, previous: &Previous) {
    config.allocation.value = previous.allocation;
    if let Some(profile) = &previous.strategy_profile {
        config.set_strategy_profile_named(profile);
    }
}

/// The differences as `Recovery Summary.settings.not_applied` lists them.
pub fn not_applied(differences: &[StartDifference]) -> Vec<SettingNotApplied> {
    differences
        .iter()
        .map(|d| SettingNotApplied {
            field: d.field.clone(),
            requested: d.requested.clone(),
            in_force: d.previous.clone(),
        })
        .collect()
}

/// Whether the start can ask: stdin and stderr are both terminals.
pub fn terminal_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// How a start with differing settings was settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    pub choice: StartChoice,
    pub how_given: HowGiven,
}

fn refusal(differences: &[StartDifference]) -> AppError {
    // One line: an error text shows control characters as escapes, so a line break would print
    // as a literal `\n`.
    let listed = differences
        .iter()
        .map(|d| {
            format!(
                "{}: previous {}, requested {}",
                d.field, d.previous, d.requested
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let what = format!("an earlier Instance can be resumed, but these settings differ: {listed}");
    AppError::invalid(
        what,
        "nothing was started and nothing was changed",
        "pass --on-difference resume-previous to resume with the previous settings (the requested \
         values are not applied), or --on-difference start-fresh (or --fresh) to start a new \
         Instance and simulated account",
    )
}

/// The question of the contract, on `err`; reads lines from `input` until the answer is 1 or 2.
/// End of input is exit 2 with nothing changed.
pub fn prompt<R: BufRead + ?Sized, W: Write + ?Sized>(
    id: &InstanceId,
    label: &str,
    differences: &[StartDifference],
    input: &mut R,
    err: &mut W,
) -> Result<StartChoice, AppError> {
    let _ = writeln!(
        err,
        "An earlier Instance {id}  ({label}) can be resumed, but these settings differ:"
    );
    for d in differences {
        let _ = writeln!(
            err,
            "  {:<17} previous {}    requested {}",
            d.field, d.previous, d.requested
        );
    }
    let _ = writeln!(err, "Choose:");
    let _ = writeln!(
        err,
        "  1) resume with previous settings (requested values are not applied)"
    );
    let _ = writeln!(
        err,
        "  2) start fresh (new Instance and simulated account; the earlier records stay readable)"
    );
    loop {
        let _ = write!(err, "Enter 1 or 2: ");
        let _ = err.flush();
        let mut line = String::new();
        match input.read_line(&mut line) {
            Ok(0) | Err(_) => return Err(refusal(differences)),
            Ok(_) => match line.trim() {
                "1" => return Ok(StartChoice::ResumePrevious),
                "2" => return Ok(StartChoice::StartFresh),
                _ => {
                    let _ = writeln!(err, "Please answer 1 or 2.");
                }
            },
        }
    }
}

/// Settle a start whose explicit values differ: `--on-difference` first, then the prompt when
/// `interactive`, else exit 2 listing the differences and both options.
pub fn settle<R: BufRead + ?Sized, W: Write + ?Sized>(
    id: &InstanceId,
    label: &str,
    differences: &[StartDifference],
    on_difference: Option<OnDifference>,
    interactive: bool,
    input: &mut R,
    err: &mut W,
) -> Result<Settled, AppError> {
    if let Some(given) = on_difference {
        return Ok(Settled {
            choice: given.choice(),
            how_given: HowGiven::Option,
        });
    }
    if !interactive {
        return Err(refusal(differences));
    }
    Ok(Settled {
        choice: prompt(id, label, differences, input, err)?,
        how_given: HowGiven::Prompt,
    })
}

/// Where a start asks its question: whether it can, where it reads the answer, where it asks.
pub struct Terminal {
    pub interactive: bool,
    pub input: Box<dyn BufRead + Send>,
    pub err: Box<dyn Write + Send>,
}

impl Terminal {
    /// The process's own stdin and stderr.
    pub fn process() -> Self {
        Self {
            interactive: terminal_interactive(),
            input: Box::new(std::io::BufReader::new(std::io::stdin())),
            err: Box::new(std::io::stderr()),
        }
    }
}

/// What a start does with the Instance it matched (contracts/cli.md decision table): resume it
/// under the settings it ran under, asking first when an explicitly passed value differs; or
/// replace it.
pub fn decider<'a>(
    paths: &'a crate::paths::Paths,
    config: &'a ResolvedConfig,
    args: &'a crate::cli::StartArgs,
    mut terminal: Terminal,
) -> impl FnMut(&Record) -> Result<Plan, AppError> + Send + 'a {
    let quote = config.pair.value.quote().to_owned();
    let requested = Requested::of(
        config,
        args.allocation.is_some(),
        args.profile.as_deref(),
        args.strategy_profile.is_some(),
    );
    let label = format!(
        "{} {} {}",
        config.pair.value, config.interval.value, config.mode.value
    );
    move |record| {
        let previous = Previous::of(record);
        let found = differences(&previous, &requested, &quote);
        // The settings the Instance resumes under: what it ran under, over the account's files.
        let mut resumed = if found.is_empty() {
            config.clone()
        } else {
            let mut plain = args.clone();
            plain.allocation = None;
            plain.profile = None;
            plain.strategy_profile = None;
            plain.resolve(paths)?
        };
        apply_previous(&mut resumed, &previous);
        if found.is_empty() {
            return Ok(Plan::Resume {
                config: Box::new(resumed),
                not_applied: Vec::new(),
                choice: None,
            });
        }
        let settled = settle(
            &record.id,
            &label,
            &found,
            args.on_difference,
            terminal.interactive,
            &mut terminal.input,
            &mut terminal.err,
        )?;
        let action = start_choice_action(&settled, &found, &previous, &requested, &quote);
        match settled.choice {
            StartChoice::ResumePrevious => Ok(Plan::Resume {
                config: Box::new(resumed),
                not_applied: not_applied(&found),
                choice: Some(action),
            }),
            StartChoice::StartFresh => {
                check_fresh_allowed(config.mode.value)?;
                Ok(Plan::Fresh {
                    choice: Some(action),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{IdGenerator, SequenceIdGenerator};

    fn alloc(text: &str) -> Allocation {
        text.parse().unwrap()
    }

    fn previous() -> Previous {
        Previous {
            allocation: alloc("1000"),
            config_profile: None,
            strategy_profile: Some("trend_following".to_owned()),
        }
    }

    fn diffs() -> Vec<StartDifference> {
        differences(
            &previous(),
            &Requested {
                allocation: Some(alloc("500")),
                ..Requested::default()
            },
            "USDT",
        )
    }

    #[test]
    fn a_stored_profile_id_names_its_profile() {
        assert_eq!(strategy_name("breakout@1"), "breakout");
        assert_eq!(strategy_name("breakout"), "breakout");
    }

    #[test]
    fn an_omitted_value_is_no_difference() {
        assert!(differences(&previous(), &Requested::default(), "USDT").is_empty());
    }

    #[test]
    fn an_explicit_equal_value_is_no_difference() {
        let requested = Requested {
            allocation: Some(alloc("1000.00")),
            strategy_profile: Some("trend_following".to_owned()),
            ..Requested::default()
        };
        assert!(differences(&previous(), &requested, "USDT").is_empty());
    }

    #[test]
    fn each_explicit_difference_is_listed_with_both_values() {
        let requested = Requested {
            allocation: Some(alloc("500")),
            config_profile: Some("cautious".to_owned()),
            strategy_profile: Some("breakout".to_owned()),
        };
        let found = differences(&previous(), &requested, "USDT");
        let fields: Vec<&str> = found.iter().map(|d| d.field.as_str()).collect();
        assert_eq!(fields, ["allocation", "config_profile", "strategy_profile"]);
        assert_eq!(found[0].previous, "1000 USDT");
        assert_eq!(found[0].requested, "500 USDT");
        assert_eq!(found[2].previous, "trend_following");
        assert_eq!(found[2].requested, "breakout");
    }

    #[test]
    fn the_prompt_asks_again_until_one_or_two() {
        let id = SequenceIdGenerator::new().next_id();
        let mut err = Vec::new();
        let answer = prompt(
            &id,
            "BTC/USDT 1h paper",
            &diffs(),
            &mut "maybe\n\n2\n".as_bytes(),
            &mut err,
        )
        .unwrap();
        assert_eq!(answer, StartChoice::StartFresh);
        let text = String::from_utf8(err).unwrap();
        assert!(
            text.contains("previous 1000 USDT    requested 500 USDT"),
            "{text}"
        );
        assert!(text.contains("1) resume with previous settings"), "{text}");
        assert_eq!(text.matches("Please answer 1 or 2.").count(), 2, "{text}");
    }

    #[test]
    fn end_of_input_is_exit_two() {
        let id = SequenceIdGenerator::new().next_id();
        let error = prompt(&id, "x", &diffs(), &mut "".as_bytes(), &mut Vec::new()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
    }

    #[test]
    fn without_a_terminal_or_an_option_the_start_is_refused_naming_both_options() {
        let id = SequenceIdGenerator::new().next_id();
        let error = settle(
            &id,
            "x",
            &diffs(),
            None,
            false,
            &mut "1\n".as_bytes(),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), 2);
        let text = error.render();
        assert!(
            text.contains("resume-previous") && text.contains("start-fresh"),
            "{text}"
        );
        assert!(text.contains("allocation") && text.contains("1000") && text.contains("500"));
    }

    #[test]
    fn the_option_decides_without_reading_input() {
        let id = SequenceIdGenerator::new().next_id();
        let settled = settle(
            &id,
            "x",
            &diffs(),
            Some(OnDifference::ResumePrevious),
            false,
            &mut "".as_bytes(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(settled.choice, StartChoice::ResumePrevious);
        assert_eq!(settled.how_given, HowGiven::Option);
    }

    #[test]
    fn the_previous_settings_replace_the_resolved_ones() {
        let mut config = ResolvedConfig::with_defaults(
            "BTC/USDT".parse().unwrap(),
            crate::domain::interval::Interval::H1,
        );
        config.allocation.value = alloc("500");
        apply_previous(&mut config, &previous());
        assert_eq!(config.allocation.value, alloc("1000"));
    }
}
