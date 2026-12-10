//! Resolve and activate application data before state or logging is initialized.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::Dirs;

use super::Location;
use super::cleanup::{finish_source_cleanup, recover_cleanup};
use super::identity::{cleanup_legacy_file, read_identities};
use super::journal::{Destination, load_at, record_error, save};
use super::migration::{execute, prepare_transaction};
use super::paths::{
    assign, bootstrap_path, canonical_paths, checked_root, custom_paths, invalid, raw_paths,
    resolved_paths,
};

static ANCHOR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub(crate) fn enabled() -> bool {
    ANCHOR.get().is_some()
}

pub(super) fn anchor() -> io::Result<&'static Path> {
    ANCHOR
        .get()
        .map(PathBuf::as_path)
        .ok_or_else(|| invalid("The application data location is controlled by --appdata."))
}

pub(crate) fn load() -> io::Result<Location> {
    load_at(anchor()?)
}

/// Explicit --appdata remains command-line-controlled.
/// The ordinary startup keeps a small bootstrap journal outside the moved folders.
pub fn activate(dirs: &mut Dirs, explicit_appdata: bool) -> io::Result<()> {
    // Old versions must be closed before upgrading. There is deliberately no
    // cross-process synchronization in this version.
    #[cfg(not(test))]
    if let Some(base) = directories::BaseDirs::new() {
        cleanup_legacy_file(
            &base
                .home_dir()
                .join(".mintfixed-directory-coordination.lock"),
        );
    }
    if explicit_appdata {
        // Retain legacy marker conversion for previously used explicit paths.
        let paths = resolved_paths(&raw_paths(dirs))?;
        read_identities(&paths, None)?;
        return Ok(());
    }
    // The bootstrap is outside the config leaf and must remain discoverable
    // even if that leaf was removed during a previous successful relocation.
    let config = if dirs.config_dir.exists() {
        fs::canonicalize(&dirs.config_dir)?
    } else {
        let parent = dirs
            .config_dir
            .parent()
            .ok_or_else(|| invalid("Invalid default config directory"))?;
        fs::create_dir_all(parent)?;
        let name = dirs
            .config_dir
            .file_name()
            .ok_or_else(|| invalid("Invalid default config directory"))?;
        fs::canonicalize(parent)?.join(name)
    };
    let anchor = bootstrap_path(&config)?;
    activate_at(dirs, &anchor)?;
    ANCHOR
        .set(checked_root(&anchor)?)
        .map_err(|_| invalid("Application data already initialized"))?;
    Ok(())
}

pub(super) fn activate_at(dirs: &mut Dirs, anchor: &Path) -> io::Result<()> {
    if !anchor.exists() {
        fs::create_dir_all(anchor)?;
    }
    let anchor = checked_root(anchor)?;
    cleanup_legacy_file(&anchor.join("location.lock"));
    let mut location = load_at(&anchor)?;
    let mut default = if location.active.is_some() {
        location
            .default_paths
            .clone()
            .unwrap_or_else(|| raw_paths(dirs))
    } else {
        raw_paths(dirs)
    };
    let resetting = location
        .pending
        .as_ref()
        .is_some_and(|pending| matches!(&pending.destination, Destination::Default))
        || location.transaction.as_ref().is_some_and(|transaction| {
            !transaction.committed && matches!(&transaction.destination, Destination::Default)
        });
    if location.active.is_none() || resetting {
        for path in &default {
            fs::create_dir_all(path)?;
        }
        default = resolved_paths(&default)?;
    } else if location.default_paths.is_none() {
        // Upgrade a journal from the previous patch without recreating absent roots.
        for path in &mut default {
            if path.exists() {
                *path = fs::canonicalize(&*path)?;
            }
        }
    }
    if location.default_paths.as_ref() != Some(&default) {
        location.default_paths = Some(default.clone());
        save(&anchor, &location)?;
    }
    let paths = if let Some(active) = &location.active {
        if checked_root(&active.root)? != active.root {
            return Err(invalid("Custom application data location has changed."));
        }
        canonical_paths(&custom_paths(&active.root))?
    } else {
        default.clone()
    };
    let journal_ids = location.transaction.as_ref().map(|transaction| {
        std::array::from_fn(|i| {
            let movement = &transaction.moves[i];
            if transaction.committed {
                movement.target_id.clone()
            } else {
                movement.source_id.clone()
            }
        })
    });
    let expected = journal_ids
        .as_ref()
        .or_else(|| location.active.as_ref().map(|active| &active.ids));
    let ids = read_identities(&paths, expected)?;
    if let Some(transaction) = location.transaction.clone() {
        if transaction.committed {
            let result = recover_cleanup(&anchor, &transaction, &paths, &ids);
            finish_source_cleanup(&anchor, &mut location, &transaction, result)?;
        } else {
            execute(&anchor, dirs, &mut location, &transaction, &default, &paths)?;
            return Ok(());
        }
    } else if let Some(pending) = location.pending.clone() {
        match prepare_transaction(&anchor, &paths, &ids, &default, pending) {
            Ok(transaction) => {
                location.transaction = Some(transaction.clone());
                save(&anchor, &location)?;
                execute(&anchor, dirs, &mut location, &transaction, &default, &paths)?;
                return Ok(());
            }
            Err(error) => record_error(&anchor, &mut location, &error)?,
        }
    }
    // Keep the original path spelling on unmodified default startup, including
    // relative --appdata handling in the separate branch above.
    if location.active.is_some() {
        assign(dirs, &paths);
    }
    Ok(())
}
