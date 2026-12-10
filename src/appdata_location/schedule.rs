//! Schedule and cancel relocation requests and clean unused destinations.
use std::fs;
use std::io;
use std::path::Path;

use crate::Dirs;

use super::identity::{IDENTITY_NAME, LEGACY_IDENTITY_NAME, read_identities, read_identity};
use super::journal::{Destination, Pending, PreparedDestination, load_at, record_error, save};
#[cfg(target_os = "linux")]
use super::manifest::reject_nested_mounts;
use super::paths::{
    canonical_paths, checked_root, custom_paths, empty_directory, invalid, overlaps,
    prepare_custom, raw_paths, safe_root, sync_directory, validate_disjoint,
};
use super::startup::anchor;

pub(crate) fn schedule(dirs: &Dirs, destination: Destination) -> io::Result<()> {
    let anchor = anchor()?;
    match destination {
        Destination::Custom(parent) => schedule_from_parent_at(anchor, dirs, &parent),
        Destination::Default => schedule_at(anchor, dirs, Destination::Default),
    }
}

// The picker selects a parent, not the final application data directory.
// Keep the actual resolved root in the journal, so existing custom locations
// and in-progress migrations retain their original meaning.
pub(super) fn schedule_from_parent_at(anchor: &Path, dirs: &Dirs, parent: &Path) -> io::Result<()> {
    if load_at(anchor)?.recovering() {
        return Err(invalid(
            "Finish the previous relocation before changing the location again.",
        ));
    }
    let parent = checked_root(parent)?;
    let root = parent.join("mint");
    let source = canonical_paths(&raw_paths(dirs))?;
    validate_disjoint(&source, anchor)?;
    safe_root(&root)?;
    if overlaps(&root, anchor) || source.iter().any(|path| overlaps(&root, path)) {
        return Err(invalid(
            "Choose a folder outside the current application data and relocation journal.",
        ));
    }
    let root_created = match fs::create_dir(&root) {
        Ok(()) => {
            sync_directory(&parent)?;
            true
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // Reject files, symlinks and junctions; the normal scheduler checks
            // that existing mint directories contain no unrelated data.
            checked_root(&root)?;
            false
        }
        Err(error) => return Err(error),
    };
    schedule_at_with_root(anchor, dirs, Destination::Custom(root), root_created)
}

pub(super) fn schedule_at(anchor: &Path, dirs: &Dirs, destination: Destination) -> io::Result<()> {
    schedule_at_with_root(anchor, dirs, destination, false)
}

fn schedule_at_with_root(
    anchor: &Path,
    dirs: &Dirs,
    destination: Destination,
    root_created: bool,
) -> io::Result<()> {
    let mut location = load_at(anchor)?;
    if location.recovering() {
        return Err(invalid(
            "Finish the previous relocation before changing the location again.",
        ));
    }
    let source = canonical_paths(&raw_paths(dirs))?;
    validate_disjoint(&source, anchor)?;
    if location.pending.is_some() {
        return Err(invalid(
            "Cancel the pending move before choosing another location.",
        ));
    }
    let mut prepared = PreparedDestination {
        root_created,
        ..Default::default()
    };
    let (destination, ids) = match destination {
        Destination::Default => {
            if location.active.is_none() {
                return Err(invalid("Already using the default location."));
            }
            (Destination::Default, None)
        }
        Destination::Custom(root) => {
            let root = checked_root(&root)?;
            for (i, path) in custom_paths(&root).iter().enumerate() {
                prepared.dirs_created[i] = !path.try_exists()?;
                // A converted legacy marker still belongs to the existing folder.
                prepared.markers_created[i] = !path.join(IDENTITY_NAME).try_exists()?
                    && !path.join(LEGACY_IDENTITY_NAME).try_exists()?;
            }
            let paths = prepare_custom(&root, &source, anchor)?;
            let ids = read_identities(&paths, None)?;
            for path in &paths {
                if !empty_directory(path)? {
                    return Err(invalid("Destination is no longer empty."));
                }
                drop(tempfile::NamedTempFile::new_in(path)?);
            }
            (Destination::Custom(root), Some(ids))
        }
    };
    location.pending = Some(Pending {
        destination,
        ids,
        delete_old_empty_folders: false,
        prepared,
    });
    location.last_error = None;
    save(anchor, &location)
}

pub(crate) fn set_delete_old_empty_folders(enabled: bool) -> io::Result<()> {
    let anchor = anchor()?;
    let mut location = load_at(anchor)?;
    if location.recovering() {
        return Err(invalid(
            "Cannot change cleanup while a relocation is being recovered.",
        ));
    }
    let pending = location
        .pending
        .as_mut()
        .ok_or_else(|| invalid("No move is pending."))?;
    pending.delete_old_empty_folders = enabled;
    save(anchor, &location)
}

pub(crate) fn cancel() -> io::Result<()> {
    cancel_at(anchor()?)
}

pub(super) fn cancel_at(anchor: &Path) -> io::Result<()> {
    let mut location = load_at(anchor)?;
    if location.recovering() {
        return Err(invalid(
            "Finish recovering the interrupted relocation first.",
        ));
    }
    let pending = location.pending.take();
    location.last_error = None;
    // Cancel durably before deleting anything. A failed cleanup must never
    // leave a move scheduled for the next launch.
    save(anchor, &location)?;
    if let Some(pending) = pending
        && let Err(error) = cleanup_cancelled_destination(anchor, &pending)
    {
        record_error(
            anchor,
            &mut location,
            &io::Error::other(format!(
                "Move cancelled; unused destination cleanup incomplete: {error}"
            )),
        )?;
    }
    Ok(())
}

fn cleanup_cancelled_destination(anchor: &Path, pending: &Pending) -> io::Result<()> {
    let (Destination::Custom(root), Some(ids)) = (&pending.destination, &pending.ids) else {
        return Ok(());
    };
    let prepared = &pending.prepared;
    if !prepared.root_created && !prepared.markers_created.iter().any(|created| *created) {
        return Ok(());
    }
    if checked_root(root)? != *root || overlaps(root, anchor) {
        return Err(invalid("Cancelled destination has been redirected."));
    }
    safe_root(root)?;
    let paths = custom_paths(root);
    let mut remove_root = prepared.root_created;
    let mut first_error = None;
    for (i, path) in paths.iter().enumerate() {
        if !prepared.markers_created[i] {
            remove_root = false;
            continue;
        }
        let result = (|| -> io::Result<bool> {
            if checked_root(path)? != *path {
                return Err(invalid("Cancelled destination directory has changed."));
            }
            #[cfg(target_os = "linux")]
            reject_nested_mounts(path)?;
            let marker = path.join(IDENTITY_NAME);
            if read_identity(&marker)?.as_deref() != Some(ids[i].as_str()) {
                return Err(invalid("Cancelled destination identity has changed."));
            }
            // Never touch a folder that contains anything other than our marker.
            for entry in fs::read_dir(path)? {
                if entry?.file_name() != IDENTITY_NAME {
                    return Ok(false);
                }
            }
            fs::remove_file(&marker)?;
            if prepared.dirs_created[i] {
                match fs::remove_dir(path) {
                    Ok(()) => sync_directory(root)?,
                    Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {
                        return Ok(false);
                    }
                    Err(error) => return Err(error),
                }
                Ok(true)
            } else {
                sync_directory(path)?;
                Ok(false)
            }
        })();
        match result {
            Ok(removed) => remove_root &= removed,
            Err(error) => {
                remove_root = false;
                first_error.get_or_insert(error);
            }
        }
    }
    if remove_root {
        match fs::remove_dir(root) {
            Ok(()) => {
                let parent = root
                    .parent()
                    .ok_or_else(|| invalid("Invalid destination root"))?;
                sync_directory(parent)?;
            }
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => return Err(error),
        }
    }
    first_error.map_or(Ok(()), Err)
}
