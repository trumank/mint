//! Relocate referenced local PAK/ZIP files without invalidating saved profiles.
use super::{ModData_v0_1_0 as Data, ModOrGroup, config::write_atomic};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const JOURNAL: &str = "local_mod_consolidation.json";

#[derive(Debug)]
pub(crate) struct Plan {
    pub destination: PathBuf,
    pub sources: Vec<Source>,
    pub already_inside: usize,
    pub skipped: Vec<String>,
    pub conflicts: usize,
    pub conflict_details: Vec<FilenameConflict>,
    pub bytes: u64,
}

#[derive(Debug)]
pub(crate) struct FilenameConflict {
    pub incoming: PathBuf,
    pub existing: Option<PathBuf>,
    pub other_source: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct Source {
    path: PathBuf,
    aliases: Vec<String>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Journal {
    entries: Vec<Entry>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Entry {
    source: PathBuf,
    destination: PathBuf,
    aliases: Vec<String>,
    digest: [u8; 32],
}

fn key(path: &Path) -> String {
    let value = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        value.to_lowercase()
    } else {
        value
    }
}

fn supported(url: &str) -> bool {
    !url.contains("://")
        && Path::new(url)
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("pak") || s.eq_ignore_ascii_case("zip"))
}

fn urls(data: &Data) -> BTreeSet<String> {
    let mut urls = BTreeSet::new();
    for profile in data.profiles.values() {
        for item in &profile.mods {
            if let ModOrGroup::Individual(mod_config) = item {
                urls.insert(mod_config.spec.url.clone());
            }
        }
    }
    for group in data.groups.values() {
        urls.extend(group.mods.iter().map(|m| m.spec.url.clone()));
    }
    urls
}

pub(crate) fn plan(data: &Data, destination: &Path, cache_dir: &Path) -> Result<Plan, String> {
    let destination = fs::canonicalize(destination).map_err(|e| e.to_string())?;
    if !destination.is_dir() {
        return Err("Configured local mods path is not a directory".into());
    }
    let cache = fs::canonicalize(cache_dir).ok();
    let mut sources = BTreeMap::<String, Source>::new();
    let mut inside = BTreeSet::new();
    let mut skipped = Vec::new();
    let mut bytes = 0u64;
    let mut conflicts = 0;
    let mut names = BTreeMap::<String, PathBuf>::new();
    let mut conflict_details = Vec::new();
    for url in urls(data).into_iter().filter(|s| supported(s)) {
        let path = Path::new(&url);
        let Ok(meta) = fs::symlink_metadata(path) else {
            skipped.push(format!("Missing or inaccessible: {url}"));
            continue;
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            skipped.push(format!("Not a regular file: {url}"));
            continue;
        }
        let Ok(path) = fs::canonicalize(path) else {
            skipped.push(format!("Cannot resolve: {url}"));
            continue;
        };
        if path.to_str().is_none() {
            skipped.push(format!("Path is not valid UTF-8: {url}"));
            continue;
        }
        if path.starts_with(&destination) {
            inside.insert(key(&path));
            continue;
        }
        if cache.as_ref().is_some_and(|cache| path.starts_with(cache)) {
            skipped.push(format!("Managed cache file: {url}"));
            continue;
        }
        let source_key = key(&path);
        if let Some(source) = sources.get_mut(&source_key) {
            source.aliases.push(url);
            continue;
        }
        let target = destination.join(path.file_name().ok_or("Missing filename")?);
        let other_source = names.insert(key(&target), path.clone());
        let existing = fs::symlink_metadata(&target).is_ok().then_some(target);
        if existing.is_some() || other_source.is_some() {
            conflicts += 1;
            conflict_details.push(FilenameConflict {
                incoming: path.clone(),
                existing,
                other_source,
            });
        }
        bytes = bytes.saturating_add(meta.len());
        sources.insert(
            source_key,
            Source {
                path,
                aliases: vec![url],
            },
        );
    }
    Ok(Plan {
        destination,
        sources: sources.into_values().collect(),
        already_inside: inside.len(),
        skipped,
        conflicts,
        conflict_details,
        bytes,
    })
}

fn hash(path: &Path) -> Result<[u8; 32], String> {
    crate::mod_identity::local_digest(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn target_for(source: &Path, folder: &Path, digest: [u8; 32]) -> Result<(PathBuf, bool), String> {
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid filename")?;
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Invalid filename")?;
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .ok_or("Missing extension")?;
    for index in 0..100_000 {
        let target = folder.join(if index == 0 {
            name.to_owned()
        } else {
            format!("{stem} ({index}).{ext}")
        });
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_file() && hash(&target)? == digest => return Ok((target, true)),
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((target, false)),
            Err(e) => return Err(format!("{}: {e}", target.display())),
        }
    }
    Err(format!("No available filename for {name}"))
}

pub(crate) fn prepare(
    plan: Plan,
    config_dir: &Path,
    mut progress: impl FnMut(usize, usize),
) -> Result<Journal, String> {
    let journal_path = config_dir.join(JOURNAL);
    if journal_path.exists() {
        return Err("A previous move needs recovery. Restart Mintfixed before retrying.".into());
    }
    let total = plan.sources.len();
    let mut entries = Vec::with_capacity(total);
    for (index, source) in plan.sources.into_iter().enumerate() {
        progress(index, total);
        let digest = hash(&source.path)?;
        let (destination, exists) = target_for(&source.path, &plan.destination, digest)?;
        if destination.to_str().is_none() {
            return Err("Destination path is not valid UTF-8".into());
        }
        if !exists {
            let mut temp =
                tempfile::NamedTempFile::new_in(&plan.destination).map_err(|e| e.to_string())?;
            let mut input = fs::File::open(&source.path).map_err(|e| e.to_string())?;
            std::io::copy(&mut input, &mut temp)
                .map_err(|e| format!("Copy failed for {}: {e}", source.path.display()))?;
            temp.as_file().sync_all().map_err(|e| e.to_string())?;
            if hash(temp.path())? != digest {
                return Err(format!(
                    "File changed while copying: {}",
                    source.path.display()
                ));
            }
            // Never overwrite a file, including a file created since target_for().
            temp.persist_noclobber(&destination)
                .map_err(|e| e.to_string())?;
        }
        entries.push(Entry {
            source: source.path,
            destination,
            aliases: source.aliases,
            digest,
        });
    }
    let journal = Journal { entries };
    write_atomic(&journal_path, &journal).map_err(|e| e.to_string())?;
    progress(total, total);
    Ok(journal)
}

impl Journal {
    pub(crate) fn mappings(&self) -> BTreeMap<String, (String, [u8; 32])> {
        self.entries
            .iter()
            .flat_map(|entry| {
                entry.aliases.iter().map(|alias| {
                    (
                        alias.clone(),
                        (
                            entry.destination.to_string_lossy().into_owned(),
                            entry.digest,
                        ),
                    )
                })
            })
            .collect()
    }

    pub(crate) fn apply(&self, data: &mut Data) {
        let mappings = self.mappings();
        let update = |m: &mut super::ModConfig| {
            if let Some((destination, _)) = mappings.get(&m.spec.url) {
                m.spec.url.clone_from(destination);
            }
        };
        for profile in data.profiles.values_mut() {
            for item in &mut profile.mods {
                if let ModOrGroup::Individual(m) = item {
                    update(m);
                }
            }
        }
        for group in data.groups.values_mut() {
            for m in &mut group.mods {
                update(m);
            }
        }
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Exclusions {
    #[serde(default)]
    excluded_paths: BTreeSet<String>,
}

fn remap_exclusions(journal: &Journal, cache_dir: &Path) -> Result<(), String> {
    let path = cache_dir.join("excluded_mod_imports.json");
    let mut exclusions: Exclusions = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let mut changed = false;
    for entry in &journal.entries {
        let mut removed = exclusions.excluded_paths.remove(&key(&entry.source));
        for alias in &entry.aliases {
            removed |= exclusions.excluded_paths.remove(&key(Path::new(alias)));
        }
        if removed {
            exclusions.excluded_paths.insert(key(&entry.destination));
            changed = true;
        }
    }
    if changed {
        write_atomic(&path, &exclusions).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The journal is written before the profile save. Only committed destinations
/// may trigger source deletion; an interrupted pre-commit copy is harmless.
pub(crate) fn finish(
    journal: &Journal,
    data: &Data,
    config_dir: &Path,
    cache_dir: &Path,
) -> Result<String, String> {
    let current = urls(data);
    let committed = journal.entries.iter().all(|entry| {
        current.contains::<str>(entry.destination.to_string_lossy().as_ref())
            && entry.aliases.iter().all(|alias| !current.contains(alias))
    });
    let untouched = journal
        .entries
        .iter()
        .all(|entry| entry.aliases.iter().all(|alias| current.contains(alias)));
    if !committed {
        if untouched {
            fs::remove_file(config_dir.join(JOURNAL)).map_err(|e| e.to_string())?;
            return Ok("No paths were committed; original files were retained. Verified copies may remain in the destination.".into());
        }
        return Err(
            "Saved references changed during the move; originals and recovery journal retained"
                .into(),
        );
    }
    // Verify every committed destination before removing any source. If an
    // external process changed one, leave the remaining originals intact.
    for entry in &journal.entries {
        if !fs::symlink_metadata(&entry.destination).is_ok_and(|m| m.is_file())
            || hash(&entry.destination)? != entry.digest
        {
            return Err(format!(
                "Destination changed: {}; originals retained",
                entry.destination.display()
            ));
        }
    }
    remap_exclusions(journal, cache_dir)?;
    let referenced: BTreeSet<_> = crate::mod_identity::all_specs(data)
        .into_iter()
        .filter(|spec| !spec.url.contains("://"))
        .filter_map(|spec| fs::canonicalize(spec.url).ok())
        .map(|p| key(&p))
        .collect();
    let mut removed = 0;
    let mut retained = Vec::new();
    for entry in &journal.entries {
        match fs::symlink_metadata(&entry.source) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Cannot inspect {}: {e}", entry.source.display())),
            Ok(_) => {}
        }
        if referenced.contains(&key(&entry.source)) {
            retained.push(format!("Still referenced: {}", entry.source.display()));
            continue;
        }
        if !fs::symlink_metadata(&entry.source).is_ok_and(|m| m.is_file())
            || hash(&entry.source)? != entry.digest
        {
            retained.push(format!("Source changed: {}", entry.source.display()));
            continue;
        }
        fs::remove_file(&entry.source)
            .map_err(|e| format!("Cannot remove {}: {e}", entry.source.display()))?;
        removed += 1;
    }
    fs::remove_file(config_dir.join(JOURNAL)).map_err(|e| e.to_string())?;
    let mut result = format!(
        "Moved {} files; removed {removed} originals.",
        journal.entries.len()
    );
    if !retained.is_empty() {
        result.push_str(&format!("\nRetained originals:\n{}", retained.join("\n")));
    }
    Ok(result)
}

pub(crate) fn recover(data: &Data, config_dir: &Path, cache_dir: &Path) -> Result<(), String> {
    let journal: Journal = match fs::read(config_dir.join(JOURNAL)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let message = finish(&journal, data, config_dir, cache_dir)?;
    tracing::info!(%message, "Recovered local mod consolidation");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{providers::ModSpecification, state::ModConfig};

    fn member(path: &Path) -> ModConfig {
        ModConfig {
            id: "stable".into(),
            spec: ModSpecification::new(path.to_string_lossy().into_owned()),
            description: Some("keep".into()),
            required: false,
            member_id: None,
            enabled: false,
            priority: 7,
        }
    }

    #[test]
    fn moves_shared_paths_and_preserves_conflicting_file() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("a.pak");
        let dest = root.path().join("mods");
        fs::create_dir(&dest).unwrap();
        fs::write(&source, b"source").unwrap();
        fs::write(dest.join("a.pak"), b"other").unwrap();
        let mut data = Data::default();
        data.profiles
            .get_mut("default")
            .unwrap()
            .mods
            .push(ModOrGroup::Individual(member(&source)));
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(member(&source));
        let plan = plan(&data, &dest, &root.path().join("cache")).unwrap();
        assert_eq!(plan.sources.len(), 1);
        assert_eq!(plan.conflicts, 1);
        assert_eq!(plan.conflict_details.len(), 1);
        assert_eq!(
            plan.conflict_details[0].incoming,
            fs::canonicalize(&source).unwrap()
        );
        assert_eq!(
            plan.conflict_details[0].existing.as_deref(),
            Some(fs::canonicalize(&dest).unwrap().join("a.pak").as_path())
        );
        assert!(plan.conflict_details[0].other_source.is_none());
        let journal = prepare(plan, root.path(), |_, _| {}).unwrap();
        assert!(source.exists());
        journal.apply(&mut data);
        let ModOrGroup::Individual(m) = &data.profiles["default"].mods[0] else {
            panic!()
        };
        assert_eq!(m.id, "stable");
        assert!(!m.enabled);
        assert_eq!(m.priority, 7);
        assert_eq!(m.spec.url, data.groups["default"].mods[0].spec.url);
        finish(&journal, &data, root.path(), &root.path().join("cache")).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(dest.join("a.pak")).unwrap(), b"other");
        assert_eq!(fs::read(dest.join("a (1).pak")).unwrap(), b"source");
    }

    #[test]
    fn preview_lists_colliding_incoming_files() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let second = root.path().join("second");
        let dest = root.path().join("mods");
        for folder in [&first, &second, &dest] {
            fs::create_dir(folder).unwrap();
        }
        let a = first.join("same.pak");
        let b = second.join("same.pak");
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        let mut data = Data::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .extend([member(&a), member(&b)]);
        let preview = plan(&data, &dest, &root.path().join("cache")).unwrap();
        assert_eq!(preview.conflicts, 1);
        let conflict = &preview.conflict_details[0];
        assert_eq!(conflict.incoming, fs::canonicalize(b).unwrap());
        assert_eq!(
            conflict.other_source.as_deref(),
            Some(fs::canonicalize(a).unwrap().as_path())
        );
        assert!(conflict.existing.is_none());
    }

    #[test]
    fn interruption_before_commit_keeps_original_and_reuses_copy() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("a.zip");
        let dest = root.path().join("mods");
        fs::create_dir(&dest).unwrap();
        fs::write(&source, b"source").unwrap();
        let mut data = Data::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(member(&source));
        let p = plan(&data, &dest, &root.path().join("cache")).unwrap();
        prepare(p, root.path(), |_, _| {}).unwrap();
        recover(&data, root.path(), &root.path().join("cache")).unwrap();
        assert!(source.exists());
        let p = plan(&data, &dest, &root.path().join("cache")).unwrap();
        let journal = prepare(p, root.path(), |_, _| {}).unwrap();
        journal.apply(&mut data);
        finish(&journal, &data, root.path(), &root.path().join("cache")).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
    }

    #[test]
    fn committed_recovery_remaps_exclusions_and_skips_missing_files() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("a.pak");
        let dest = root.path().join("mods");
        let cache = root.path().join("cache");
        fs::create_dir(&dest).unwrap();
        fs::create_dir(&cache).unwrap();
        fs::write(&source, b"source").unwrap();
        let mut data = Data::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(member(&source));
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(member(&root.path().join("missing.zip")));
        data.bitfix_scripts
            .push(member(&root.path().join("patch.lua")));
        let exclusions = Exclusions {
            excluded_paths: [key(&fs::canonicalize(&source).unwrap())]
                .into_iter()
                .collect(),
        };
        write_atomic(&cache.join("excluded_mod_imports.json"), &exclusions).unwrap();
        let p = plan(&data, &dest, &cache).unwrap();
        assert_eq!(p.sources.len(), 1);
        assert_eq!(p.skipped.len(), 1);
        let journal = prepare(p, root.path(), |_, _| {}).unwrap();
        journal.apply(&mut data);
        recover(&data, root.path(), &cache).unwrap();
        assert!(!source.exists());
        assert!(dest.join("a.pak").exists());
        let saved: Exclusions =
            serde_json::from_slice(&fs::read(cache.join("excluded_mod_imports.json")).unwrap())
                .unwrap();
        assert!(
            saved
                .excluded_paths
                .contains(&key(&fs::canonicalize(dest.join("a.pak")).unwrap()))
        );
        assert!(data.bitfix_scripts[0].spec.url.ends_with("patch.lua"));
        assert!(
            data.groups["default"].mods[1]
                .spec
                .url
                .ends_with("missing.zip")
        );
    }
}
