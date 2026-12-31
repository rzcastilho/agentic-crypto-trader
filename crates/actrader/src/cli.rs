//! Command-line definitions (contracts/cli.md). Values are plain strings so the domain parsers
//! produce the contract error messages. No option accepts a credential (FR-010).

use clap::{Args, Parser, Subcommand};

use crate::config::resolve::{
    Layer, NOT_STARTED, RawSettings, consistency_errors, load_layers, parse_or_collect,
    process_environment_layers, resolve, value_errors,
};
use crate::config::{DashboardPort, ResolvedConfig, Source};
use crate::control::request::KillChoice;
use crate::domain::interval::Interval;
use crate::domain::pair::Pair;
use crate::error::{AppError, ValueError};
use crate::ids::InstanceId;
use crate::paths::Paths;

#[derive(Debug, Parser)]
#[command(
    name = "actrader",
    version,
    about = "Agentic crypto trader (paper mode only)"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

// `start` carries every setting as an option; the value is parsed once and never copied around.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start a paper Instance in the foreground and serve its dashboard
    Start(StartArgs),
    /// List every Instance with its state and dashboard address
    List(ListArgs),
    /// Show one Instance: state, times, and every setting with its source
    Status(StatusArgs),
    /// Stop a running Instance; stopping one that has ended is not an error
    Stop(StopArgs),
    /// Kill a running Instance: no new entries, keeping or selling the position
    Kill(KillArgs),
    /// Resume a Killed or drawdown-halted Instance, with the Operator's acknowledgement
    Resume(ResumeArgs),
    /// Re-run reconciliation on a running Instance; a consistent result clears an unsure halt
    Reconcile(ReconcileArgs),
    /// Show an Instance's limits, risk state, halts and what the guardrails do not cover
    Risk(RiskArgs),
    /// Check an Instance's audit trail and report the first sign of tampering
    Verify(VerifyArgs),
    /// List an Instance's simulated positions with their orders and fills
    Trades(TradesArgs),
    /// Reopen a stopped Instance's dashboard from its stored records, read-only
    Dashboard(DashboardArgs),
    /// List, show or delete Configuration Profiles
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Read the Decision Records of an Instance
    Record {
        #[command(subcommand)]
        command: RecordCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// List the profiles in the account's profiles directory
    List(ProfileListArgs),
    /// Show the settings a profile holds and whether it is valid
    Show(ProfileShowArgs),
    /// Delete a profile
    Delete(ProfileDeleteArgs),
}

#[derive(Debug, Args)]
pub struct ProfileListArgs {
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ProfileShowArgs {
    /// Profile name, as shown by `actrader profile list`
    pub name: String,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ProfileDeleteArgs {
    /// Profile name, as shown by `actrader profile list`
    pub name: String,
    /// Do not ask for confirmation (required without a terminal)
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum RecordCommand {
    /// Print one Decision Record: the latest, or the one named by --id
    Show(RecordShowArgs),
}

#[derive(Debug, Args)]
pub struct RecordShowArgs {
    /// Instance identifier, as shown by `actrader list`
    pub instance: String,
    /// Decision Record identifier (default: the latest decision)
    #[arg(long = "id")]
    pub record_id: Option<String>,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct DashboardArgs {
    /// Instance identifier, as shown by `actrader list`
    pub instance_id: String,
    /// Dashboard port, 1024-65535 (default: OS-assigned)
    #[arg(long, allow_hyphen_values = true)]
    pub port: Option<String>,
}

impl DashboardArgs {
    /// The Instance and the port, validated before anything is read or bound (exit 2).
    pub fn validate(&self) -> Result<(InstanceId, Option<DashboardPort>), AppError> {
        let id = parse_id(&self.instance_id)?;
        let port = self
            .port
            .as_deref()
            .map(|text| {
                text.parse::<DashboardPort>().map_err(|e: ValueError| {
                    AppError::invalid(e.problem, "nothing was started", e.fix)
                })
            })
            .transpose()?;
        Ok((id, port))
    }
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Print one JSON document instead of a table
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Instance identifier, as shown by `actrader list`
    pub id: String,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct TradesArgs {
    /// Instance identifier, as shown by `actrader list`
    pub instance: String,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct RiskArgs {
    /// Instance identifier, as shown by `actrader list`
    pub id: String,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Instance identifier, as shown by `actrader list`
    pub id: String,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct KillArgs {
    /// Instance identifier, as shown by `actrader list`
    pub id: String,
    /// Keep any open position, with its stop and target in place
    #[arg(long)]
    pub keep_positions: bool,
    /// Sell any open position at market and cancel its stop and target
    #[arg(long)]
    pub flatten: bool,
    /// Do not ask for confirmation (required without a terminal)
    #[arg(long)]
    pub yes: bool,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

impl KillArgs {
    /// The position choice: exactly one of the two flags, else a usage error (exit 2).
    pub fn choice(&self) -> Result<KillChoice, AppError> {
        match (self.keep_positions, self.flatten) {
            (true, false) => Ok(KillChoice::KeepPositions),
            (false, true) => Ok(KillChoice::Flatten),
            _ => Err(AppError::invalid(
                "exactly one of --keep-positions or --flatten is required",
                "nothing was changed",
                "add --keep-positions to leave the position open, or --flatten to sell it",
            )),
        }
    }
}

#[derive(Debug, Args)]
pub struct ResumeArgs {
    /// Instance identifier, as shown by `actrader list`
    pub id: String,
    /// Confirm that the halt or kill has been read and understood (required)
    #[arg(long)]
    pub acknowledge: bool,
    /// Start tracking the drawdown peak from the current equity
    #[arg(long)]
    pub reset_peak: bool,
    /// Keep the old peak; the halt trips again if equity falls below today's level
    #[arg(long)]
    pub keep_peak: bool,
    /// Do not ask for confirmation (required without a terminal)
    #[arg(long)]
    pub yes: bool,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ReconcileArgs {
    /// Instance identifier, as shown by `actrader list`
    pub id: String,
    /// Print one JSON document instead of text
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct StopArgs {
    /// Instance identifier, as shown by `actrader list`
    pub id: String,
}

/// Parse an Instance identifier given on the command line (malformed → exit 2).
pub fn parse_id(text: &str) -> Result<InstanceId, AppError> {
    text.parse()
        .map_err(|e: ValueError| AppError::invalid(e.problem, "nothing was changed", e.fix))
}

#[derive(Debug, Clone, Args)]
pub struct StartArgs {
    /// Trading pair as BASE/QUOTE, e.g. BTC/USDT
    pub pair: String,
    /// Candle interval: 5m, 15m, 30m, 1h, 4h, 1d
    pub interval: String,
    /// Mode (only paper is available in this version)
    #[arg(long)]
    pub mode: Option<String>,
    /// Exchange (binance)
    #[arg(long)]
    pub exchange: Option<String>,
    /// Allocation in quote-asset units, e.g. 1000
    #[arg(long, allow_hyphen_values = true)]
    pub allocation: Option<String>,
    /// Dashboard port, 1024-65535 (default: OS-assigned)
    #[arg(long, allow_hyphen_values = true)]
    pub port: Option<String>,
    /// Risk limit override as KEY=VALUE; repeatable
    #[arg(long, value_name = "KEY=VALUE")]
    pub limit: Vec<String>,
    /// Simulated slippage as a percentage, 0% to below 5% (default 0.1%)
    #[arg(long, value_name = "PCT", allow_hyphen_values = true)]
    pub slippage: Option<String>,
    /// Bid move that triggers an event cycle, 1% to 10% (default 3%)
    #[arg(long, value_name = "PCT", allow_hyphen_values = true)]
    pub event_move: Option<String>,
    /// Strategy profile: trend_following, mean_reversion, breakout or discretionary (default
    /// trend_following)
    #[arg(long, value_name = "NAME")]
    pub strategy_profile: Option<String>,
    /// Model tier of an agent role as ROLE=TIER (market_analyst, news_analyst, strategist or
    /// risk_manager; standard or advanced); repeatable
    #[arg(long, value_name = "ROLE=TIER")]
    pub tier: Vec<String>,
    /// Daily AI spend cap in quote-asset units: above 0, at most 2 decimal places, not above the
    /// allocation, e.g. 3.60 (default: proposed from the interval)
    #[arg(long, value_name = "DECIMAL", allow_hyphen_values = true)]
    pub ai_daily_cap: Option<String>,
    /// Name of a profile in the account's `profiles` directory, layered over `config.toml`
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,
    /// Start a new Instance and simulated account even if an earlier one of the same pair,
    /// interval and mode could be resumed (paper mode only); the earlier records stay readable
    #[arg(long)]
    pub fresh: bool,
    /// What to do when --allocation, --profile or --strategy-profile differ from the earlier
    /// Instance's settings: resume-previous (the requested values are not applied) or start-fresh
    #[arg(long, value_enum, value_name = "VALUE")]
    pub on_difference: Option<crate::recovery::choice::OnDifference>,
}

/// Map a clap parse failure to the three-part error shape (exit 2). Only option names and fixed
/// text are shown: a mistyped option may carry a credential as its value or as the next word, so
/// no argument value is echoed (FR-010).
pub fn usage_error(err: &clap::Error) -> AppError {
    use clap::error::{ContextKind, ContextValue, ErrorKind};

    let offending = match err.get(ContextKind::InvalidArg) {
        Some(ContextValue::String(arg)) => Some(arg.as_str()),
        _ => None,
    };
    let what = match (err.kind(), offending) {
        (ErrorKind::UnknownArgument, Some(arg)) if arg.starts_with('-') => {
            let name = arg.split_once('=').map_or(arg, |(name, _)| name);
            format!("unknown option \"{name}\"")
        }
        (ErrorKind::UnknownArgument, _) => "unexpected extra argument".to_owned(),
        (ErrorKind::InvalidSubcommand, _) => "unknown command".to_owned(),
        (ErrorKind::MissingRequiredArgument, _) => match err.get(ContextKind::InvalidArg) {
            Some(ContextValue::Strings(names)) => {
                format!("missing required argument {}", names.join(" "))
            }
            _ => "missing required argument".to_owned(),
        },
        (ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand, _) => "no command given".to_owned(),
        _ => {
            let text = err.to_string();
            let first = text.lines().next().unwrap_or_default();
            first.strip_prefix("error: ").unwrap_or(first).to_owned()
        }
    };
    AppError::invalid(
        what,
        NOT_STARTED,
        "run `actrader --help` or `actrader start --help` to see the accepted arguments",
    )
}

impl StartArgs {
    /// Defaults, then `config.toml`, then the profile, then the command line, validated as a
    /// whole: every problem found is reported, and nothing is created before they are all clear.
    pub fn resolve(&self, paths: &Paths) -> Result<ResolvedConfig, AppError> {
        let (mut layers, mut errors) = load_layers(paths, self.profile.as_deref());
        // The environment sits above the files and below the command line.
        let (env_layers, env_errors) = process_environment_layers();
        layers.extend(env_layers);
        errors.extend(env_errors);
        self.resolve_over(layers, errors)
    }

    /// The command line alone on top of the built-in defaults, with no files consulted.
    pub fn resolve_command_line(&self) -> Result<ResolvedConfig, AppError> {
        self.resolve_over(Vec::new(), Vec::new())
    }

    fn resolve_over(
        &self,
        mut layers: Vec<Layer>,
        mut errors: Vec<AppError>,
    ) -> Result<ResolvedConfig, AppError> {
        let source = Source::CommandLine;
        let pair = parse_or_collect::<Pair>("pair", &self.pair, &source, &mut errors);
        let interval =
            parse_or_collect::<Interval>("interval", &self.interval, &source, &mut errors);
        let raw = RawSettings {
            mode: self.mode.clone(),
            exchange: self.exchange.clone(),
            allocation: self.allocation.clone(),
            port: self.port.clone(),
            limits: self.limit.clone(),
            slippage: self.slippage.clone(),
            event_move: self.event_move.clone(),
            strategy_profile: self.strategy_profile.clone(),
            tiers: self.tier.clone(),
            ai_daily_cap: self.ai_daily_cap.clone(),
        };
        let (layer, layer_errors) = raw.parse(&source);
        errors.extend(layer_errors);
        // Positionals that failed to parse are stood in for, so the remaining values are still
        // checked and every problem is reported together; the interval rule needs a real one.
        let consistent = interval.is_some();
        layers.push(Layer::new(source, layer));
        let config = resolve(
            pair.unwrap_or_else(|| "BTC/USDT".parse().expect("placeholder pair")),
            interval.unwrap_or(Interval::H1),
            &layers,
        );
        errors.extend(value_errors(&config));
        if consistent {
            errors.extend(consistency_errors(&config));
        }
        AppError::combine(errors).map(|()| config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(pair: &str, interval: &str) -> StartArgs {
        StartArgs {
            pair: pair.to_owned(),
            interval: interval.to_owned(),
            mode: None,
            exchange: None,
            allocation: None,
            port: None,
            limit: Vec::new(),
            slippage: None,
            event_move: None,
            strategy_profile: None,
            tier: Vec::new(),
            ai_daily_cap: None,
            profile: None,
            fresh: false,
            on_difference: None,
        }
    }

    #[test]
    fn positionals_only_gives_defaults() {
        let c = args("BTC/USDT", "1h").resolve_command_line().unwrap();
        assert_eq!(c.pair.value.to_string(), "BTC/USDT");
        assert_eq!(c.allocation.source, Source::Default);
    }

    #[test]
    fn options_are_stamped_as_command_line() {
        let mut a = args("ETH/USDT", "15m");
        a.allocation = Some("250.5".into());
        a.port = Some("5050".into());
        a.mode = Some("paper".into());
        let c = a.resolve_command_line().unwrap();
        assert_eq!(c.allocation.source, Source::CommandLine);
        assert_eq!(c.port.unwrap().value.get(), 5050);
        assert_eq!(c.mode.source, Source::CommandLine);
    }

    #[test]
    fn bad_values_exit_2_and_name_the_setting() {
        let err = args("BTC/USDT", "2m").resolve_command_line().unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.render()
                .contains("setting: interval (from command line)")
        );
        let mut a = args("BTC/USDT", "1h");
        a.mode = Some("live".into());
        assert_eq!(a.resolve_command_line().unwrap_err().exit_code(), 2);
    }

    #[test]
    fn several_bad_values_are_all_reported() {
        let mut a = args(&["BTC", "USDT"].concat(), "2m");
        a.mode = Some("live".into());
        a.allocation = Some("0".into());
        a.port = Some("80".into());
        a.limit = vec!["risk_per_trade=3%".into(), "bogus=1".into()];
        let err = a.resolve_command_line().unwrap_err();
        assert_eq!(err.exit_code(), 2);
        let text = err.render();
        for setting in ["pair", "interval", "allocation", "port", "risk per trade"] {
            assert!(
                text.contains(&format!("setting: {setting} (from command line)")),
                "{text}"
            );
        }
        assert!(text.contains("bogus"), "{text}");
        assert!(text.contains("only paper mode"), "{text}");
    }

    #[test]
    fn limit_options_are_stamped_as_command_line() {
        let mut a = args("BTC/USDT", "1h");
        a.limit = vec!["risk_per_trade=0.5%".into(), "entries_per_day=6".into()];
        let c = a.resolve_command_line().unwrap();
        let risk = c.limit(crate::config::limits::LimitKey::RiskPerTrade);
        assert_eq!(risk.value.to_string(), "0.5");
        assert_eq!(risk.source, Source::CommandLine);
    }

    #[test]
    fn approval_expiry_longer_than_interval_is_refused() {
        let mut a = args("BTC/USDT", "15m");
        a.limit = vec!["approval_expiry=20m".into()];
        let text = a.resolve_command_line().unwrap_err().render();
        assert!(
            text.contains("setting: approval expiry (from command line)"),
            "{text}"
        );
        assert!(
            text.contains("setting: interval (from command line)"),
            "{text}"
        );
    }

    fn usage(argv: &[&str]) -> AppError {
        let err = Cli::try_parse_from(argv).unwrap_err();
        usage_error(&err)
    }

    #[test]
    fn usage_errors_use_the_three_part_shape_and_exit_2() {
        let err = usage(&["actrader", "start", "BTC/USDT"]);
        assert_eq!(err.exit_code(), 2);
        let text = err.render();
        assert!(text.starts_with("error: "), "{text}");
        assert!(
            text.contains("\n  done: no Instance was started\n"),
            "{text}"
        );
        assert!(text.contains("\n  fix: "), "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
    }

    #[test]
    fn unknown_option_is_named_without_its_value() {
        let base = ["actrader", "start", "BTC/USDT", "1h"];
        for extra in [
            &["--api-key=sk-secret-123"][..],
            &["--api-key", "sk-secret-123"][..],
        ] {
            let argv: Vec<&str> = base.iter().chain(extra).copied().collect();
            let text = usage(&argv).render();
            assert!(text.contains("--api-key"), "{text}");
            assert!(!text.contains("sk-secret-123"), "{text}");
        }
    }

    #[test]
    fn extra_positional_is_not_echoed() {
        let text = usage(&["actrader", "start", "BTC/USDT", "1h", "sk-secret-123"]).render();
        assert!(!text.contains("sk-secret-123"), "{text}");
        assert_eq!(usage(&["actrader", "bogus"]).exit_code(), 2);
    }

    #[test]
    fn bad_values_never_echo_a_control_sequence() {
        let a = args("BTC/USDT", "\u{1b}[31m2m");
        assert!(
            !a.resolve_command_line()
                .unwrap_err()
                .render()
                .contains('\u{1b}')
        );
    }

    #[test]
    fn the_daily_cap_option_is_stamped_as_command_line() {
        let mut a = args("BTC/USDT", "1h");
        a.ai_daily_cap = Some("3.60".into());
        let c = a.resolve_command_line().unwrap();
        let cap = c.ai.daily_spend_cap.unwrap();
        assert_eq!(cap.value.to_string(), "3.60");
        assert_eq!(cap.source, Source::CommandLine);
        assert_eq!(cap.source.label(), "command line");
        let none = args("BTC/USDT", "1h").resolve_command_line().unwrap();
        assert_eq!(none.ai.daily_spend_cap, None);
    }

    #[test]
    fn the_daily_cap_option_parses_a_negative_value_so_it_can_be_refused_by_name() {
        let cli = Cli::try_parse_from([
            "actrader",
            "start",
            "BTC/USDT",
            "1h",
            "--ai-daily-cap",
            "-1",
        ])
        .unwrap();
        let Command::Start(start) = cli.command else {
            panic!("expected start")
        };
        assert_eq!(start.ai_daily_cap.as_deref(), Some("-1"));
        let text = start.resolve_command_line().unwrap_err().render();
        assert!(
            text.contains("setting: --ai-daily-cap (from command line)"),
            "{text}"
        );
    }

    #[test]
    fn bad_daily_caps_are_refused_with_the_option_and_the_accepted_form() {
        for (value, why) in [
            ("0", "not above zero"),
            ("-1", "not above zero"),
            ("1.234", "more than 2 decimal places"),
            ("three", "not a decimal number"),
            ("1000.01", "above the allocation 1000"),
        ] {
            let mut a = args("BTC/USDT", "1h");
            a.ai_daily_cap = Some(value.into());
            let err = a.resolve_command_line().unwrap_err();
            assert_eq!(err.exit_code(), 2, "{value}");
            let text = err.render();
            assert!(text.contains("--ai-daily-cap"), "{text}");
            assert!(text.contains(why), "{value}: {text}");
            assert!(
                text.contains("positive amount with at most 2 decimal places"),
                "{text}"
            );
            assert!(text.contains("done: no Instance was started"), "{text}");
        }
    }

    #[test]
    fn a_cap_equal_to_the_command_line_allocation_is_accepted() {
        let mut a = args("BTC/USDT", "1h");
        a.allocation = Some("50".into());
        a.ai_daily_cap = Some("50".into());
        assert!(a.resolve_command_line().is_ok());
        a.ai_daily_cap = Some("50.01".into());
        assert!(a.resolve_command_line().is_err());
    }

    #[test]
    fn the_thresholds_have_no_option() {
        for option in ["--ai-spend-warning-pct", "--ai-spend-halt-pct"] {
            let text = usage(&["actrader", "start", "BTC/USDT", "1h", option, "3"]).render();
            assert!(text.contains(option), "{text}");
        }
    }

    #[test]
    fn clap_has_no_credential_option() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let start = cmd.find_subcommand("start").unwrap();
        for arg in start.get_arguments() {
            let id = arg.get_id().as_str();
            for banned in ["key", "secret", "token", "password", "credential"] {
                assert!(!id.contains(banned), "{id}");
            }
        }
    }
}
