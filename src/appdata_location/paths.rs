//! Default and custom paths, filesystem validation, and directory helpers.
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};

use crate::Dirs;

use super::identity::is_identity_name;

pub(super) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(super) fn overlaps(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let a: Vec<_> = a
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let b: Vec<_> = b
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        a.starts_with(&b) || b.starts_with(&a)
    }
    #[cfg(not(windows))]
    {
        a.starts_with(b) || b.starts_with(a)
    }
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and other reparse points must not be traversed either.
        metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub(super) fn checked_metadata(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if is_link(&metadata) || (!metadata.is_dir() && !metadata.is_file()) {
        return Err(invalid(format!(
            "Unsupported application data entry: {}",
            path.display()
        )));
    }
    Ok(metadata)
}

pub(super) const NAMES: [&str; 3] = ["config", "cache", "data"];

pub(super) fn raw_paths(dirs: &Dirs) -> [PathBuf; 3] {
    [
        dirs.config_dir.clone(),
        dirs.cache_dir.clone(),
        dirs.data_dir.clone(),
    ]
}

pub(super) fn custom_paths(root: &Path) -> [PathBuf; 3] {
    NAMES.map(|name| root.join(name))
}

pub(super) fn canonical_paths(paths: &[PathBuf; 3]) -> io::Result<[PathBuf; 3]> {
    Ok([
        checked_root(&paths[0])?,
        checked_root(&paths[1])?,
        checked_root(&paths[2])?,
    ])
}

pub(super) fn resolved_paths(paths: &[PathBuf; 3]) -> io::Result<[PathBuf; 3]> {
    Ok([
        fs::canonicalize(&paths[0])?,
        fs::canonicalize(&paths[1])?,
        fs::canonicalize(&paths[2])?,
    ])
}

pub(super) fn assign(dirs: &mut Dirs, paths: &[PathBuf; 3]) {
    dirs.config_dir = paths[0].clone();
    dirs.cache_dir = paths[1].clone();
    dirs.data_dir = paths[2].clone();
}

pub(super) fn checked_root(path: &Path) -> io::Result<PathBuf> {
    if !checked_metadata(path)?.is_dir() {
        return Err(invalid(format!("Not a directory: {}", path.display())));
    }
    fs::canonicalize(path)
}

pub(super) fn safe_root(path: &Path) -> io::Result<()> {
    if path.parent().is_none() {
        return Err(invalid("A filesystem root cannot be relocated."));
    }
    if let Some(base) = directories::BaseDirs::new()
        && let Ok(home) = fs::canonicalize(base.home_dir())
        && overlaps(&home, path)
        && home.components().count() >= path.components().count()
    {
        return Err(invalid(
            "Cannot relocate the home directory or an ancestor of it.",
        ));
    }
    Ok(())
}

pub(super) fn validate_disjoint(paths: &[PathBuf], anchor: &Path) -> io::Result<()> {
    for (index, path) in paths.iter().enumerate() {
        if checked_root(path)? != *path {
            return Err(invalid(
                "An application data directory has been redirected.",
            ));
        }
        safe_root(path)?;
        if overlaps(path, anchor) || paths[..index].iter().any(|other| overlaps(path, other)) {
            return Err(invalid(
                "Application data directories overlap each other or the relocation journal.",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_pair(
    source: &[PathBuf; 3],
    target: &[PathBuf; 3],
    anchor: &Path,
) -> io::Result<()> {
    let all: Vec<_> = source.iter().chain(target).cloned().collect();
    validate_disjoint(&all, anchor)
}

pub(super) fn empty_directory(path: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !is_identity_name(&entry.file_name()) || !checked_metadata(&entry.path())?.is_file() {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn prepare_custom(
    root: &Path,
    source: &[PathBuf; 3],
    anchor: &Path,
) -> io::Result<[PathBuf; 3]> {
    let root = checked_root(root)?;
    safe_root(&root)?;
    if overlaps(&root, anchor) || source.iter().any(|path| overlaps(&root, path)) {
        return Err(invalid(
            "Choose a folder outside the current application data and relocation journal.",
        ));
    }
    // Permit previously used, now empty roots, but never overwrite an unrelated file.
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if !NAMES.iter().any(|name| entry.file_name() == *name)
            || !checked_metadata(&entry.path())?.is_dir()
        {
            return Err(invalid(
                "Choose an empty folder for mintfixed application data.",
            ));
        }
    }
    let paths = custom_paths(&root);
    for path in &paths {
        if !path.exists() {
            fs::create_dir(path)?;
        }
        if !empty_directory(path)? {
            return Err(invalid(format!(
                "Destination is not empty: {}",
                path.display()
            )));
        }
    }
    let paths = canonical_paths(&paths)?;
    validate_pair(source, &paths, anchor)?;
    Ok(paths)
}

pub(super) fn bootstrap_path(config: &Path) -> io::Result<PathBuf> {
    let name = config
        .file_name()
        .ok_or_else(|| invalid("Invalid default config directory"))?;
    let mut anchor_name = std::ffi::OsString::from(".mintfixed-location-");
    anchor_name.push(name);
    Ok(config.with_file_name(anchor_name))
}

/// Resolve system defaults without creating unused application-data folders.
/// Keep the legacy selection used by Dirs::default_xdg, including its old journal.
pub fn default_dirs() -> Result<Dirs, crate::MintError> {
    let legacy = directories::ProjectDirs::from("", "", "drg-mod-integration")
        .expect("failed to construct project dirs");
    let project =
        directories::ProjectDirs::from("", "", "mint").expect("failed to construct project dirs");
    let config = if legacy.config_dir().exists() || bootstrap_path(legacy.config_dir())?.exists() {
        legacy.config_dir()
    } else {
        project.config_dir()
    };
    let cache = if legacy.cache_dir().exists() {
        legacy.cache_dir()
    } else {
        project.cache_dir()
    };
    let data = if legacy.data_dir().exists() {
        legacy.data_dir()
    } else {
        project.data_dir()
    };
    Ok(Dirs {
        config_dir: config.to_path_buf(),
        cache_dir: cache.to_path_buf(),
        data_dir: data.to_path_buf(),
    })
}

pub(super) fn sync_directory(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}
