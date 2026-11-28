//! Proxy DLL ownership and reversible activation. Never modify foreign proxies.
use super::{DISABLED_PROXY_NAME, DLL, PROXY_NAME};
use crate::integrate::IntegrationError;
use fs_err as fs;
use mint_lib::DRGInstallation;
use std::{io::ErrorKind, path::Path};
use tracing::info;

pub(super) fn remove_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Return an existing foreign d3d9 proxy without changing any files.
/// A bytewise match is an already-installed bundled bitfix DLL.
pub fn conflicting_proxy(
    installation: &DRGInstallation,
) -> std::io::Result<Option<std::path::PathBuf>> {
    let path = installation.binaries_directory().join(PROXY_NAME);
    match fs::read(&path) {
        Ok(existing) if existing == DLL => Ok(None),
        Ok(_) => Ok(Some(path)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn owned_proxy(path: &Path) -> std::io::Result<Option<bool>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes == DLL)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn collision(path: &Path) -> IntegrationError {
    IntegrationError::GenericError {
        msg: format!(
            "{} already exists and is not Mintfixed's Bitfix DLL; move it manually before retrying",
            path.display()
        ),
    }
}

/// Park our proxy even when hand-installed patches remain. Never overwrite a backup.
pub(super) fn deactivate(bin: &Path) -> Result<(), IntegrationError> {
    let active = bin.join(PROXY_NAME);
    let disabled = bin.join(DISABLED_PROXY_NAME);
    if owned_proxy(&active)? != Some(true) {
        return Ok(());
    }
    match owned_proxy(&disabled)? {
        Some(false) => return Err(collision(&disabled)),
        Some(true) => remove_if_exists(&active)?, // An identical backup already exists.
        None => fs::rename(&active, &disabled)?,
    }
    info!("bitfix: disabled {}", active.display());
    Ok(())
}

/// Refuse foreign active or parked proxies before modifying managed scripts.
pub(super) fn validate_activation(bin: &Path) -> Result<(), IntegrationError> {
    for name in [PROXY_NAME, DISABLED_PROXY_NAME] {
        let path = bin.join(name);
        if owned_proxy(&path)? == Some(false) {
            return Err(collision(&path));
        }
    }
    Ok(())
}

pub(super) fn activate(bin: &Path) -> Result<(), IntegrationError> {
    validate_activation(bin)?;
    let active = bin.join(PROXY_NAME);
    let disabled = bin.join(DISABLED_PROXY_NAME);
    if owned_proxy(&active)? == Some(true) {
        return Ok(());
    }
    if owned_proxy(&disabled)? == Some(true) {
        fs::rename(&disabled, &active)?;
        info!("bitfix: restored {}", active.display());
    } else {
        // create_new also refuses an unexpected file appearing after validation.
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&active)?;
        file.write_all(DLL)?;
        info!("bitfix: installed {}", active.display());
    }
    Ok(())
}

pub(super) fn has_lua_patches(dir: &Path) -> std::io::Result<bool> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        if entry
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
            && entry.path().is_file()
        {
            return Ok(true);
        }
    }
    Ok(false)
}
