//! Drive identity markers and compatibility cleanup for legacy lock files.
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::paths::{NAMES, checked_metadata, checked_root, invalid, sync_directory};

pub(super) const IDENTITY_NAME: &str = ".mintfixed-appdata-id";

pub(super) const LEGACY_IDENTITY_NAME: &str = ".mintfixed-appdata.lock";

// Compute the old gate path solely to remove leftovers from previous versions.
// New versions never create these files.
pub(super) fn directory_gate_path(root: &Path) -> io::Result<PathBuf> {
    let parent = root
        .parent()
        .ok_or_else(|| invalid("Invalid application data directory."))?;
    // A custom root (and Windows' default mint root) contains config/cache/data.
    // Put their gates outside that root so its empty parent can also be removed.
    let gate_parent = if root
        .file_name()
        .is_some_and(|name| NAMES.iter().any(|candidate| name == *candidate))
    {
        parent.parent().unwrap_or(parent)
    } else {
        parent
    };
    #[cfg(windows)]
    let key = root.to_string_lossy().to_lowercase();
    #[cfg(windows)]
    let key = key.as_bytes();
    #[cfg(not(windows))]
    let key = root.as_os_str().as_encoded_bytes();
    let hash = hex::encode(Sha256::digest(key));
    Ok(gate_parent.join(format!(".mintfixed-dir-{hash}.lock")))
}

// Upgrade cleanup only. Never create or lock a legacy file.
fn remove_empty_legacy_file(path: &Path) -> io::Result<()> {
    match checked_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() == 0 => {
            fs::remove_file(path)?;
            sync_directory(
                path.parent()
                    .ok_or_else(|| invalid("Invalid legacy file path"))?,
            )
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn cleanup_legacy_file(path: &Path) {
    if let Err(error) = remove_empty_legacy_file(path) {
        eprintln!(
            "mintfixed: could not remove obsolete file {}: {error}",
            path.display()
        );
    }
}

pub(super) fn read_identity(path: &Path) -> io::Result<Option<String>> {
    match checked_metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= 32 => {
            Ok(Some(fs::read_to_string(path)?))
        }
        Ok(_) => Err(invalid(
            "Application data identity is not a valid marker file.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn is_identity_name(name: &std::ffi::OsStr) -> bool {
    name == IDENTITY_NAME || name == LEGACY_IDENTITY_NAME
}

// Persistent random identity only, not a synchronization primitive. Detect an
// unmounted/replaced drive, and upgrade old markers without changing journal IDs.
pub(super) fn directory_identity(root: &Path, expected: Option<&str>) -> io::Result<String> {
    if checked_root(root)? != root {
        return Err(invalid("Application data directory has changed."));
    }
    let path = root.join(IDENTITY_NAME);
    let legacy = root.join(LEGACY_IDENTITY_NAME);
    let current = read_identity(&path)?;
    let previous = read_identity(&legacy)?;
    if current.as_ref().is_some_and(|id| id.is_empty()) {
        return Err(invalid("Invalid application data identity marker."));
    }
    if let (Some(current), Some(previous)) = (&current, &previous)
        && current != previous
        && !previous.is_empty()
    {
        return Err(invalid("Conflicting application data identities."));
    }
    let id = match current.as_ref().or(previous.as_ref()) {
        Some(id) if !id.is_empty() => id.clone(),
        _ if expected.is_none() => format!("{:032x}", rand::random::<u128>()),
        _ => {
            return Err(invalid(format!(
                "Application data drive is unavailable: {}",
                root.display()
            )));
        }
    };
    if id.len() != 32
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
        || expected.is_some_and(|expected| expected != id.as_str())
    {
        return Err(invalid(format!(
            "Application data identity changed; check the drive/mount: {}",
            root.display()
        )));
    }
    if current.is_none() {
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        file.write_all(id.as_bytes())?;
        file.as_file().sync_all()?;
        drop(file.persist_noclobber(&path).map_err(|error| error.error)?);
        sync_directory(root)?;
    } else if current.as_deref() != Some(id.as_str()) {
        return Err(invalid("Invalid application data identity marker."));
    }
    if previous.is_some() {
        fs::remove_file(&legacy)?;
        sync_directory(root)?;
    }
    if let Ok(gate) = directory_gate_path(root) {
        cleanup_legacy_file(&gate);
    }
    Ok(id)
}

pub(super) fn read_identities(
    paths: &[PathBuf; 3],
    expected: Option<&[String; 3]>,
) -> io::Result<[String; 3]> {
    let mut ids = [String::new(), String::new(), String::new()];
    for (i, path) in paths.iter().enumerate() {
        // Linux XDG roots can coincide; preserve the existing default behavior.
        ids[i] = directory_identity(path, expected.map(|ids| ids[i].as_str()))?;
    }
    Ok(ids)
}
