//! Managed Lua patch installation. Retains manifest-based ownership checks.
use super::proxy::{activate, deactivate, has_lua_patches, remove_if_exists, validate_activation};
use super::{MANIFEST, PATCH_DIR};
use crate::integrate::IntegrationError;
use fs_err as fs;
use mint_lib::{DRGInstallation, DRGInstallationType};
use std::{collections::HashSet, io::ErrorKind, path::Path};
use tracing::info;

fn err(msg: String) -> IntegrationError {
    IntegrationError::GenericError { msg }
}

/// Synchronize an explicitly enabled Bitfix installation. Returns whether mint's proxy is left
/// active (some patch, managed or hand-installed, will run), which tags the lobby as modded.
pub fn sync(
    installation: &DRGInstallation,
    patches: &[(&str, &Path)],
) -> Result<bool, IntegrationError> {
    sync_impl(installation, patches, true)
}

/// Disable Bitfix and remove only Mintfixed-managed scripts, retaining manual scripts and the DLL.
pub fn disable(installation: &DRGInstallation) -> Result<(), IntegrationError> {
    sync_impl(installation, &[], false).map(|_| ())
}

fn sync_impl(
    installation: &DRGInstallation,
    patches: &[(&str, &Path)],
    enabled: bool,
) -> Result<bool, IntegrationError> {
    let bin = installation.binaries_directory();
    let dir = bin.join(PATCH_DIR);
    let manifest = dir.join(MANIFEST);
    let steam = matches!(installation.installation_type, DRGInstallationType::Steam);
    if enabled && !patches.is_empty() {
        if !steam {
            return Err(err(
                "bitfix patches are only supported on the Steam version of DRG".into(),
            ));
        }
        validate_activation(&bin)?;
    }
    if !enabled {
        // Fail before touching managed files if the proxy cannot be parked.
        deactivate(&bin)?;
    }

    let old: HashSet<String> = match fs::read_to_string(&manifest) {
        Ok(text) => text.lines().map(str::to_string).collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => HashSet::new(),
        Err(e) => return Err(e.into()),
    };
    // Read every source and validate all conflicts before removing any game-side copy.
    let mut seen = HashSet::new();
    let mut prepared = Vec::new();
    for &(mod_name, path) in patches {
        let name = Path::new(mod_name)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .ok_or_else(|| err(format!("bad bitfix patch name: {mod_name}")))?;
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(err(format!("two bitfix patches are both named {name}")));
        }
        let data = fs::read(path)?;
        let target = dir.join(&name);
        let managed = old.contains(&name)
            || (cfg!(windows)
                && old
                    .iter()
                    .any(|old_name| old_name.eq_ignore_ascii_case(&name)));
        if !managed && target.exists() {
            // A hand-installed file of the same name: bitfix loads it either way, so keep it when
            // it is the same patch and refuse to clobber it when it is not.
            if fs::read(&target)? == data {
                info!("bitfix: {name} is already installed by hand; leaving it");
                continue;
            }
            return Err(err(format!(
                "{} already exists and was not installed by mint; remove or rename it",
                target.display()
            )));
        }
        prepared.push((name, data));
    }
    for name in &old {
        remove_if_exists(&dir.join(name))?;
    }

    if patches.is_empty() {
        remove_if_exists(&manifest)?;
        let active = enabled && steam && has_lua_patches(&dir)?;
        if active {
            // The user opted in: restore the DLL even for exclusively manual scripts.
            activate(&bin)?;
        } else {
            deactivate(&bin)?;
        }
        std::fs::remove_dir(&dir).ok(); // Empty directories only.
        return Ok(active);
    }

    fs::create_dir_all(&dir)?;
    let mut installed = Vec::new();
    for (name, data) in prepared {
        fs::write(dir.join(&name), &data)?;
        installed.push(name);
    }
    fs::write(&manifest, installed.join("\n"))?;

    activate(&bin)?;
    info!("bitfix: {} patch(es) installed", installed.len());
    Ok(true)
}
