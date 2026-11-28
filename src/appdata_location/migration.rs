//! Prepare, verify, commit, and roll back application data transfers.
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::Dirs;

use super::cleanup::{finish_source_cleanup, remove_manifest, remove_sources};
use super::identity::{directory_identity, is_identity_name, read_identities};
use super::journal::{
    Active, Destination, EntryKind, Location, Pending, Transaction, Transfer, record_error, save,
};
use super::manifest::{SCRATCH_PREFIX, fingerprint, matching_snapshot, snapshot};
use super::paths::{
    assign, canonical_paths, checked_metadata, checked_root, custom_paths, empty_directory,
    invalid, overlaps, sync_directory, validate_disjoint, validate_pair,
};

pub(super) fn prepare_transaction(
    anchor: &Path,
    source: &[PathBuf; 3],
    ids: &[String; 3],
    default: &[PathBuf; 3],
    pending: Pending,
) -> io::Result<Transaction> {
    let target = match &pending.destination {
        Destination::Default => default.clone(),
        Destination::Custom(root) => {
            // Never recreate directories on an unmounted external drive.
            if checked_root(root)? != *root {
                return Err(invalid("Destination root has changed."));
            }
            canonical_paths(&custom_paths(root))?
        }
    };
    validate_pair(source, &target, anchor)?;
    if matches!(&pending.destination, Destination::Custom(_))
        && target
            .iter()
            .any(|path| default.iter().any(|other| overlaps(path, other)))
    {
        return Err(invalid(
            "Custom application data must not overlap the system default directories.",
        ));
    }
    let target_ids = read_identities(&target, pending.ids.as_ref())?;
    let mut moves = Vec::new();
    for i in 0..3 {
        if !empty_directory(&target[i])? {
            return Err(invalid(format!(
                "Destination is not empty: {}",
                target[i].display()
            )));
        }
        moves.push(Transfer {
            source: source[i].clone(),
            target: target[i].clone(),
            source_id: ids[i].clone(),
            target_id: target_ids[i].clone(),
            scratch: format!("{SCRATCH_PREFIX}{:032x}", rand::random::<u128>()),
            entries: snapshot(&source[i], None)?,
        });
    }
    let moves = moves
        .try_into()
        .map_err(|_| invalid("Incomplete application data transaction"))?;
    Ok(Transaction {
        destination: pending.destination,
        moves,
        committed: false,
        delete_old_empty_folders: pending.delete_old_empty_folders,
    })
}

pub(super) fn validate_transaction(
    anchor: &Path,
    transaction: &Transaction,
    active: &[PathBuf; 3],
    ids: &[String; 3],
) -> io::Result<()> {
    let sources = std::array::from_fn(|i| transaction.moves[i].source.clone());
    let targets = std::array::from_fn(|i| transaction.moves[i].target.clone());
    validate_pair(&sources, &targets, anchor)?;
    if let Destination::Custom(root) = &transaction.destination
        && (checked_root(root)? != *root || canonical_paths(&custom_paths(root))? != targets)
    {
        return Err(invalid(
            "Destination does not match the relocation journal.",
        ));
    }
    for (i, movement) in transaction.moves.iter().enumerate() {
        let (expected_path, expected_id) = if transaction.committed {
            (&movement.target, &movement.target_id)
        } else {
            (&movement.source, &movement.source_id)
        };
        if &active[i] != expected_path || &ids[i] != expected_id {
            return Err(invalid(
                "Active directories do not match the relocation journal.",
            ));
        }
        let suffix = movement
            .scratch
            .strip_prefix(SCRATCH_PREFIX)
            .unwrap_or_default();
        if suffix.len() != 32 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("Invalid relocation scratch directory."));
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &movement.entries {
            if entry.path.as_os_str().is_empty()
                || !entry
                    .path
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)))
                || entry
                    .path
                    .components()
                    .next()
                    .is_some_and(|c| is_identity_name(c.as_os_str()))
                || !seen.insert(&entry.path)
            {
                return Err(invalid("Invalid relocation manifest path."));
            }
        }
    }
    Ok(())
}

// A failed pre-commit move never makes the destination authoritative. Try each
// rollback independently, but leave unverifiable destination files untouched.
fn abort_uncommitted(
    anchor: &Path,
    dirs: &mut Dirs,
    location: &mut Location,
    transaction: &Transaction,
    source: &[PathBuf; 3],
    error: io::Error,
    rollback_allowed: bool,
) -> io::Result<()> {
    let source_ids = std::array::from_fn(|i| transaction.moves[i].source_id.clone());
    read_identities(source, Some(&source_ids))?;
    let mut message = format!("Application data move cancelled: {error}");
    if rollback_allowed {
        for movement in &transaction.moves {
            let result = directory_identity(&movement.target, Some(&movement.target_id))
                .and_then(|_| rollback(movement));
            if let Err(error) = result {
                use std::fmt::Write as _;
                let _ = write!(
                    message,
                    "\nDestination cleanup incomplete ({}): {error}. Remaining files were kept.",
                    movement.target.display()
                );
            }
        }
    } else {
        message.push_str("\nDestination cleanup skipped because the relocation journal or destination could not be validated. Remaining files were kept.");
    }
    // Confirm the old roots are still available before clearing the journal.
    read_identities(source, Some(&source_ids))?;
    location.transaction = None;
    location.pending = None;
    record_error(anchor, location, &io::Error::other(message))?;
    assign(dirs, source);
    Ok(())
}

pub(super) fn execute(
    anchor: &Path,
    dirs: &mut Dirs,
    location: &mut Location,
    transaction: &Transaction,
    default: &[PathBuf; 3],
    source: &[PathBuf; 3],
) -> io::Result<()> {
    let targets = std::array::from_fn(|i| transaction.moves[i].target.clone());
    let source_ids = std::array::from_fn(|i| transaction.moves[i].source_id.clone());
    // Never abandon a committed transaction or fall back to a missing or
    // redirected source. Only the verified original roots are authoritative here.
    if transaction.committed
        || transaction
            .moves
            .iter()
            .zip(source)
            .any(|(movement, path)| movement.source != *path)
    {
        return Err(invalid(
            "Original application data does not match the relocation journal.",
        ));
    }
    validate_disjoint(source, anchor)?;
    read_identities(source, Some(&source_ids))?;
    let validation =
        validate_transaction(anchor, transaction, source, &source_ids).and_then(|()| {
            if matches!(&transaction.destination, Destination::Default) && &targets != default {
                return Err(invalid(
                    "System default locations have changed since relocation began.",
                ));
            }
            Ok(())
        });
    if let Err(error) = validation {
        // The destination/manifest could be invalid. Do not use it for deletion.
        return abort_uncommitted(anchor, dirs, location, transaction, source, error, false);
    }
    let target_ids = std::array::from_fn(|i| transaction.moves[i].target_id.clone());
    let copy_result = (|| {
        read_identities(&targets, Some(&target_ids))?;
        for movement in &transaction.moves {
            copy_verified(movement)?;
        }
        // One final full verification after every transfer is durable. This
        // also detects changes to an earlier root while copying a later one.
        verify_copies(transaction)?;
        // Do not commit against a changed or disconnected volume.
        read_identities(source, Some(&source_ids))?;
        read_identities(&targets, Some(&target_ids))?;
        Ok::<(), io::Error>(())
    })();
    if let Err(error) = copy_result {
        return abort_uncommitted(anchor, dirs, location, transaction, source, error, true);
    }
    let mut committed = transaction.clone();
    committed.committed = true;
    location.active = match &transaction.destination {
        Destination::Default => None,
        Destination::Custom(root) => Some(Active {
            root: root.clone(),
            ids: std::array::from_fn(|i| transaction.moves[i].target_id.clone()),
        }),
    };
    location.pending = None;
    location.last_error = None;
    location.transaction = Some(committed.clone());
    // Commit the entire directory set in one durable journal write, then delete.
    save(anchor, location)?;
    assign(dirs, &targets);
    let result = validate_transaction(anchor, &committed, &targets, &target_ids)
        .and_then(|()| remove_sources(&committed));
    finish_source_cleanup(anchor, location, &committed, result)?;
    Ok(())
}

pub(super) fn verify_copies(transaction: &Transaction) -> io::Result<()> {
    for movement in &transaction.moves {
        matching_snapshot(&movement.source, &movement.entries, None, true)?;
        matching_snapshot(&movement.target, &movement.entries, None, true)?;
    }
    Ok(())
}

fn scratch_dir(transfer: &Transfer) -> PathBuf {
    transfer.target.join(&transfer.scratch)
}

fn prepare_scratch(transfer: &Transfer) -> io::Result<PathBuf> {
    let path = scratch_dir(transfer);
    match fs::create_dir(&path) {
        Ok(()) => sync_directory(&transfer.target)?,
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && checked_metadata(&path)?.is_dir() => {}
        Err(error) => return Err(error),
    }
    Ok(path)
}

fn clean_scratch(transfer: &Transfer) -> io::Result<()> {
    let path = scratch_dir(transfer);
    match checked_metadata(&path) {
        Ok(metadata) if metadata.is_dir() => {
            // NamedTempFile writes only regular files here; no recursive deletion.
            for entry in fs::read_dir(&path)? {
                let entry = entry?;
                if !checked_metadata(&entry.path())?.is_file()
                    || !entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".mintfixed-part-")
                {
                    return Err(invalid(
                        "Unexpected file in application data transfer scratch directory.",
                    ));
                }
                fs::remove_file(entry.path())?;
            }
            fs::remove_dir(&path)?;
            sync_directory(&transfer.target)
        }
        Ok(_) => Err(invalid(
            "Invalid application data transfer scratch directory.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn copy_verified(transfer: &Transfer) -> io::Result<()> {
    matching_snapshot(&transfer.source, &transfer.entries, None, true)?;
    matching_snapshot(
        &transfer.target,
        &transfer.entries,
        Some(&transfer.scratch),
        false,
    )?;
    // Remove only stale temporary files owned by this journal before retrying.
    clean_scratch(transfer)?;
    let scratch = prepare_scratch(transfer)?;
    for entry in &transfer.entries {
        let target = transfer.target.join(&entry.path);
        match fs::symlink_metadata(&target) {
            Ok(_) => {
                if fingerprint(&target)? != entry.kind {
                    return Err(invalid(format!(
                        "Destination file changed: {}",
                        target.display()
                    )));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if entry.kind == EntryKind::Directory {
                    fs::create_dir(&target)?;
                } else {
                    let mut input = File::open(transfer.source.join(&entry.path))?;
                    let mut output = tempfile::Builder::new()
                        .prefix(".mintfixed-part-")
                        .tempfile_in(&scratch)?;
                    io::copy(&mut input, &mut output)?;
                    output.as_file().sync_all()?;
                    if fingerprint(output.path())? != entry.kind {
                        return Err(invalid(format!(
                            "Application data file changed while copying: {}",
                            entry.path.display()
                        )));
                    }
                    // Atomic publication on the destination filesystem, without replacing anything.
                    drop(
                        output
                            .persist_noclobber(&target)
                            .map_err(|error| error.error)?,
                    );
                }
                sync_directory(
                    target
                        .parent()
                        .ok_or_else(|| invalid("Invalid application data entry"))?,
                )?;
            }
            Err(error) => return Err(error),
        }
    }
    // Each new file has already been hashed from disk before publication.
    // The transaction performs a complete source/destination verification
    // after all three copies are durable, so do not repeat it here.
    clean_scratch(transfer)?;
    // Include directories and files that were already present on recovery.
    for entry in transfer.entries.iter().rev() {
        let path = transfer.target.join(&entry.path);
        if entry.kind == EntryKind::Directory {
            sync_directory(&path)?;
        } else {
            OpenOptions::new().write(true).open(&path)?.sync_all()?;
        }
    }
    sync_directory(&transfer.target)
}

fn rollback(transfer: &Transfer) -> io::Result<()> {
    clean_scratch(transfer)?;
    remove_manifest(&transfer.target, &transfer.entries)
}
