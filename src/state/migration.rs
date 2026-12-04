//! Version dispatch happens before deserialization: unknown versions must never
//! fall through an untagged legacy parser and then be overwritten on startup.
use super::validation::{invalid, validate_ids, validate_links};
use super::*;
use serde_json::Value;
use std::{io::Write, path::Path};

const VERSION: &str = "0.3.0";

pub(super) fn decode(bytes: &[u8]) -> Result<(VersionAnnotatedModData, bool), StateError> {
    let value: Value = serde_json::from_slice(bytes).context(ModDataDeserializationFailedSnafu)?;
    let version = value.get("version");
    let current = version.and_then(Value::as_str) == Some(VERSION);
    let data: ModData_v0_1_0 = match version {
        None | Some(Value::String(_))
            if version.is_none() || version.and_then(Value::as_str) == Some("0.0.0") =>
        {
            let legacy: ModData_v0_0_0 =
                serde_json::from_value(value).context(ModDataDeserializationFailedSnafu)?;
            legacy.into()
        }
        Some(Value::String(v)) if v == "0.1.0" || v == "0.2.0" => {
            serde_json::from_value(value).context(ModDataDeserializationFailedSnafu)?
        }
        Some(Value::String(v)) if v == VERSION => {
            // Serde defaults are for migration only, never repair malformed current data silently.
            validate_ids(&value)?;
            serde_json::from_value(value).context(ModDataDeserializationFailedSnafu)?
        }
        _ => {
            return Err(StateError::UnsupportedModDataVersion {
                version: version.map(ToString::to_string).unwrap_or_default(),
            });
        }
    };
    validate_links(&data)?;
    validate_ids(&serde_json::to_value(&data).context(CfgSerializationFailedSnafu)?)?;
    Ok((VersionAnnotatedModData::V0_3_0(data), !current))
}

/// Preserve the original migration backup and every distinct legacy revision.
/// Reuse byte-identical backups on retries; never overwrite an existing backup.
fn backup(source: &Path, bytes: &[u8]) -> Result<(), StateError> {
    let name = source
        .file_name()
        .ok_or_else(|| invalid("missing source filename"))?;
    for revision in 0..=9999 {
        let mut backup_name = name.to_os_string();
        if revision == 0 {
            backup_name.push(".pre-0.3.0.bak");
        } else {
            backup_name.push(format!(".pre-0.3.0.{revision}.bak"));
        }
        let path = source.with_file_name(backup_name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.sync_all()?;
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if fs::read(&path)? == bytes {
                    return Ok(());
                }
                // Preserve an earlier revision; try another exclusive name.
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(invalid("too many distinct migration backups"))
}

#[cfg(test)]
pub(super) fn load(path: &Path, legacy_path: &Path) -> Result<VersionAnnotatedModData, StateError> {
    let (source, bytes) = match fs::read(path) {
        Ok(bytes) => (path, bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match fs::read(legacy_path) {
            Ok(bytes) => (legacy_path, bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(VersionAnnotatedModData::default());
            }
            Err(error) => return Err(error.into()),
        },
        Err(error) => return Err(error.into()),
    };
    let (data, migrated) = decode(&bytes)?;
    if migrated || source != path {
        backup(source, &bytes)?;
        config::write_atomic(path, &data)?;
        // Keep profiles.json intact. Once mod_data.json exists it takes precedence.
    }
    Ok(data)
}

/// Native reads must never turn a disappearing file into default state.
pub(super) fn load_existing(path: &Path) -> Result<VersionAnnotatedModData, StateError> {
    let bytes = fs::read(path)?;
    let (data, migrated) = decode(&bytes)?;
    if migrated {
        backup(path, &bytes)?;
        config::write_atomic(path, &data)?;
    }
    Ok(data)
}

impl From<ModProfile_v0_0_0> for ModProfile_v0_1_0 {
    fn from(_legacy: ModProfile_v0_0_0) -> Self {
        // The migration requires `ModData` to handle instead.
        unimplemented!("migration requires handling from `ModData`")
    }
}

impl From<ModData_v0_0_0> for ModData_v0_1_0 {
    fn from(legacy: ModData_v0_0_0) -> Self {
        let mut new_profiles = Vec::new();
        for (name, profile) in legacy.profiles {
            let new_profile = ModProfile_v0_1_0 {
                id: crate::state::new_id(),
                mods: profile
                    .mods
                    .into_iter()
                    .map(ModOrGroup::Individual)
                    .collect(),
            };
            new_profiles.push((name, new_profile));
        }

        Self {
            active_profile: legacy.active_profile,
            profiles: new_profiles.into_iter().collect(),
            groups: BTreeMap::default(),
            bitfix_scripts: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn old(version: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"version": version, "active_profile":"A",
            "profiles": {
                "A": {"mods":[
                    {"group_name":"Tools","enabled":true,"member_overrides":{"old-member":false}},
                    {"group_name":"Tools","enabled":false},
                    {"spec":{"url":"same"},"required":false,"priority":9},
                    {"spec":{"url":"same"},"required":false,"enabled":false}
                ]},
                "B": {"mods":[{"group_name":"Tools","enabled":true}]}
            }, "groups":{"Tools":{"description":"Tools help","mods":[
                {"spec":{"url":"shared"},"description":"Member help","member_id":"old-member","required":true,"enabled":true,"priority":7},
                {"spec":{"url":"shared"},"required":false,"enabled":false}
            ]}}
        })).unwrap()
    }

    fn strip_ids(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("id");
                for child in map.values_mut() {
                    strip_ids(child);
                }
            }
            Value::Array(items) => {
                for child in items {
                    strip_ids(child);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn migrate_preserves_order_duplicates_switches_and_reloads_identically() {
        for version in ["0.1.0", "0.2.0"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("mod_data.json");
            let bytes = old(version);
            fs::write(&path, &bytes).unwrap();
            let data = load(&path, &dir.path().join("profiles.json")).unwrap();
            assert_eq!(
                fs::read(dir.path().join("mod_data.json.pre-0.3.0.bak")).unwrap(),
                bytes
            );
            let original: ModData_v0_1_0 = serde_json::from_slice(&bytes).unwrap();
            let mut expected = serde_json::to_value(original).unwrap();
            let mut actual = serde_json::to_value(data.deref()).unwrap();
            strip_ids(&mut expected);
            strip_ids(&mut actual);
            assert_eq!(actual, expected);
            let saved = fs::read(&path).unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&saved).unwrap()["version"],
                VERSION
            );
            let again = load(&path, &dir.path().join("profiles.json")).unwrap();
            assert_eq!(
                serde_json::to_value(&again).unwrap(),
                serde_json::to_value(&data).unwrap()
            );
            assert_eq!(fs::read(&path).unwrap(), saved);
            let mut enabled = Vec::new();
            data.for_each_enabled_mod("A", |m| enabled.push(m.spec.url.clone()));
            assert_eq!(enabled, ["same"]);
        }
    }

    #[test]
    fn legacy_profiles_are_backed_up_and_retained() {
        for tagged in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("mod_data.json");
            let legacy = dir.path().join("profiles.json");
            let mut value = json!({"active_profile":"p", "profiles":{"p":{"mods":[
                {"spec":{"url":"a"}, "required":false, "enabled":false, "priority":4}
            ]}}});
            if tagged {
                value["version"] = json!("0.0.0");
            }
            let bytes = serde_json::to_vec(&value).unwrap();
            fs::write(&legacy, &bytes).unwrap();
            let data = load(&path, &legacy).unwrap();
            assert_eq!(data.profiles["p"].mods.len(), 1);
            assert_eq!(fs::read(&legacy).unwrap(), bytes);
            assert_eq!(
                fs::read(dir.path().join("profiles.json.pre-0.3.0.bak")).unwrap(),
                bytes
            );
            assert!(path.exists());
        }
    }

    #[test]
    fn unsupported_or_malformed_data_is_never_rewritten() {
        let (current, _) = decode(&old("0.1.0")).unwrap();
        let good = serde_json::to_value(current).unwrap();
        let mut missing = good.clone();
        missing["profiles"]["A"]
            .as_object_mut()
            .unwrap()
            .remove("id");
        let mut duplicate = good.clone();
        duplicate["profiles"]["B"]["id"] = duplicate["profiles"]["A"]["id"].clone();
        let mut bad_id = good.clone();
        bad_id["groups"]["Tools"]["id"] = json!("broken");
        let mut dangling = good.clone();
        dangling["groups"] = json!({});
        let mut invalid_version = good;
        invalid_version["version"] = json!(null);
        for bytes in [
            old("99.0.0"),
            b"{broken".to_vec(),
            serde_json::to_vec(&missing).unwrap(),
            serde_json::to_vec(&duplicate).unwrap(),
            serde_json::to_vec(&bad_id).unwrap(),
            serde_json::to_vec(&dangling).unwrap(),
            serde_json::to_vec(&invalid_version).unwrap(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("mod_data.json");
            fs::write(&path, &bytes).unwrap();
            assert!(load(&path, &dir.path().join("profiles.json")).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert!(!dir.path().join("mod_data.json.pre-0.3.0.bak").exists());
        }
    }

    #[test]
    fn interrupted_migration_reuses_matching_backup_and_preserves_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mod_data.json");
        let legacy_path = dir.path().join("profiles.json");
        let bytes = old("0.1.0");
        fs::write(&path, &bytes).unwrap();
        let backup_path = dir.path().join("mod_data.json.pre-0.3.0.bak");
        let second_backup = dir.path().join("mod_data.json.pre-0.3.0.1.bak");
        fs::write(&backup_path, b"an earlier original").unwrap();

        load(&path, &legacy_path).unwrap();
        assert_eq!(fs::read(&backup_path).unwrap(), b"an earlier original");
        assert_eq!(fs::read(&second_backup).unwrap(), bytes);

        // An interrupted retry must reuse the matching backup.
        fs::write(&path, &bytes).unwrap();
        load(&path, &legacy_path).unwrap();
        assert_eq!(fs::read(&backup_path).unwrap(), b"an earlier original");
        assert_eq!(fs::read(&second_backup).unwrap(), bytes);
        assert!(!dir.path().join("mod_data.json.pre-0.3.0.2.bak").exists());
    }

    #[test]
    fn version_switch_1_3_beta_1_3_beta_keeps_distinct_backups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mod_data.json");
        let legacy_path = dir.path().join("profiles.json");
        let first_legacy = old("0.1.0");
        fs::write(&path, &first_legacy).unwrap();

        // First beta launch migrates the original 1.3 configuration.
        load(&path, &legacy_path).unwrap();
        let initial_backup = dir.path().join("mod_data.json.pre-0.3.0.bak");
        assert_eq!(fs::read(&initial_backup).unwrap(), first_legacy);

        // Simulate 1.3 rewriting the legacy file with a modified mod switch.
        let mut revised: Value = serde_json::from_slice(&first_legacy).unwrap();
        revised["profiles"]["A"]["mods"][2]["enabled"] = json!(false);
        let second_legacy = serde_json::to_vec(&revised).unwrap();
        assert_ne!(first_legacy, second_legacy);
        fs::write(&path, &second_legacy).unwrap();

        // Beta must migrate again without replacing the first backup.
        let migrated = load(&path, &legacy_path).unwrap();
        let second_backup = dir.path().join("mod_data.json.pre-0.3.0.1.bak");
        assert_eq!(fs::read(&initial_backup).unwrap(), first_legacy);
        assert_eq!(fs::read(&second_backup).unwrap(), second_legacy);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap()["version"],
            VERSION
        );
        let mut enabled = Vec::new();
        migrated.for_each_enabled_mod("A", |m| enabled.push(m.spec.url.clone()));
        assert!(enabled.is_empty());

        // A normal beta restart must not create another migration backup.
        let reloaded = load(&path, &legacy_path).unwrap();
        assert_eq!(
            serde_json::to_value(&reloaded).unwrap(),
            serde_json::to_value(&migrated).unwrap()
        );
        assert!(!dir.path().join("mod_data.json.pre-0.3.0.2.bak").exists());

        // Yet another distinct 1.3 revision gets its own numbered backup.
        let mut revised_again: Value = serde_json::from_slice(&second_legacy).unwrap();
        revised_again["profiles"]["A"]["mods"][2]["enabled"] = json!(true);
        revised_again["profiles"]["A"]["mods"][2]["priority"] = json!(5);
        let third_legacy = serde_json::to_vec(&revised_again).unwrap();
        fs::write(&path, &third_legacy).unwrap();
        load(&path, &legacy_path).unwrap();
        assert_eq!(fs::read(&initial_backup).unwrap(), first_legacy);
        assert_eq!(fs::read(&second_backup).unwrap(), second_legacy);
        assert_eq!(
            fs::read(dir.path().join("mod_data.json.pre-0.3.0.2.bak")).unwrap(),
            third_legacy
        );
    }

    #[test]
    fn copy_profile_uses_fresh_occurrence_ids_and_retains_shared_switches() {
        let (data, _) = decode(&old("0.1.0")).unwrap();
        let original = &data.profiles["A"];
        let copy = original.duplicate();
        assert_ne!(copy.id, original.id);
        for (a, b) in original.mods.iter().zip(&copy.mods) {
            assert_ne!(a.id(), b.id());
        }
        let mut expected = serde_json::to_value(original).unwrap();
        let mut actual = serde_json::to_value(copy).unwrap();
        strip_ids(&mut expected);
        strip_ids(&mut actual);
        assert_eq!(actual, expected);
    }
    #[test]
    fn failed_backup_or_commit_leaves_original_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("profiles.json");
        let bytes = old("0.1.0");
        fs::write(&legacy, &bytes).unwrap();
        let backup_path = dir.path().join("profiles.json.pre-0.3.0.bak");
        fs::create_dir(&backup_path).unwrap();
        let path = dir.path().join("mod_data.json");
        assert!(load(&path, &legacy).is_err());
        assert!(!path.exists());
        assert_eq!(fs::read(&legacy).unwrap(), bytes);
        fs::remove_dir(&backup_path).unwrap();
        let bad_target = dir.path().join("missing-directory/mod_data.json");
        assert!(load(&bad_target, &legacy).is_err());
        assert!(!bad_target.exists());
        assert_eq!(fs::read(&legacy).unwrap(), bytes);
        assert_eq!(fs::read(&backup_path).unwrap(), bytes);
    }
    #[test]
    fn first_run_preset_has_valid_persistent_ids_and_is_not_reapplied() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = crate::Dirs::from_path(dir.path()).unwrap();
        let state = State::init(dirs).unwrap();
        let original = serde_json::to_value(state.mod_data.deref()).unwrap();
        assert_eq!(original["version"], VERSION);
        validate_ids(&original).unwrap();
        drop(state);
        let reloaded = State::init(crate::Dirs::from_path(dir.path()).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(reloaded.mod_data.deref()).unwrap(),
            original
        );
        assert!(
            !dir.path()
                .join("config/mod_data.json.pre-0.3.0.bak")
                .exists()
        );
    }
}
