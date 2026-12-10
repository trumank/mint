//! Relocate referenced local PAK/ZIP files without invalidating saved profiles.
use super::{ModData_v0_1_0 as Data, ModOrGroup, config::write_atomic};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[cfg(test)]
#[path = "local_consolidation_regression.rs"]
mod regression_tests;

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
    pub existing_identical: Option<bool>,
    pub other_identical: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct Source {
    path: PathBuf,
    aliases: Vec<String>,
    member_ids: BTreeSet<String>,
}

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Stage {
    Copying,
    // Older journals were written only after all copies were prepared.
    #[default]
    Prepared,
    Committed,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Journal {
    #[serde(default)]
    stage: Stage,
    entries: Vec<Entry>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Entry {
    source: PathBuf,
    destination: PathBuf,
    aliases: Vec<String>,
    digest: [u8; 32],
    #[serde(default)]
    member_ids: BTreeSet<String>,
}

// Repairs are keyed by both stable member ID and the committed URL. Never
// rewrite unrelated mods added after the transaction started.
pub(crate) type Repairs = BTreeMap<(String, String), String>;

#[derive(Debug)]
pub(crate) enum FinishOutcome {
    Complete(String),
    Retained(String),
    Repair {
        message: String,
        replacements: Repairs,
    },
}

pub(crate) fn journal_pending(config_dir: &Path) -> bool {
    config_dir.join(JOURNAL).try_exists().unwrap_or(true)
}

/// Abandon cleanup, never delete any mod file. This is also an escape hatch
/// for a malformed journal or permanently inaccessible source.
pub(crate) fn discard(config_dir: &Path) -> Result<(), String> {
    match fs::remove_file(config_dir.join(JOURNAL)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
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

fn members(data: &Data) -> impl Iterator<Item = &super::ModConfig> {
    data.profiles
        .values()
        .flat_map(|profile| {
            profile.mods.iter().filter_map(|item| match item {
                ModOrGroup::Individual(m) => Some(m),
                ModOrGroup::Group { .. } => None,
            })
        })
        .chain(data.groups.values().flat_map(|group| group.mods.iter()))
}

fn for_each_member_mut(data: &mut Data, mut visit: impl FnMut(&mut super::ModConfig)) {
    for profile in data.profiles.values_mut() {
        for item in &mut profile.mods {
            if let ModOrGroup::Individual(m) = item {
                visit(m);
            }
        }
    }
    for group in data.groups.values_mut() {
        for m in &mut group.mods {
            visit(m);
        }
    }
}

fn urls(data: &Data) -> BTreeSet<String> {
    members(data).map(|m| m.spec.url.clone()).collect()
}

pub(crate) fn plan(data: &Data, destination: &Path, cache_dir: &Path) -> Result<Plan, String> {
    let destination = fs::canonicalize(destination).map_err(|e| e.to_string())?;
    if !destination.is_dir() {
        return Err("Configured local mods path is not a directory".into());
    }
    let cache = fs::canonicalize(cache_dir).ok();
    if cache
        .as_ref()
        .is_some_and(|cache| destination.starts_with(cache))
    {
        return Err("The local mods folder must not be inside the managed cache".into());
    }
    let mut ids_by_url = BTreeMap::<String, BTreeSet<String>>::new();
    for member in members(data).filter(|m| supported(&m.spec.url)) {
        ids_by_url
            .entry(member.spec.url.clone())
            .or_default()
            .insert(member.id.clone());
    }
    let mut sources = BTreeMap::<PathBuf, Source>::new();
    let mut inside = BTreeSet::new();
    let mut skipped = Vec::new();
    let mut bytes = 0u64;
    let mut conflicts = 0;
    let mut names = BTreeMap::<String, PathBuf>::new();
    let mut conflict_details = Vec::new();
    for (url, member_ids) in ids_by_url {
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
            inside.insert(path);
            continue;
        }
        if cache.as_ref().is_some_and(|cache| path.starts_with(cache)) {
            skipped.push(format!("Managed cache file: {url}"));
            continue;
        }
        // Canonical paths, not lowercased strings: Windows directories may
        // be case-sensitive. Distinct files must never share a source entry.
        let source_key = path.clone();
        if let Some(source) = sources.get_mut(&source_key) {
            source.aliases.push(url);
            source.member_ids.extend(member_ids);
            continue;
        }
        let target = destination.join(path.file_name().ok_or("Missing filename")?);
        let other_source = names.insert(key(&target), path.clone());
        let existing = fs::symlink_metadata(&target).is_ok().then_some(target);
        if existing.is_some() || other_source.is_some() {
            conflicts += 1;
            let digest = hash(&path).ok();
            let compare = |candidate: &Path| {
                if !fs::symlink_metadata(candidate).is_ok_and(|metadata| metadata.is_file()) {
                    return None;
                }
                digest.zip(hash(candidate).ok()).map(|(a, b)| a == b)
            };
            let existing_identical = existing.as_deref().and_then(compare);
            let other_identical = other_source.as_deref().and_then(compare);
            conflict_details.push(FilenameConflict {
                incoming: path.clone(),
                existing,
                other_source,
                existing_identical,
                other_identical,
            });
        }
        bytes = bytes.saturating_add(meta.len());
        sources.insert(
            source_key,
            Source {
                path,
                aliases: vec![url],
                member_ids,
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
    let total = plan.sources.len();
    let mut journal = Journal {
        stage: Stage::Copying,
        entries: Vec::with_capacity(total),
    };
    // Atomically reserve the transaction before publishing any destination.
    // Never replace a pending journal, even if another process created it.
    let mut reservation = tempfile::NamedTempFile::new_in(config_dir).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(&mut reservation, &journal).map_err(|e| e.to_string())?;
    reservation
        .as_file()
        .sync_all()
        .map_err(|e| e.to_string())?;
    reservation
        .persist_noclobber(&journal_path)
        .map_err(|e| e.to_string())?;
    for (index, source) in plan.sources.into_iter().enumerate() {
        progress(index, total);
        if !fs::symlink_metadata(&source.path).is_ok_and(|m| m.is_file()) {
            return Err(format!(
                "Source is no longer a regular file: {}",
                source.path.display()
            ));
        }
        let digest = hash(&source.path)?;
        let (destination, exists) = target_for(&source.path, &plan.destination, digest)?;
        if destination.to_str().is_none() {
            return Err("Destination path is not valid UTF-8".into());
        }
        let staged = if exists {
            None
        } else {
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
            Some(temp)
        };
        journal.entries.push(Entry {
            source: source.path,
            destination: destination.clone(),
            aliases: source.aliases,
            digest,
            member_ids: source.member_ids,
        });
        // Record the intended destination before publication. Recovery of a
        // Copying transaction never deletes originals or unowned copies.
        write_atomic(&journal_path, &journal).map_err(|e| e.to_string())?;
        if let Some(temp) = staged {
            temp.persist_noclobber(&destination)
                .map_err(|e| e.to_string())?;
        }
    }
    // Earlier destinations may have changed during a long batch. Verify all
    // destinations again on the worker immediately before handing off commit.
    for entry in &journal.entries {
        if !verified(&entry.destination, entry.digest) {
            return Err(format!(
                "Destination changed before commit: {}",
                entry.destination.display()
            ));
        }
    }
    journal.stage = Stage::Prepared;
    write_atomic(&journal_path, &journal).map_err(|e| e.to_string())?;
    progress(total, total);
    Ok(journal)
}

fn verified(path: &Path, digest: [u8; 32]) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        && hash(path).is_ok_and(|actual| actual == digest)
}

impl Journal {
    pub(crate) fn matches_sources(&self, data: &Data, folder: Option<&Path>) -> bool {
        let Some(folder) = folder.and_then(|folder| fs::canonicalize(folder).ok()) else {
            return false;
        };
        let mut ids = BTreeMap::<&str, BTreeSet<&str>>::new();
        for member in members(data) {
            ids.entry(member.spec.url.as_str())
                .or_default()
                .insert(member.id.as_str());
        }
        self.entries.iter().all(|entry| {
            entry.destination.parent() == Some(folder.as_path())
                && entry
                    .aliases
                    .iter()
                    .all(|alias| ids.contains_key(alias.as_str()))
                && entry
                    .aliases
                    .iter()
                    .filter_map(|alias| ids.get(alias.as_str()))
                    .flatten()
                    .copied()
                    .collect::<BTreeSet<_>>()
                    == entry
                        .member_ids
                        .iter()
                        .map(String::as_str)
                        .collect::<BTreeSet<_>>()
        })
    }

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

/// Commit status is persisted before deleting anything. Only a Prepared
/// journal needs inference (the crash window between mod_data save and journal
/// commit). Ambiguous or interrupted pre-commit moves retain every file.
pub(crate) fn finish(
    journal: &Journal,
    data: &Data,
    config_dir: &Path,
    cache_dir: &Path,
) -> Result<FinishOutcome, String> {
    let current = urls(data);
    let committed = journal.entries.iter().all(|entry| {
        current.contains::<str>(entry.destination.to_string_lossy().as_ref())
            && entry.aliases.iter().all(|alias| !current.contains(alias))
    });
    if journal.stage == Stage::Copying || (journal.stage == Stage::Prepared && !committed) {
        let mut message = format!(
            "An interrupted or unconfirmed move was abandoned. No originals were removed by recovery. {} recorded destination(s) may remain and can be reused on retry.",
            journal.entries.len()
        );
        for entry in &journal.entries {
            message.push_str(&format!("\n{}", entry.destination.display()));
        }
        discard(config_dir)?;
        return Ok(FinishOutcome::Retained(message));
    }
    if journal.stage != Stage::Committed {
        // Save a durable phase before any source can be deleted. Current
        // references need not match this transaction on later recovery runs.
        let committed_journal = Journal {
            stage: Stage::Committed,
            entries: journal
                .entries
                .iter()
                .map(|e| Entry {
                    source: e.source.clone(),
                    destination: e.destination.clone(),
                    aliases: e.aliases.clone(),
                    digest: e.digest,
                    member_ids: e.member_ids.clone(),
                })
                .collect(),
        };
        write_atomic(&config_dir.join(JOURNAL), &committed_journal).map_err(|e| e.to_string())?;
    }
    // Verify all targets before any deletion. For invalid targets, restore
    // only affected member IDs that still point to the committed path, using
    // a verified original. Never overwrite externally modified files.
    let invalid: Vec<_> = journal
        .entries
        .iter()
        .filter(|e| !verified(&e.destination, e.digest))
        .collect();
    if !invalid.is_empty() {
        return Ok(repair_outcome(journal, data, invalid));
    }
    remap_exclusions(journal, cache_dir)?;
    let referenced: BTreeSet<_> = crate::mod_identity::all_specs(data)
        .into_iter()
        .filter(|spec| !spec.url.contains("://"))
        .filter_map(|spec| fs::canonicalize(spec.url).ok())
        .collect();
    let mut removed = 0;
    let mut retained = Vec::new();
    for entry in &journal.entries {
        match fs::symlink_metadata(&entry.source) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                retained.push(format!("Cannot inspect {}: {e}", entry.source.display()));
                continue;
            }
            Ok(_) => {}
        }
        if referenced.contains(&entry.source)
            || entry.aliases.iter().any(|alias| current.contains(alias))
        {
            retained.push(format!("Still referenced: {}", entry.source.display()));
            continue;
        }
        if !verified(&entry.source, entry.digest) {
            retained.push(format!(
                "Source changed or is inaccessible: {}",
                entry.source.display()
            ));
            continue;
        }
        if !verified(&entry.destination, entry.digest) {
            return Ok(repair_outcome(journal, data, vec![entry]));
        }
        // A locked/readonly source is not a reason to block all future moves.
        match fs::remove_file(&entry.source) {
            Ok(()) => removed += 1,
            Err(e) => retained.push(format!("Cannot remove {}: {e}", entry.source.display())),
        }
    }
    discard(config_dir)?;
    let mut result = format!(
        "Updated paths for {} files; removed {removed} originals.",
        journal.entries.len()
    );
    if !retained.is_empty() {
        result.push_str(&format!("\nRetained originals:\n{}", retained.join("\n")));
    }
    result.push_str("\n\nDestination paths:");
    for entry in &journal.entries {
        result.push_str(&format!(
            "\n{} → {}",
            entry.source.display(),
            entry.destination.display()
        ));
    }
    Ok(FinishOutcome::Complete(result))
}

fn repair_outcome(journal: &Journal, data: &Data, invalid: Vec<&Entry>) -> FinishOutcome {
    let mut replacements = Repairs::new();
    let mut details = Vec::new();
    for entry in invalid {
        let destination = entry.destination.to_string_lossy().into_owned();
        let original = journal.entries.iter().find(|candidate| {
            candidate.destination == entry.destination
                && candidate.digest == entry.digest
                && verified(&candidate.source, candidate.digest)
        });
        if let Some(original) = original {
            let source = original.source.to_string_lossy().into_owned();
            for id in &entry.member_ids {
                replacements.insert((id.clone(), destination.clone()), source.clone());
            }
            details.push(format!("{destination}\n  Verified original: {source}"));
        } else {
            details.push(format!(
                "{destination}\n  No verified original available; manually restore this file."
            ));
        }
    }
    let affected = members(data)
        .filter(|m| replacements.contains_key(&(m.id.clone(), m.spec.url.clone())))
        .count();
    FinishOutcome::Repair {
        message: format!(
            "Destination files changed or disappeared. Remaining originals were retained. {affected} matching mod reference(s) restored to verified originals. Other references may require manual relocation.\n{}",
            details.join("\n")
        ),
        replacements,
    }
}

pub(crate) fn recover(
    data: &Data,
    config_dir: &Path,
    cache_dir: &Path,
) -> Result<FinishOutcome, String> {
    let journal: Journal = match fs::read(config_dir.join(JOURNAL)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(FinishOutcome::Complete("No pending local mod move.".into()));
        }
        Err(e) => return Err(e.to_string()),
    };
    finish(&journal, data, config_dir, cache_dir)
}

fn apply_repairs(data: &mut Data, replacements: &Repairs) {
    for_each_member_mut(data, |member| {
        if let Some(source) = replacements.get(&(member.id.clone(), member.spec.url.clone())) {
            member.spec.url.clone_from(source);
        }
    });
}

/// Apply repairs on the owner thread and save atomically before dropping the
/// journal. If a save fails, restore in-memory state and leave recovery intact.
pub(crate) fn resolve_outcome(
    state: &mut super::State,
    outcome: FinishOutcome,
) -> Result<(String, bool), String> {
    match outcome {
        FinishOutcome::Complete(message) => Ok((message, true)),
        FinishOutcome::Retained(message) => Ok((message, false)),
        FinishOutcome::Repair {
            message,
            replacements,
        } => {
            let old = (**state.mod_data).clone();
            apply_repairs(&mut state.mod_data, &replacements);
            if let Err(e) = state.mod_data.save() {
                **state.mod_data = old;
                return Err(format!(
                    "Could not save repaired paths: {e}. Recovery retained."
                ));
            }
            discard(&state.dirs.config_dir)?;
            Ok((message, false))
        }
    }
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
        assert_eq!(plan.conflict_details[0].existing_identical, Some(false));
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

    #[test]
    fn committed_recovery_survives_later_profile_edits() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("a.pak");
        let dest = root.path().join("mods");
        fs::create_dir(&dest).unwrap();
        fs::write(&source, b"source").unwrap();
        let mut data = Data::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(member(&source));
        let mut journal = prepare(
            plan(&data, &dest, &root.path().join("cache")).unwrap(),
            root.path(),
            |_, _| {},
        )
        .unwrap();
        journal.apply(&mut data);
        journal.stage = Stage::Committed;
        write_atomic(&root.path().join(JOURNAL), &journal).unwrap();
        data.groups.get_mut("default").unwrap().mods.clear();
        assert!(matches!(
            recover(&data, root.path(), &root.path().join("cache")).unwrap(),
            FinishOutcome::Complete(_)
        ));
        assert!(!journal_pending(root.path()));
        assert_eq!(fs::read(dest.join("a.pak")).unwrap(), b"source");
        assert!(!source.exists());
    }

    #[test]
    fn changed_destination_proposes_repair_without_deleting_files() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("a.pak");
        let dest = root.path().join("mods");
        fs::create_dir(&dest).unwrap();
        fs::write(&source, b"source").unwrap();
        let mut data = Data::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(member(&source));
        let journal = prepare(
            plan(&data, &dest, &root.path().join("cache")).unwrap(),
            root.path(),
            |_, _| {},
        )
        .unwrap();
        journal.apply(&mut data);
        let url = data.groups["default"].mods[0].spec.url.clone();
        fs::write(dest.join("a.pak"), b"external edit").unwrap();
        let outcome = finish(&journal, &data, root.path(), &root.path().join("cache")).unwrap();
        let FinishOutcome::Repair { replacements, .. } = outcome else {
            panic!("expected repair")
        };
        let original = fs::canonicalize(&source)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            replacements.get(&("stable".to_owned(), url.clone())),
            Some(&original)
        );
        let mut unrelated = member(&dest.join("a.pak"));
        unrelated.id = "later".into();
        unrelated.spec.url.clone_from(&url);
        data.groups.get_mut("default").unwrap().mods.push(unrelated);
        apply_repairs(&mut data, &replacements);
        assert_eq!(data.groups["default"].mods[0].spec.url, original);
        assert_eq!(data.groups["default"].mods[1].spec.url, url);
        assert!(source.exists());
        assert_eq!(fs::read(dest.join("a.pak")).unwrap(), b"external edit");
        assert!(journal_pending(root.path()));
    }

    #[test]
    fn incomplete_copy_never_deletes_sources_even_if_paths_look_committed() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("a.pak");
        let dest = root.path().join("mods");
        fs::create_dir(&dest).unwrap();
        fs::write(&source, b"source").unwrap();
        let mut data = Data::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(member(&source));
        let mut journal = prepare(
            plan(&data, &dest, &root.path().join("cache")).unwrap(),
            root.path(),
            |_, _| {},
        )
        .unwrap();
        journal.apply(&mut data);
        journal.stage = Stage::Copying;
        write_atomic(&root.path().join(JOURNAL), &journal).unwrap();
        assert!(matches!(
            recover(&data, root.path(), &root.path().join("cache")).unwrap(),
            FinishOutcome::Retained(_)
        ));
        assert!(source.exists());
        assert!(dest.join("a.pak").exists());
        assert!(!journal_pending(root.path()));
    }

    #[test]
    fn failed_second_copy_leaves_recoverable_journal_and_original() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("a.pak");
        let second = root.path().join("b.pak");
        let dest = root.path().join("mods");
        fs::create_dir(&dest).unwrap();
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();
        let mut data = Data::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .extend([member(&first), member(&second)]);
        let plan = plan(&data, &dest, &root.path().join("cache")).unwrap();
        fs::remove_file(&second).unwrap();
        assert!(prepare(plan, root.path(), |_, _| {}).is_err());
        let journal: Journal =
            serde_json::from_slice(&fs::read(root.path().join(JOURNAL)).unwrap()).unwrap();
        assert_eq!(journal.stage, Stage::Copying);
        assert_eq!(journal.entries.len(), 1);
        assert!(matches!(
            recover(&data, root.path(), &root.path().join("cache")).unwrap(),
            FinishOutcome::Retained(_)
        ));
        assert_eq!(fs::read(&first).unwrap(), b"first");
        assert_eq!(fs::read(dest.join("a.pak")).unwrap(), b"first");
        assert!(!journal_pending(root.path()));
    }

    #[test]
    fn managed_cache_is_not_a_valid_destination() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        fs::create_dir(&cache).unwrap();
        assert!(plan(&Data::default(), &cache, &cache).is_err());
    }
}
