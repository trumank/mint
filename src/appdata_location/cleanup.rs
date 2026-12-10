//! Remove verified old files and recover or dismiss committed cleanup.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::Dirs;

use super::identity::{IDENTITY_NAME, directory_identity, read_identities, read_identity};
use super::journal::{
    Destination, Entry, EntryKind, Location, Transaction, load_at, record_error, save,
};
use super::manifest::{fingerprint, matching_snapshot};
use super::migration::validate_transaction;
use super::paths::{
    NAMES, canonical_paths, checked_metadata, checked_root, custom_paths, empty_directory, invalid,
    overlaps, raw_paths, safe_root, sync_directory, validate_disjoint,
};
use super::startup::anchor;

/// Explicitly finish a committed move without deleting any more old files.
/// The current destination is authoritative and may already contain live changes.
pub(crate) fn keep_old_files(dirs: &Dirs) -> io::Result<()> {
    keep_old_files_at(anchor()?, dirs)
}

pub(super) fn keep_old_files_at(anchor: &Path, dirs: &Dirs) -> io::Result<()> {
    let mut location = load_at(anchor)?;
    let transaction = location
        .transaction
        .as_ref()
        .filter(|transaction| transaction.committed)
        .ok_or_else(|| invalid("No committed relocation cleanup is pending."))?;
    let targets = std::array::from_fn(|i| transaction.moves[i].target.clone());
    let target_ids = std::array::from_fn(|i| transaction.moves[i].target_id.clone());
    let active = canonical_paths(&raw_paths(dirs))?;
    validate_disjoint(&active, anchor)?;
    if active != targets || location.pending.is_some() {
        return Err(invalid(
            "Active directories do not match the committed relocation.",
        ));
    }
    match (&transaction.destination, &location.active) {
        (Destination::Custom(root), Some(current))
            if root == &current.root
                && current.ids == target_ids
                && checked_root(root)? == *root
                && canonical_paths(&custom_paths(root))? == active => {}
        (Destination::Default, None) if location.default_paths.as_ref() == Some(&active) => {}
        _ => {
            return Err(invalid(
                "Active location does not match the committed relocation.",
            ));
        }
    }
    // Do not validate or access old source paths: they may be disconnected,
    // changed, or partially deleted. Never compare live files with the old manifest.
    read_identities(&active, Some(&target_ids))?;
    location.transaction = None;
    location.last_error = None;
    save(anchor, &location)
}

pub(super) fn remove_sources(transaction: &Transaction) -> io::Result<()> {
    for movement in &transaction.moves {
        directory_identity(&movement.source, Some(&movement.source_id))?;
        remove_manifest(&movement.source, &movement.entries)?;
    }
    Ok(())
}

pub(super) fn recover_cleanup(
    anchor: &Path,
    transaction: &Transaction,
    active: &[PathBuf; 3],
    ids: &[String; 3],
) -> io::Result<()> {
    validate_transaction(anchor, transaction, active, ids)?;
    let source = std::array::from_fn(|i| transaction.moves[i].source.clone());
    let source_ids = std::array::from_fn(|i| transaction.moves[i].source_id.clone());
    read_identities(&source, Some(&source_ids))?;
    remove_sources(transaction)
}

// The source manifest has already been verified and removed. Optional removal
// is best-effort: only the known identity file and empty directories are removed.
// No recursive deletion is used here.
fn remove_empty_source_dirs(transaction: &Transaction, anchor: &Path) -> io::Result<()> {
    let mut parents = std::collections::BTreeSet::new();
    let mut first_error = None;
    for movement in &transaction.moves {
        let root = &movement.source;
        let result = (|| -> io::Result<()> {
            if checked_root(root)? != *root || !empty_directory(root)? {
                return Ok(());
            }
            safe_root(root)?;
            let identity_path = root.join(IDENTITY_NAME);
            if read_identity(&identity_path)?.as_deref() != Some(movement.source_id.as_str()) {
                return Err(invalid("Old application data identity changed."));
            }
            fs::remove_file(&identity_path)?;
            match fs::remove_dir(root) {
                Ok(()) => {
                    let parent = root
                        .parent()
                        .ok_or_else(|| invalid("Invalid old directory"))?;
                    sync_directory(parent)?;
                    // Only consider an actual application root, never a selected parent
                    // folder or a general XDG/AppData directory.
                    let known_parent = parent
                        .file_name()
                        .is_some_and(|name| name == "mint" || name == "drg-mod-integration")
                        || transaction
                            .moves
                            .iter()
                            .enumerate()
                            .all(|(index, other)| other.source == parent.join(NAMES[index]));
                    if known_parent
                        && root
                            .file_name()
                            .is_some_and(|name| NAMES.iter().any(|candidate| name == *candidate))
                        && !overlaps(parent, anchor)
                    {
                        parents.insert(parent.to_path_buf());
                    }
                    Ok(())
                }
                // New files, mount points or OS restrictions are never forced away.
                Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
                Err(error) => Err(error),
            }
        })();
        if let Err(error) = result {
            first_error
                .get_or_insert_with(|| io::Error::other(format!("{}: {error}", root.display())));
        }
    }
    for parent in parents {
        if checked_root(&parent).ok().as_ref() != Some(&parent) || safe_root(&parent).is_err() {
            continue;
        }
        match fs::remove_dir(&parent) {
            Ok(()) => {
                if let Some(grandparent) = parent.parent()
                    && let Err(error) = sync_directory(grandparent)
                {
                    first_error.get_or_insert(error);
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
                ) => {}
            Err(error) => {
                first_error.get_or_insert_with(|| {
                    io::Error::other(format!("{}: {error}", parent.display()))
                });
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

pub(super) fn finish_source_cleanup(
    anchor: &Path,
    location: &mut Location,
    transaction: &Transaction,
    result: io::Result<()>,
) -> io::Result<()> {
    match result {
        Ok(()) => {
            // Persist normal cleanup completion first. A crash during this optional
            // step must not cause recovery to demand an already deleted directory.
            finish_cleanup(anchor, location, Ok(()))?;
            if transaction.delete_old_empty_folders
                && let Err(error) = remove_empty_source_dirs(transaction, anchor)
            {
                record_error(
                    anchor,
                    location,
                    &io::Error::other(format!(
                        "Application data moved; optional empty-folder cleanup incomplete: {error}"
                    )),
                )?;
            }
            Ok(())
        }
        Err(error) => finish_cleanup(anchor, location, Err(error)),
    }
}

fn finish_cleanup(
    anchor: &Path,
    location: &mut Location,
    result: io::Result<()>,
) -> io::Result<()> {
    match result {
        Ok(()) => {
            location.transaction = None;
            location.last_error = None;
            save(anchor, location)
        }
        Err(error) => record_error(
            anchor,
            location,
            &io::Error::other(format!(
                "Application data moved; old files could not all be removed: {error}"
            )),
        ),
    }
}

pub(super) fn remove_manifest(root: &Path, entries: &[Entry]) -> io::Result<()> {
    // Snapshot validation refuses unknown, changed, symlinked or nested-mount entries.
    // A missing file is fine: a previous cleanup may have already removed it.
    matching_snapshot(root, entries, None, false)?;
    for entry in entries.iter().rev() {
        let path = root.join(&entry.path);
        match checked_metadata(&path) {
            Ok(_) => {
                if fingerprint(&path)? != entry.kind {
                    return Err(invalid(format!(
                        "Refusing to remove modified application data entry: {}",
                        path.display()
                    )));
                }
                if entry.kind == EntryKind::Directory {
                    fs::remove_dir(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
                sync_directory(
                    path.parent()
                        .ok_or_else(|| invalid("Invalid application data entry"))?,
                )?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    // Keep the root and identity marker in place, including legacy default roots and mount points.
    sync_directory(root)
}
