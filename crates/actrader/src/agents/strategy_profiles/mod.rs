//! Strategy profiles: the Strategist's selectable styles (feature 011, data-model.md §2–§3).
//!
//! Only the vocabulary and identity live here; the style text each profile gives the Strategist
//! is compile-time content and is never Operator-editable (FR-023).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

/// The four shipped profiles. `TrendFollowing` is the default.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum StrategyProfile {
    #[default]
    TrendFollowing,
    MeanReversion,
    Breakout,
    Discretionary,
}

impl StrategyProfile {
    pub const ALL: [StrategyProfile; 4] = [
        Self::TrendFollowing,
        Self::MeanReversion,
        Self::Breakout,
        Self::Discretionary,
    ];

    /// The file / form key.
    pub fn name(self) -> &'static str {
        match self {
            Self::TrendFollowing => "trend_following",
            Self::MeanReversion => "mean_reversion",
            Self::Breakout => "breakout",
            Self::Discretionary => "discretionary",
        }
    }

    /// Content version; every profile ships at 1.
    pub fn version(self) -> u32 {
        1
    }

    /// `name@version`, e.g. `breakout@1`.
    pub fn id(self) -> String {
        format!("{}@{}", self.name(), self.version())
    }

    /// The shipped content of this profile: label, summary, parameters and the style text.
    pub fn content(self) -> &'static StrategyProfileContent {
        &CONTENT[Self::ALL
            .iter()
            .position(|p| *p == self)
            .expect("every profile is in ALL")]
    }

    /// The names of the four profiles, for a refusal that lists them.
    pub fn names() -> Vec<&'static str> {
        Self::ALL.iter().map(|p| p.name()).collect()
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    /// One of the four shipped profile names; anything else is a problem naming the four
    /// (US4-AS8).
    pub fn parse_named(text: &str) -> Result<Self, crate::error::ValueError> {
        Self::parse(text).ok_or_else(|| {
            crate::error::ValueError::new(
                format!("strategy profile \"{text}\" is not one of the shipped profiles"),
                format!("use one of {}", Self::names().join(", ")),
            )
        })
    }

    /// Inverse of [`StrategyProfile::id`]: the profile of a shipped `name@version`.
    pub fn parse_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }
}

impl fmt::Display for StrategyProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// What one profile ships with (data-model.md §2): compile-time content, never Operator-editable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrategyProfileContent {
    pub profile: StrategyProfile,
    /// The file / form key.
    pub name: &'static str,
    pub label: &'static str,
    pub version: u32,
    /// One plain-language line for the page.
    pub summary: &'static str,
    /// The style text given to the Strategist as its `strategy_profile` prior part.
    pub description: &'static str,
    /// Read-only parameters shown on the page, sorted by name.
    pub parameters: Vec<(String, String)>,
}

/// The TOML front-matter of a profile file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrontMatter {
    name: String,
    version: u32,
    #[serde(default)]
    parameters: BTreeMap<String, String>,
}

const SOURCES: [(StrategyProfile, &str, &str, &str); 4] = [
    (
        StrategyProfile::TrendFollowing,
        "Trend following",
        "Trade with an established trend; never against it.",
        include_str!("trend_following.md"),
    ),
    (
        StrategyProfile::MeanReversion,
        "Mean reversion",
        "Buy a stretch away from the mean when it shows exhaustion.",
        include_str!("mean_reversion.md"),
    ),
    (
        StrategyProfile::Breakout,
        "Breakout",
        "Buy a close beyond a well-tested range boundary on rising volume.",
        include_str!("breakout.md"),
    ),
    (
        StrategyProfile::Discretionary,
        "Discretionary",
        "The Strategist picks one of the three styles each cycle and states it.",
        include_str!("discretionary.md"),
    ),
];

static CONTENT: LazyLock<Vec<StrategyProfileContent>> = LazyLock::new(|| {
    SOURCES
        .iter()
        .map(|(profile, label, summary, file)| {
            let (front, body) = split_front_matter(file)
                .unwrap_or_else(|| panic!("{} has no front-matter", profile.name()));
            let front: FrontMatter = toml::from_str(front)
                .unwrap_or_else(|e| panic!("{} front-matter: {e}", profile.name()));
            assert_eq!(front.name, profile.name(), "front-matter names its profile");
            StrategyProfileContent {
                profile: *profile,
                name: profile.name(),
                label,
                version: front.version,
                summary,
                description: body,
                parameters: front.parameters.into_iter().collect(),
            }
        })
        .collect()
});

/// `+++` TOML `+++` and the text after it.
fn split_front_matter(file: &'static str) -> Option<(&'static str, &'static str)> {
    let rest = file.strip_prefix("+++\n")?;
    let (front, body) = rest.split_once("\n+++\n")?;
    Some((front, body.trim()))
}

/// A style the discretionary profile may choose for a cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    TrendFollowing,
    MeanReversion,
    Breakout,
}

impl Style {
    pub fn name(self) -> &'static str {
        match self {
            Self::TrendFollowing => "trend_following",
            Self::MeanReversion => "mean_reversion",
            Self::Breakout => "breakout",
        }
    }
}

/// The profile a cycle ran under, carried on Decision Records and execution entries (FR-026).
///
/// Invariant: `chosen_style` is present only for `Discretionary`. A discretionary cycle that
/// ended before the Strategist answered carries no style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawChoice")]
pub struct StrategyChoice {
    profile: StrategyProfile,
    version: u32,
    chosen_style: Option<Style>,
}

#[derive(Deserialize)]
struct RawChoice {
    profile: StrategyProfile,
    version: u32,
    chosen_style: Option<Style>,
}

/// A style was attached to a profile that does not choose one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("only the discretionary profile chooses a style")]
pub struct StyleNotAllowed;

impl TryFrom<RawChoice> for StrategyChoice {
    type Error = StyleNotAllowed;

    fn try_from(raw: RawChoice) -> Result<Self, Self::Error> {
        if raw.chosen_style.is_some() && raw.profile != StrategyProfile::Discretionary {
            return Err(StyleNotAllowed);
        }
        Ok(Self {
            profile: raw.profile,
            version: raw.version,
            chosen_style: raw.chosen_style,
        })
    }
}

impl StrategyChoice {
    pub fn new(
        profile: StrategyProfile,
        chosen_style: Option<Style>,
    ) -> Result<Self, StyleNotAllowed> {
        RawChoice {
            profile,
            version: profile.version(),
            chosen_style,
        }
        .try_into()
    }

    pub fn profile(&self) -> StrategyProfile {
        self.profile
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn chosen_style(&self) -> Option<Style> {
        self.chosen_style
    }
}

impl Default for StrategyChoice {
    /// `trend_following@1`, no style: what a v1–v7 record reads as.
    fn default() -> Self {
        Self {
            profile: StrategyProfile::TrendFollowing,
            version: 1,
            chosen_style: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_profile_is_trend_following_and_ids_carry_version_one() {
        assert_eq!(StrategyProfile::default(), StrategyProfile::TrendFollowing);
        let ids: Vec<_> = StrategyProfile::ALL.iter().map(|p| p.id()).collect();
        assert_eq!(
            ids,
            [
                "trend_following@1",
                "mean_reversion@1",
                "breakout@1",
                "discretionary@1"
            ]
        );
        for p in StrategyProfile::ALL {
            assert_eq!(StrategyProfile::parse(p.name()), Some(p));
            assert_eq!(StrategyProfile::parse_id(&p.id()), Some(p));
        }
        assert_eq!(StrategyProfile::parse("momentum"), None);
        assert_eq!(StrategyProfile::parse_id("breakout@2"), None);
    }

    #[test]
    fn the_four_embedded_files_parse_and_agree_with_the_enum() {
        for p in StrategyProfile::ALL {
            let content = p.content();
            assert_eq!(content.profile, p);
            assert_eq!(content.name, p.name());
            assert_eq!(content.version, p.version());
            assert!(!content.label.is_empty() && !content.summary.is_empty());
            assert!(!content.parameters.is_empty());
            assert!(content.description.contains(&p.id()));
            assert!(!content.description.contains("+++"));
        }
        assert!(
            StrategyProfile::Discretionary
                .content()
                .description
                .contains("chosen_style")
        );
        assert_eq!(
            StrategyProfile::names(),
            [
                "trend_following",
                "mean_reversion",
                "breakout",
                "discretionary"
            ]
        );
    }

    #[test]
    fn only_discretionary_may_carry_a_style() {
        assert!(StrategyChoice::new(StrategyProfile::Discretionary, Some(Style::Breakout)).is_ok());
        assert!(StrategyChoice::new(StrategyProfile::Discretionary, None).is_ok());
        assert_eq!(
            StrategyChoice::new(StrategyProfile::Breakout, Some(Style::Breakout)),
            Err(StyleNotAllowed)
        );
        let bad = r#"{"profile":"breakout","version":1,"chosen_style":"breakout"}"#;
        assert!(serde_json::from_str::<StrategyChoice>(bad).is_err());
    }

    #[test]
    fn a_choice_round_trips_and_the_default_reads_as_trend_following_one() {
        let choice =
            StrategyChoice::new(StrategyProfile::Discretionary, Some(Style::MeanReversion))
                .unwrap();
        let json = serde_json::to_string(&choice).unwrap();
        assert_eq!(
            json,
            r#"{"profile":"discretionary","version":1,"chosen_style":"mean_reversion"}"#
        );
        assert_eq!(
            serde_json::from_str::<StrategyChoice>(&json).unwrap(),
            choice
        );
        let d = StrategyChoice::default();
        assert_eq!(
            (d.profile(), d.version(), d.chosen_style()),
            (StrategyProfile::TrendFollowing, 1, None)
        );
    }
}
