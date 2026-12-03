//! Adopt existing game-side Lua patches into the ordinary global Bitfix list.
use super::{MANIFEST, PATCH_DIR};
use crate::{
    providers::ModSpecification,
    state::{ModConfig, State, new_id},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(crate) struct Discovery {
    pub added: usize,
    pub conflicts: Vec<String>,
}

fn read_manifest(path: &Path) -> io::Result<BTreeSet<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error),
    }
}

fn write_manifest(path: &Path, names: &BTreeSet<String>) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing manifest parent"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    for name in names {
        writeln!(temp, "{name}")?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn script_name(spec: &ModSpecification) -> &str {
    let path = if spec.url.contains("://") {
        spec.url.split(['?', '#']).next().unwrap_or(&spec.url)
    } else {
        &spec.url
    };
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn same_file(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

// This is source storage, not a download cache. It must survive uninstall and cache cleanup.
// A content-addressed directory keeps the original filename and never overwrites another script.
fn store_source(root: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    if name.contains(['\n', '\r', '\\', '/'])
        || !Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid Bitfix script filename",
        ));
    }
    let directory = root.join(hex::encode(Sha256::digest(bytes)));
    fs::create_dir_all(&directory)?;
    let target = directory.join(name);
    match fs::read(&target) {
        Ok(existing) if existing == bytes => return Ok(target),
        Ok(_) => {
            return Err(io::Error::other(
                "stored Bitfix script has different contents",
            ));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let mut temp = tempfile::NamedTempFile::new_in(&directory)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(&target) {
        Ok(_) => Ok(target),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
            if fs::read(&target)? == bytes {
                Ok(target)
            } else {
                Err(io::Error::other(
                    "stored Bitfix script has different contents",
                ))
            }
        }
        Err(error) => Err(error.error),
    }
}

fn local_script_path(spec: &ModSpecification) -> Option<&Path> {
    let path = Path::new(&spec.url);
    (!spec.url.contains("://")
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lua")))
    .then_some(path)
}

/// Snapshot local imports before resolving them. Remote scripts retain their URL.
pub(crate) fn import_local_spec(
    storage: &Path,
    spec: &ModSpecification,
) -> io::Result<ModSpecification> {
    let Some(path) = local_script_path(spec) else {
        return Ok(spec.clone());
    };
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid Bitfix script filename"))?;
    let source = store_source(storage, name, &fs::read(path)?)?;
    Ok(ModSpecification::new(source.to_string_lossy().into_owned()))
}

// Recognize our content-addressed layout so appdata moves can rebind saved absolute paths.
fn stored_hash(path: &Path) -> Option<&str> {
    let hash_dir = path.parent()?;
    if hash_dir.parent()?.file_name()?.to_str()? != "bitfix-scripts" {
        return None;
    }
    let hash = hash_dir.file_name()?.to_str()?;
    (hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(hash)
}

fn migrate_sources(
    storage: &Path,
    game_dir: Option<&Path>,
    owned: &BTreeSet<String>,
    scripts: &mut [ModConfig],
) -> io::Result<bool> {
    let mut changed = false;
    // The old manifest stores names only. Never recover an ambiguous name or a remote URL.
    let mut names = std::collections::BTreeMap::<String, usize>::new();
    for script in scripts.iter() {
        *names
            .entry(script_name(&script.spec).to_ascii_lowercase())
            .or_default() += 1;
    }
    for script in scripts.iter_mut() {
        let Some(path) = local_script_path(&script.spec) else {
            continue;
        };
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let hash = stored_hash(path);
        let read = |candidate: &Path| -> io::Result<Option<Vec<u8>>> {
            match fs::read(candidate) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        };
        let matches_hash = |bytes: &[u8]| {
            hash.is_none_or(|expected| {
                hex::encode(Sha256::digest(bytes)).eq_ignore_ascii_case(expected)
            })
        };
        // Prefer the relocated source, even if an old appdata directory still exists.
        let relocated = hash.map(|hash| storage.join(hash).join(name));
        let mut bytes = match relocated.as_ref() {
            Some(candidate) => read(candidate)?.filter(|bytes| matches_hash(bytes)),
            None => None,
        };
        if bytes.is_none() {
            bytes = read(path)?.filter(|bytes| matches_hash(bytes));
        }
        if bytes.is_none()
            && names.get(&name.to_ascii_lowercase()) == Some(&1)
            && owned.contains(name)
            && let Some(game_dir) = game_dir
        {
            bytes = read(&game_dir.join(name))?.filter(|bytes| matches_hash(bytes));
        }
        let Some(bytes) = bytes else { continue };
        let source = store_source(storage, name, &bytes)?;
        let spec = ModSpecification::new(source.to_string_lossy().into_owned());
        if script.spec != spec {
            script.spec = spec;
            changed = true;
        }
    }
    Ok(changed)
}

/// Migrate legacy local paths and repair moved sources before installation can remove game copies.
pub(crate) fn persist_local_sources(state: &mut State) -> Result<(), String> {
    if !state
        .mod_data
        .bitfix_scripts
        .iter()
        .any(|script| local_script_path(&script.spec).is_some())
    {
        return Ok(());
    }
    let storage = state.dirs.data_dir.join("bitfix-scripts");
    let game_dir = state
        .config
        .drg_pak_path
        .as_ref()
        .and_then(|pak| mint_lib::DRGInstallation::from_pak_path(pak).ok())
        .filter(|installation| {
            matches!(
                installation.installation_type,
                mint_lib::DRGInstallationType::Steam
            )
        })
        .map(|installation| installation.binaries_directory().join(PATCH_DIR));
    let owned = match game_dir.as_ref() {
        Some(dir) => read_manifest(&dir.join(MANIFEST)).map_err(|error| error.to_string())?,
        None => BTreeSet::new(),
    };
    let mut scripts = state.mod_data.bitfix_scripts.clone();
    if migrate_sources(&storage, game_dir.as_deref(), &owned, &mut scripts)
        .map_err(|error| error.to_string())?
    {
        let before = std::mem::replace(&mut state.mod_data.bitfix_scripts, scripts);
        if let Err(error) = state.mod_data.save() {
            state.mod_data.bitfix_scripts = before;
            return Err(error.to_string());
        }
    }
    Ok(())
}

// Prepare the new list and ownership manifest, without changing anything in the game directory.
fn prepare(
    dir: &Path,
    storage: &Path,
    scripts: &mut Vec<ModConfig>,
    owned: &mut BTreeSet<String>,
) -> io::Result<(Discovery, bool)> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok((Discovery::default(), false));
        }
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
        {
            paths.push(path);
        }
    }
    paths.sort();
    let mut result = Discovery::default();
    let mut changed = false;
    for path in paths {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        // Manifest entries are line-based. Do not introduce ambiguous entries on Unix.
        if name.contains(['\n', '\r', '\\']) {
            result.conflicts.push(name.to_owned());
            continue;
        }
        let existing: Vec<_> = scripts
            .iter()
            .enumerate()
            .filter_map(|(index, script)| {
                script_name(&script.spec)
                    .eq_ignore_ascii_case(name)
                    .then_some(index)
            })
            .collect();
        let managed = owned.contains(name);
        if managed {
            // Also repair older manual imports pointing directly at a managed game-side file.
            if let [index] = existing.as_slice()
                && same_file(Path::new(&scripts[*index].spec.url), &path)
            {
                let source = store_source(storage, name, &fs::read(&path)?)?;
                scripts[*index].spec = ModSpecification::new(source.to_string_lossy().into_owned());
                changed = true;
            }
            continue;
        }
        let bytes = fs::read(&path)?;
        match existing.as_slice() {
            [] => {
                let source = store_source(storage, name, &bytes)?;
                scripts.push(ModConfig {
                    id: new_id(),
                    description: None,
                    member_id: None,
                    spec: ModSpecification::new(source.to_string_lossy().into_owned()),
                    required: false,
                    enabled: true,
                    priority: 0,
                });
                result.added += 1;
                changed = true;
            }
            [index] => {
                let script = &mut scripts[*index];
                let source = Path::new(&script.spec.url);
                if !same_file(source, &path)
                    && !fs::read(source).is_ok_and(|existing| existing == bytes)
                {
                    // Never replace an existing URL or different local script silently.
                    result.conflicts.push(name.to_owned());
                    continue;
                }
                if same_file(source, &path) {
                    let source = store_source(storage, name, &bytes)?;
                    script.spec = ModSpecification::new(source.to_string_lossy().into_owned());
                    changed = true;
                }
                // Existing entries keep their enabled flag, ID and metadata.
            }
            _ => {
                result.conflicts.push(name.to_owned());
                continue;
            }
        }
        owned.insert(name.to_owned());
    }
    Ok((result, changed))
}

pub(crate) fn import_existing(state: &mut State) -> Result<Discovery, String> {
    persist_local_sources(state)?;
    let Some(pak) = state.config.drg_pak_path.as_ref() else {
        return Ok(Discovery::default());
    };
    let installation =
        mint_lib::DRGInstallation::from_pak_path(pak).map_err(|error| error.to_string())?;
    if !matches!(
        installation.installation_type,
        mint_lib::DRGInstallationType::Steam
    ) {
        return Ok(Discovery::default());
    }
    let dir = installation.binaries_directory().join(PATCH_DIR);
    let manifest = dir.join(MANIFEST);
    let storage = state.dirs.data_dir.join("bitfix-scripts");
    let old_owned = read_manifest(&manifest).map_err(|error| error.to_string())?;
    let mut owned = old_owned.clone();
    let mut scripts = state.mod_data.bitfix_scripts.clone();
    let (result, changed) =
        prepare(&dir, &storage, &mut scripts, &mut owned).map_err(|error| error.to_string())?;
    if changed {
        let before = std::mem::replace(&mut state.mod_data.bitfix_scripts, scripts);
        if let Err(error) = state.mod_data.save() {
            state.mod_data.bitfix_scripts = before;
            return Err(error.to_string());
        }
    }
    // Claim the game-side copies only after their sources and the list are safely persisted.
    // If writing fails, a later menu opening can recognize the identical stored source and retry.
    if owned != old_owned {
        write_manifest(&manifest, &owned).map_err(|error| error.to_string())?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mint_lib::{DRGInstallation, DRGInstallationType};

    fn entry(path: &Path) -> ModConfig {
        ModConfig {
            id: new_id(),
            description: None,
            member_id: None,
            spec: ModSpecification::new(path.to_string_lossy().into_owned()),
            required: false,
            enabled: false,
            priority: 17,
        }
    }

    #[test]
    fn local_import_survives_original_deletion_and_uninstall() {
        let tmp = tempfile::tempdir().unwrap();
        let (installation, dir, storage) = fixture(tmp.path());
        let original = tmp.path().join("fix.lua");
        fs::write(&original, b"return {}").unwrap();
        let spec = entry(&original).spec;
        let stored = import_local_spec(&storage, &spec).unwrap();
        assert_eq!(stored, import_local_spec(&storage, &spec).unwrap());
        fs::remove_file(original).unwrap();
        let source = Path::new(&stored.url);
        crate::bitfix::sync(&installation, &[("fix.lua", source)]).unwrap();
        crate::bitfix::disable(&installation).unwrap();
        assert!(!dir.join("fix.lua").exists());
        crate::bitfix::sync(&installation, &[("fix.lua", source)]).unwrap();
        assert_eq!(fs::read(dir.join("fix.lua")).unwrap(), b"return {}");
    }

    #[test]
    fn missing_legacy_source_recovers_only_unique_owned_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, dir, storage) = fixture(tmp.path());
        fs::write(dir.join("fix.lua"), b"return {}").unwrap();
        let mut scripts = vec![entry(&tmp.path().join("missing/fix.lua"))];
        let id = scripts[0].id.clone();
        assert!(!migrate_sources(&storage, Some(&dir), &BTreeSet::new(), &mut scripts).unwrap());
        let owned = BTreeSet::from(["fix.lua".to_owned()]);
        let mut ambiguous = scripts.clone();
        ambiguous.push(entry(&tmp.path().join("other/fix.lua")));
        assert!(!migrate_sources(&storage, Some(&dir), &owned, &mut ambiguous).unwrap());
        assert!(migrate_sources(&storage, Some(&dir), &owned, &mut scripts).unwrap());
        assert_eq!(scripts[0].id, id);
        assert!(!scripts[0].enabled);
        assert_eq!(scripts[0].priority, 17);
        assert_eq!(fs::read(&scripts[0].spec.url).unwrap(), b"return {}");
        assert!(!migrate_sources(&storage, Some(&dir), &owned, &mut scripts).unwrap());
    }

    #[test]
    fn appdata_move_rebinds_hash_verified_source_and_preserves_remote_url() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("old/bitfix-scripts");
        let new = tmp.path().join("new/bitfix-scripts");
        let source = store_source(&old, "fix.lua", b"return {}").unwrap();
        let moved = store_source(&new, "fix.lua", b"return {}").unwrap();
        let mut scripts = vec![entry(&source), entry(Path::new("remote.lua"))];
        let remote = ModSpecification::new("https://example.com/remote.lua".into());
        scripts[1].spec = remote.clone();
        assert_eq!(import_local_spec(&new, &remote).unwrap(), remote);
        assert!(migrate_sources(&new, None, &BTreeSet::new(), &mut scripts).unwrap());
        assert_eq!(Path::new(&scripts[0].spec.url), moved);
        assert_eq!(scripts[1].spec, remote);
    }

    fn fixture(root: &Path) -> (DRGInstallation, PathBuf, PathBuf) {
        let installation = DRGInstallation {
            root: root.join("FSD"),
            installation_type: DRGInstallationType::Steam,
        };
        let dir = installation.binaries_directory().join(PATCH_DIR);
        fs::create_dir_all(&dir).unwrap();
        (installation, dir, root.join("data"))
    }

    #[test]
    fn discovery_is_idempotent_and_source_survives_disable_and_reinstall() {
        let tmp = tempfile::tempdir().unwrap();
        let (installation, dir, storage) = fixture(tmp.path());
        let game_file = dir.join("max_attackers.lua");
        fs::write(&game_file, "return {}").unwrap();
        fs::write(dir.join("ignored.lua.disabled"), "ignore").unwrap();
        fs::create_dir(dir.join("directory.lua")).unwrap();
        let mut scripts = Vec::new();
        let mut owned = BTreeSet::new();
        let (result, changed) = prepare(&dir, &storage, &mut scripts, &mut owned).unwrap();
        assert!(changed);
        assert_eq!(result.added, 1);
        assert!(scripts[0].enabled);
        let source = PathBuf::from(&scripts[0].spec.url);
        assert!(source.starts_with(&storage));
        assert_eq!(fs::read(&source).unwrap(), fs::read(&game_file).unwrap());
        write_manifest(&dir.join(MANIFEST), &owned).unwrap();
        scripts[0].enabled = false;
        let (result, changed) = prepare(&dir, &storage, &mut scripts, &mut owned).unwrap();
        assert!(!changed);
        assert_eq!(result.added, 0);
        assert!(!scripts[0].enabled);
        crate::bitfix::sync(&installation, &[("max_attackers.lua", &source)]).unwrap();
        crate::bitfix::disable(&installation).unwrap();
        assert!(
            !installation
                .binaries_directory()
                .join(super::super::PROXY_NAME)
                .exists()
        );
        assert!(
            installation
                .binaries_directory()
                .join(super::super::DISABLED_PROXY_NAME)
                .exists()
        );
        assert!(!game_file.exists());
        assert!(source.exists());
        crate::bitfix::sync(&installation, &[("max_attackers.lua", &source)]).unwrap();
        assert_eq!(fs::read(&game_file).unwrap(), b"return {}");
    }

    #[test]
    fn removed_entries_are_not_rediscovered_before_installation() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, dir, storage) = fixture(tmp.path());
        fs::write(dir.join("old.lua"), "return {}").unwrap();
        let mut scripts = Vec::new();
        let mut owned = BTreeSet::new();
        prepare(&dir, &storage, &mut scripts, &mut owned).unwrap();
        scripts.clear();
        let (result, changed) = prepare(&dir, &storage, &mut scripts, &mut owned).unwrap();
        assert!(!changed);
        assert_eq!(result.added, 0);
        assert!(scripts.is_empty());
    }

    #[test]
    fn rehomes_existing_game_path_without_enabling_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, dir, storage) = fixture(tmp.path());
        let path = dir.join("fix.LUA");
        fs::write(&path, "return {}").unwrap();
        let mut scripts = Vec::new();
        let mut owned = BTreeSet::new();
        prepare(&dir, &storage, &mut scripts, &mut owned).unwrap();
        scripts[0].spec = ModSpecification::new(path.to_string_lossy().into_owned());
        scripts[0].enabled = false;
        let (result, changed) = prepare(&dir, &storage, &mut scripts, &mut owned).unwrap();
        assert!(changed);
        assert_eq!(result.added, 0);
        assert!(!scripts[0].enabled);
        assert!(Path::new(&scripts[0].spec.url).starts_with(storage));
    }

    #[test]
    fn filename_conflicts_do_not_overwrite_or_claim_unrelated_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, dir, storage) = fixture(tmp.path());
        let path = dir.join("fix.lua");
        fs::write(&path, "first").unwrap();
        let mut scripts = Vec::new();
        let mut owned = BTreeSet::new();
        prepare(&dir, &storage, &mut scripts, &mut owned).unwrap();
        owned.clear();
        fs::write(&path, "different").unwrap();
        let (result, changed) = prepare(&dir, &storage, &mut scripts, &mut owned).unwrap();
        assert!(!changed);
        assert_eq!(result.conflicts, vec!["fix.lua"]);
        assert!(owned.is_empty());
        assert_eq!(fs::read(&scripts[0].spec.url).unwrap(), b"first");
    }
}
