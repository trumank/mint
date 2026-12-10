//! Snapshot file contents, validate mounts, and compare transfer manifests.
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

use sha2::{Digest, Sha256};

use super::identity::is_identity_name;
use super::journal::{Entry, EntryKind};
use super::paths::{checked_metadata, invalid};

pub(super) const SCRATCH_PREFIX: &str = ".mintfixed-appdata-transfer-";

fn same_device(root: &Metadata, entry: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        root.dev() == entry.dev()
    }
    #[cfg(not(unix))]
    {
        let _ = (root, entry);
        true
    }
}

pub(super) fn fingerprint(path: &Path) -> io::Result<EntryKind> {
    let metadata = checked_metadata(path)?;
    if metadata.is_dir() {
        return Ok(EntryKind::Directory);
    }
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        size += n as u64;
    }
    Ok(EntryKind::File {
        size,
        hash: hex::encode(hash.finalize()),
    })
}

#[cfg(target_os = "linux")]
pub(super) fn reject_nested_mounts(root: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStringExt;
    // st_dev alone misses bind mounts on the same filesystem. Mountinfo
    // includes the mount point itself; spaces and backslashes are octal escaped.
    for line in fs::read("/proc/self/mountinfo")?.split(|b| *b == b'\n') {
        let Some(field) = line.split(|b| *b == b' ').nth(4) else {
            continue;
        };
        let mut decoded = Vec::with_capacity(field.len());
        let mut i = 0;
        while i < field.len() {
            if field[i] == b'\\'
                && i + 3 < field.len()
                && field[i + 1..i + 4]
                    .iter()
                    .all(|b| (b'0'..=b'7').contains(b))
            {
                let value = u16::from(field[i + 1] - b'0') * 64
                    + u16::from(field[i + 2] - b'0') * 8
                    + u16::from(field[i + 3] - b'0');
                decoded.push(u8::try_from(value).map_err(io::Error::other)?);
                i += 4;
            } else {
                decoded.push(field[i]);
                i += 1;
            }
        }
        let path = PathBuf::from(std::ffi::OsString::from_vec(decoded));
        if path != root && path.starts_with(root) {
            return Err(invalid(format!(
                "Nested mount in application data: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

pub(super) fn snapshot(root: &Path, scratch: Option<&str>) -> io::Result<Vec<Entry>> {
    #[cfg(target_os = "linux")]
    reject_nested_mounts(root)?;
    fn walk(
        root: &Path,
        dir: &Path,
        root_meta: &Metadata,
        scratch: Option<&str>,
        out: &mut Vec<Entry>,
    ) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if dir == root
                && (is_identity_name(&entry.file_name())
                    || scratch.is_some_and(|s| entry.file_name() == s))
            {
                continue;
            }
            if dir == root
                && entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(SCRATCH_PREFIX)
            {
                return Err(invalid(format!(
                    "Unresolved application data transfer directory: {}",
                    path.display()
                )));
            }
            let metadata = checked_metadata(&path)?;
            if !same_device(root_meta, &metadata) {
                return Err(invalid(format!(
                    "Nested filesystem in application data: {}",
                    path.display()
                )));
            }
            let kind = fingerprint(&path)?;
            let is_dir = kind == EntryKind::Directory;
            out.push(Entry {
                path: path
                    .strip_prefix(root)
                    .map_err(io::Error::other)?
                    .to_path_buf(),
                kind,
            });
            if is_dir {
                walk(root, &path, root_meta, scratch, out)?;
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    walk(root, root, &checked_metadata(root)?, scratch, &mut entries)?;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

pub(super) fn matching_snapshot(
    root: &Path,
    entries: &[Entry],
    scratch: Option<&str>,
    complete: bool,
) -> io::Result<()> {
    let actual = snapshot(root, scratch)?;
    let expected: std::collections::BTreeMap<_, _> = entries
        .iter()
        .map(|e| (e.path.as_path(), &e.kind))
        .collect();
    if (complete && actual.len() != entries.len())
        || actual
            .iter()
            .any(|e| expected.get(e.path.as_path()).copied() != Some(&e.kind))
    {
        return Err(invalid(format!(
            "Application data contents differ from the migration manifest: {}",
            root.display()
        )));
    }
    Ok(())
}
