//! Profile JSON validation and import into persistent state.
use crate::state::{
    MemberOverrides, ModData_v0_1_0 as Data, ModGroup, ModOrGroup, ModProfile_v0_1_0 as Profile,
};
use std::collections::{BTreeMap, HashSet};

const PROFILE_FORMAT: &str = "mintfixed-profile-mod-list";
const PROFILE_VERSION: u32 = 1;
pub(crate) const MAX_PROFILE_JSON_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct ProfileExport {
    pub(crate) format: String,
    pub(crate) version: u32,
    pub(crate) profile_name: String,
    pub(crate) mods: Vec<ModOrGroup>,
    pub(crate) groups: BTreeMap<String, ModGroup>,
}

/// The ZIP wrapper has additional restrictions, but uses the same JSON schema.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileValidation {
    Json,
    Portable,
}

/// Shared validation for standalone profile JSON and ZIP-embedded profile JSON.
pub(crate) fn validate_profile(
    doc: &ProfileExport,
    target: ProfileValidation,
) -> Result<(), String> {
    let portable = target == ProfileValidation::Portable;
    if doc.format != PROFILE_FORMAT || doc.version != PROFILE_VERSION {
        return Err(if portable {
            "Unsupported profile definition format/version"
        } else {
            "Unsupported profile JSON format/version"
        }
        .into());
    }
    if doc.profile_name.trim().is_empty() {
        return Err(if portable {
            "Invalid profile name in portable ZIP"
        } else {
            "The exported profile has no name"
        }
        .into());
    }
    if portable && doc.profile_name.len() > 512 {
        return Err("Invalid profile name in portable ZIP".into());
    }
    if portable && (doc.mods.len() > 100_000 || doc.groups.len() > 10_000) {
        return Err("Profile definition has too many entries".into());
    }
    for (name, group) in &doc.groups {
        if name.trim().is_empty() || group.mods.iter().any(|m| m.spec.url.trim().is_empty()) {
            if portable {
                return Err(format!("Invalid group definition: {name}"));
            }
            if name.trim().is_empty() {
                return Err("An exported group has no name".into());
            }
            return Err(format!("Group \"{name}\" contains an empty mod URL"));
        }
    }
    for entry in &doc.mods {
        match entry {
            ModOrGroup::Individual(mc) if mc.spec.url.trim().is_empty() => {
                return Err("Profile contains an empty mod URL".into());
            }
            ModOrGroup::Group { group_name, .. } if !doc.groups.contains_key(group_name) => {
                return Err(if portable {
                    format!("Profile refers to missing group: {group_name}")
                } else {
                    format!("Profile refers to missing group \"{group_name}\"")
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Canonical snapshot: exports retain disabled entries and per-profile overrides.
pub(crate) fn snapshot_profile(data: &Data, profile_name: &str) -> Result<ProfileExport, String> {
    let profile = data
        .profiles
        .get(profile_name)
        .ok_or("The active profile no longer exists")?;
    let mut groups = BTreeMap::new();
    for entry in &profile.mods {
        if let ModOrGroup::Group { group_name, .. } = entry {
            let group = data
                .groups
                .get(group_name)
                .ok_or_else(|| format!("Profile refers to a missing group: {group_name}"))?;
            groups.insert(group_name.clone(), group.clone());
        }
    }
    let export = ProfileExport {
        format: PROFILE_FORMAT.into(),
        version: PROFILE_VERSION,
        profile_name: profile_name.to_owned(),
        mods: profile.mods.clone(),
        groups,
    };
    validate_profile(&export, ProfileValidation::Json)?;
    Ok(export)
}

pub(crate) fn serialize_profile(data: &Data, profile_name: &str) -> Result<String, String> {
    let export = snapshot_profile(data, profile_name)?;
    serde_json::to_string_pretty(&export)
        .map_err(|error| format!("Could not serialize profile JSON: {error}"))
}

pub(crate) fn parse_profile(text: &str) -> Result<ProfileExport, String> {
    if text.len() > MAX_PROFILE_JSON_BYTES {
        return Err("Profile JSON must not exceed 8 MiB".into());
    }
    let export: ProfileExport =
        serde_json::from_str(text).map_err(|e| format!("Invalid profile JSON: {e}"))?;
    validate_profile(&export, ProfileValidation::Json)?;
    Ok(export)
}

fn unused_name(base: &str, reserved: &HashSet<String>) -> String {
    if !reserved.contains(base) {
        return base.to_owned();
    }
    let candidate = format!("{base} (imported)");
    if !reserved.contains(&candidate) {
        return candidate;
    }
    for suffix in 2.. {
        let candidate = format!("{base} (imported {suffix})");
        if !reserved.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Prepare all data before modifying the saved state. Existing profiles and
/// shared groups are never overwritten. New IDs avoid cross-profile collisions.
pub(crate) fn import_profile(
    data: &mut Data,
    text: &str,
    requested_name: &str,
) -> Result<String, String> {
    let export = parse_profile(text)?;
    let requested_name = requested_name.trim();
    let base_name = if requested_name.is_empty() {
        export.profile_name.trim()
    } else {
        requested_name
    };
    // Match Group Management: require the user to resolve a profile-name conflict.
    // Existing profiles must never be overwritten or silently renamed.
    if data.profiles.contains_key(base_name) {
        return Err("A profile with that name already exists.".into());
    }
    let profile_name = base_name.to_owned();

    let mut used_groups: HashSet<String> = data.groups.keys().cloned().collect();
    let mut group_names = BTreeMap::new();
    let mut new_groups = BTreeMap::new();
    for (old_name, original) in &export.groups {
        let new_name = unused_name(old_name, &used_groups);
        used_groups.insert(new_name.clone());
        group_names.insert(old_name.clone(), new_name.clone());

        let mut copy = original.clone();
        copy.id = crate::state::new_id();
        copy.mods = original
            .mods
            .iter()
            .map(|mc| {
                let mut copy = mc.duplicate();
                copy.id = crate::state::new_id();
                copy.member_id = mc.member_id.as_ref().map(|_| crate::state::new_id());
                copy
            })
            .collect();
        new_groups.insert(new_name, copy);
    }

    let mut entries = Vec::with_capacity(export.mods.len());
    for entry in &export.mods {
        match entry {
            ModOrGroup::Individual(original) => {
                let mut copied = original.duplicate();
                copied.id = crate::state::new_id();
                copied.member_id = None;
                entries.push(ModOrGroup::Individual(copied));
            }
            ModOrGroup::Group {
                group_name,
                enabled,
                member_overrides,
                ..
            } => {
                let dest = &group_names[group_name]; // validated by parse_profile
                let old_group = &export.groups[group_name];
                let new_group = new_groups.get_mut(dest).expect("prepared group");
                let mut overrides = MemberOverrides::default();
                for (old, new) in old_group.mods.iter().zip(new_group.mods.iter_mut()) {
                    overrides.set(new, member_overrides.enabled(old));
                }
                entries.push(ModOrGroup::Group {
                    id: crate::state::new_id(),
                    group_name: dest.clone(),
                    enabled: *enabled,
                    member_overrides: overrides,
                });
            }
        }
    }

    let profile = Profile {
        id: crate::state::new_id(),
        mods: entries,
    };
    data.groups.extend(new_groups);
    data.profiles.insert(profile_name.clone(), profile);
    data.active_profile = profile_name.clone();
    Ok(profile_name)
}

#[cfg(test)]
mod tests;
