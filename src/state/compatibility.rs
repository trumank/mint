//! Native Mintfixed state is authoritative. Compatibility copies are regenerated
//! on every native save; external data is archived, never automatically imported.
use super::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{io::Write, path::Path};

const BASELINE: &str = "mintfixed-compatibility.json";
const INITIALIZING: &str = "mintfixed-initializing.json";
const BACKUP_LIMIT: usize = 50;

#[derive(Serialize, Deserialize)]
struct Initialization {
    version: u32,
    config: Vec<u8>,
    mod_data: Vec<u8>,
}

/// Snapshot both initial files before creating either native destination.
pub(super) fn begin_initialization(
    dir: &Path,
    config: &VersionAnnotatedConfig,
    mods: &VersionAnnotatedModData,
) -> Result<(), StateError> {
    let snapshot = Initialization {
        version: 1,
        config: serde_json::to_vec_pretty(config).context(CfgSerializationFailedSnafu)?,
        mod_data: serde_json::to_vec_pretty(mods).context(CfgSerializationFailedSnafu)?,
    };
    create_native(&dir.join(INITIALIZING), &snapshot)?;
    resume_initialization(dir)
}

pub(super) fn resume_initialization(dir: &Path) -> Result<(), StateError> {
    let marker = dir.join(INITIALIZING);
    let Some(bytes) = optional_read(&marker)? else {
        return Ok(());
    };
    let snapshot: Initialization =
        serde_json::from_slice(&bytes).context(CfgDeserializationFailedSnafu)?;
    if snapshot.version != 1 {
        return Err(validation::invalid("Unsupported initialization journal"));
    }
    // Validate the entire snapshot before creating anything.
    let cfg: VersionAnnotatedConfig =
        serde_json::from_slice(&snapshot.config).context(CfgDeserializationFailedSnafu)?;
    if matches!(cfg, VersionAnnotatedConfig::Unsupported) {
        return Err(validation::invalid(
            "Unsupported initialization configuration",
        ));
    }
    migration::decode(&snapshot.mod_data)?;
    let files = [
        (native_config_path(dir), snapshot.config),
        (native_mod_data_path(dir), snapshot.mod_data),
    ];
    for (path, expected) in &files {
        if let Some(actual) = optional_read(path)?
            && actual.as_slice() != expected.as_slice()
        {
            return Err(validation::invalid(
                "Native file differs from interrupted initialization; manual recovery required",
            ));
        }
    }
    for (path, expected) in &files {
        match optional_read(path)? {
            None => write_bytes(path, expected, false)?,
            Some(actual) if actual.as_slice() == expected.as_slice() => {}
            Some(_) => {
                return Err(validation::invalid(
                    "Native file changed during initialization",
                ));
            }
        }
    }
    ensure_baseline(dir)?;
    fs::remove_file(marker)?;
    Ok(())
}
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_config: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_mod_data: Option<String>,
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
            pending_config: None,
            pending_mod_data: None,
        }
    }
}

#[cfg(test)]
pub(super) fn initialize_baseline(dir: &Path) -> Result<(), StateError> {
    if !baseline_exists(dir)? {
        create_native(&dir.join(BASELINE), &SharedFiles::read(dir)?.baseline())?;
    }
    Ok(())
}

fn empty_baseline() -> Baseline {
    Baseline {
        version: 2,
        config: None,
        mod_data: None,
        pending_config: None,
        pending_mod_data: None,
    }
}

pub(super) fn ensure_baseline(dir: &Path) -> Result<(), StateError> {
    if !baseline_exists(dir)? {
        create_native(&dir.join(BASELINE), &empty_baseline())?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedStatus {
    pub config_changed: bool,
    pub mod_data_changed: bool,
    pub shared_config_exists: bool,
    pub shared_mod_data_exists: bool,
    pub cache_changed: bool,
    pub shared_cache_exists: bool,
}

impl SharedStatus {
    pub fn changed(self) -> bool {
        self.config_changed || self.mod_data_changed || self.cache_changed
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
        cache_changed: false,
        shared_cache_exists: false,
    })
}

fn backup_dir(dir: &Path) -> Result<PathBuf, StateError> {
    let root = dir.join("mintfixed-compatibility-backups");
    fs::create_dir_all(&root)?;
    let backup = tempfile::Builder::new()
        .prefix("export-")
        .tempdir_in(root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(backup.path(), std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(backup.keep())
}

fn archive(dir: &Path, shared: &SharedFiles) -> Result<(), StateError> {
    if shared.config.is_none() && shared.mod_data.is_none() {
        return Ok(());
    }
    let backup = backup_dir(dir)?;
    for (name, bytes) in [
        (SHARED_CONFIG, &shared.config),
        (SHARED_MOD_DATA, &shared.mod_data),
    ] {
        if let Some(bytes) = bytes {
            write_bytes(&backup.join(name), bytes, false)?;
        }
    }
    prune_backups(dir, &backup);
    Ok(())
}

/// Only directories created by this feature with known regular files are eligible.
/// Never follow symlinks or delete unrelated user files. Keep the just-created backup.
fn prune_backups(dir: &Path, keep: &Path) {
    let root = dir.join("mintfixed-compatibility-backups");
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut backups = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_name().to_string_lossy().starts_with("export-")
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let Ok(contents) = fs::read_dir(&path) else {
            continue;
        };
        let contents: Vec<_> = contents.collect::<Result<Vec<_>, _>>().unwrap_or_default();
        if contents.is_empty()
            || !contents.iter().all(|e| {
                e.file_type().is_ok_and(|t| t.is_file())
                    && matches!(
                        e.file_name().to_str(),
                        Some(SHARED_CONFIG | SHARED_MOD_DATA | BASELINE)
                    )
            })
        {
            continue;
        }
        if let Ok(time) = entry.metadata().and_then(|m| m.modified()) {
            backups.push((time, path));
        }
    }
    backups.sort_by(|a, b| b.cmp(a));
    let excess = backups.len().saturating_sub(BACKUP_LIMIT);
    for (_, path) in backups
        .into_iter()
        .rev()
        .filter(|(_, path)| path != keep)
        .take(excess)
    {
        // Recheck each path; remove only known files, not a recursive directory tree.
        for name in [SHARED_CONFIG, SHARED_MOD_DATA, BASELINE] {
            let file = path.join(name);
            if fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
                let _ = fs::remove_file(file);
            }
        }
        if let Err(error) = fs::remove_dir(&path) {
            tracing::warn!(%error, "Could not prune configuration backup");
        }
    }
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
    let bytes = fs::read(dir.join(BASELINE))?;
    let value = serde_json::from_slice::<Value>(&bytes).ok();
    if let Some(version) = value
        .as_ref()
        .and_then(|v| v.get("version"))
        .and_then(Value::as_u64)
        && !matches!(version, 1 | 2)
    {
        return Err(validation::invalid(
            "Unsupported compatibility baseline version",
        ));
    }
    let mut baseline: Baseline =
        serde_json::from_slice(&bytes).context(CfgDeserializationFailedSnafu)?;
    match baseline.version {
        1 => {
            baseline = empty_baseline();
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

fn recover_baseline(dir: &Path) -> Result<Baseline, StateError> {
    match mirror_baseline(dir) {
        Ok(baseline) => Ok(baseline),
        Err(StateError::CfgDeserializationFailed { .. }) => {
            // Preserve the damaged metadata AND both shared files before resetting trust.
            let bytes = fs::read(dir.join(BASELINE))?;
            let shared = SharedFiles::read(dir)?;
            let backup = backup_dir(dir)?;
            write_bytes(&backup.join(BASELINE), &bytes, false)?;
            for (name, data) in [
                (SHARED_CONFIG, &shared.config),
                (SHARED_MOD_DATA, &shared.mod_data),
            ] {
                if let Some(data) = data {
                    write_bytes(&backup.join(name), data, false)?;
                }
            }
            let mut baseline = empty_baseline();
            baseline.config = shared.config.as_deref().map(digest);
            baseline.mod_data = shared.mod_data.as_deref().map(digest);
            config::write_atomic(&dir.join(BASELINE), &baseline)?;
            prune_backups(dir, &backup);
            Ok(baseline)
        }
        Err(error) => Err(error),
    }
}

/// Publish one compatibility copy after the native file was committed.
/// A changed external file is archived before replacement. The other file's
/// baseline is retained, including across interrupted or partial saves.
fn mirror_file(native_path: &Path, name: &str) -> Result<(), StateError> {
    static MIRROR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = MIRROR_LOCK
        .lock()
        .map_err(|_| validation::invalid("Mirror lock poisoned"))?;
    let dir = native_path
        .parent()
        .ok_or_else(|| validation::invalid("Missing configuration parent"))?;
    let mut baseline = recover_baseline(dir)?;
    let (published, pending) = match name {
        SHARED_CONFIG => (&baseline.config, &baseline.pending_config),
        SHARED_MOD_DATA => (&baseline.mod_data, &baseline.pending_mod_data),
        _ => return Err(validation::invalid("Unknown compatibility file")),
    };
    let path = dir.join(name);
    let new = fs::read(native_path)?;
    let new_digest = digest(&new);
    let old = optional_read(&path)?;
    let old_digest = old.as_deref().map(digest);
    if old_digest.as_ref() != Some(&new_digest)
        && old_digest.as_ref() != published.as_ref()
        && old_digest.as_ref() != pending.as_ref()
        && old.is_some()
    {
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
    if old.as_deref() != Some(new.as_slice()) {
        // Remember the last actual publication if an earlier commit was interrupted.
        if old_digest.as_ref() == pending.as_ref() && pending.is_some() {
            match name {
                SHARED_CONFIG => baseline.config = old_digest.clone(),
                _ => baseline.mod_data = old_digest.clone(),
            }
        }
        match name {
            SHARED_CONFIG => baseline.pending_config = Some(new_digest.clone()),
            _ => baseline.pending_mod_data = Some(new_digest.clone()),
        }
        config::write_atomic(&dir.join(BASELINE), &baseline)?;
        replace_shared(dir, name, &old, &new)?;
    }
    if optional_read(&path)?.as_deref() != Some(new.as_slice()) {
        return Err(validation::invalid(
            "Shared configuration changed during automatic synchronization",
        ));
    }
    let (published, pending) = match name {
        SHARED_CONFIG => (&mut baseline.config, &mut baseline.pending_config),
        _ => (&mut baseline.mod_data, &mut baseline.pending_mod_data),
    };
    if published.as_ref() != Some(&new_digest) || pending.is_some() {
        *published = Some(new_digest);
        *pending = None;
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

/// Retry all three copies explicitly; unlike routine saves, report mirror failures
/// to the caller without implying that the authoritative native save failed.
pub fn export(state: &State) -> Result<(), StateError> {
    let config = state.config.save_with_shared_result();
    let mod_data = state.mod_data.save_with_shared_result();
    let cache = state.store.synchronize_shared_cache();
    config??;
    mod_data??;
    cache?;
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
    let (cache_changed, shared_cache_exists) = state.store.shared_cache_status()?;
    Ok(SharedStatus {
        config_changed: current.config.as_deref() != Some(config.as_slice()),
        mod_data_changed: current.mod_data.as_deref() != Some(mods.as_slice()),
        shared_config_exists: current.config.is_some(),
        shared_mod_data_exists: current.mod_data.is_some(),
        cache_changed,
        shared_cache_exists,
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
    let VersionAnnotatedModData::V0_3_0(imported) = decoded else {
        return Err(validation::invalid("Unexpected imported mod data version"));
    };
    let mut merged = native.clone();
    let mut group_names = BTreeMap::new();
    let mut member_ids = BTreeMap::new();
    for (name, mut group) in imported.groups {
        let new_name = unique_name(&name, &merged.groups);
        let mut ids = BTreeMap::new();
        group.id = new_id();
        for member in &mut group.mods {
            let old = member.member_id.clone();
            *member = member.duplicate();
            if let (Some(old), Some(new)) = (old, member.member_id.clone())
                && ids.insert(old, new).is_some()
            {
                return Err(validation::invalid(
                    "Imported group contains ambiguous member IDs",
                ));
            }
        }
        member_ids.insert(name.clone(), ids);
        group_names.insert(name, new_name.clone());
        merged.groups.insert(new_name, group);
    }
    for (name, profile) in imported.profiles {
        let mut profile = profile.duplicate();
        for row in &mut profile.mods {
            if let ModOrGroup::Group {
                group_name,
                member_overrides,
                ..
            } = row
            {
                let ids = member_ids
                    .get(group_name)
                    .ok_or_else(|| validation::invalid("Imported group missing"))?;
                let mut mapped = BTreeMap::new();
                for (id, enabled) in &member_overrides.0 {
                    let new = ids
                        .get(id)
                        .ok_or_else(|| validation::invalid("Imported member missing"))?;
                    mapped.insert(new.clone(), *enabled);
                }
                member_overrides.0 = mapped;
                *group_name = group_names
                    .get(group_name)
                    .ok_or_else(|| validation::invalid("Imported group missing"))?
                    .clone();
            }
        }
        let new_name = unique_name(&name, &merged.profiles);
        merged.profiles.insert(new_name, profile);
    }
    // Global Bitfix scripts and native active profile are intentionally unchanged.
    validation::validate_links(&merged)?;
    validation::validate_ids(&serde_json::to_value(&merged).context(CfgSerializationFailedSnafu)?)?;
    Ok(merged)
}

/// Import copies, not replacements. Existing profiles, groups, and settings are untouched.
pub fn import_profiles(state: &mut State) -> Result<(), StateError> {
    let path = state.dirs.config_dir.join(SHARED_MOD_DATA);
    import_profiles_from(state, &path)
}

pub fn import_profiles_from(state: &mut State, path: &Path) -> Result<(), StateError> {
    let bytes = fs::read(path)?;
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
    use serde_json::json;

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
    fn dual_config_import_preserves_metadata_and_remaps_member_ids() {
        let native = ModData_v0_1_0::default();
        let shared = br#"{"version":"0.2.0","active_profile":"P","profiles":{"P":{"mods":[{"group_name":"G","enabled":true,"member_overrides":{"member":false}}]}},"groups":{"G":{"description":"group help","tint_color":"red","mods":[{"spec":{"url":"a"},"description":"mod help","required":false,"member_id":"member","enabled":true}]}}}"#;
        let merged = merge_copies(&native, shared).unwrap();
        let group = &merged.groups["G (shared import)"];
        assert_eq!(group.description.as_deref(), Some("group help"));
        assert_eq!(group.tint_color.as_deref(), Some("red"));
        assert_eq!(group.mods[0].description.as_deref(), Some("mod help"));
        assert_ne!(group.mods[0].member_id.as_deref(), Some("member"));
        let ModOrGroup::Group {
            member_overrides, ..
        } = &merged.profiles["P (shared import)"].mods[0]
        else {
            panic!("expected group");
        };
        assert!(!member_overrides.enabled(&group.mods[0]));
        assert_eq!(merged.active_profile, native.active_profile);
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
            br#"{"version":"0.1.0","active_profile":"default","profiles":{"default":{"mods":[]}},"groups":{}}"#,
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

    #[test]
    fn dual_config_recovers_corrupt_baseline_and_preserves_external_data() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        ensure_baseline(root).unwrap();
        let config =
            ConfigWrapper::new(native_config_path(root), VersionAnnotatedConfig::default())
                .with_shared_writer(mirror_config);
        config.save().unwrap();
        fs::write(root.join(BASELINE), b"corrupt baseline").unwrap();
        fs::write(root.join(SHARED_CONFIG), b"external settings").unwrap();
        config.save_with_shared_result().unwrap().unwrap();
        assert!(backup_contains(root, BASELINE, b"corrupt baseline"));
        assert!(backup_contains(root, SHARED_CONFIG, b"external settings"));
        assert_eq!(
            fs::read(root.join(SHARED_CONFIG)).unwrap(),
            fs::read(native_config_path(root)).unwrap()
        );
        fs::write(root.join(BASELINE), br#"{"version":999}"#).unwrap();
        fs::write(root.join(SHARED_CONFIG), b"keep future").unwrap();
        assert!(config.save_with_shared_result().unwrap().is_err());
        assert_eq!(fs::read(root.join(SHARED_CONFIG)).unwrap(), b"keep future");
    }

    #[test]
    fn dual_config_pending_publication_is_not_external_on_retry() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        ensure_baseline(root).unwrap();
        let mut cfg =
            ConfigWrapper::new(native_config_path(root), VersionAnnotatedConfig::default())
                .with_shared_writer(mirror_config);
        cfg.save().unwrap();
        let mut baseline = mirror_baseline(root).unwrap();
        cfg.bitfix_enabled = true;
        let bytes = serde_json::to_vec_pretty(&*cfg).unwrap();
        baseline.pending_config = Some(digest(&bytes));
        config::write_atomic(&root.join(BASELINE), &baseline).unwrap();
        fs::write(root.join(SHARED_CONFIG), bytes).unwrap();
        cfg.show_startup_console = true;
        cfg.save_with_shared_result().unwrap().unwrap();
        assert!(!root.join("mintfixed-compatibility-backups").exists());
        assert!(mirror_baseline(root).unwrap().pending_config.is_none());
    }

    #[test]
    fn dual_config_resume_first_creation_without_reloading_shared() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cfg = VersionAnnotatedConfig::default();
        let mods = VersionAnnotatedModData::default();
        let snapshot = Initialization {
            version: 1,
            config: serde_json::to_vec_pretty(&cfg).unwrap(),
            mod_data: serde_json::to_vec_pretty(&mods).unwrap(),
        };
        create_native(&root.join(INITIALIZING), &snapshot).unwrap();
        write_bytes(&native_config_path(root), &snapshot.config, false).unwrap();
        fs::write(root.join(SHARED_MOD_DATA), b"external change").unwrap();
        resume_initialization(root).unwrap();
        assert_eq!(
            fs::read(native_mod_data_path(root)).unwrap(),
            snapshot.mod_data
        );
        assert!(!root.join(INITIALIZING).exists());
    }

    #[test]
    fn dual_config_backup_failure_blocks_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        ensure_baseline(root).unwrap();
        let cfg = ConfigWrapper::new(native_config_path(root), VersionAnnotatedConfig::default())
            .with_shared_writer(mirror_config);
        cfg.save().unwrap();
        fs::write(
            root.join("mintfixed-compatibility-backups"),
            b"not a directory",
        )
        .unwrap();
        fs::write(root.join(SHARED_CONFIG), b"external").unwrap();
        assert!(cfg.save_with_shared_result().unwrap().is_err());
        assert_eq!(fs::read(root.join(SHARED_CONFIG)).unwrap(), b"external");
    }

    #[test]
    fn dual_config_import_backup_preserves_existing_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::init(Dirs::from_path(dir.path()).unwrap()).unwrap();
        let root = state.dirs.config_dir.clone();
        let native_profile = state.mod_data.active_profile.clone();
        let native_id = state.mod_data.profiles[&native_profile].id.clone();
        let mut external = VersionAnnotatedModData::default();
        external
            .profiles
            .insert("External".into(), Default::default());
        let bytes = serde_json::to_vec(&external).unwrap();
        fs::write(root.join(SHARED_MOD_DATA), &bytes).unwrap();
        export(&state).unwrap();
        let backup = fs::read_dir(root.join("mintfixed-compatibility-backups"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join(SHARED_MOD_DATA))
            .find(|path| fs::read(path).is_ok_and(|data| data == bytes))
            .unwrap();
        import_profiles_from(&mut state, &backup).unwrap();
        assert_eq!(state.mod_data.profiles[&native_profile].id, native_id);
        assert!(
            state
                .mod_data
                .profiles
                .contains_key("External (shared import)")
        );
        assert!(!state.mod_data.profiles.contains_key("External"));
        assert!(!sync_status(&state).unwrap().changed());
        assert_eq!(fs::read(backup).unwrap(), bytes);
    }

    #[cfg(unix)]
    #[test]
    fn dual_config_backup_permissions_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        archive(
            dir.path(),
            &SharedFiles {
                config: Some(b"secret".to_vec()),
                mod_data: None,
            },
        )
        .unwrap();
        let backup = fs::read_dir(dir.path().join("mintfixed-compatibility-backups"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(
            fs::metadata(backup.join(SHARED_CONFIG))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }

    #[test]
    fn dual_config_backup_retention_keeps_recent_snapshot_and_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let backups = root.join("mintfixed-compatibility-backups");
        fs::create_dir_all(backups.join("export-unrelated")).unwrap();
        fs::write(backups.join("export-unrelated/notes.txt"), b"keep").unwrap();
        for n in 0..(BACKUP_LIMIT + 2) {
            archive(
                root,
                &SharedFiles {
                    config: Some(n.to_string().into_bytes()),
                    mod_data: None,
                },
            )
            .unwrap();
        }
        assert_eq!(fs::read_dir(&backups).unwrap().count(), BACKUP_LIMIT + 1);
        assert!(backup_contains(
            root,
            SHARED_CONFIG,
            (BACKUP_LIMIT + 1).to_string().as_bytes()
        ));
        assert_eq!(
            fs::read(backups.join("export-unrelated/notes.txt")).unwrap(),
            b"keep"
        );
    }
}
