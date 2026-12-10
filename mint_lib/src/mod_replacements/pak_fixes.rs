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

/// Git's content identity: SHA-1 over `blob <size>\0` followed by the bytes.
/// The pinned commit and the expected size are checked separately.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PakFixBlob {
    pub oid: String,
    pub size: u64,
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
    pub blob: PakFixBlob,
    /// Older exact blobs explicitly approved for upgrade to this rule.
    #[serde(default)]
    pub previous_blobs: Vec<PakFixBlob>,
    pub replacement_name: String,
    pub action: PakFixAction,
    pub branch: GameBranch,
    #[serde(default)]
    pub description: String,
}

const ELYTRAS_RAW_ROOT: &str = "https://github.com/Elytras/drg-pakfixes/raw/";

// A rule must reference a full, immutable Git commit, not a branch or tag.
// The compatibility metadata and PAK must come from the same upstream snapshot.
fn pinned_pak_path(url: &str) -> Option<&str> {
    let (commit, path) = url.strip_prefix(ELYTRAS_RAW_ROOT)?.split_once('/')?;
    if commit.len() != 40
        || !commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    Some(path)
}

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
        if spec.url == self.replacement {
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

    /// Legacy filename hint, not proof of content identity. Profile duplicate
    /// checks use exact Git blob IDs instead.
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
    let mut blobs = HashSet::new();
    for rule in rules {
        let valid_path = pinned_pak_path(&rule.replacement).is_some_and(|path| {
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
        let valid_blobs = std::iter::once(&rule.blob)
            .chain(&rule.previous_blobs)
            .all(|blob| {
                blob.size > 0
                    && blob.size <= 256 * 1024 * 1024
                    && blob.oid.len() == 40
                    && blob
                        .oid
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && blobs.insert(blob.oid.as_str())
            });
        if !valid_path
            || !valid_blobs
            || rule.original_name.trim().is_empty()
            || rule.replacement_name.trim().is_empty()
            || rule.original.as_ref().is_some_and(|url| !valid_modio(url))
            || (rule.original.is_none() && rule.aliases.is_empty())
            || (rule.original.is_some() && rule.versions.is_empty() && rule.modfiles.is_empty())
            || rule.versions.iter().any(|v| v.trim().is_empty())
            || rule.aliases.iter().any(|a| normalized_name(a).is_empty())
            // Different revisions still download to the same local filename.
            || !destinations.insert(filename(&rule.replacement).to_ascii_lowercase())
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
    fn shipped_pak_urls_use_full_commit_ids() {
        let rules = pak_fix_rules();
        assert!(!rules.is_empty());
        assert!(
            rules
                .iter()
                .all(|rule| pinned_pak_path(&rule.replacement).is_some())
        );
        assert!(validate(rules).is_ok());
    }

    #[test]
    fn mutable_refs_and_invalid_commit_ids_are_rejected() {
        let original = rule("Combined Presets Fix");
        for reference in [
            "main",
            "master",
            "v1.0",
            "2f85916",
            "gggggggggggggggggggggggggggggggggggggggg",
        ] {
            let mut invalid = original.clone();
            invalid.replacement = format!("{ELYTRAS_RAW_ROOT}{reference}/CombinedPresetsFix_P.pak");
            assert!(validate(&[invalid]).is_err(), "accepted {reference}");
        }
    }

    #[test]
    fn different_commits_cannot_target_the_same_local_pak() {
        let original = rule("Combined Presets Fix").clone();
        let mut duplicate = original.clone();
        let alternate = if original
            .replacement
            .contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        {
            "b".repeat(40)
        } else {
            "a".repeat(40)
        };
        duplicate.replacement = format!("{ELYTRAS_RAW_ROOT}{alternate}/CombinedPresetsFix_P.pak");
        assert_ne!(original.replacement, duplicate.replacement);
        assert!(validate(&[duplicate.clone()]).is_ok());
        assert!(validate(&[original, duplicate]).is_err());
    }

    #[test]
    fn invalid_or_overlapping_blob_identities_are_rejected() {
        let original = rule("Enemy Radar Fix");
        let mut invalid = original.clone();
        invalid.blob.oid = "bad".into();
        assert!(validate(&[invalid]).is_err());
        let mut invalid = original.clone();
        invalid.blob.size = 0;
        assert!(validate(&[invalid]).is_err());
        let mut invalid = original.clone();
        invalid.previous_blobs.push(original.blob.clone());
        assert!(validate(&[invalid]).is_err());
        let mut other = rule("Combined Presets Fix").clone();
        other.blob = original.blob.clone();
        assert!(validate(&[original.clone(), other]).is_err());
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
    fn cd2_update_18_distribution_filename_matches_all_cd2_fixes() {
        let archive = spec("/mods/custom-difficulty2-update-18.zip");
        let pak = spec("/mods/custom-difficulty2-update-18_P.pak");
        for source in [archive, pak] {
            assert!(rule("CD2 Frozen Fix").matches(&source, None, None, None));
            assert!(rule("CD2 Veteran Fix").matches(&source, None, None, None));
            assert!(rule("CD2 Fast JSON").matches(&source, None, None, None));
        }
    }

    #[test]
    fn fast_json_fixes_require_known_original_versions_or_distribution_alias() {
        let cd2 = rule("CD2 Fast JSON");
        assert_eq!(cd2.action, PakFixAction::PatchAbove);
        assert_eq!(cd2.branch, GameBranch::Release);
        assert!(cd2.matches(&spec("/mods/CD2 Update 18f1_P.pak"), None, None, None));
        assert!(!cd2.matches(&spec("/mods/CD2 Update 18_P.pak"), None, None, None));
        assert!(!cd2.matches(&spec("/mods/CD2_P.pak"), None, None, None));

        let lib = rule("DRGLib Fast JSON");
        assert_eq!(lib.action, PakFixAction::PatchAbove);
        assert_eq!(lib.branch, GameBranch::Release);
        let original = spec(lib.original.as_deref().unwrap());
        let pinned = spec(&format!("{}#12/34", original.url));
        assert!(lib.matches(&original, None, Some(&pinned), Some("34 - 4.8.1")));
        assert!(!lib.matches(&original, None, Some(&pinned), Some("34 - 4.8.2")));
        assert!(!lib.matches(&original, None, None, None));
        assert!(lib.matches(&spec("/mods/DRGLib_v4.8.1_P.pak"), None, None, None));
        assert!(!lib.matches(&spec("/mods/DRGLib_v4.8.2_P.pak"), None, None, None));
    }

    #[test]
    fn retired_vanity_eraser_fix_is_not_recommended() {
        assert!(!pak_fix_rules().iter().any(|rule| {
            rule.replacement.ends_with("/VanityEraserFix_P.pak")
                || rule.original.as_deref()
                    == Some("https://mod.io/g/drg/m/vanity-restriction-eraser")
        }));
    }

    #[test]
    fn season_seven_rules_are_release_and_never_dependency_alternatives() {
        for name in ["Season Challenges Fix", "All Campaigns List"] {
            assert_eq!(rule(name).branch, GameBranch::Release);
        }
        let rule = rule("Season Challenges Fix");
        assert_eq!(rule.action, PakFixAction::Replace);
        assert!(!crate::mod_replacements::satisfies_alternative(
            &spec(&rule.replacement),
            &spec(rule.original.as_deref().unwrap())
        ));
        let mut invalid = rule.clone();
        invalid.branch = GameBranch::Experimental;
        assert!(validate(std::slice::from_ref(&invalid)).is_err());
        invalid.replacement = invalid.replacement.replace(
            "/SeasonChallengesFix_P.pak",
            "/experimental/SeasonChallengesFix_P.pak",
        );
        assert!(validate(std::slice::from_ref(&invalid)).is_ok());
        invalid.branch = GameBranch::Release;
        assert!(validate(&[invalid]).is_err());
    }
}
