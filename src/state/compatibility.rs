//! Native Mintfixed state is authoritative. Compatibility copies are regenerated
//! on every native save; external data is archived, never automatically imported.
use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{io::Write, path::Path};

const BASELINE: &str = "mintfixed-compatibility.json";
const SHARED_CONFIG: &str = "config.json";
const SHARED_MOD_DATA: &str = "mod_data.json";

pub fn native_config_path(dir: &Path) -> PathBuf {
    dir.join("mintfixed-config.json")
}

pub fn native_mod_data_path(dir: &Path) -> PathBuf {
    dir.join("mintfixed-mod_data.json")
}

pub(super) fn baseline_exists(dir: &Path) -> Result<bool, StateError> {
    Ok(dir.join(BASELINE).try_exists()?)
}

pub(crate) fn optional_read(path: &Path) -> Result<Option<Vec<u8>>, StateError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn write_bytes(path: &Path, bytes: &[u8], replace: bool) -> Result<(), StateError> {
    let parent = path
        .parent()
        .ok_or_else(|| validation::invalid("Missing configuration parent"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    if replace {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    Ok(())
}

pub(crate) fn create_native(path: &Path, value: &impl Serialize) -> Result<(), StateError> {
    let bytes = serde_json::to_vec_pretty(value).context(CfgSerializationFailedSnafu)?;
    write_bytes(path, &bytes, false)
}

fn digest(bytes: &[u8]) -> String {
    // JSON object order and whitespace are not meaningful external changes.
    let mut hash = Sha256::new();
    if let Ok(mut value) = serde_json::from_slice::<Value>(bytes) {
        value.sort_all_objects();
        hash.update(b"json\0");
        hash.update(value.to_string().as_bytes());
    } else {
        hash.update(b"raw\0");
        hash.update(bytes);
    }
    hex::encode(hash.finalize())
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Baseline {
    version: u32,
    config: Option<String>,
    mod_data: Option<String>,
}

struct SharedFiles {
    config: Option<Vec<u8>>,
    mod_data: Option<Vec<u8>>,
}

impl SharedFiles {
    fn read(dir: &Path) -> Result<Self, StateError> {
        Ok(Self {
            config: optional_read(&dir.join(SHARED_CONFIG))?,
            mod_data: optional_read(&dir.join(SHARED_MOD_DATA))?,
        })
    }

    fn baseline(&self) -> Baseline {
        Baseline {
            version: 1,
            config: self.config.as_deref().map(digest),
            mod_data: self.mod_data.as_deref().map(digest),
        }
    }
}

pub(super) fn initialize_baseline(dir: &Path) -> Result<(), StateError> {
    if !baseline_exists(dir)? {
        create_native(&dir.join(BASELINE), &SharedFiles::read(dir)?.baseline())?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedStatus {
    pub config_changed: bool,
    pub mod_data_changed: bool,
    pub shared_config_exists: bool,
    pub shared_mod_data_exists: bool,
}

impl SharedStatus {
    pub fn changed(self) -> bool {
        self.config_changed || self.mod_data_changed
    }
}

pub fn status(dir: &Path) -> Result<SharedStatus, StateError> {
    let baseline: Baseline = serde_json::from_slice(&fs::read(dir.join(BASELINE))?)
        .context(CfgDeserializationFailedSnafu)?;
    if !matches!(baseline.version, 1 | 2) {
        return Err(validation::invalid(
            "Unsupported compatibility baseline version",
        ));
    }
    let current = SharedFiles::read(dir)?.baseline();
    Ok(SharedStatus {
        config_changed: baseline.config != current.config,
        mod_data_changed: baseline.mod_data != current.mod_data,
        shared_config_exists: current.config.is_some(),
        shared_mod_data_exists: current.mod_data.is_some(),
    })
}

fn project_mod(member: &ModConfig, enabled: bool) -> Value {
    json!({
        "spec": &member.spec,
        "required": member.required,
        "enabled": enabled,
        "priority": member.priority,
    })
}

fn legacy_import_projection(data: &ModData_v0_1_0) -> Result<Value, StateError> {
    validation::validate_links(data)?;
    let mut groups = BTreeMap::new();
    for (name, group) in &data.groups {
        let mods: Vec<_> = group
            .mods
            .iter()
            .map(|m| project_mod(m, m.enabled))
            .collect();
        groups.insert(name.clone(), json!({"mods": mods}));
    }
    let mut profiles = BTreeMap::new();
    for (name, profile) in &data.profiles {
        let mut mods = Vec::new();
        for row in &profile.mods {
            match row {
                ModOrGroup::Individual(member) => mods.push(project_mod(member, member.enabled)),
                ModOrGroup::Group {
                    group_name,
                    enabled,
                    member_overrides,
                    ..
                } => {
                    if member_overrides.is_empty() {
                        mods.push(json!({"group_name": group_name, "enabled": enabled}));
                    } else {
                        // Older formats cannot represent per-occurrence overrides.
                        // Flatten only this occurrence in the exported copy, preserving order.
                        for member in &data.groups[group_name].mods {
                            mods.push(project_mod(
                                member,
                                *enabled && member_overrides.enabled(member),
                            ));
                        }
                    }
                }
            }
        }
        profiles.insert(name.clone(), json!({"mods": mods}));
    }
    Ok(json!({
        "version": "0.1.0",
        "active_profile": &data.active_profile,
        "profiles": profiles,
        "groups": groups,
    }))
}

fn archive(dir: &Path, shared: &SharedFiles) -> Result<(), StateError> {
    if shared.config.is_none() && shared.mod_data.is_none() {
        return Ok(());
    }
    let root = dir.join("mintfixed-compatibility-backups");
    fs::create_dir_all(&root)?;
    // A private temporary directory; keep even if a later operation fails.
    let backup = tempfile::Builder::new()
        .prefix("export-")
        .tempdir_in(root)?
        .keep();
    for (name, bytes) in [
        (SHARED_CONFIG, &shared.config),
        (SHARED_MOD_DATA, &shared.mod_data),
    ] {
        if let Some(bytes) = bytes {
            write_bytes(&backup.join(name), bytes, false)?;
        }
    }
    Ok(())
}

pub(crate) fn replace_shared(
    dir: &Path,
    name: &str,
    old: &Option<Vec<u8>>,
    new: &[u8],
) -> Result<(), StateError> {
    let path = dir.join(name);
    if &optional_read(&path)? != old {
        return Err(validation::invalid(format!(
            "Shared {name} changed during export; retry after closing other managers"
        )));
    }
    if old.as_deref() != Some(new) {
        write_bytes(&path, new, old.is_some())?;
    }
    Ok(())
}

// A v1 baseline may have been recorded before the first compatible export.
// A v2 baseline records only copies actually published by this implementation.
fn mirror_baseline(dir: &Path) -> Result<Baseline, StateError> {
    let mut baseline: Baseline = serde_json::from_slice(&fs::read(dir.join(BASELINE))?)
        .context(CfgDeserializationFailedSnafu)?;
    match baseline.version {
        1 => {
            baseline.version = 2;
            baseline.config = None;
            baseline.mod_data = None;
        }
        2 => {}
        _ => {
            return Err(validation::invalid(
                "Unsupported compatibility baseline version",
            ));
        }
    }
    Ok(baseline)
}

/// Publish one compatibility copy after the native file was committed.
/// A changed external file is archived before replacement. The other file's
/// baseline is retained, including across interrupted or partial saves.
fn mirror_file(native_path: &Path, name: &str) -> Result<(), StateError> {
    // Serialize baseline updates made by the two wrappers within this process.
    // External tools do not participate in this lock.
    static MIRROR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = MIRROR_LOCK
        .lock()
        .map_err(|_| validation::invalid("Compatibility writer lock poisoned"))?;
    let dir = native_path
        .parent()
        .ok_or_else(|| validation::invalid("Missing configuration parent"))?;
    let mut baseline = mirror_baseline(dir)?;
    let slot = match name {
        SHARED_CONFIG => &mut baseline.config,
        SHARED_MOD_DATA => &mut baseline.mod_data,
        _ => return Err(validation::invalid("Unknown compatibility file")),
    };
    let path = dir.join(name);
    // Publish the exact bytes that the native save committed.
    let new = fs::read(native_path)?;
    let new_digest = digest(&new);
    let old = optional_read(&path)?;
    let old_digest = old.as_deref().map(digest);
    if old_digest.as_ref() != Some(&new_digest) && old_digest != *slot && old.is_some() {
        // Archive only the affected file, not unrelated settings on every edit.
        let shared = SharedFiles {
            config: if name == SHARED_CONFIG {
                old.clone()
            } else {
                None
            },
            mod_data: if name == SHARED_MOD_DATA {
                old.clone()
            } else {
                None
            },
        };
        archive(dir, &shared)?;
        tracing::warn!(
            file = name,
            "Archived external shared configuration before automatic replacement"
        );
    }
    replace_shared(dir, name, &old, &new)?;
    if optional_read(&path)?.as_deref() != Some(new.as_slice()) {
        return Err(validation::invalid(
            "Shared configuration changed during automatic synchronization",
        ));
    }
    if slot.as_ref() != Some(&new_digest) {
        *slot = Some(new_digest);
        config::write_atomic(&dir.join(BASELINE), &baseline)?;
    }
    Ok(())
}

pub(super) fn mirror_config(
    path: &Path,
    _config: &VersionAnnotatedConfig,
) -> Result<(), StateError> {
    mirror_file(path, SHARED_CONFIG)
}

pub(super) fn mirror_mod_data(
    path: &Path,
    _data: &VersionAnnotatedModData,
) -> Result<(), StateError> {
    mirror_file(path, SHARED_MOD_DATA)
}

/// Retry both copies explicitly; unlike routine saves, report mirror failures
/// to the caller without implying that the authoritative native save failed.
pub fn export(state: &State) -> Result<(), StateError> {
    let config = state.config.save_with_shared_result();
    let mod_data = state.mod_data.save_with_shared_result();
    config??;
    mod_data??;
    Ok(())
}

/// Compare shared bytes against the committed native files, not just the
/// previous baseline: even equivalent JSON must be an exact copy after a save.
pub fn sync_status(state: &State) -> Result<SharedStatus, StateError> {
    let dir = &state.dirs.config_dir;
    mirror_baseline(dir)?;
    let current = SharedFiles::read(dir)?;
    let config = fs::read(native_config_path(dir))?;
    let mods = fs::read(native_mod_data_path(dir))?;
    Ok(SharedStatus {
        config_changed: current.config.as_deref() != Some(config.as_slice()),
        mod_data_changed: current.mod_data.as_deref() != Some(mods.as_slice()),
        shared_config_exists: current.config.is_some(),
        shared_mod_data_exists: current.mod_data.is_some(),
    })
}

fn unique_name<T>(name: &str, existing: &BTreeMap<String, T>) -> String {
    let base = format!("{name} (shared import)");
    if !existing.contains_key(&base) {
        return base;
    }
    for suffix in 2.. {
        let candidate = format!("{base} {suffix}");
        if !existing.contains_key(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn merge_copies(native: &ModData_v0_1_0, bytes: &[u8]) -> Result<ModData_v0_1_0, StateError> {
    let (decoded, _) = migration::decode(bytes)?;
    // Re-project and decode to generate independent IDs and avoid copying native
    // metadata or Lua scripts from an untrusted shared file.
    let projected = serde_json::to_vec(&legacy_import_projection(&decoded)?)
        .context(CfgSerializationFailedSnafu)?;
    let (decoded, _) = migration::decode(&projected)?;
    let VersionAnnotatedModData::V0_3_0(imported) = decoded else {
        return Err(validation::invalid("Unexpected imported mod data version"));
    };
    let mut merged = native.clone();
    let mut group_names = BTreeMap::new();
    for (name, group) in imported.groups {
        let new_name = unique_name(&name, &merged.groups);
        group_names.insert(name, new_name.clone());
        merged.groups.insert(new_name, group);
    }
    for (name, mut profile) in imported.profiles {
        for row in &mut profile.mods {
            if let ModOrGroup::Group { group_name, .. } = row {
                *group_name = group_names
                    .get(group_name)
                    .ok_or_else(|| validation::invalid("Imported group missing"))?
                    .clone();
            }
        }
        let new_name = unique_name(&name, &merged.profiles);
        merged.profiles.insert(new_name, profile);
    }
    validation::validate_links(&merged)?;
    validation::validate_ids(&serde_json::to_value(&merged).context(CfgSerializationFailedSnafu)?)?;
    Ok(merged)
}

/// Import copies, not replacements. Existing profiles, groups, and settings are untouched.
pub fn import_profiles(state: &mut State) -> Result<(), StateError> {
    let bytes = fs::read(state.dirs.config_dir.join(SHARED_MOD_DATA))?;
    let merged = merge_copies(&state.mod_data, &bytes)?;
    let previous = (**state.mod_data).clone();
    **state.mod_data = merged;
    if let Err(error) = state.mod_data.save() {
        **state.mod_data = previous;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_config_baseline_distinguishes_changes_from_formatting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SHARED_CONFIG);
        fs::write(&path, br#"{"a":1,"b":2}"#).unwrap();
        initialize_baseline(dir.path()).unwrap();
        fs::write(&path, br#"{ "b": 2, "a": 1 }"#).unwrap();
        assert!(!status(dir.path()).unwrap().changed());
        fs::write(&path, br#"{"a":2,"b":2}"#).unwrap();
        assert!(status(dir.path()).unwrap().config_changed);
        initialize_baseline(dir.path()).unwrap();
        assert!(status(dir.path()).unwrap().config_changed);
        fs::remove_file(path).unwrap();
        assert!(status(dir.path()).unwrap().config_changed);
    }

    #[test]
    fn dual_config_native_creation_never_replaces_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = native_config_path(dir.path());
        create_native(&path, &json!({"one": 1})).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(create_native(&path, &json!({"two": 2})).is_err());
        assert_eq!(fs::read(path).unwrap(), before);
    }

    #[test]
    fn dual_config_export_does_not_replace_changed_shared_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SHARED_CONFIG);
        fs::write(&path, b"first").unwrap();
        let old = SharedFiles::read(dir.path()).unwrap();
        archive(dir.path(), &old).unwrap();
        fs::write(&path, b"external change").unwrap();
        assert!(replace_shared(dir.path(), SHARED_CONFIG, &old.config, b"export").is_err());
        assert_eq!(fs::read(path).unwrap(), b"external change");
        let backups = dir.path().join("mintfixed-compatibility-backups");
        let backup = fs::read_dir(backups)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read(backup.join(SHARED_CONFIG)).unwrap(), b"first");
    }

    #[test]
    fn dual_config_import_preserves_existing_ids_and_active_profile() {
        let native = ModData_v0_1_0::default();
        let original_id = native.profiles["default"].id.clone();
        let shared = br#"{"version":"0.2.0","active_profile":"default","profiles":{"default":{"mods":[{"group_name":"G","enabled":true}]}},"groups":{"G":{"mods":[{"spec":{"url":"a"},"required":false,"enabled":true}]}}}"#;
        let merged = merge_copies(&native, shared).unwrap();
        assert_eq!(merged.active_profile, "default");
        assert_eq!(merged.profiles["default"].id, original_id);
        let copied = &merged.profiles["default (shared import)"];
        assert_ne!(copied.id, original_id);
        assert!(
            matches!(&copied.mods[0], ModOrGroup::Group { group_name, .. } if group_name == "G (shared import)")
        );
        assert!(merge_copies(&native, b"invalid").is_err());
    }

    #[test]
    fn dual_config_legacy_import_projection_remains_decodable() {
        let native = ModData_v0_1_0::default();
        let projected = legacy_import_projection(&native).unwrap();
        assert_eq!(projected["version"], "0.1.0");
        assert!(projected.get("bitfix_scripts").is_none());
        assert!(projected["profiles"]["default"].get("id").is_none());
        assert!(migration::decode(&serde_json::to_vec(&projected).unwrap()).is_ok());
    }

    fn backup_contains(dir: &Path, name: &str, expected: &[u8]) -> bool {
        fs::read_dir(dir.join("mintfixed-compatibility-backups"))
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| fs::read(entry.path().join(name)).is_ok_and(|bytes| bytes == expected))
    }

    #[test]
    fn dual_config_state_migration_and_external_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = Dirs::from_path(dir.path()).unwrap();
        let config_dir = dirs.config_dir.clone();
        let mut config = VersionAnnotatedConfig::default();
        config.bitfix_enabled = true;
        let native = VersionAnnotatedModData::default();
        let old_config = serde_json::to_vec(&config).unwrap();
        let old_data = serde_json::to_vec(&native).unwrap();
        fs::write(config_dir.join(SHARED_CONFIG), &old_config).unwrap();
        fs::write(config_dir.join(SHARED_MOD_DATA), &old_data).unwrap();
        let state = State::init(dirs).unwrap();
        let profile_id = state.mod_data.profiles["default"].id.clone();
        assert!(state.config.bitfix_enabled);
        assert!(!sync_status(&state).unwrap().changed());
        assert_eq!(
            fs::read(config_dir.join(SHARED_CONFIG)).unwrap(),
            fs::read(native_config_path(&config_dir)).unwrap()
        );
        assert_eq!(
            fs::read(config_dir.join(SHARED_MOD_DATA)).unwrap(),
            fs::read(native_mod_data_path(&config_dir)).unwrap()
        );
        drop(state);
        fs::write(config_dir.join(SHARED_CONFIG), b"corrupt external config").unwrap();
        fs::write(
            config_dir.join(SHARED_MOD_DATA),
            b"corrupt external profiles",
        )
        .unwrap();
        let state = State::init(Dirs::from_path(dir.path()).unwrap()).unwrap();
        assert!(state.config.bitfix_enabled);
        assert_eq!(state.mod_data.profiles["default"].id, profile_id);
        assert!(!status(&config_dir).unwrap().changed());
        assert!(!sync_status(&state).unwrap().changed());
        assert!(backup_contains(
            &config_dir,
            SHARED_CONFIG,
            b"corrupt external config"
        ));
        assert!(backup_contains(
            &config_dir,
            SHARED_MOD_DATA,
            b"corrupt external profiles"
        ));
        drop(state);
        fs::remove_file(native_mod_data_path(&config_dir)).unwrap();
        assert!(State::init(Dirs::from_path(dir.path()).unwrap()).is_err());
    }

    #[test]
    fn dual_config_automatic_saves_and_drop_mirror_corresponding_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        initialize_baseline(root).unwrap();
        let mut config =
            ConfigWrapper::new(native_config_path(root), VersionAnnotatedConfig::default())
                .with_shared_writer(mirror_config);
        let mut mods = ConfigWrapper::new(
            native_mod_data_path(root),
            VersionAnnotatedModData::default(),
        )
        .with_shared_writer(mirror_mod_data);
        config.save().unwrap();
        mods.save().unwrap();
        let original_mods = fs::read(root.join(SHARED_MOD_DATA)).unwrap();
        config.gui_theme = Some(GuiTheme::Light);
        config.save().unwrap();
        assert_eq!(fs::read(root.join(SHARED_MOD_DATA)).unwrap(), original_mods);
        let shared_config: Value =
            serde_json::from_slice(&fs::read(root.join(SHARED_CONFIG)).unwrap()).unwrap();
        assert_eq!(shared_config["gui_theme"], "Light");
        assert_eq!(
            fs::read(root.join(SHARED_CONFIG)).unwrap(),
            fs::read(native_config_path(root)).unwrap()
        );
        mods.profiles.insert("New".into(), Default::default());
        mods.save().unwrap();
        let shared_mods: Value =
            serde_json::from_slice(&fs::read(root.join(SHARED_MOD_DATA)).unwrap()).unwrap();
        assert_eq!(shared_mods["version"], "0.3.0");
        assert!(shared_mods["profiles"]["New"].get("id").is_some());
        assert_eq!(
            fs::read(root.join(SHARED_MOD_DATA)).unwrap(),
            fs::read(native_mod_data_path(root)).unwrap()
        );
        assert!(!root.join("mintfixed-compatibility-backups").exists());
        assert!(!status(root).unwrap().changed());
        config.gui_theme = Some(GuiTheme::Dark);
        drop(config);
        let saved: Value =
            serde_json::from_slice(&fs::read(root.join(SHARED_CONFIG)).unwrap()).unwrap();
        assert_eq!(saved["gui_theme"], "Dark");
        assert_eq!(
            fs::read(root.join(SHARED_CONFIG)).unwrap(),
            fs::read(native_config_path(root)).unwrap()
        );
    }

    #[test]
    fn dual_config_automatic_backup_only_for_meaningful_external_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        initialize_baseline(root).unwrap();
        let mut config =
            ConfigWrapper::new(native_config_path(root), VersionAnnotatedConfig::default())
                .with_shared_writer(mirror_config);
        config.save().unwrap();
        let shared = root.join(SHARED_CONFIG);
        let original: Value = serde_json::from_slice(&fs::read(&shared).unwrap()).unwrap();
        fs::write(&shared, serde_json::to_vec(&original).unwrap()).unwrap();
        config.save().unwrap();
        assert!(!root.join("mintfixed-compatibility-backups").exists());
        assert_eq!(
            fs::read(&shared).unwrap(),
            fs::read(native_config_path(root)).unwrap()
        );
        fs::write(&shared, b"external change").unwrap();
        config.bitfix_enabled = true;
        config.save().unwrap();
        assert!(backup_contains(root, SHARED_CONFIG, b"external change"));
        let saved: Value = serde_json::from_slice(&fs::read(&shared).unwrap()).unwrap();
        assert_eq!(saved["bitfix_enabled"], true);
        assert_eq!(
            fs::read(&shared).unwrap(),
            fs::read(native_config_path(root)).unwrap()
        );
        let backups = root.join("mintfixed-compatibility-backups");
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);
        config.save().unwrap();
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);
        fs::remove_file(&shared).unwrap();
        config.save().unwrap();
        assert!(shared.is_file());
    }

    #[test]
    fn dual_config_automatic_mirror_failure_preserves_native_commit_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        initialize_baseline(root).unwrap();
        let mut config =
            ConfigWrapper::new(native_config_path(root), VersionAnnotatedConfig::default())
                .with_shared_writer(mirror_config);
        fs::create_dir(root.join(SHARED_CONFIG)).unwrap();
        config.bitfix_enabled = true;
        assert!(config.save().is_ok());
        assert!(config.save_with_shared_result().unwrap().is_err());
        let saved: Value =
            serde_json::from_slice(&fs::read(native_config_path(root)).unwrap()).unwrap();
        assert_eq!(saved["bitfix_enabled"], true);
        fs::remove_dir(root.join(SHARED_CONFIG)).unwrap();
        config.save_with_shared_result().unwrap().unwrap();
        assert!(root.join(SHARED_CONFIG).is_file());
    }

    #[test]
    fn dual_config_exact_upgrade_replaces_old_projection_without_spurious_backup() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let config_path = native_config_path(root);
        let mods_path = native_mod_data_path(root);
        let mut native_config = VersionAnnotatedConfig::default();
        native_config.bitfix_enabled = true;
        let native_mods = VersionAnnotatedModData::default();
        create_native(&config_path, &native_config).unwrap();
        create_native(&mods_path, &native_mods).unwrap();
        fs::write(root.join(SHARED_CONFIG), br#"{"version":"0.0.0"}"#).unwrap();
        fs::write(
            root.join(SHARED_MOD_DATA),
            serde_json::to_vec(&legacy_import_projection(&native_mods).unwrap()).unwrap(),
        )
        .unwrap();
        let mut baseline = SharedFiles::read(root).unwrap().baseline();
        baseline.version = 2;
        config::write_atomic(&root.join(BASELINE), &baseline).unwrap();
        let config =
            ConfigWrapper::new(&config_path, native_config).with_shared_writer(mirror_config);
        let mods = ConfigWrapper::new(&mods_path, native_mods).with_shared_writer(mirror_mod_data);
        config.save().unwrap();
        mods.save().unwrap();
        assert_eq!(
            fs::read(root.join(SHARED_CONFIG)).unwrap(),
            fs::read(&config_path).unwrap()
        );
        assert_eq!(
            fs::read(root.join(SHARED_MOD_DATA)).unwrap(),
            fs::read(&mods_path).unwrap()
        );
        assert!(!root.join("mintfixed-compatibility-backups").exists());
        assert!(!status(root).unwrap().changed());
    }

    #[test]
    fn dual_config_automatic_native_failure_never_publishes_shared_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        initialize_baseline(root).unwrap();
        fs::write(root.join(SHARED_CONFIG), b"keep me").unwrap();
        fs::create_dir(native_config_path(root)).unwrap();
        let config =
            ConfigWrapper::new(native_config_path(root), VersionAnnotatedConfig::default())
                .with_shared_writer(mirror_config);
        assert!(config.save().is_err());
        assert_eq!(fs::read(root.join(SHARED_CONFIG)).unwrap(), b"keep me");
        drop(config);
        assert_eq!(fs::read(root.join(SHARED_CONFIG)).unwrap(), b"keep me");
    }
}
