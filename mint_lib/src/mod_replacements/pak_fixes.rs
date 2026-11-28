//! Version-specific external PAK recommendations. These are deliberately not
//! dependency alternatives: a patch-over is not a substitute for its original.
use super::{default_true, same_mod, valid_modio};
use crate::mod_info::ModSpecification;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PakFixAction {
    Replace,
    PatchAbove,
    PatchAnywhere,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GameBranch {
    Release,
    Experimental,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PakFixRule {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub original_name: String,
    #[serde(default)]
    pub original: Option<String>,
    #[serde(default)]
    pub versions: Vec<String>,
    #[serde(default)]
    pub modfiles: Vec<u32>,
    /// Exact, explicitly registered version-bearing names or filenames.
    #[serde(default)]
    pub aliases: Vec<String>,
    pub replacement: String,
    pub replacement_name: String,
    pub action: PakFixAction,
    pub branch: GameBranch,
    #[serde(default)]
    pub description: String,
}

const RELEASE_ROOT: &str = "https://github.com/Elytras/drg-pakfixes/raw/main/";

fn filename(value: &str) -> &str {
    value.rsplit(['/', '\\']).next().unwrap_or(value)
}

fn normalized_name(value: &str) -> String {
    let value = filename(value.trim()).to_ascii_lowercase();
    let value = value
        .strip_suffix(".pak")
        .or_else(|| value.strip_suffix(".zip"))
        .unwrap_or(&value);
    let value = value.strip_suffix("_p").unwrap_or(value);
    value
        .replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn pinned_file(spec: &str) -> Option<u32> {
    let (_, pin) = spec.split_once('#')?;
    let (id, file) = pin.split_once('/')?;
    id.parse::<u32>().ok()?;
    file.parse().ok()
}

fn normalized_version(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('v')
        .or_else(|| value.strip_prefix('V'))
        .unwrap_or(value)
}

impl PakFixRule {
    /// `resolved` is the cached, pinned mod.io resolution (including latest).
    /// `version_label` is the provider's `file_id - version` display string.
    /// Unknown versions fail closed rather than applying a stale patch.
    pub fn matches(
        &self,
        spec: &ModSpecification,
        display_name: Option<&str>,
        resolved: Option<&ModSpecification>,
        version_label: Option<&str>,
    ) -> bool {
        if self.is_fix(spec) {
            return false;
        }
        if spec.dependency_identity().is_some()
            || resolved.is_some_and(|s| s.dependency_identity().is_some())
        {
            let Some(original) = &self.original else {
                return false;
            };
            if !same_mod(&spec.url, original)
                && !resolved.is_some_and(|s| same_mod(&s.url, original))
            {
                return false;
            }
            let file =
                pinned_file(&spec.url).or_else(|| resolved.and_then(|s| pinned_file(&s.url)));
            if file.is_some_and(|file| self.modfiles.contains(&file)) {
                return true;
            }
            return version_label
                .and_then(|label| label.split_once(" - ").map(|(_, version)| version))
                .is_some_and(|version| {
                    self.versions.iter().any(|v| {
                        normalized_version(v).eq_ignore_ascii_case(normalized_version(version))
                    })
                });
        }
        // Non-mod.io specs are local/HTTP files. Match full normalized names,
        // not arbitrary substrings, so an unrelated or newer mod is not caught.
        let name = normalized_name(&spec.url);
        let display = display_name.map(normalized_name);
        self.aliases.iter().any(|alias| {
            let alias = normalized_name(alias);
            alias == name || display.as_ref().is_some_and(|display| *display == alias)
        })
    }

    pub fn is_fix(&self, spec: &ModSpecification) -> bool {
        // Also recognize a downloaded local copy or an alternate raw URL.
        // Query/fragment separators only have URL semantics for HTTP sources.
        // Windows canonical paths start with \\?\; local paths may also contain '#'.
        let value = if spec.url.starts_with("https://") || spec.url.starts_with("http://") {
            spec.url.split(['?', '#']).next().unwrap_or(&spec.url)
        } else {
            spec.url.as_str()
        };
        filename(value).eq_ignore_ascii_case(filename(&self.replacement))
    }
}

pub(super) fn validate(rules: &[PakFixRule]) -> Result<(), String> {
    let mut destinations = HashSet::new();
    for rule in rules {
        let valid_path = rule
            .replacement
            .strip_prefix(RELEASE_ROOT)
            .is_some_and(|path| {
                let path = match rule.branch {
                    GameBranch::Release => Some(path),
                    GameBranch::Experimental => path.strip_prefix("experimental/"),
                };
                path.is_some_and(|name| {
                    name.ends_with("_P.pak")
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                })
            });
        if !valid_path
            || rule.original_name.trim().is_empty()
            || rule.replacement_name.trim().is_empty()
            || rule.original.as_ref().is_some_and(|url| !valid_modio(url))
            || (rule.original.is_none() && rule.aliases.is_empty())
            || (rule.original.is_some() && rule.versions.is_empty() && rule.modfiles.is_empty())
            || rule.versions.iter().any(|v| v.trim().is_empty())
            || rule.aliases.iter().any(|a| normalized_name(a).is_empty())
            || !destinations.insert(rule.replacement.as_str())
        {
            return Err(format!(
                "Invalid or duplicate PAK fix for {}",
                rule.original_name
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mod_replacements::pak_fix_rules;

    fn spec(url: &str) -> ModSpecification {
        ModSpecification::new(url.into())
    }
    fn rule(name: &str) -> &'static PakFixRule {
        pak_fix_rules()
            .iter()
            .find(|r| r.replacement_name == name)
            .unwrap()
    }

    #[test]
    fn installed_fix_recognizes_windows_canonical_paths() {
        let rule = rule("Combined Presets Fix");
        for source in [
            r"\\?\C:\Mods\CombinedPresetsFix_P.pak",
            r"\\?\UNC\server\share\CombinedPresetsFix_P.pak",
            r"C:\Mods\CombinedPresetsFix_P.pak",
            r"C:\Mods #1\combinedpresetsfix_p.PAK",
            "/mods/#1/CombinedPresetsFix_P.pak",
            "/mods/question?folder/CombinedPresetsFix_P.pak",
            "https://github.com/Elytras/drg-pakfixes/raw/main/CombinedPresetsFix_P.pak?raw=1#test",
        ] {
            assert!(rule.is_fix(&spec(source)), "missed installed fix: {source}");
        }
        assert!(!rule.is_fix(&spec(r"\\?\C:\Mods\CombinedPresetsFix_P.pak2")));
        assert!(!rule.is_fix(&spec("/mods/CombinedPresetsFix_P.pak.backup")));
    }

    #[test]
    fn known_local_versions_only_and_cross_platform_paths() {
        let rule = rule("MEV Fix");
        assert!(rule.matches(&spec(r"C:\Mods\MEV_5.4_P.pak"), None, None, None));
        assert!(rule.matches(&spec("/mods/More Enemy Variants 5.4.zip"), None, None, None));
        assert!(!rule.matches(&spec("/mods/MEV_5.5_P.pak"), None, None, None));
        assert!(!rule.matches(&spec("/mods/MEV_P.pak"), None, None, None));
        assert!(!rule.matches(&spec("/mods/Not MEV 5.4.pak"), None, None, None));
        assert!(!rule.matches(&spec(&rule.replacement), Some("MEV 5.4"), None, None));
        assert!(rule.is_fix(&spec("/mods/MEVFix_P.pak")));
    }

    #[test]
    fn modio_latest_requires_known_cached_version_and_matching_identity() {
        let rule = rule("Enemy Radar Fix");
        let original = spec(rule.original.as_deref().unwrap());
        let pinned = spec(&format!("{}#12/34", original.url));
        assert!(rule.matches(&original, None, Some(&pinned), Some("34 - 2.2.1")));
        assert!(!rule.matches(&original, None, Some(&pinned), Some("34 - 2.2.2")));
        assert!(!rule.matches(&original, None, None, Some("latest")));
        assert!(!rule.matches(
            &spec("https://mod.io/g/drg/m/other"),
            Some("Enemy Radar"),
            None,
            Some("34 - 2.2.1")
        ));
        assert_eq!(rule.action, PakFixAction::PatchAbove);
    }

    #[test]
    fn modfile_matches_even_without_version_label() {
        let rule = rule("Build Inspector Fix");
        let original = rule.original.as_deref().unwrap();
        assert!(rule.matches(&spec(&format!("{original}#12/4191394")), None, None, None));
        assert!(!rule.matches(&spec(&format!("{original}#12/4191395")), None, None, None));
    }

    #[test]
    fn experimental_rules_are_separate_and_never_dependency_alternatives() {
        let rule = rule("Season Challenges Fix");
        assert_eq!(rule.branch, GameBranch::Experimental);
        assert_eq!(rule.action, PakFixAction::Replace);
        assert!(!crate::mod_replacements::satisfies_alternative(
            &spec(&rule.replacement),
            &spec(rule.original.as_deref().unwrap())
        ));
        let mut invalid = rule.clone();
        invalid.branch = GameBranch::Release;
        assert!(validate(&[invalid]).is_err());
    }
}
