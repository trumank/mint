//! Application data relocation regression tests.
use std::fs;
use std::path::{Path, PathBuf};

use crate::Dirs;

use super::cleanup::keep_old_files_at;
use super::identity::{
    IDENTITY_NAME, LEGACY_IDENTITY_NAME, directory_gate_path, directory_identity, read_identities,
    read_identity,
};
use super::journal::{Active, Destination, Transaction, load_at, location_file, save};
use super::migration::{copy_verified, prepare_transaction, verify_copies};
use super::paths::{canonical_paths, checked_root, custom_paths, empty_directory, raw_paths};
use super::schedule::{cancel_at, schedule_at, schedule_from_parent_at};
use super::startup::activate_at;

fn setup() -> (tempfile::TempDir, Dirs, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dirs = Dirs::from_path(root.path().join("default")).unwrap();
    let anchor = root.path().join("journal");
    let target = root.path().join("custom");
    fs::create_dir(&anchor).unwrap();
    fs::create_dir(&target).unwrap();
    (root, dirs, anchor, target)
}

fn populate(dirs: &Dirs) {
    fs::write(dirs.config_dir.join("config.json"), b"settings").unwrap();
    fs::write(dirs.config_dir.join("mod_data.json"), b"profiles").unwrap();
    fs::create_dir(dirs.cache_dir.join("blobs")).unwrap();
    fs::write(dirs.cache_dir.join("blobs/mod"), b"archive").unwrap();
    fs::write(dirs.cache_dir.join("cache.json"), b"metadata").unwrap();
    fs::create_dir(dirs.data_dir.join("lint-reports")).unwrap();
    fs::write(dirs.data_dir.join("lint-reports/report.txt"), b"lint").unwrap();
    fs::write(dirs.data_dir.join("mint.log"), b"log").unwrap();
}

fn assert_contents(paths: &[PathBuf; 3]) {
    for (index, name, bytes) in [
        (0, "config.json", &b"settings"[..]),
        (0, "mod_data.json", &b"profiles"[..]),
        (1, "blobs/mod", &b"archive"[..]),
        (1, "cache.json", &b"metadata"[..]),
        (2, "lint-reports/report.txt", &b"lint"[..]),
        (2, "mint.log", &b"log"[..]),
    ] {
        assert_eq!(fs::read(paths[index].join(name)).unwrap(), bytes);
    }
}

#[test]
fn default_and_round_trip_move_all_three_directories() {
    let (root, mut dirs, anchor, target) = setup();
    let defaults = raw_paths(&dirs);
    activate_at(&mut dirs, &anchor).unwrap();
    let default_gates = canonical_paths(&raw_paths(&dirs))
        .unwrap()
        .map(|path| directory_gate_path(&path).unwrap());
    assert_eq!(raw_paths(&dirs), defaults);
    populate(&dirs);
    schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
    assert_contents(&defaults);
    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(
        raw_paths(&dirs),
        canonical_paths(&custom_paths(&target)).unwrap()
    );
    assert_contents(&raw_paths(&dirs));
    for path in &defaults {
        assert!(empty_directory(path).unwrap());
    }
    assert!(default_gates.iter().all(|path| !path.exists()));
    schedule_at(&anchor, &dirs, Destination::Default).unwrap();
    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(raw_paths(&dirs), canonical_paths(&defaults).unwrap());
    assert_contents(&defaults);
    for path in &custom_paths(&target) {
        assert!(empty_directory(path).unwrap());
    }
    assert!(load_at(&anchor).unwrap().active.is_none());
}

fn journal(dirs: &Dirs, anchor: &Path, target: &Path) -> Transaction {
    schedule_at(anchor, dirs, Destination::Custom(target.to_path_buf())).unwrap();
    let mut location = load_at(anchor).unwrap();
    let source = canonical_paths(&raw_paths(dirs)).unwrap();
    let ids = read_identities(&source, None).unwrap();
    let transaction = prepare_transaction(
        anchor,
        &source,
        &ids,
        &source,
        location.pending.clone().unwrap(),
    )
    .unwrap();
    location.transaction = Some(transaction.clone());
    save(anchor, &location).unwrap();
    transaction
}

#[test]
fn interrupted_copy_recovers_before_opening_any_directory() {
    let (_root, mut dirs, anchor, target) = setup();
    populate(&dirs);
    let defaults = raw_paths(&dirs);
    let transaction = journal(&dirs, &anchor, &target);
    copy_verified(&transaction.moves[0]).unwrap();
    assert_contents(&defaults);
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&raw_paths(&dirs));
    for path in &defaults {
        assert!(empty_directory(path).unwrap());
    }
    assert!(!load_at(&anchor).unwrap().recovering());
}

#[test]
fn changed_source_rolls_back_all_copies() {
    let (_root, mut dirs, anchor, target) = setup();
    populate(&dirs);
    let transaction = journal(&dirs, &anchor, &target);
    copy_verified(&transaction.moves[0]).unwrap();
    fs::write(dirs.cache_dir.join("cache.json"), b"updated").unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(
        fs::read(dirs.cache_dir.join("cache.json")).unwrap(),
        b"updated"
    );
    assert_eq!(
        fs::read(dirs.config_dir.join("mod_data.json")).unwrap(),
        b"profiles"
    );
    for path in &custom_paths(&target) {
        assert!(empty_directory(path).unwrap());
    }
    assert!(load_at(&anchor).unwrap().active.is_none());
}

#[test]
fn failed_rollback_keeps_source_and_does_not_block_next_startup() {
    let (_root, mut dirs, anchor, target) = setup();
    populate(&dirs);
    let original = raw_paths(&dirs);
    let transaction = journal(&dirs, &anchor, &target);
    copy_verified(&transaction.moves[0]).unwrap();
    copy_verified(&transaction.moves[1]).unwrap();
    let unrelated = target.join("config/unrelated.txt");
    fs::write(&unrelated, b"keep").unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&original);
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
    // Cleanup of the independent cache directory still succeeds.
    assert!(empty_directory(&target.join("cache")).unwrap());
    let location = load_at(&anchor).unwrap();
    assert!(!location.recovering());
    assert!(location.pending_destination().is_none());
    assert!(
        location
            .last_error
            .unwrap()
            .contains("Destination cleanup incomplete")
    );
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&raw_paths(&dirs));
}

#[test]
fn unavailable_uncommitted_destination_keeps_original_location() {
    let (_root, mut dirs, anchor, target) = setup();
    populate(&dirs);
    let original = raw_paths(&dirs);
    let _transaction = journal(&dirs, &anchor, &target);
    let missing = target.join("data");
    fs::remove_file(missing.join(IDENTITY_NAME)).unwrap();
    fs::remove_dir(&missing).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&original);
    let location = load_at(&anchor).unwrap();
    assert!(!location.recovering());
    assert!(location.pending_destination().is_none());
    assert!(location.last_error.unwrap().contains("cleanup skipped"));
    assert!(!missing.exists());
}

#[test]
fn cancelling_removes_only_new_destination_folders() {
    let (_root, mut dirs, anchor, parent) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    populate(&dirs);
    let sibling = parent.join("keep.txt");
    fs::write(&sibling, b"keep").unwrap();
    schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
    assert!(parent.join("mint/config").is_dir());
    cancel_at(&anchor).unwrap();
    assert!(!parent.join("mint").exists());
    assert_eq!(fs::read(sibling).unwrap(), b"keep");
    assert!(load_at(&anchor).unwrap().pending_destination().is_none());
    assert_contents(&raw_paths(&dirs));
}

#[test]
fn cancelling_preserves_preexisting_folders_and_markers() {
    let (_root, mut dirs, anchor, parent) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    let root = parent.join("mint");
    fs::create_dir_all(root.join("config")).unwrap();
    fs::create_dir(root.join("data")).unwrap();
    let config = checked_root(&root.join("config")).unwrap();
    let id = directory_identity(&config, None).unwrap();
    schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
    cancel_at(&anchor).unwrap();
    assert_eq!(
        read_identity(&config.join(IDENTITY_NAME)).unwrap(),
        Some(id)
    );
    assert!(root.join("data").is_dir());
    assert!(!root.join("data").join(IDENTITY_NAME).exists());
    assert!(!root.join("cache").exists());
    assert!(root.is_dir());
}

#[test]
fn cancelling_preserves_new_unrelated_files_and_changed_identities() {
    let (_root, mut dirs, anchor, parent) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
    let root = parent.join("mint");
    let unrelated = root.join("config/keep.txt");
    fs::write(&unrelated, b"keep").unwrap();
    let marker = root.join("data").join(IDENTITY_NAME);
    fs::write(&marker, "00000000000000000000000000000000").unwrap();
    cancel_at(&anchor).unwrap();
    assert_eq!(fs::read(unrelated).unwrap(), b"keep");
    assert!(marker.exists());
    assert!(!root.join("cache").exists());
    assert!(load_at(&anchor).unwrap().pending_destination().is_none());
}

#[test]
fn refuses_nonempty_and_nested_destinations() {
    let (_root, dirs, anchor, target) = setup();
    fs::write(target.join("unrelated"), b"keep").unwrap();
    assert!(schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).is_err());
    assert!(schedule_at(&anchor, &dirs, Destination::Custom(dirs.config_dir.clone())).is_err());
    assert_eq!(fs::read(target.join("unrelated")).unwrap(), b"keep");
}

#[test]
fn missing_destination_identity_keeps_original_data() {
    let (_root, mut dirs, anchor, target) = setup();
    populate(&dirs);
    schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
    fs::remove_file(target.join("data").join(IDENTITY_NAME)).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&raw_paths(&dirs));
    assert!(load_at(&anchor).unwrap().last_error.is_some());
    assert!(!target.join("data/mint.log").exists());
}

#[test]
fn committed_cleanup_resumes_without_overwriting_live_config() {
    let (_root, mut dirs, anchor, target) = setup();
    populate(&dirs);
    let defaults = raw_paths(&dirs);
    let mut transaction = journal(&dirs, &anchor, &target);
    for movement in &transaction.moves {
        copy_verified(movement).unwrap();
    }
    transaction.committed = true;
    let mut location = load_at(&anchor).unwrap();
    location.active = Some(Active {
        root: fs::canonicalize(&target).unwrap(),
        ids: std::array::from_fn(|i| transaction.moves[i].target_id.clone()),
    });
    location.pending = None;
    location.transaction = Some(transaction);
    save(&anchor, &location).unwrap();
    fs::remove_file(defaults[0].join("config.json")).unwrap();
    fs::write(target.join("config/config.json"), b"new settings").unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(
        fs::read(dirs.config_dir.join("config.json")).unwrap(),
        b"new settings"
    );
    for path in &defaults {
        assert!(empty_directory(path).unwrap());
    }
    assert!(!load_at(&anchor).unwrap().recovering());
}

#[test]
fn selected_parent_gets_mint_child_without_touching_siblings() {
    let (root, mut dirs, anchor, parent) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    populate(&dirs);
    fs::write(parent.join("unrelated.txt"), b"keep").unwrap();
    schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
    let expected = fs::canonicalize(parent.join("mint")).unwrap();
    let location = load_at(&anchor).unwrap();
    assert!(
        matches!(location.pending_destination(), Some(Destination::Custom(path)) if path == &expected)
    );
    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(
        raw_paths(&dirs),
        canonical_paths(&custom_paths(&expected)).unwrap()
    );
    assert_contents(&raw_paths(&dirs));
    assert_eq!(fs::read(parent.join("unrelated.txt")).unwrap(), b"keep");
}

#[test]
fn selected_parent_does_not_overwrite_existing_mint_data() {
    let (_root, dirs, anchor, parent) = setup();
    fs::create_dir(parent.join("mint")).unwrap();
    let existing = parent.join("mint/unrelated.txt");
    fs::write(&existing, b"keep").unwrap();
    assert!(schedule_from_parent_at(&anchor, &dirs, &parent).is_err());
    assert_eq!(fs::read(existing).unwrap(), b"keep");
    assert!(load_at(&anchor).unwrap().pending_destination().is_none());
}

#[test]
fn opted_in_cleanup_removes_empty_roots_and_reset_recreates_defaults() {
    let (root, mut dirs, anchor, target) = setup();
    let defaults = raw_paths(&dirs);
    activate_at(&mut dirs, &anchor).unwrap();
    let default_gates = canonical_paths(&raw_paths(&dirs))
        .unwrap()
        .map(|path| directory_gate_path(&path).unwrap());
    assert!(default_gates.iter().all(|path| !path.exists()));
    let unrelated = root.path().join(".mintfixed-dir-unrelated.lock");
    fs::write(&unrelated, b"keep").unwrap();
    populate(&dirs);
    schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
    let mut location = load_at(&anchor).unwrap();
    location.pending.as_mut().unwrap().delete_old_empty_folders = true;
    save(&anchor, &location).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&raw_paths(&dirs));
    for path in &defaults {
        assert!(!path.exists(), "{} still exists", path.display());
    }
    assert!(!root.path().join("default").exists());
    assert!(default_gates.iter().all(|path| !path.exists()));
    let custom_gates = canonical_paths(&raw_paths(&dirs))
        .unwrap()
        .map(|path| directory_gate_path(&path).unwrap());
    assert!(custom_gates.iter().all(|path| !path.exists()));
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
    // Simulate the raw paths returned by default_dirs, without recreating them.
    let mut dirs = Dirs {
        config_dir: defaults[0].clone(),
        cache_dir: defaults[1].clone(),
        data_dir: defaults[2].clone(),
    };
    activate_at(&mut dirs, &anchor).unwrap();
    assert!(!defaults[0].exists());
    schedule_at(&anchor, &dirs, Destination::Default).unwrap();
    let mut location = load_at(&anchor).unwrap();
    location.pending.as_mut().unwrap().delete_old_empty_folders = true;
    save(&anchor, &location).unwrap();
    let mut dirs = Dirs {
        config_dir: defaults[0].clone(),
        cache_dir: defaults[1].clone(),
        data_dir: defaults[2].clone(),
    };
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&raw_paths(&dirs));
    assert!(!target.exists());
    assert!(custom_gates.iter().all(|path| !path.exists()));
    assert!(default_gates.iter().all(|path| !path.exists()));
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
}

#[test]
fn cleanup_does_not_remove_nonempty_parent() {
    let (root, mut dirs, anchor, target) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    let keep = root.path().join("default/keep.txt");
    fs::write(&keep, b"unrelated").unwrap();
    populate(&dirs);
    schedule_at(&anchor, &dirs, Destination::Custom(target)).unwrap();
    let mut location = load_at(&anchor).unwrap();
    location.pending.as_mut().unwrap().delete_old_empty_folders = true;
    save(&anchor, &location).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(fs::read(keep).unwrap(), b"unrelated");
    assert_contents(&raw_paths(&dirs));
}

#[test]
fn legacy_external_gates_are_removed_without_creating_new_ones() {
    let (_root, mut dirs, anchor, target) = setup();
    let paths = canonical_paths(&raw_paths(&dirs)).unwrap();
    let gates = paths.map(|path| directory_gate_path(&path).unwrap());
    for gate in &gates {
        fs::write(gate, b"").unwrap();
    }
    fs::write(&gates[2], b"unrelated data").unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert!(!gates[0].exists());
    assert!(!gates[1].exists());
    assert_eq!(fs::read(&gates[2]).unwrap(), b"unrelated data");
    schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
    let target_gates = canonical_paths(&custom_paths(&target))
        .unwrap()
        .map(|path| directory_gate_path(&path).unwrap());
    assert!(target_gates.iter().all(|path| !path.exists()));
    activate_at(&mut dirs, &anchor).unwrap();
    assert!(target_gates.iter().all(|path| !path.exists()));
}

#[test]
fn legacy_markers_upgrade_without_changing_ids_or_creating_locks() {
    let (_root, mut dirs, anchor, _target) = setup();
    let paths = canonical_paths(&raw_paths(&dirs)).unwrap();
    let id = "1234567890abcdef1234567890abcdef";
    for path in &paths {
        fs::write(path.join(LEGACY_IDENTITY_NAME), id).unwrap();
    }
    fs::write(anchor.join("location.lock"), b"").unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert!(!anchor.join("location.lock").exists());
    for path in &paths {
        assert_eq!(fs::read_to_string(path.join(IDENTITY_NAME)).unwrap(), id);
        assert!(!path.join(LEGACY_IDENTITY_NAME).exists());
    }
    // A second invocation is not excluded by a filesystem lock.
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(
        read_identities(&paths, None).unwrap(),
        [id.to_owned(), id.to_owned(), id.to_owned()]
    );
}

#[test]
fn cancelled_move_stays_cancelled_after_restart_and_can_be_rescheduled() {
    let (root, mut dirs, anchor, parent) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    populate(&dirs);
    let defaults = canonical_paths(&raw_paths(&dirs)).unwrap();
    schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
    cancel_at(&anchor).unwrap();
    assert!(!parent.join("mint").exists());

    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(canonical_paths(&raw_paths(&dirs)).unwrap(), defaults);
    assert_contents(&defaults);
    assert!(load_at(&anchor).unwrap().pending_destination().is_none());

    schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&raw_paths(&dirs));
    assert_eq!(
        raw_paths(&dirs),
        canonical_paths(&custom_paths(&parent.join("mint"))).unwrap()
    );
}

#[test]
fn cancelling_reset_keeps_custom_location_and_does_not_recreate_defaults() {
    let (_root, mut dirs, anchor, target) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    let defaults = raw_paths(&dirs);
    populate(&dirs);
    schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
    let mut location = load_at(&anchor).unwrap();
    location.pending.as_mut().unwrap().delete_old_empty_folders = true;
    save(&anchor, &location).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    let custom = raw_paths(&dirs);
    assert!(defaults.iter().all(|path| !path.exists()));

    schedule_at(&anchor, &dirs, Destination::Default).unwrap();
    cancel_at(&anchor).unwrap();
    cancel_at(&anchor).unwrap(); // Cancellation is idempotent.
    let mut dirs = Dirs {
        config_dir: defaults[0].clone(),
        cache_dir: defaults[1].clone(),
        data_dir: defaults[2].clone(),
    };
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(raw_paths(&dirs), custom);
    assert_contents(&custom);
    assert!(defaults.iter().all(|path| !path.exists()));
    assert!(load_at(&anchor).unwrap().pending_destination().is_none());
}

#[test]
fn cancelling_legacy_pending_move_preserves_untracked_destination() {
    let (_root, mut dirs, anchor, parent) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
    let paths = canonical_paths(&custom_paths(&parent.join("mint"))).unwrap();
    let ids = read_identities(&paths, None).unwrap();
    // Reproduce the on-disk journal format before ownership tracking existed.
    let mut value = serde_json::to_value(load_at(&anchor).unwrap()).unwrap();
    value["pending"]
        .as_object_mut()
        .unwrap()
        .remove("prepared")
        .unwrap();
    fs::write(location_file(&anchor), serde_json::to_vec(&value).unwrap()).unwrap();
    cancel_at(&anchor).unwrap();
    assert!(load_at(&anchor).unwrap().pending_destination().is_none());
    assert_eq!(read_identities(&paths, Some(&ids)).unwrap(), ids);
    assert!(paths.iter().all(|path| path.is_dir()));
}

#[test]
fn failed_custom_to_custom_rollback_allows_a_fresh_relocation() {
    let (root, mut dirs, anchor, first) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    populate(&dirs);
    schedule_at(&anchor, &dirs, Destination::Custom(first.clone())).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    let original = raw_paths(&dirs);
    let second = root.path().join("second");
    fs::create_dir(&second).unwrap();
    let transaction = journal(&dirs, &anchor, &second);
    copy_verified(&transaction.moves[0]).unwrap();
    copy_verified(&transaction.moves[1]).unwrap();
    let changed = second.join("config/config.json");
    fs::write(&changed, b"destination changed").unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(raw_paths(&dirs), original);
    assert_contents(&original);
    assert_eq!(fs::read(&changed).unwrap(), b"destination changed");
    assert!(empty_directory(&second.join("cache")).unwrap());
    let location = load_at(&anchor).unwrap();
    assert!(!location.recovering());
    assert!(location.pending_destination().is_none());
    assert_eq!(location.custom_root(), first.canonicalize().ok().as_deref());
    assert!(location.last_error.is_some());

    let third = root.path().join("third");
    fs::create_dir(&third).unwrap();
    schedule_from_parent_at(&anchor, &dirs, &third).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(
        raw_paths(&dirs),
        canonical_paths(&custom_paths(&third.join("mint"))).unwrap()
    );
    assert_contents(&raw_paths(&dirs));
    assert_eq!(fs::read(changed).unwrap(), b"destination changed");
}

#[test]
fn missing_source_identity_blocks_recovery_without_deleting_either_copy() {
    let (_root, mut dirs, anchor, target) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    populate(&dirs);
    let original = raw_paths(&dirs);
    let transaction = journal(&dirs, &anchor, &target);
    copy_verified(&transaction.moves[0]).unwrap();
    let marker = dirs.config_dir.join(IDENTITY_NAME);
    let identity = fs::read(&marker).unwrap();
    fs::remove_file(&marker).unwrap();
    assert!(activate_at(&mut dirs, &anchor).is_err());
    assert!(load_at(&anchor).unwrap().recovering());
    assert_contents(&original);
    assert_eq!(
        fs::read(target.join("config/config.json")).unwrap(),
        b"settings"
    );
    assert!(!marker.exists());

    fs::write(&marker, identity).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&raw_paths(&dirs));
    assert!(!load_at(&anchor).unwrap().recovering());
}

#[test]
fn cancellation_cannot_discard_an_in_progress_migration_journal() {
    let (_root, mut dirs, anchor, target) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    populate(&dirs);
    let original = raw_paths(&dirs);
    let transaction = journal(&dirs, &anchor, &target);
    copy_verified(&transaction.moves[0]).unwrap();
    let before = fs::read(location_file(&anchor)).unwrap();
    assert!(cancel_at(&anchor).is_err());
    assert_eq!(fs::read(location_file(&anchor)).unwrap(), before);
    assert_contents(&original);
    activate_at(&mut dirs, &anchor).unwrap();
    assert_contents(&raw_paths(&dirs));
    assert!(!load_at(&anchor).unwrap().recovering());
}

fn committed_cleanup_fixture(dirs: &mut Dirs, anchor: &Path, target: &Path) -> Transaction {
    activate_at(dirs, anchor).unwrap();
    populate(dirs);
    let mut transaction = journal(dirs, anchor, target);
    for movement in &transaction.moves {
        copy_verified(movement).unwrap();
    }
    verify_copies(&transaction).unwrap();
    transaction.committed = true;
    let mut location = load_at(anchor).unwrap();
    location.active = Some(Active {
        root: fs::canonicalize(target).unwrap(),
        ids: std::array::from_fn(|i| transaction.moves[i].target_id.clone()),
    });
    location.pending = None;
    location.transaction = Some(transaction.clone());
    save(anchor, &location).unwrap();
    transaction
}

#[test]
fn final_verification_detects_changes_after_all_copies() {
    let (_root, dirs, anchor, target) = setup();
    populate(&dirs);
    let transaction = journal(&dirs, &anchor, &target);
    for movement in &transaction.moves {
        copy_verified(movement).unwrap();
    }
    verify_copies(&transaction).unwrap();
    let source = dirs.config_dir.join("config.json");
    fs::write(&source, b"modified").unwrap();
    assert!(verify_copies(&transaction).is_err());
    fs::write(&source, b"settings").unwrap();
    let destination = target.join("cache/blobs/mod");
    fs::write(&destination, b"changed").unwrap();
    assert!(verify_copies(&transaction).is_err());
    fs::write(&destination, b"archive").unwrap();
    verify_copies(&transaction).unwrap();
    fs::write(target.join("data/unexpected"), b"keep").unwrap();
    assert!(verify_copies(&transaction).is_err());
    assert_contents(&raw_paths(&dirs));
}

#[test]
fn committed_cleanup_can_be_retried_on_restart() {
    let (root, mut dirs, anchor, target) = setup();
    let transaction = committed_cleanup_fixture(&mut dirs, &anchor, &target);
    let keep = transaction.moves[0].source.join("unrelated");
    fs::write(&keep, b"keep").unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert!(load_at(&anchor).unwrap().cleanup_pending());
    assert_eq!(fs::read(&keep).unwrap(), b"keep");
    fs::remove_file(&keep).unwrap();
    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert!(!load_at(&anchor).unwrap().recovering());
    assert_contents(&raw_paths(&dirs));
    for movement in &transaction.moves {
        assert!(empty_directory(&movement.source).unwrap());
    }
}

#[test]
fn keep_old_files_finishes_committed_cleanup_and_allows_another_move() {
    let (root, mut dirs, anchor, target) = setup();
    let transaction = committed_cleanup_fixture(&mut dirs, &anchor, &target);
    let keep = transaction.moves[0].source.join("unrelated");
    fs::write(&keep, b"keep").unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert!(load_at(&anchor).unwrap().cleanup_pending());
    fs::write(dirs.config_dir.join("config.json"), b"live settings").unwrap();
    keep_old_files_at(&anchor, &dirs).unwrap();
    assert!(!load_at(&anchor).unwrap().recovering());
    assert!(load_at(&anchor).unwrap().last_error.is_none());
    assert_eq!(fs::read(&keep).unwrap(), b"keep");
    assert_eq!(
        fs::read(transaction.moves[0].source.join("config.json")).unwrap(),
        b"settings"
    );
    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(
        fs::read(dirs.config_dir.join("config.json")).unwrap(),
        b"live settings"
    );
    let second = root.path().join("another");
    fs::create_dir(&second).unwrap();
    schedule_at(&anchor, &dirs, Destination::Custom(second.clone())).unwrap();
    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert_eq!(
        raw_paths(&dirs),
        canonical_paths(&custom_paths(&second)).unwrap()
    );
    assert_eq!(
        fs::read(dirs.config_dir.join("config.json")).unwrap(),
        b"live settings"
    );
    assert_eq!(fs::read(&keep).unwrap(), b"keep");
}

#[test]
fn keep_old_files_accepts_unavailable_source_but_not_changed_target() {
    let (_root, mut dirs, anchor, target) = setup();
    let transaction = committed_cleanup_fixture(&mut dirs, &anchor, &target);
    let old = &transaction.moves[0].source;
    fs::rename(old, old.with_file_name("offline-config")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    assert!(load_at(&anchor).unwrap().cleanup_pending());
    let marker = dirs.config_dir.join(IDENTITY_NAME);
    let original_id = fs::read(&marker).unwrap();
    fs::remove_file(&marker).unwrap();
    let before = fs::read(location_file(&anchor)).unwrap();
    assert!(keep_old_files_at(&anchor, &dirs).is_err());
    assert_eq!(fs::read(location_file(&anchor)).unwrap(), before);
    fs::write(&marker, original_id).unwrap();
    keep_old_files_at(&anchor, &dirs).unwrap();
    assert!(!load_at(&anchor).unwrap().recovering());
    assert_contents(&raw_paths(&dirs));
    assert_eq!(
        fs::read(old.with_file_name("offline-config").join("config.json")).unwrap(),
        b"settings"
    );
}

#[test]
fn keep_old_files_rejects_uncommitted_transaction() {
    let (_root, dirs, anchor, target) = setup();
    populate(&dirs);
    let transaction = journal(&dirs, &anchor, &target);
    copy_verified(&transaction.moves[0]).unwrap();
    let before = fs::read(location_file(&anchor)).unwrap();
    assert!(!load_at(&anchor).unwrap().cleanup_pending());
    assert!(keep_old_files_at(&anchor, &dirs).is_err());
    assert_eq!(fs::read(location_file(&anchor)).unwrap(), before);
    assert_contents(&raw_paths(&dirs));
    assert_eq!(
        fs::read(target.join("config/config.json")).unwrap(),
        b"settings"
    );
}

#[test]
fn legacy_marker_with_wrong_expected_identity_is_preserved() {
    let (_root, dirs, _anchor, _target) = setup();
    let path = fs::canonicalize(dirs.config_dir).unwrap();
    let legacy = path.join(LEGACY_IDENTITY_NAME);
    fs::write(&legacy, "1234567890abcdef1234567890abcdef").unwrap();
    assert!(directory_identity(&path, Some("00000000000000000000000000000000")).is_err());
    assert!(legacy.is_file());
    assert!(!path.join(IDENTITY_NAME).exists());
}

#[test]
fn dual_config_and_cache_relocation_round_trip_preserves_mirrors_and_backups() {
    let (root, mut dirs, anchor, target) = setup();
    activate_at(&mut dirs, &anchor).unwrap();
    let paths = [
        (0, "config.json"),
        (0, "mintfixed-config.json"),
        (0, "mod_data.json"),
        (0, "mintfixed-mod_data.json"),
        (0, "mintfixed-compatibility.json"),
        (
            0,
            "mintfixed-compatibility-backups/export-test/mod_data.json",
        ),
        (1, "cache.json"),
        (1, "mintfixed-cache.json"),
        (1, "mintfixed-cache-sync.json"),
        (1, "mintfixed-cache-external.bak"),
    ];
    for (index, name) in paths {
        let path = raw_paths(&dirs)[index].join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name.as_bytes()).unwrap();
    }
    schedule_at(&anchor, &dirs, Destination::Custom(target)).unwrap();
    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    for (index, name) in paths {
        assert_eq!(
            fs::read(raw_paths(&dirs)[index].join(name)).unwrap(),
            name.as_bytes()
        );
    }
    schedule_at(&anchor, &dirs, Destination::Default).unwrap();
    let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
    activate_at(&mut dirs, &anchor).unwrap();
    for (index, name) in paths {
        assert_eq!(
            fs::read(raw_paths(&dirs)[index].join(name)).unwrap(),
            name.as_bytes()
        );
    }
}
