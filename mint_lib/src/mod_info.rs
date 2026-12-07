use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Tags from mod.io.
#[derive(Debug, Clone)]
pub struct ModioTags {
    pub qol: bool,
    pub gameplay: bool,
    pub audio: bool,
    pub visual: bool,
    pub framework: bool,
    pub versions: BTreeSet<String>,
    pub required_status: RequiredStatus,
    pub approval_status: ApprovalStatus,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum RequiredStatus {
    RequiredByAll,
    Optional,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ApprovalStatus {
    Verified,
    Approved,
    Sandbox,
}

/// Whether a mod can be resolved by clients or not
#[derive(Debug, Clone, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub enum ResolvableStatus {
    Unresolvable(String),
    Resolvable,
}

/// Returned from ModStore
#[derive(Debug, Clone)]
pub struct ModInfo {
    pub provider: &'static str,
    pub name: String,
    pub spec: ModSpecification,          // unpinned version
    pub versions: Vec<ModSpecification>, // pinned versions TODO make this a different type
    pub resolution: ModResolution,
    pub suggested_require: bool,
    pub suggested_dependencies: Vec<ModSpecification>, // ModResponse
    pub modio_tags: Option<ModioTags>,                 // only available for mods from mod.io
    pub modio_id: Option<u32>,                         // only available for mods from mod.io
}

/// Returned from ModProvider
#[derive(Debug, Clone)]
pub enum ModResponse {
    Redirect(ModSpecification),
    Resolve(ModInfo),
}

/// Points to a mod, optionally a specific version
#[derive(
    Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct ModSpecification {
    pub url: String,
}

impl ModSpecification {
    pub fn new(url: String) -> Self {
        Self { url }
    }
    pub fn replacement_rule(&self) -> Option<&'static crate::mod_replacements::ReplacementRule> {
        crate::mod_replacements::rule_for_original(self)
    }
    /// The canonical mod.io identity used by `satisfies_dependency`.
    /// Exposed so bulk dependency checks can index the same identities without
    /// duplicating or changing the URL-parsing rules.
    pub fn dependency_identity(&self) -> Option<(&str, Option<u32>)> {
        modio_dependency_identity(&self.url)
    }

    pub fn satisfies_dependency(&self, other: &ModSpecification) -> bool {
        self.matches_identity(other) || crate::mod_replacements::satisfies_alternative(self, other)
    }
    /// Match the same mod (including pinned/unpinned versions), not an alternative.
    pub fn matches_identity(&self, other: &ModSpecification) -> bool {
        if self.url == other.url {
            return true;
        }
        // Pins and latest URLs of the same mod.io mod satisfy its identity.
        // Never confuse URL prefixes (e.g. /foo vs /foobar or .pak vs .pak2).
        match (
            modio_dependency_identity(&self.url),
            modio_dependency_identity(&other.url),
        ) {
            (Some((name_a, id_a)), Some((name_b, id_b))) => match (id_a, id_b) {
                (Some(a), Some(b)) => a == b,
                _ => name_a == name_b,
            },
            _ => false,
        }
    }
}

// This intentionally avoids a mod.io provider dependency in mint_lib.
// Accept only the DRG mod.io URL grammar used by the provider. A numeric mod ID
// wins over a renamed slug when both sides include it.
fn modio_dependency_identity(url: &str) -> Option<(&str, Option<u32>)> {
    let remainder = url.strip_prefix("https://mod.io/g/drg/m/")?;
    let (path, fragment) = match remainder.split_once('#') {
        Some((path, fragment)) => (path, Some(fragment)),
        None => (remainder, None),
    };
    let slug = path.strip_suffix('/').unwrap_or(path);
    if slug.is_empty() || slug.contains('/') || slug.contains('?') {
        return None;
    }
    let id = match fragment {
        None => None,
        Some(fragment)
            if !fragment.is_empty() && fragment.bytes().all(|b| b.is_ascii_lowercase()) =>
        {
            None
        }
        Some(fragment) => {
            let (id, file) = match fragment.split_once('/') {
                Some((id, file)) => (id, Some(file)),
                None => (fragment, None),
            };
            if id.is_empty()
                || !id.bytes().all(|b| b.is_ascii_digit())
                || file.is_some_and(|file| {
                    file.is_empty() || !file.bytes().all(|b| b.is_ascii_digit())
                })
            {
                return None;
            }
            Some(id.parse::<u32>().ok()?)
        }
    };
    Some((slug, id))
}

/// Points to a specific version of a specific mod
#[derive(Debug, Clone, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub struct ModResolution {
    pub url: ModIdentifier,
    pub status: ResolvableStatus,
}

impl ModResolution {
    pub fn resolvable(url: ModIdentifier) -> Self {
        Self {
            url,
            status: ResolvableStatus::Resolvable,
        }
    }
    pub fn unresolvable(url: ModIdentifier, name: String) -> Self {
        Self {
            url,
            status: ResolvableStatus::Unresolvable(name),
        }
    }
    /// Used to get the URL if resolvable or just return the mod name if not
    pub fn get_resolvable_url_or_name(&self) -> &str {
        match &self.status {
            ResolvableStatus::Resolvable => &self.url.0,
            ResolvableStatus::Unresolvable(name) => name,
        }
    }
}

/// Mod identifier used for tracking gameplay affecting status.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModIdentifier(pub String);

impl ModIdentifier {
    pub fn new(s: String) -> Self {
        Self(s)
    }
}
impl From<String> for ModIdentifier {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}
impl From<&str> for ModIdentifier {
    fn from(value: &str) -> Self {
        Self::new(value.to_owned())
    }
}

/// Stripped down mod info stored in the mod pak to be used in game
#[derive(Debug, Serialize, Deserialize)]
pub struct Meta {
    pub version: String,
    pub mods: Vec<MetaMod>,
    pub config: MetaConfig,
    /// Integration left mint's bitfix proxy active, so bitfix patches the game exe at startup.
    /// Last field on purpose: postcard is positional, and a hook that predates it stops reading
    /// before this byte. A meta that predates it lacks the byte; the hook decodes that as false.
    #[serde(default)]
    pub bitfix: bool,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct MetaConfig {
    /// Install and autolaunch the bundled BP-Crash-Reporter. Read by integrate only, so it is
    /// not serialized: the hook learns it from the `mintfixed-bpcrash/disabled` marker instead.
    #[serde(skip)]
    pub bundled_crash_reporter: bool,
    /// Integration-only opt-in; the game hook does not need this setting.
    #[serde(skip)]
    pub bitfix_enabled: bool,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct MetaMod {
    pub name: String,
    pub version: String,
    pub url: String,
    pub author: String,
    pub approval: ApprovalStatus,
    pub required: bool,
}
impl Meta {
    /// Whether the hook prefixes the host's server-list name with `[MODDED] `. A lobby running
    /// only mod.io Verified mods is vanilla-safe, so it is left untagged. Any Approved or Sandbox
    /// mod, any mod not from mod.io (integration records those as Sandbox), or bitfix
    /// patching the exe tags it.
    pub fn needs_modded_tag(&self) -> bool {
        self.bitfix
            || self
                .mods
                .iter()
                .any(|m| m.approval != ApprovalStatus::Verified)
    }

    /// Prefix the original UTF-16 server name when a modded tag is required.
    /// The hook handles FString termination; no tag means leave the name untouched.
    pub fn tagged_server_name(&self, name: &[u16]) -> Option<Vec<u16>> {
        if !self.needs_modded_tag() {
            return None;
        }
        let mut tagged: Vec<u16> = "[MODDED] ".encode_utf16().collect();
        tagged.extend_from_slice(name);
        Some(tagged)
    }

    pub fn to_server_list_string(&self) -> String {
        use itertools::Itertools;

        ["mint".into(), self.version.to_string()]
            .into_iter()
            .chain(
                self.mods
                    .iter()
                    .sorted_by_key(|m| (std::cmp::Reverse(m.approval), &m.name))
                    .take(100)
                    .flat_map(|m| {
                        [
                            match m.approval {
                                ApprovalStatus::Verified => 'V',
                                ApprovalStatus::Approved => 'A',
                                ApprovalStatus::Sandbox => 'S',
                            }
                            .into(),
                            m.name.replace(';', ""),
                        ]
                    }),
            )
            .join(";")
    }
}

#[cfg(test)]
mod modded_tag_tests {
    use super::{ApprovalStatus, Meta, MetaConfig, MetaMod};

    fn meta(mods: &[(&str, ApprovalStatus)], bitfix: bool) -> Meta {
        Meta {
            version: "test".into(),
            mods: mods
                .iter()
                .map(|&(url, approval)| MetaMod {
                    name: url.into(),
                    version: String::new(),
                    url: url.into(),
                    author: String::new(),
                    approval,
                    required: false,
                })
                .collect(),
            config: MetaConfig {
                bundled_crash_reporter: false,
                bitfix_enabled: false,
            },
            bitfix,
        }
    }

    const VERIFIED_A: (&str, ApprovalStatus) =
        ("https://mod.io/g/drg/m/a#1/2", ApprovalStatus::Verified);
    const VERIFIED_B: (&str, ApprovalStatus) =
        ("https://mod.io/g/drg/m/b#3/4", ApprovalStatus::Verified);

    #[test]
    fn only_verified_mods_are_untagged() {
        assert!(!meta(&[VERIFIED_A, VERIFIED_B], false).needs_modded_tag());
    }

    #[test]
    fn no_mods_and_no_bitfix_are_untagged() {
        assert!(!meta(&[], false).needs_modded_tag());
    }

    #[test]
    fn an_approved_mod_is_tagged() {
        let approved = ("https://mod.io/g/drg/m/c#5/6", ApprovalStatus::Approved);
        assert!(meta(&[VERIFIED_A, approved], false).needs_modded_tag());
    }

    #[test]
    fn a_sandbox_mod_is_tagged() {
        let sandbox = ("https://mod.io/g/drg/m/d#7/8", ApprovalStatus::Sandbox);
        assert!(meta(&[VERIFIED_A, sandbox], false).needs_modded_tag());
    }

    #[test]
    fn a_local_pak_is_tagged() {
        // Integration has no mod.io tags for a file or http mod and records it as Sandbox.
        let local = ("MyLocalMod.pak", ApprovalStatus::Sandbox);
        assert!(meta(&[VERIFIED_A, local], false).needs_modded_tag());
    }

    #[test]
    fn required_tag_preserves_utf16_server_name() {
        let name: Vec<u16> = "Lobby 🚀".encode_utf16().collect();
        let expected: Vec<u16> = "[MODDED] Lobby 🚀".encode_utf16().collect();
        let approved = ("https://mod.io/g/drg/m/c#5/6", ApprovalStatus::Approved);
        assert_eq!(
            meta(&[VERIFIED_A, approved], false).tagged_server_name(&name),
            Some(expected)
        );
    }

    #[test]
    fn untagged_session_keeps_original_name() {
        let name: Vec<u16> = "Verified lobby".encode_utf16().collect();
        assert_eq!(meta(&[VERIFIED_A], false).tagged_server_name(&name), None);
        assert_eq!(meta(&[], false).tagged_server_name(&name), None);
    }

    #[test]
    fn empty_name_still_gets_required_prefix() {
        let expected: Vec<u16> = "[MODDED] ".encode_utf16().collect();
        assert_eq!(meta(&[], true).tagged_server_name(&[]), Some(expected));
    }

    #[test]
    fn sandbox_name_preserves_original_utf16_code_units() {
        let local = ("local.pak", ApprovalStatus::Sandbox);
        let name = [0xD800, 0x0061, 0x0000];
        let mut expected: Vec<u16> = "[MODDED] ".encode_utf16().collect();
        expected.extend_from_slice(&name);
        assert_eq!(
            meta(&[local], false).tagged_server_name(&name),
            Some(expected)
        );
    }

    #[test]
    fn bitfix_tags_even_verified_only() {
        assert!(meta(&[VERIFIED_A, VERIFIED_B], true).needs_modded_tag());
        assert!(meta(&[], true).needs_modded_tag());
    }
}

#[cfg(test)]
mod dependency_identity_tests {
    use super::ModSpecification;

    fn matches(a: &str, b: &str) -> bool {
        ModSpecification::new(a.to_owned())
            .satisfies_dependency(&ModSpecification::new(b.to_owned()))
    }

    #[test]
    fn pinned_and_unpinned_modio_specs_match() {
        assert!(matches(
            "https://mod.io/g/drg/m/example#123/456",
            "https://mod.io/g/drg/m/example#123"
        ));
        assert!(matches(
            "https://mod.io/g/drg/m/example",
            "https://mod.io/g/drg/m/example#123/456"
        ));
        assert!(matches(
            "https://mod.io/g/drg/m/renamed#123/456",
            "https://mod.io/g/drg/m/old#123"
        ));
    }

    #[test]
    fn prefixes_and_different_mod_ids_never_match() {
        assert!(!matches(
            "https://mod.io/g/drg/m/example",
            "https://mod.io/g/drg/m/example-plus"
        ));
        assert!(!matches(
            "https://mod.io/g/drg/m/example#123",
            "https://mod.io/g/drg/m/example#124"
        ));
        assert!(!matches(
            "https://example.test/mod.pak",
            "https://example.test/mod.pak2"
        ));
    }

    #[test]
    fn invalid_modio_fragments_do_not_match_other_versions() {
        assert!(!matches(
            "https://mod.io/g/drg/m/example#123/not-a-file",
            "https://mod.io/g/drg/m/example#123"
        ));
    }
}
