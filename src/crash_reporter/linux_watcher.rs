//! Install the release-pinned native Proton triage helper independently of the PE injector.
use super::{MAX_EXE_BYTES, MAX_ZIP_BYTES, VERSION};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    time::Duration,
};

// Update alongside VERSION and the Windows archive digest in mod.rs.
const LINUX_ZIP_SHA256: &str = "9858d429aced8d3369ceb00f82115453b26b160848a05cd7b273aa5e3dcc0577";
const WATCHER: &str = "bpcrash-watch";
const MARKER: &str = "bpcrash-watch.installed";

fn valid_elf(bytes: &[u8]) -> bool {
    // ELF64, little-endian, current ELF version, x86-64 e_machine.
    bytes.len() >= 64 && bytes.starts_with(b"\x7fELF\x02\x01\x01") && bytes[18..20] == [0x3e, 0x00]
}

fn installed_matches(dir: &Path) -> Result<bool> {
    let marker = match fs::read_to_string(dir.join(MARKER)) {
        Ok(value) => value,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    let mut lines = marker.lines();
    if lines.next() != Some(VERSION) || lines.next() != Some(LINUX_ZIP_SHA256) {
        return Ok(false);
    }
    let Some(hash) = lines.next() else {
        return Ok(false);
    };
    if hash.len() != 64 || lines.next().is_some() {
        return Ok(false);
    }
    let file = match fs::File::open(dir.join(WATCHER)) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    if file.metadata()?.permissions().mode() & 0o111 == 0 {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.take(MAX_EXE_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(bytes.len() as u64 <= MAX_EXE_BYTES
        && valid_elf(&bytes)
        && hex::encode(Sha256::digest(&bytes)) == hash)
}

fn extract_watcher(archive: &[u8]) -> Result<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive))?;
    let mut found = None;
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        if !entry.is_file()
            || !entry
                .enclosed_name()
                .is_some_and(|path| path.file_name().is_some_and(|name| name == WATCHER))
        {
            continue;
        }
        if found.is_some() {
            bail!("multiple native watchers in BP-Crash-Reporter archive");
        }
        if entry.size() > MAX_EXE_BYTES {
            bail!("native watcher exceeds size limit");
        }
        let mut bytes = Vec::new();
        entry.take(MAX_EXE_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_EXE_BYTES || !valid_elf(&bytes) {
            bail!("invalid native x86-64 BP-Crash-Reporter executable");
        }
        found = Some(bytes);
    }
    found.context("official Linux archive has no bpcrash-watch")
}

fn install_bytes(dir: &Path, bytes: &[u8]) -> Result<()> {
    if !valid_elf(bytes) || bytes.len() as u64 > MAX_EXE_BYTES {
        bail!("invalid native watcher");
    }
    // Stage both files before replacing the old executable. Atomic rename on
    // Linux means an already-running watcher can finish on the old inode.
    let mut executable = tempfile::NamedTempFile::new_in(dir)?;
    executable.write_all(bytes)?;
    executable
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    executable.as_file().sync_all()?;
    let mut marker = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(
        marker,
        "{VERSION}\n{LINUX_ZIP_SHA256}\n{}",
        hex::encode(Sha256::digest(bytes))
    )?;
    marker.as_file().sync_all()?;
    executable
        .persist(dir.join(WATCHER))
        .context("cannot replace native watcher")?;
    // If the marker commit fails, the new, verified executable is still safe.
    // A later installation will reverify/download it instead of trusting a stale marker.
    marker
        .persist(dir.join(MARKER))
        .context("cannot commit native watcher marker")?;
    Ok(())
}

pub(super) fn install(dir: &Path) -> Result<()> {
    if installed_matches(dir)? {
        return Ok(());
    }
    let url = format!(
        "https://github.com/Elytras/BP-Crash-Reporter/releases/download/{VERSION}/bpcrash-{VERSION}-linux.zip"
    );
    let response = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?
        .get(url)
        .header(reqwest::header::USER_AGENT, "mintfixed-bpcrash-installer")
        .send()?
        .error_for_status()?;
    let mut archive = Vec::new();
    response.take(MAX_ZIP_BYTES + 1).read_to_end(&mut archive)?;
    if archive.len() as u64 > MAX_ZIP_BYTES {
        bail!("native watcher archive exceeds size limit");
    }
    if hex::encode(Sha256::digest(&archive)) != LINUX_ZIP_SHA256 {
        bail!("native watcher archive SHA-256 mismatch");
    }
    let bytes = extract_watcher(&archive)?;
    install_bytes(dir, &bytes)?;
    tracing::info!("BP-Crash-Reporter: installed verified native watcher {VERSION}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elf() -> Vec<u8> {
        let mut bytes = vec![0; 64];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[18] = 0x3e;
        bytes
    }

    #[test]
    fn watcher_marker_verifies_hash_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(WATCHER);
        assert!(!installed_matches(dir.path()).unwrap());
        install_bytes(dir.path(), &elf()).unwrap();
        assert!(installed_matches(dir.path()).unwrap());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!installed_matches(dir.path()).unwrap());
        install_bytes(dir.path(), &elf()).unwrap();
        let mut changed = elf();
        changed[63] = 1;
        fs::write(&path, changed).unwrap();
        assert!(!installed_matches(dir.path()).unwrap());
    }

    #[test]
    fn invalid_watcher_does_not_replace_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        install_bytes(dir.path(), &elf()).unwrap();
        assert!(install_bytes(dir.path(), b"invalid").is_err());
        assert!(installed_matches(dir.path()).unwrap());
    }
}
