//! Failure-path coverage for the local mod relocation transaction.
use super::*;
use crate::{
    providers::{ModSpecification, ModStore},
    state::{ConfigWrapper, ModConfig, State, VersionAnnotatedModData},
};

struct Fixture {
    root: tempfile::TempDir,
    source: PathBuf,
    destination: PathBuf,
    cache: PathBuf,
    data: Data,
}

fn member(path: &Path, id: &str) -> ModConfig {
    ModConfig {
        id: id.into(),
        spec: ModSpecification::new(path.to_string_lossy().into_owned()),
        description: Some("preserve me".into()),
        required: false,
        member_id: None,
        enabled: false,
        priority: 7,
    }
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("a.pak");
        let destination = root.path().join("mods");
        let cache = root.path().join("cache");
        fs::create_dir(&destination).unwrap();
        fs::create_dir(&cache).unwrap();
        fs::write(&source, b"original archive").unwrap();
        let mut data = Data::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(member(&source, "original"));
        Self {
            root,
            source,
            destination,
            cache,
            data,
        }
    }

    fn plan(&self) -> Plan {
        plan(&self.data, &self.destination, &self.cache).unwrap()
    }

    fn prepare(&self) -> Journal {
        prepare(self.plan(), self.root.path(), |_, _| {}).unwrap()
    }

    fn finish(&self, journal: &Journal) -> FinishOutcome {
        finish(journal, &self.data, self.root.path(), &self.cache).unwrap()
    }

    fn state(&self, path: &Path) -> State {
        State {
            dirs: crate::Dirs {
                config_dir: self.root.path().to_path_buf(),
                cache_dir: self.cache.clone(),
                data_dir: self.destination.clone(),
            },
            config: ConfigWrapper::memory(Default::default()),
            mod_data: ConfigWrapper::new(path, VersionAnnotatedModData::V0_3_0(self.data.clone())),
            store: ModStore::new(&self.cache, &Default::default())
                .unwrap()
                .into(),
        }
    }
}

#[test]
fn deleted_destination_repairs_and_persists_reference() {
    let mut f = Fixture::new();
    let journal = f.prepare();
    journal.apply(&mut f.data);
    let target = &journal.entries[0].destination;
    fs::remove_file(target).unwrap();
    let path = f.root.path().join("mod_data.json");
    let mut state = f.state(&path);
    state.mod_data.save().unwrap();
    let outcome = f.finish(&journal);
    assert!(matches!(&outcome, FinishOutcome::Repair { .. }));
    let (_, success) = resolve_outcome(&mut state, outcome).unwrap();
    assert!(!success);
    let saved: VersionAnnotatedModData = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let restored = &saved.groups["default"].mods[0];
    assert_eq!(
        fs::canonicalize(&restored.spec.url).unwrap(),
        fs::canonicalize(&f.source).unwrap()
    );
    assert_eq!(restored.id, "original");
    assert_eq!(restored.description.as_deref(), Some("preserve me"));
    assert_eq!(restored.priority, 7);
    assert!(!restored.enabled);
    assert!(!target.exists());
    assert!(!journal_pending(f.root.path()));
}

#[test]
fn repair_save_failure_rolls_back_memory_and_keeps_journal() {
    let mut f = Fixture::new();
    let journal = f.prepare();
    journal.apply(&mut f.data);
    fs::remove_file(&journal.entries[0].destination).unwrap();
    let path = f.root.path().join("absent-parent").join("mod_data.json");
    let mut state = f.state(&path);
    let before = state.mod_data.groups["default"].mods[0].spec.url.clone();
    let revision = state.mod_data.revision();
    assert!(resolve_outcome(&mut state, f.finish(&journal)).is_err());
    assert_eq!(state.mod_data.groups["default"].mods[0].spec.url, before);
    assert_eq!(state.mod_data.revision(), revision);
    assert!(journal_pending(f.root.path()));
    assert_eq!(fs::read(&f.source).unwrap(), b"original archive");
    assert!(!path.exists());
    // Restore the missing parent so the ConfigWrapper's Drop can save normally.
    fs::create_dir(path.parent().unwrap()).unwrap();
}

#[test]
fn changed_original_is_retained_without_blocking_future_moves() {
    let mut f = Fixture::new();
    let journal = f.prepare();
    journal.apply(&mut f.data);
    fs::write(&f.source, b"new source contents").unwrap();
    let FinishOutcome::Complete(message) = f.finish(&journal) else {
        panic!("expected completed move with retained original")
    };
    assert!(message.contains("Source changed"));
    assert_eq!(fs::read(&f.source).unwrap(), b"new source contents");
    assert_eq!(
        fs::read(&journal.entries[0].destination).unwrap(),
        b"original archive"
    );
    assert!(!journal_pending(f.root.path()));
}

#[cfg(windows)]
#[test]
fn locked_original_is_reported_and_does_not_block_future_moves() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut f = Fixture::new();
    let journal = f.prepare();
    journal.apply(&mut f.data);
    // FILE_SHARE_READ permits verification but excludes FILE_SHARE_DELETE.
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&f.source)
        .unwrap();
    assert!(verified(&f.source, journal.entries[0].digest));
    let FinishOutcome::Complete(message) = f.finish(&journal) else {
        panic!("expected retained original")
    };
    assert!(message.contains("Cannot remove"), "{message}");
    assert!(f.source.exists());
    assert!(!journal_pending(f.root.path()));
    drop(lock);
    assert_eq!(fs::read(&f.source).unwrap(), b"original archive");
    assert_eq!(
        fs::read(&journal.entries[0].destination).unwrap(),
        b"original archive"
    );
}

#[test]
fn stale_plan_rejects_member_changes_and_destination_changes() {
    let mut f = Fixture::new();
    let journal = f.prepare();
    assert!(journal.matches_sources(&f.data, Some(&f.destination)));
    assert!(!journal.matches_sources(&f.data, None));
    assert!(!journal.matches_sources(&f.data, Some(&f.cache)));
    f.data
        .groups
        .get_mut("default")
        .unwrap()
        .mods
        .push(member(&f.source, "added"));
    assert!(!journal.matches_sources(&f.data, Some(&f.destination)));
    let _ = f.data.groups.get_mut("default").unwrap().mods.pop();
    f.data.groups.get_mut("default").unwrap().mods[0].id = "replaced".into();
    assert!(!journal.matches_sources(&f.data, Some(&f.destination)));
    assert_eq!(fs::read(&f.source).unwrap(), b"original archive");
}

#[test]
fn identical_incoming_archives_share_one_verified_destination() {
    let mut f = Fixture::new();
    let other_dir = f.root.path().join("other");
    fs::create_dir(&other_dir).unwrap();
    let other = other_dir.join("a.pak");
    fs::copy(&f.source, &other).unwrap();
    f.data
        .groups
        .get_mut("default")
        .unwrap()
        .mods
        .push(member(&other, "second"));
    let preview = f.plan();
    assert_eq!(preview.sources.len(), 2);
    assert_eq!(preview.conflict_details.len(), 1);
    assert_eq!(preview.conflict_details[0].other_identical, Some(true));
    let journal = prepare(preview, f.root.path(), |_, _| {}).unwrap();
    assert_eq!(
        journal.entries[0].destination,
        journal.entries[1].destination
    );
    journal.apply(&mut f.data);
    assert_eq!(
        f.data.groups["default"].mods[0].spec.url,
        f.data.groups["default"].mods[1].spec.url
    );
    assert!(matches!(f.finish(&journal), FinishOutcome::Complete(_)));
    assert!(!f.source.exists());
    assert!(!other.exists());
    assert_eq!(fs::read_dir(&f.destination).unwrap().count(), 1);
    assert_eq!(
        fs::read(f.destination.join("a.pak")).unwrap(),
        b"original archive"
    );
}

#[test]
fn identical_existing_archive_is_reported_in_preview() {
    let f = Fixture::new();
    fs::copy(&f.source, f.destination.join("a.pak")).unwrap();
    let preview = f.plan();
    assert_eq!(preview.conflict_details[0].existing_identical, Some(true));
    assert!(preview.conflict_details[0].other_identical.is_none());
}

#[test]
fn legacy_journal_without_stage_or_ids_is_recoverable() {
    let mut f = Fixture::new();
    let journal = f.prepare();
    journal.apply(&mut f.data);
    let mut legacy = serde_json::to_value(&journal).unwrap();
    legacy.as_object_mut().unwrap().remove("stage");
    for entry in legacy["entries"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("member_ids");
    }
    let decoded: Journal = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(decoded.stage, Stage::Prepared);
    assert!(decoded.entries[0].member_ids.is_empty());
    write_atomic(&f.root.path().join(JOURNAL), &legacy).unwrap();
    assert!(matches!(
        recover(&f.data, f.root.path(), &f.cache).unwrap(),
        FinishOutcome::Complete(_)
    ));
    assert!(!journal_pending(f.root.path()));
    assert!(!f.source.exists());
    assert_eq!(
        fs::read(&journal.entries[0].destination).unwrap(),
        b"original archive"
    );
}

#[test]
fn malformed_journal_can_be_discarded_without_touching_mod_files() {
    let f = Fixture::new();
    let journal = f.prepare();
    let path = f.root.path().join(JOURNAL);
    fs::write(&path, b"{broken").unwrap();
    assert!(recover(&f.data, f.root.path(), &f.cache).is_err());
    assert!(journal_pending(f.root.path()));
    assert!(prepare(f.plan(), f.root.path(), |_, _| {}).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{broken");
    discard(f.root.path()).unwrap();
    discard(f.root.path()).unwrap();
    assert!(!journal_pending(f.root.path()));
    assert_eq!(fs::read(&f.source).unwrap(), b"original archive");
    assert_eq!(
        fs::read(&journal.entries[0].destination).unwrap(),
        b"original archive"
    );
}

#[test]
fn destination_claimed_after_preview_is_not_overwritten() {
    let f = Fixture::new();
    let preview = f.plan();
    assert_eq!(preview.conflicts, 0);
    let target = f.destination.join("a.pak");
    let journal = prepare(preview, f.root.path(), |done, total| {
        if done == 0 && total == 1 {
            fs::write(&target, b"external file").unwrap();
        }
    })
    .unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"external file");
    assert_eq!(
        fs::read(&journal.entries[0].destination).unwrap(),
        b"original archive"
    );
    assert_ne!(
        journal.entries[0].destination,
        fs::canonicalize(target).unwrap()
    );
    assert!(f.source.exists());
}

#[test]
fn local_digest_cache_remaps_and_invalidates_only_affected_keys() {
    let f = Fixture::new();
    let state = f.state(&f.root.path().join("mod_data.json"));
    let old = ModSpecification::new(f.source.to_string_lossy().into_owned());
    let unrelated_path = f.root.path().join("unrelated.zip");
    fs::write(&unrelated_path, b"unrelated").unwrap();
    let unrelated = ModSpecification::new(unrelated_path.to_string_lossy().into_owned());
    state
        .store
        .refresh_local_files(&[old.clone(), unrelated.clone()]);
    let digest = state.store.cached_local_file(&old).unwrap();
    let unrelated_digest = state.store.cached_local_file(&unrelated).unwrap();
    let journal = f.prepare();
    let mappings = journal.mappings();
    let (new_url, _) = &mappings[&old.url];
    let new = ModSpecification::new(new_url.clone());
    let before = state.store.metadata_revision();
    state.store.remap_local_files(&mappings, true);
    assert_eq!(state.store.cached_local_file(&old), None);
    assert_eq!(state.store.cached_local_file(&new), Some(digest));
    assert_eq!(
        state.store.cached_local_file(&unrelated),
        Some(unrelated_digest)
    );
    let after = state.store.metadata_revision();
    assert_eq!(after.0, before.0);
    assert_eq!(after.1, before.1.wrapping_add(1));
    state.store.remap_local_files(&mappings, false);
    assert_eq!(state.store.cached_local_file(&new), None);
    assert_eq!(state.store.cached_local_file(&old), None);
    assert_eq!(
        state.store.cached_local_file(&unrelated),
        Some(unrelated_digest)
    );
}

#[cfg(unix)]
#[test]
fn symbolic_link_source_is_skipped_and_destination_link_is_not_reused() {
    use std::os::unix::fs::symlink;
    let mut f = Fixture::new();
    let alias = f.root.path().join("alias.pak");
    symlink(&f.source, &alias).unwrap();
    f.data
        .groups
        .get_mut("default")
        .unwrap()
        .mods
        .push(member(&alias, "alias"));
    let target = f.destination.join("a.pak");
    symlink(&f.source, &target).unwrap();
    let preview = f.plan();
    assert_eq!(preview.sources.len(), 1);
    assert_eq!(preview.skipped.len(), 1);
    assert_eq!(preview.conflict_details[0].existing_identical, None);
    let journal = prepare(preview, f.root.path(), |_, _| {}).unwrap();
    assert!(
        fs::symlink_metadata(&target)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read(&journal.entries[0].destination).unwrap(),
        b"original archive"
    );
    journal.apply(&mut f.data);
    assert!(matches!(f.finish(&journal), FinishOutcome::Complete(_)));
    // The remaining symlink reference protects the original from deletion.
    assert!(f.source.exists());
    assert_eq!(fs::read(alias).unwrap(), b"original archive");
}

#[cfg(unix)]
#[test]
fn source_replaced_by_symlink_after_preview_is_rejected() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let preview = f.plan();
    let other = f.root.path().join("other.pak");
    fs::rename(&f.source, &other).unwrap();
    symlink(&other, &f.source).unwrap();
    assert!(prepare(preview, f.root.path(), |_, _| {}).is_err());
    assert!(matches!(
        recover(&f.data, f.root.path(), &f.cache).unwrap(),
        FinishOutcome::Retained(_)
    ));
    assert_eq!(fs::read(&other).unwrap(), b"original archive");
    assert!(
        fs::symlink_metadata(&f.source)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_dir(&f.destination).unwrap().count(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn case_distinct_sources_are_not_merged() {
    let mut f = Fixture::new();
    let upper = f.root.path().join("A.pak");
    // create_new prevents overwriting a.pak if the temporary filesystem is case-insensitive.
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&upper)
        .unwrap();
    file.write_all(b"different archive").unwrap();
    drop(file);
    f.data
        .groups
        .get_mut("default")
        .unwrap()
        .mods
        .push(member(&upper, "uppercase"));
    let journal = f.prepare();
    assert_eq!(journal.entries.len(), 2);
    journal.apply(&mut f.data);
    assert!(matches!(f.finish(&journal), FinishOutcome::Complete(_)));
    assert_eq!(
        fs::read(f.destination.join("a.pak")).unwrap(),
        b"original archive"
    );
    assert_eq!(
        fs::read(f.destination.join("A.pak")).unwrap(),
        b"different archive"
    );
}
