//! `actrader profile list|show|delete` (contracts/cli.md, feature 011 user story 6): reading and
//! removing the Configuration Profiles in the account's `profiles` directory. Output is built
//! here as text; `main` prints it. Errors are runtime failures (exit 1) in the three-part shape.

use std::path::Path;

use serde_json::{Value, json};

use crate::config::file::{self, find_profile_exact, profile_entries, profile_names};
use crate::config::{ProfileName, Source};
use crate::error::AppError;
use crate::paths::Paths;

/// What one profile file is: its settings, and whether it would start an Instance.
struct Inspected {
    entries: std::collections::BTreeMap<String, String>,
    errors: Vec<String>,
}

fn inspect(name: &str, path: &Path) -> Inspected {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            return Inspected {
                entries: Default::default(),
                errors: vec![format!("cannot read {}: {e}", path.display())],
            };
        }
    };
    let entries = profile_entries(&text).unwrap_or_default();
    let source = Source::Profile {
        name: name.parse().expect("a listed profile name"),
        path: path.to_path_buf(),
    };
    let (_, problems) = file::parse(&text, &source, path);
    Inspected {
        entries,
        errors: problems
            .iter()
            .map(|e| e.render().trim_end().to_owned())
            .collect(),
    }
}

/// The profile names found, or the not-found error that lists them (exit 1).
fn require(paths: &Paths, name: &str) -> Result<std::path::PathBuf, AppError> {
    let dir = paths.profiles_dir();
    if name.parse::<ProfileName>().is_ok()
        && let Some(path) = find_profile_exact(&dir, name)
    {
        return Ok(path);
    }
    let found = profile_names(&dir);
    let listing = if found.is_empty() {
        format!("none found in {}", dir.display())
    } else {
        format!("found in {}: {}", dir.display(), found.join(", "))
    };
    Err(AppError::runtime(
        format!("there is no profile named \"{name}\" ({listing})"),
        "nothing was changed",
        "choose one of the profiles listed, or run `actrader profile list`",
    ))
}

/// `profile list`.
pub fn list(paths: &Paths, json: bool) -> String {
    let dir = paths.profiles_dir();
    let rows: Vec<(String, std::path::PathBuf, Inspected)> = profile_names(&dir)
        .into_iter()
        .map(|name| {
            let path = dir.join(format!("{name}.toml"));
            let inspected = inspect(&name, &path);
            (name, path, inspected)
        })
        .collect();
    if json {
        let profiles: Vec<Value> = rows
            .iter()
            .map(|(name, path, i)| {
                json!({
                    "name": name, "path": path.display().to_string(),
                    "settings": i.entries.len(), "valid": i.errors.is_empty(),
                    "error": i.errors.first(),
                })
            })
            .collect();
        return format!(
            "{}\n",
            json!({ "dir": dir.display().to_string(), "profiles": profiles })
        );
    }
    if rows.is_empty() {
        return format!("no profiles found in {}\n", dir.display());
    }
    rows.iter()
        .map(|(name, path, i)| {
            let note = if i.errors.is_empty() {
                ""
            } else {
                "  (invalid)"
            };
            format!(
                "{name}  {}  {} settings{note}\n",
                path.display(),
                i.entries.len()
            )
        })
        .collect()
}

/// `profile show <name>`; the second value is whether the file is valid.
pub fn show(paths: &Paths, name: &str, json: bool) -> Result<String, AppError> {
    let path = require(paths, name)?;
    let i = inspect(name, &path);
    if json {
        return Ok(format!(
            "{}\n",
            json!({
                "name": name, "path": path.display().to_string(), "settings": i.entries,
                "valid": i.errors.is_empty(), "errors": i.errors,
            })
        ));
    }
    let mut out = format!("profile {name} ({})\n", path.display());
    for (key, value) in &i.entries {
        out.push_str(&format!("{key} = {value}\n"));
    }
    if i.errors.is_empty() {
        out.push_str("valid: yes\n");
    } else {
        out.push_str("valid: no\n");
        for e in &i.errors {
            out.push_str(&format!("{e}\n"));
        }
    }
    Ok(out)
}

/// The profile file `name` names, for a delete; the not-found error lists the names there are.
pub fn require_for_delete(paths: &Paths, name: &str) -> Result<std::path::PathBuf, AppError> {
    require(paths, name)
}

/// Delete the file, with no Instance to record it (the fallback of `profile delete`).
pub fn delete_local(path: &Path, name: &str) -> Result<(), AppError> {
    std::fs::remove_file(path).map_err(|e| {
        AppError::runtime(
            format!("cannot delete {}: {e}", path.display()),
            "the profile was not deleted",
            format!("check the permissions of {}", path.display()),
        )
    })?;
    tracing::info!(profile = name, "profile deleted");
    Ok(())
}
