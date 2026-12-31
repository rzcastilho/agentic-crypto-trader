//! The `ai.*` settings (feature 004, data-model.md §11): which model provider and models the
//! agents use, which tier each role gets, and what a tier costs.
//!
//! They sit in the same layered configuration as every other setting (`default ← account ←
//! profile`), and `status` shows each with its source. None is a risk limit: they are not
//! [`LimitKey`](super::limits::LimitKey)s, and no agent can change them.

use std::collections::BTreeMap;
use std::path::Path;

use rust_decimal::Decimal;
use toml::{Table, Value};

use super::file::unknown_key;
use super::resolve::refuse;
use super::{SettingView, Source, Sourced};
use crate::agents::roles::{AgentRole, ModelTier};
use crate::error::{AppError, ValueError};

/// The Anthropic API, the default.
pub const PROVIDER_ANTHROPIC: &str = "anthropic";
/// The installed Claude Code program, under the Operator's own subscription login (feature 008).
pub const PROVIDER_CLAUDE_CODE: &str = "claude_code";

pub const DEFAULT_MODEL_STANDARD: &str = "claude-sonnet-5-5";
pub const DEFAULT_MODEL_ADVANCED: &str = "claude-opus-5-5";

/// Longest model identifier accepted.
const MODEL_ID_MAX: usize = 200;

/// Shown for a price nobody configured: the cost is then `unknown`, never `0`.
pub const UNKNOWN: &str = "unknown";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PriceKind {
    InputPerMtok,
    OutputPerMtok,
}

impl PriceKind {
    pub const ALL: [PriceKind; 2] = [Self::InputPerMtok, Self::OutputPerMtok];

    pub fn key(self) -> &'static str {
        match self {
            Self::InputPerMtok => "input_per_mtok",
            Self::OutputPerMtok => "output_per_mtok",
        }
    }
}

/// What one layer sets of the `ai.*` keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiLayer {
    pub provider: Option<String>,
    pub models: BTreeMap<ModelTier, String>,
    pub tiers: BTreeMap<AgentRole, ModelTier>,
    pub prices: BTreeMap<(ModelTier, PriceKind), Decimal>,
}

/// The resolved `ai.*` settings, each with the source that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiConfig {
    pub provider: Sourced<String>,
    pub models: BTreeMap<ModelTier, Sourced<String>>,
    pub tiers: BTreeMap<AgentRole, Sourced<ModelTier>>,
    /// `None` is "unknown": the operator gave no price.
    pub prices: BTreeMap<(ModelTier, PriceKind), Sourced<Option<Decimal>>>,
}

impl Default for AiConfig {
    fn default() -> Self {
        let models = BTreeMap::from([
            (
                ModelTier::Standard,
                Sourced::default_value(DEFAULT_MODEL_STANDARD.to_owned()),
            ),
            (
                ModelTier::Advanced,
                Sourced::default_value(DEFAULT_MODEL_ADVANCED.to_owned()),
            ),
        ]);
        let tiers = AgentRole::ALL
            .into_iter()
            .map(|role| (role, Sourced::default_value(role.default_tier())))
            .collect();
        let prices = ModelTier::ALL
            .into_iter()
            .flat_map(|tier| PriceKind::ALL.into_iter().map(move |kind| (tier, kind)))
            .map(|key| (key, Sourced::default_value(None)))
            .collect();
        Self {
            provider: Sourced::default_value(PROVIDER_ANTHROPIC.to_owned()),
            models,
            tiers,
            prices,
        }
    }
}

impl AiConfig {
    /// Lay `layer`, supplied by `source`, over what is resolved so far.
    pub fn apply(&mut self, layer: &AiLayer, source: &Source) {
        fn stamp<T>(value: T, source: &Source) -> Sourced<T> {
            Sourced::new(value, source.clone())
        }
        if let Some(provider) = &layer.provider {
            self.provider = stamp(provider.clone(), source);
        }
        for (tier, model) in &layer.models {
            self.models.insert(*tier, stamp(model.clone(), source));
        }
        for (role, tier) in &layer.tiers {
            self.tiers.insert(*role, stamp(*tier, source));
        }
        for (key, price) in &layer.prices {
            self.prices.insert(*key, stamp(Some(*price), source));
        }
    }

    pub fn tier_of(&self, role: AgentRole) -> ModelTier {
        self.tiers
            .get(&role)
            .map_or_else(|| role.default_tier(), |t| t.value)
    }

    pub fn model_of(&self, tier: ModelTier) -> &str {
        self.models.get(&tier).map_or("", |m| m.value.as_str())
    }

    pub fn price(&self, tier: ModelTier, kind: PriceKind) -> Option<Decimal> {
        self.prices.get(&(tier, kind)).and_then(|p| p.value)
    }

    /// One row per key for `status` (contracts/cli.md `status`): key, label, value, source.
    pub fn settings(&self) -> Vec<SettingView> {
        let row = |key: String, value: String, source: &Source| SettingView {
            label: key.clone(),
            key,
            value,
            source: source.clone(),
        };
        let mut rows = vec![row(
            "ai.provider".into(),
            self.provider.value.clone(),
            &self.provider.source,
        )];
        for tier in ModelTier::ALL {
            if let Some(m) = self.models.get(&tier) {
                rows.push(row(format!("ai.model.{tier}"), m.value.clone(), &m.source));
            }
        }
        for role in AgentRole::ALL {
            if let Some(t) = self.tiers.get(&role) {
                rows.push(row(
                    format!("ai.tier.{role}"),
                    t.value.to_string(),
                    &t.source,
                ));
            }
        }
        for tier in ModelTier::ALL {
            for kind in PriceKind::ALL {
                if let Some(p) = self.prices.get(&(tier, kind)) {
                    let value = p
                        .value
                        .map_or_else(|| UNKNOWN.to_owned(), |d| d.normalize().to_string());
                    rows.push(row(
                        format!("ai.price.{tier}.{}", kind.key()),
                        value,
                        &p.source,
                    ));
                }
            }
        }
        rows
    }
}

fn type_error(setting: &str, expected: &str) -> ValueError {
    ValueError::new(
        format!("{setting} has the wrong type"),
        format!("write {expected}"),
    )
}

fn text<'a>(setting: &str, value: &'a Value) -> Result<&'a str, ValueError> {
    value
        .as_str()
        .ok_or_else(|| type_error(setting, &format!("{setting} as a quoted string")))
}

fn provider(value: &Value) -> Result<String, ValueError> {
    let name = text("ai.provider", value)?;
    if name == PROVIDER_ANTHROPIC || name == PROVIDER_CLAUDE_CODE {
        Ok(name.to_owned())
    } else {
        Err(ValueError::new(
            format!("ai.provider \"{name}\" is not supported"),
            format!("use \"{PROVIDER_ANTHROPIC}\" or \"{PROVIDER_CLAUDE_CODE}\""),
        ))
    }
}

fn model_id(setting: &str, value: &Value) -> Result<String, ValueError> {
    let id = text(setting, value)?;
    let ok = !id.is_empty() && id.len() <= MODEL_ID_MAX && id.chars().all(|c| c.is_ascii_graphic());
    if ok {
        Ok(id.to_owned())
    } else {
        Err(ValueError::new(
            format!("{setting} \"{id}\" is not a model identifier"),
            "write the provider's model identifier, e.g. \"claude-sonnet-5-5\"",
        ))
    }
}

fn tier(role: AgentRole, setting: &str, value: &Value) -> Result<ModelTier, ValueError> {
    let name = text(setting, value)?;
    ModelTier::parse(name).ok_or_else(|| {
        ValueError::new(
            format!(
                "{setting} \"{name}\" is not a model tier for the {} role",
                role.as_str()
            ),
            format!(
                "use one of {}",
                ModelTier::ALL.map(ModelTier::as_str).join(", ")
            ),
        )
    })
}

/// A price per million units: a quoted decimal or an integer, never negative, never a float.
fn price(setting: &str, value: &Value) -> Result<Decimal, ValueError> {
    let bad = |shown: &str| {
        ValueError::new(
            format!("{setting} \"{shown}\" is not a price"),
            "write a non-negative decimal in quotes, e.g. \"3.00\"",
        )
    };
    let parsed = match value {
        Value::String(s) => {
            let plain = !s.is_empty()
                && s.split_once('.')
                    .map_or(s.as_str(), |(i, _)| i)
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                && s.bytes().filter(|b| *b == b'.').count() <= 1
                && s.bytes().all(|b| b.is_ascii_digit() || b == b'.');
            if !plain {
                return Err(bad(s));
            }
            Decimal::from_str_exact(s).map_err(|_| bad(s))?
        }
        Value::Integer(i) => Decimal::from(*i),
        Value::Float(_) => {
            return Err(ValueError::new(
                format!("{setting} is written as a TOML float"),
                "write decimal values in quotes, e.g. \"3.00\"",
            ));
        }
        _ => return Err(type_error(setting, "a quoted decimal or an integer")),
    };
    if parsed < Decimal::ZERO {
        return Err(bad(&parsed.to_string()));
    }
    Ok(parsed)
}

/// Parse the `[ai]` table of a settings file into `layer`, each problem naming its setting.
pub fn parse_table(
    value: &Value,
    source: &Source,
    path: &Path,
    layer: &mut AiLayer,
    errors: &mut Vec<AppError>,
) {
    let Value::Table(table) = value else {
        errors.push(refuse(
            "ai",
            source,
            ValueError::new(
                "ai must be a table",
                "write an [ai] table with provider, model, tier and price entries",
            ),
        ));
        return;
    };
    let keys = ["provider", "model", "tier", "price"];
    for (key, value) in table {
        match key.as_str() {
            "provider" => collect(errors, "ai.provider", source, provider(value), |v| {
                layer.provider = Some(v);
            }),
            "model" => sub_table(
                "ai.model",
                value,
                source,
                path,
                errors,
                &["standard", "advanced"],
                |name, v, errors| {
                    let tier = ModelTier::parse(name).expect("listed tier");
                    collect(
                        errors,
                        &format!("ai.model.{name}"),
                        source,
                        model_id(&format!("ai.model.{name}"), v),
                        |id| {
                            layer.models.insert(tier, id);
                        },
                    );
                },
            ),
            "tier" => {
                let roles: Vec<&str> = AgentRole::ALL.iter().map(|r| r.as_str()).collect();
                sub_table(
                    "ai.tier",
                    value,
                    source,
                    path,
                    errors,
                    &roles,
                    |name, v, errors| {
                        let role = AgentRole::ALL
                            .into_iter()
                            .find(|r| r.as_str() == name)
                            .expect("listed role");
                        let setting = format!("ai.tier.{name}");
                        collect(errors, &setting, source, tier(role, &setting, v), |t| {
                            layer.tiers.insert(role, t);
                        });
                    },
                );
            }
            "price" => sub_table(
                "ai.price",
                value,
                source,
                path,
                errors,
                &["standard", "advanced"],
                |name, v, errors| {
                    let tier = ModelTier::parse(name).expect("listed tier");
                    let Value::Table(prices) = v else {
                        errors.push(refuse(
                            &format!("ai.price.{name}"),
                            source,
                            ValueError::new(
                                format!("ai.price.{name} must be a table"),
                                "write input_per_mtok and output_per_mtok entries",
                            ),
                        ));
                        return;
                    };
                    for (kind_name, v) in prices {
                        let Some(kind) = PriceKind::ALL.into_iter().find(|k| k.key() == kind_name)
                        else {
                            errors.push(unknown_key(
                                kind_name,
                                source,
                                path,
                                &["input_per_mtok", "output_per_mtok"],
                            ));
                            continue;
                        };
                        let setting = format!("ai.price.{name}.{kind_name}");
                        collect(errors, &setting, source, price(&setting, v), |p| {
                            layer.prices.insert((tier, kind), p);
                        });
                    }
                },
            ),
            other => errors.push(unknown_key(&format!("ai.{other}"), source, path, &keys)),
        }
    }
}

fn collect<T>(
    errors: &mut Vec<AppError>,
    setting: &str,
    source: &Source,
    result: Result<T, ValueError>,
    set: impl FnOnce(T),
) {
    match result {
        Ok(v) => set(v),
        Err(e) => errors.push(refuse(setting, source, e)),
    }
}

/// Walk the entries of a sub-table whose keys must be one of `valid`.
fn sub_table(
    setting: &str,
    value: &Value,
    source: &Source,
    path: &Path,
    errors: &mut Vec<AppError>,
    valid: &[&str],
    mut each: impl FnMut(&str, &Value, &mut Vec<AppError>),
) {
    let Value::Table(table) = value else {
        errors.push(refuse(
            setting,
            source,
            ValueError::new(
                format!("{setting} must be a table"),
                format!("write a [{setting}] table"),
            ),
        ));
        return;
    };
    let table: &Table = table;
    for (name, v) in table {
        if valid.contains(&name.as_str()) {
            each(name, v, errors);
        } else {
            errors.push(unknown_key(
                &format!("{setting}.{name}"),
                source,
                path,
                valid,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_data_model() {
        let ai = AiConfig::default();
        assert_eq!(ai.provider.value, "anthropic");
        assert_eq!(ai.model_of(ModelTier::Standard), "claude-sonnet-5-5");
        assert_eq!(ai.model_of(ModelTier::Advanced), "claude-opus-5-5");
        assert_eq!(ai.tier_of(AgentRole::MarketAnalyst), ModelTier::Standard);
        assert_eq!(ai.tier_of(AgentRole::RiskManager), ModelTier::Advanced);
        assert_eq!(ai.price(ModelTier::Standard, PriceKind::InputPerMtok), None);
        // 1 provider + 2 models + 4 tiers + 4 prices
        assert_eq!(ai.settings().len(), 11);
    }

    #[test]
    fn a_layer_overrides_only_what_it_sets_and_stamps_its_source() {
        let mut ai = AiConfig::default();
        let layer = AiLayer {
            tiers: BTreeMap::from([(AgentRole::Strategist, ModelTier::Standard)]),
            prices: BTreeMap::from([(
                (ModelTier::Advanced, PriceKind::OutputPerMtok),
                "75".parse().unwrap(),
            )]),
            ..AiLayer::default()
        };
        ai.apply(&layer, &Source::CommandLine);
        assert_eq!(ai.tier_of(AgentRole::Strategist), ModelTier::Standard);
        assert_eq!(ai.tiers[&AgentRole::Strategist].source, Source::CommandLine);
        assert_eq!(ai.tiers[&AgentRole::RiskManager].source, Source::Default);
        let rows = ai.settings();
        let price = rows
            .iter()
            .find(|r| r.key == "ai.price.advanced.output_per_mtok")
            .unwrap();
        assert_eq!(price.value, "75");
        let unknown = rows
            .iter()
            .find(|r| r.key == "ai.price.advanced.input_per_mtok")
            .unwrap();
        assert_eq!(unknown.value, "unknown");
    }
}
