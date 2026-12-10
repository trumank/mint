//! Build-time, mod.io replacement/alternative rules. Like assets/config/preinstall.json,
//! changes to assets/config/mod_replacements.json take effect after rebuilding mintfixed.
use crate::mod_info::ModSpecification;
use serde::Deserialize;
use std::{collections::HashSet, sync::OnceLock};

mod pak_fixes;
pub use pak_fixes::{GameBranch, PakFixAction, PakFixBlob, PakFixRule};

const EMBEDDED_RULES: &str = include_str!("../../assets/config/mod_replacements.json");

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplacementRule {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub original: String,
    pub original_name: String,
    pub replacement: String,
    pub replacement_name: String,
    #[serde(default)]
    pub alternatives: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub dependency_warning: String,
}
/// A known broken mod with no recommended substitute.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemovalRule {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub original: String,
    pub original_name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "empty_rules")]
    replacements: serde_json::Value,
    #[serde(default = "empty_rules")]
    removals: serde_json::Value,
    #[serde(default = "empty_rules")]
    pak_fixes: serde_json::Value,
}
fn empty_rules() -> serde_json::Value {
    serde_json::Value::Array(Vec::new())
}

fn default_true() -> bool {
    true
}

fn same_mod(left: &str, right: &str) -> bool {
    ModSpecification::new(left.into()).matches_identity(&ModSpecification::new(right.into()))
}
fn valid_modio(url: &str) -> bool {
    // Require canonical DRG mod.io URLs, optionally pinned. Do not accept
    // non-mod.io inputs, other games, URL prefixes, or URL query parameters.
    let Some(rest) = url.strip_prefix("https://mod.io/g/drg/m/") else {
        return false;
    };
    let (slug, version) = rest
        .split_once('#')
        .map_or((rest, None), |(s, v)| (s, Some(v)));
    !slug.is_empty()
        && !slug.contains('/')
        && !slug.contains('?')
        && version.is_none_or(|v| !v.is_empty() && !v.contains('?'))
}
// Parse the envelope first, then deserialize and validate each rule category
// independently. A malformed category cannot disable its valid sibling.
fn parse_json(raw: &str) -> Result<Vec<ReplacementRule>, String> {
    let config: Config = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    if !config.enabled {
        return Ok(Vec::new());
    }
    let mut rules: Vec<ReplacementRule> =
        serde_json::from_value(config.replacements).map_err(|error| error.to_string())?;
    rules.retain(|rule| rule.enabled);
    let mut seen = HashSet::new();
    for rule in &rules {
        if !valid_modio(&rule.original) || !valid_modio(&rule.replacement) {
            return Err(format!(
                "Invalid DRG mod.io URL in replacement rule for {}",
                rule.original
            ));
        }
        if rule.original_name.trim().is_empty() || rule.replacement_name.trim().is_empty() {
            return Err("Replacement rule names cannot be empty".into());
        }
        if same_mod(&rule.original, &rule.replacement) {
            return Err(format!("A mod cannot replace itself: {}", rule.original));
        }
        if !seen.insert(rule.original.clone()) {
            return Err(format!("Duplicate replacement source: {}", rule.original));
        }
        for alt in &rule.alternatives {
            if !valid_modio(alt) || same_mod(alt, &rule.original) {
                return Err(format!("Invalid alternative for {}: {alt}", rule.original));
            }
        }
    }
    // A chain or duplicate source would cause repeated prompts / ambiguity.
    for rule in &rules {
        for other in &rules {
            if !std::ptr::eq(rule, other) && same_mod(&rule.original, &other.original) {
                return Err(format!(
                    "Overlapping replacement sources: {} and {}",
                    rule.original, other.original
                ));
            }
            if same_mod(&rule.replacement, &other.original) {
                return Err(format!(
                    "Replacement chains are unsupported: {} -> {}",
                    rule.original, rule.replacement
                ));
            }
        }
    }
    Ok(rules)
}

fn parse_removals(raw: &str) -> Result<Vec<RemovalRule>, String> {
    let config: Config = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    if !config.enabled {
        return Ok(Vec::new());
    }
    let mut rules: Vec<RemovalRule> =
        serde_json::from_value(config.removals).map_err(|error| error.to_string())?;
    rules.retain(|rule| rule.enabled);
    for (index, rule) in rules.iter().enumerate() {
        if !valid_modio(&rule.original) || rule.original_name.trim().is_empty() {
            return Err(format!("Invalid removal rule: {}", rule.original));
        }
        if rules[..index]
            .iter()
            .any(|other| same_mod(&rule.original, &other.original))
        {
            return Err(format!("Overlapping removal rules: {}", rule.original));
        }
    }
    Ok(rules)
}

pub fn removal_rules() -> &'static [RemovalRule] {
    static RULES: OnceLock<Vec<RemovalRule>> = OnceLock::new();
    RULES
        .get_or_init(|| {
            parse_removals(EMBEDDED_RULES).unwrap_or_else(|error| {
                tracing::error!("Invalid embedded removal rules: {error}");
                Vec::new()
            })
        })
        .as_slice()
}

pub fn removal_for(spec: &ModSpecification) -> Option<&'static RemovalRule> {
    removal_rules()
        .iter()
        .find(|rule| same_mod(&spec.url, &rule.original))
}

fn parse_pak_json(raw: &str) -> Result<Vec<PakFixRule>, String> {
    let config: Config = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    if !config.enabled {
        return Ok(Vec::new());
    }
    let mut rules: Vec<PakFixRule> =
        serde_json::from_value(config.pak_fixes).map_err(|error| error.to_string())?;
    rules.retain(|rule| rule.enabled);
    pak_fixes::validate(&rules)?;
    Ok(rules)
}

/// External fixes are advisory only and never satisfy mod.io dependencies.
pub fn pak_fix_rules() -> &'static [PakFixRule] {
    static RULES: OnceLock<Vec<PakFixRule>> = OnceLock::new();
    RULES
        .get_or_init(|| {
            parse_pak_json(EMBEDDED_RULES).unwrap_or_else(|error| {
                tracing::error!("Invalid embedded mod_replacements.json: {error}");
                Vec::new()
            })
        })
        .as_slice()
}

pub fn rules() -> &'static [ReplacementRule] {
    static RULES: OnceLock<Vec<ReplacementRule>> = OnceLock::new();
    RULES
        .get_or_init(|| {
            parse_json(EMBEDDED_RULES).unwrap_or_else(|error| {
                tracing::error!("Invalid embedded mod_replacements.json: {error}");
                Vec::new() // Fail closed rather than changing user mod selections.
            })
        })
        .as_slice()
}

/// Exact matching (including pinned releases) for configured source mods.
pub fn rule_for_original(spec: &ModSpecification) -> Option<&'static ReplacementRule> {
    rules()
        .iter()
        .find(|rule| same_mod(&spec.url, &rule.original))
}

/// Alternatives only satisfy the original dependency in the forward direction.
pub fn satisfies_alternative(installed: &ModSpecification, required: &ModSpecification) -> bool {
    rule_for_original(required).is_some_and(|rule| {
        same_mod(&installed.url, &rule.replacement)
            || rule
                .alternatives
                .iter()
                .any(|alt| same_mod(&installed.url, alt))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_rule_categories_are_isolated() {
        let mut config: serde_json::Value = serde_json::from_str(EMBEDDED_RULES).unwrap();
        config["pak_fixes"] = serde_json::json!([{"unexpected": true}]);
        assert!(!parse_json(&config.to_string()).unwrap().is_empty());
        assert!(parse_pak_json(&config.to_string()).is_err());
        let mut config: serde_json::Value = serde_json::from_str(EMBEDDED_RULES).unwrap();
        config["replacements"] = serde_json::json!("invalid");
        assert!(parse_json(&config.to_string()).is_err());
        assert!(!parse_pak_json(&config.to_string()).unwrap().is_empty());
    }

    #[test]
    fn shipped_rules_are_valid() {
        parse_json(EMBEDDED_RULES).unwrap();
        parse_pak_json(EMBEDDED_RULES).unwrap();
        parse_removals(EMBEDDED_RULES).unwrap();
    }

    #[test]
    fn broken_ammo_indicator_matches_latest_and_pins_only() {
        let base = "https://mod.io/g/drg/m/ammo-percentage-indicator-e";
        for suffix in ["", "#discussion", "#123/456", "/"] {
            let spec = ModSpecification::new(format!("{base}{suffix}"));
            assert!(removal_for(&spec).is_some());
            assert!(rule_for_original(&spec).is_none());
        }
        for url in [
            "https://mod.io/g/drg/m/ammo-percentage-indicator",
            "https://mod.io/g/drg/m/ammo-percentage-indicator-extra",
            "AmmoPercentageIndicatorE.pak",
        ] {
            assert!(removal_for(&ModSpecification::new(url.into())).is_none());
        }
    }

    #[test]
    fn removal_rules_are_independent_and_can_be_disabled() {
        let mut config: serde_json::Value = serde_json::from_str(EMBEDDED_RULES).unwrap();
        config["removals"][0]["enabled"] = serde_json::json!(false);
        assert!(parse_removals(&config.to_string()).unwrap().is_empty());
        config["removals"] = serde_json::json!([{"unexpected": true}]);
        assert!(parse_removals(&config.to_string()).is_err());
        assert!(!parse_json(&config.to_string()).unwrap().is_empty());
        assert!(!parse_pak_json(&config.to_string()).unwrap().is_empty());
    }
    #[test]
    fn configured_rules_are_forward_only_and_pins_match() {
        // Derive expectations from shipped JSON, not a hardcoded optional mod.
        for rule in rules() {
            let original = ModSpecification::new(rule.original.clone());
            let replacement = ModSpecification::new(rule.replacement.clone());
            assert!(satisfies_alternative(&replacement, &original));
            assert!(!satisfies_alternative(&original, &replacement));

            for url in std::iter::once(&rule.replacement).chain(rule.alternatives.iter()) {
                let installed = ModSpecification::new(url.clone());
                assert!(
                    satisfies_alternative(&installed, &original),
                    "configured alternative {url} must satisfy {}",
                    rule.original
                );
                // Append a pin only to an unpinned URL.
                if !rule.original.contains('#') {
                    let pinned_original =
                        ModSpecification::new(format!("{}#567/891", rule.original));
                    assert!(satisfies_alternative(&installed, &pinned_original));
                }
                if !url.contains('#') {
                    let pinned_installed = ModSpecification::new(format!("{url}#123/456"));
                    assert!(satisfies_alternative(&pinned_installed, &original));
                }
            }
        }
    }
    #[test]
    fn disabled_rules_are_empty_and_unknown_fields_are_rejected() {
        assert!(
            parse_json(r#"{"enabled":false,"replacements":[]}"#)
                .unwrap()
                .is_empty()
        );
        assert!(parse_json(r#"{"replacements":[{"enabled":false,"original":"https://mod.io/g/drg/m/a","original_name":"A","replacement":"https://mod.io/g/drg/m/b","replacement_name":"B"}]}"#).unwrap().is_empty());
        assert!(parse_json(r#"{"enabled":true,"replacements":[],"typo":1}"#).is_err());
    }
    #[test]
    fn custom_rules_are_data_driven() {
        let custom = r#"{"replacements":[{"original":"https://mod.io/g/drg/m/old", "original_name":"Old", "replacement":"https://mod.io/g/drg/m/new", "replacement_name":"New"}]}"#;
        let rules = parse_json(custom).unwrap();
        assert_eq!(rules[0].replacement_name, "New");
        assert!(same_mod(
            &rules[0].original,
            "https://mod.io/g/drg/m/old#5/12"
        ));
    }
}
