//! Relocate config, cache and data together before logging or state initialization.
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Dirs;

const IDENTITY_NAME: &str = ".mintfixed-appdata-id";
const LEGACY_IDENTITY_NAME: &str = ".mintfixed-appdata.lock";
const SCRATCH_PREFIX: &str = ".mintfixed-appdata-transfer-";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) enum Destination {
    Default,
    Custom(PathBuf),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Active {
    root: PathBuf,
    ids: [String; 3],
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Pending {
    #[serde(default)]
    delete_old_empty_folders: bool,
    destination: Destination,
    ids: Option<[String; 3]>,
    #[serde(default)]
    prepared: PreparedDestination,
}

// Only remove artifacts created by this specific scheduling operation. Older
// journals lack ownership information and deliberately keep their directories.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct PreparedDestination {
    root_created: bool,
    dirs_created: [bool; 3],
    markers_created: [bool; 3],
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct Location {
    #[serde(default)]
    default_paths: Option<[PathBuf; 3]>,
    active: Option<Active>,
    pending: Option<Pending>,
    pub last_error: Option<String>,
    transaction: Option<Transaction>,
}

impl Location {
    pub(crate) fn custom_root(&self) -> Option<&Path> {
        self.active.as_ref().map(|active| active.root.as_path())
    }
    pub(crate) fn pending_destination(&self) -> Option<&Destination> {
        self.pending.as_ref().map(|pending| &pending.destination)
    }
    pub(crate) fn delete_old_empty_folders(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.delete_old_empty_folders)
    }

    pub(crate) fn recovering(&self) -> bool {
        self.transaction.is_some()
    }

    pub(crate) fn cleanup_pending(&self) -> bool {
        self.transaction
            .as_ref()
            .is_some_and(|transaction| transaction.committed)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Transaction {
    #[serde(default)]
    delete_old_empty_folders: bool,
    destination: Destination,
    moves: [Transfer; 3],
    committed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Transfer {
    source: PathBuf,
    target: PathBuf,
    scratch: String,
    source_id: String,
    target_id: String,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Entry {
    path: PathBuf,
    kind: EntryKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
enum EntryKind {
    Directory,
    File { size: u64, hash: String },
}

fn location_file(config: &Path) -> PathBuf {
    config.join("location.json")
}

fn load_at(config: &Path) -> io::Result<Location> {
    match fs::read(location_file(config)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Location::default()),
        Err(error) => Err(error),
    }
}

fn save(config: &Path, location: &Location) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(config)?;
    serde_json::to_writer_pretty(&mut file, location).map_err(io::Error::other)?;
    file.flush()?;
    file.as_file().sync_all()?;
    drop(
        file.persist(location_file(config))
            .map_err(|error| error.error)?,
    );
    sync_directory(config)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn overlaps(a: &Path, b: &Path) -> bool {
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

fn checked_metadata(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if is_link(&metadata) || (!metadata.is_dir() && !metadata.is_file()) {
        return Err(invalid(format!(
            "Unsupported application data entry: {}",
            path.display()
        )));
    }
    Ok(metadata)
}

// Compute the old gate path solely to remove leftovers from previous versions.
// New versions never create these files.
fn directory_gate_path(root: &Path) -> io::Result<PathBuf> {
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

fn cleanup_legacy_file(path: &Path) {
    if let Err(error) = remove_empty_legacy_file(path) {
        eprintln!(
            "mintfixed: could not remove obsolete file {}: {error}",
            path.display()
        );
    }
}

fn read_identity(path: &Path) -> io::Result<Option<String>> {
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

fn is_identity_name(name: &std::ffi::OsStr) -> bool {
    name == IDENTITY_NAME || name == LEGACY_IDENTITY_NAME
}

// Persistent random identity only, not a synchronization primitive. Detect an
// unmounted/replaced drive, and upgrade old markers without changing journal IDs.
fn directory_identity(root: &Path, expected: Option<&str>) -> io::Result<String> {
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

const NAMES: [&str; 3] = ["config", "cache", "data"];
static ANCHOR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
static RESTART_EXE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

// Request a normal GUI shutdown; main relaunches only after the runtime,
// logging guard have both been dropped.
pub(crate) fn request_restart(executable: PathBuf) -> io::Result<()> {
    if !executable.is_file() {
        return Err(invalid(format!(
            "Restart executable not found: {}",
            executable.display()
        )));
    }
    RESTART_EXE
        .set(executable)
        .map_err(|_| invalid("Restart already requested."))
}

/// Executable selected by the GUI for a clean restart, if any.
pub fn restart_executable() -> Option<&'static Path> {
    RESTART_EXE.get().map(PathBuf::as_path)
}

pub(crate) fn enabled() -> bool {
    ANCHOR.get().is_some()
}

fn anchor() -> io::Result<&'static Path> {
    ANCHOR
        .get()
        .map(PathBuf::as_path)
        .ok_or_else(|| invalid("The application data location is controlled by --appdata."))
}

pub(crate) fn load() -> io::Result<Location> {
    load_at(anchor()?)
}

fn raw_paths(dirs: &Dirs) -> [PathBuf; 3] {
    [
        dirs.config_dir.clone(),
        dirs.cache_dir.clone(),
        dirs.data_dir.clone(),
    ]
}

fn custom_paths(root: &Path) -> [PathBuf; 3] {
    NAMES.map(|name| root.join(name))
}

fn canonical_paths(paths: &[PathBuf; 3]) -> io::Result<[PathBuf; 3]> {
    Ok([
        checked_root(&paths[0])?,
        checked_root(&paths[1])?,
        checked_root(&paths[2])?,
    ])
}

fn resolved_paths(paths: &[PathBuf; 3]) -> io::Result<[PathBuf; 3]> {
    Ok([
        fs::canonicalize(&paths[0])?,
        fs::canonicalize(&paths[1])?,
        fs::canonicalize(&paths[2])?,
    ])
}

fn assign(dirs: &mut Dirs, paths: &[PathBuf; 3]) {
    dirs.config_dir = paths[0].clone();
    dirs.cache_dir = paths[1].clone();
    dirs.data_dir = paths[2].clone();
}

fn checked_root(path: &Path) -> io::Result<PathBuf> {
    if !checked_metadata(path)?.is_dir() {
        return Err(invalid(format!("Not a directory: {}", path.display())));
    }
    fs::canonicalize(path)
}

fn safe_root(path: &Path) -> io::Result<()> {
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

fn validate_disjoint(paths: &[PathBuf], anchor: &Path) -> io::Result<()> {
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

fn validate_pair(source: &[PathBuf; 3], target: &[PathBuf; 3], anchor: &Path) -> io::Result<()> {
    let all: Vec<_> = source.iter().chain(target).cloned().collect();
    validate_disjoint(&all, anchor)
}

fn empty_directory(path: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !is_identity_name(&entry.file_name()) || !checked_metadata(&entry.path())?.is_file() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn prepare_custom(root: &Path, source: &[PathBuf; 3], anchor: &Path) -> io::Result<[PathBuf; 3]> {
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

fn read_identities(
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
fn schedule_from_parent_at(anchor: &Path, dirs: &Dirs, parent: &Path) -> io::Result<()> {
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

fn schedule_at(anchor: &Path, dirs: &Dirs, destination: Destination) -> io::Result<()> {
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

fn cancel_at(anchor: &Path) -> io::Result<()> {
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

/// Explicitly finish a committed move without deleting any more old files.
/// The current destination is authoritative and may already contain live changes.
pub(crate) fn keep_old_files(dirs: &Dirs) -> io::Result<()> {
    keep_old_files_at(anchor()?, dirs)
}

fn keep_old_files_at(anchor: &Path, dirs: &Dirs) -> io::Result<()> {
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

fn bootstrap_path(config: &Path) -> io::Result<PathBuf> {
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

fn activate_at(dirs: &mut Dirs, anchor: &Path) -> io::Result<()> {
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

fn record_error(anchor: &Path, location: &mut Location, error: &io::Error) -> io::Result<()> {
    eprintln!("mintfixed: application data relocation: {error}");
    location.last_error = Some(error.to_string());
    save(anchor, location)
}

fn prepare_transaction(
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

fn validate_transaction(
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

fn execute(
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

fn verify_copies(transaction: &Transaction) -> io::Result<()> {
    for movement in &transaction.moves {
        matching_snapshot(&movement.source, &movement.entries, None, true)?;
        matching_snapshot(&movement.target, &movement.entries, None, true)?;
    }
    Ok(())
}

fn remove_sources(transaction: &Transaction) -> io::Result<()> {
    for movement in &transaction.moves {
        directory_identity(&movement.source, Some(&movement.source_id))?;
        remove_manifest(&movement.source, &movement.entries)?;
    }
    Ok(())
}

fn recover_cleanup(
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

fn finish_source_cleanup(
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

fn fingerprint(path: &Path) -> io::Result<EntryKind> {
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
fn reject_nested_mounts(root: &Path) -> io::Result<()> {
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

fn snapshot(root: &Path, scratch: Option<&str>) -> io::Result<Vec<Entry>> {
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

fn matching_snapshot(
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

fn copy_verified(transfer: &Transfer) -> io::Result<()> {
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

fn remove_manifest(root: &Path, entries: &[Entry]) -> io::Result<()> {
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

fn sync_directory(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Dirs, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dirs = Dirs::from_path(root.path().join("default")).unwrap();
        let anchor = root.path().join("journal");
        let target = root.path().join("custom");
        fs::create_dir(&anchor).unwrap();
        fs::create_dir(&target).unwrap();
        (root, dirs, anchor, target)
    }

    fn populate(dirs: &Dirs) {
        fs::write(dirs.config_dir.join("config.json"), b"settings").unwrap();
        fs::write(dirs.config_dir.join("mod_data.json"), b"profiles").unwrap();
        fs::create_dir(dirs.cache_dir.join("blobs")).unwrap();
        fs::write(dirs.cache_dir.join("blobs/mod"), b"archive").unwrap();
        fs::write(dirs.cache_dir.join("cache.json"), b"metadata").unwrap();
        fs::create_dir(dirs.data_dir.join("lint-reports")).unwrap();
        fs::write(dirs.data_dir.join("lint-reports/report.txt"), b"lint").unwrap();
        fs::write(dirs.data_dir.join("mint.log"), b"log").unwrap();
    }

    fn assert_contents(paths: &[PathBuf; 3]) {
        for (index, name, bytes) in [
            (0, "config.json", &b"settings"[..]),
            (0, "mod_data.json", &b"profiles"[..]),
            (1, "blobs/mod", &b"archive"[..]),
            (1, "cache.json", &b"metadata"[..]),
            (2, "lint-reports/report.txt", &b"lint"[..]),
            (2, "mint.log", &b"log"[..]),
        ] {
            assert_eq!(fs::read(paths[index].join(name)).unwrap(), bytes);
        }
    }

    #[test]
    fn default_and_round_trip_move_all_three_directories() {
        let (root, mut dirs, anchor, target) = setup();
        let defaults = raw_paths(&dirs);
        activate_at(&mut dirs, &anchor).unwrap();
        let default_gates = canonical_paths(&raw_paths(&dirs))
            .unwrap()
            .map(|path| directory_gate_path(&path).unwrap());
        assert_eq!(raw_paths(&dirs), defaults);
        populate(&dirs);
        schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
        assert_contents(&defaults);
        let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(
            raw_paths(&dirs),
            canonical_paths(&custom_paths(&target)).unwrap()
        );
        assert_contents(&raw_paths(&dirs));
        for path in &defaults {
            assert!(empty_directory(path).unwrap());
        }
        assert!(default_gates.iter().all(|path| !path.exists()));
        schedule_at(&anchor, &dirs, Destination::Default).unwrap();
        let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(raw_paths(&dirs), canonical_paths(&defaults).unwrap());
        assert_contents(&defaults);
        for path in &custom_paths(&target) {
            assert!(empty_directory(path).unwrap());
        }
        assert!(load_at(&anchor).unwrap().active.is_none());
    }

    fn journal(dirs: &Dirs, anchor: &Path, target: &Path) -> Transaction {
        schedule_at(anchor, dirs, Destination::Custom(target.to_path_buf())).unwrap();
        let mut location = load_at(anchor).unwrap();
        let source = canonical_paths(&raw_paths(dirs)).unwrap();
        let ids = read_identities(&source, None).unwrap();
        let transaction = prepare_transaction(
            anchor,
            &source,
            &ids,
            &source,
            location.pending.clone().unwrap(),
        )
        .unwrap();
        location.transaction = Some(transaction.clone());
        save(anchor, &location).unwrap();
        transaction
    }

    #[test]
    fn interrupted_copy_recovers_before_opening_any_directory() {
        let (_root, mut dirs, anchor, target) = setup();
        populate(&dirs);
        let defaults = raw_paths(&dirs);
        let transaction = journal(&dirs, &anchor, &target);
        copy_verified(&transaction.moves[0]).unwrap();
        assert_contents(&defaults);
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&raw_paths(&dirs));
        for path in &defaults {
            assert!(empty_directory(path).unwrap());
        }
        assert!(!load_at(&anchor).unwrap().recovering());
    }

    #[test]
    fn changed_source_rolls_back_all_copies() {
        let (_root, mut dirs, anchor, target) = setup();
        populate(&dirs);
        let transaction = journal(&dirs, &anchor, &target);
        copy_verified(&transaction.moves[0]).unwrap();
        fs::write(dirs.cache_dir.join("cache.json"), b"updated").unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(
            fs::read(dirs.cache_dir.join("cache.json")).unwrap(),
            b"updated"
        );
        assert_eq!(
            fs::read(dirs.config_dir.join("mod_data.json")).unwrap(),
            b"profiles"
        );
        for path in &custom_paths(&target) {
            assert!(empty_directory(path).unwrap());
        }
        assert!(load_at(&anchor).unwrap().active.is_none());
    }

    #[test]
    fn failed_rollback_keeps_source_and_does_not_block_next_startup() {
        let (_root, mut dirs, anchor, target) = setup();
        populate(&dirs);
        let original = raw_paths(&dirs);
        let transaction = journal(&dirs, &anchor, &target);
        copy_verified(&transaction.moves[0]).unwrap();
        copy_verified(&transaction.moves[1]).unwrap();
        let unrelated = target.join("config/unrelated.txt");
        fs::write(&unrelated, b"keep").unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&original);
        assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
        // Cleanup of the independent cache directory still succeeds.
        assert!(empty_directory(&target.join("cache")).unwrap());
        let location = load_at(&anchor).unwrap();
        assert!(!location.recovering());
        assert!(location.pending_destination().is_none());
        assert!(
            location
                .last_error
                .unwrap()
                .contains("Destination cleanup incomplete")
        );
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&raw_paths(&dirs));
    }

    #[test]
    fn unavailable_uncommitted_destination_keeps_original_location() {
        let (_root, mut dirs, anchor, target) = setup();
        populate(&dirs);
        let original = raw_paths(&dirs);
        let _transaction = journal(&dirs, &anchor, &target);
        let missing = target.join("data");
        fs::remove_file(missing.join(IDENTITY_NAME)).unwrap();
        fs::remove_dir(&missing).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&original);
        let location = load_at(&anchor).unwrap();
        assert!(!location.recovering());
        assert!(location.pending_destination().is_none());
        assert!(location.last_error.unwrap().contains("cleanup skipped"));
        assert!(!missing.exists());
    }

    #[test]
    fn cancelling_removes_only_new_destination_folders() {
        let (_root, mut dirs, anchor, parent) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        populate(&dirs);
        let sibling = parent.join("keep.txt");
        fs::write(&sibling, b"keep").unwrap();
        schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
        assert!(parent.join("mint/config").is_dir());
        cancel_at(&anchor).unwrap();
        assert!(!parent.join("mint").exists());
        assert_eq!(fs::read(sibling).unwrap(), b"keep");
        assert!(load_at(&anchor).unwrap().pending_destination().is_none());
        assert_contents(&raw_paths(&dirs));
    }

    #[test]
    fn cancelling_preserves_preexisting_folders_and_markers() {
        let (_root, mut dirs, anchor, parent) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        let root = parent.join("mint");
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir(root.join("data")).unwrap();
        let config = checked_root(&root.join("config")).unwrap();
        let id = directory_identity(&config, None).unwrap();
        schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
        cancel_at(&anchor).unwrap();
        assert_eq!(
            read_identity(&config.join(IDENTITY_NAME)).unwrap(),
            Some(id)
        );
        assert!(root.join("data").is_dir());
        assert!(!root.join("data").join(IDENTITY_NAME).exists());
        assert!(!root.join("cache").exists());
        assert!(root.is_dir());
    }

    #[test]
    fn cancelling_preserves_new_unrelated_files_and_changed_identities() {
        let (_root, mut dirs, anchor, parent) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
        let root = parent.join("mint");
        let unrelated = root.join("config/keep.txt");
        fs::write(&unrelated, b"keep").unwrap();
        let marker = root.join("data").join(IDENTITY_NAME);
        fs::write(&marker, "00000000000000000000000000000000").unwrap();
        cancel_at(&anchor).unwrap();
        assert_eq!(fs::read(unrelated).unwrap(), b"keep");
        assert!(marker.exists());
        assert!(!root.join("cache").exists());
        assert!(load_at(&anchor).unwrap().pending_destination().is_none());
    }

    #[test]
    fn refuses_nonempty_and_nested_destinations() {
        let (_root, dirs, anchor, target) = setup();
        fs::write(target.join("unrelated"), b"keep").unwrap();
        assert!(schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).is_err());
        assert!(schedule_at(&anchor, &dirs, Destination::Custom(dirs.config_dir.clone())).is_err());
        assert_eq!(fs::read(target.join("unrelated")).unwrap(), b"keep");
    }

    #[test]
    fn missing_destination_identity_keeps_original_data() {
        let (_root, mut dirs, anchor, target) = setup();
        populate(&dirs);
        schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
        fs::remove_file(target.join("data").join(IDENTITY_NAME)).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&raw_paths(&dirs));
        assert!(load_at(&anchor).unwrap().last_error.is_some());
        assert!(!target.join("data/mint.log").exists());
    }

    #[test]
    fn committed_cleanup_resumes_without_overwriting_live_config() {
        let (_root, mut dirs, anchor, target) = setup();
        populate(&dirs);
        let defaults = raw_paths(&dirs);
        let mut transaction = journal(&dirs, &anchor, &target);
        for movement in &transaction.moves {
            copy_verified(movement).unwrap();
        }
        transaction.committed = true;
        let mut location = load_at(&anchor).unwrap();
        location.active = Some(Active {
            root: fs::canonicalize(&target).unwrap(),
            ids: std::array::from_fn(|i| transaction.moves[i].target_id.clone()),
        });
        location.pending = None;
        location.transaction = Some(transaction);
        save(&anchor, &location).unwrap();
        fs::remove_file(defaults[0].join("config.json")).unwrap();
        fs::write(target.join("config/config.json"), b"new settings").unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(
            fs::read(dirs.config_dir.join("config.json")).unwrap(),
            b"new settings"
        );
        for path in &defaults {
            assert!(empty_directory(path).unwrap());
        }
        assert!(!load_at(&anchor).unwrap().recovering());
    }

    #[test]
    fn selected_parent_gets_mint_child_without_touching_siblings() {
        let (root, mut dirs, anchor, parent) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        populate(&dirs);
        fs::write(parent.join("unrelated.txt"), b"keep").unwrap();
        schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
        let expected = fs::canonicalize(parent.join("mint")).unwrap();
        let location = load_at(&anchor).unwrap();
        assert!(
            matches!(location.pending_destination(), Some(Destination::Custom(path)) if path == &expected)
        );
        let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(
            raw_paths(&dirs),
            canonical_paths(&custom_paths(&expected)).unwrap()
        );
        assert_contents(&raw_paths(&dirs));
        assert_eq!(fs::read(parent.join("unrelated.txt")).unwrap(), b"keep");
    }

    #[test]
    fn selected_parent_does_not_overwrite_existing_mint_data() {
        let (_root, dirs, anchor, parent) = setup();
        fs::create_dir(parent.join("mint")).unwrap();
        let existing = parent.join("mint/unrelated.txt");
        fs::write(&existing, b"keep").unwrap();
        assert!(schedule_from_parent_at(&anchor, &dirs, &parent).is_err());
        assert_eq!(fs::read(existing).unwrap(), b"keep");
        assert!(load_at(&anchor).unwrap().pending_destination().is_none());
    }

    #[test]
    fn opted_in_cleanup_removes_empty_roots_and_reset_recreates_defaults() {
        let (root, mut dirs, anchor, target) = setup();
        let defaults = raw_paths(&dirs);
        activate_at(&mut dirs, &anchor).unwrap();
        let default_gates = canonical_paths(&raw_paths(&dirs))
            .unwrap()
            .map(|path| directory_gate_path(&path).unwrap());
        assert!(default_gates.iter().all(|path| !path.exists()));
        let unrelated = root.path().join(".mintfixed-dir-unrelated.lock");
        fs::write(&unrelated, b"keep").unwrap();
        populate(&dirs);
        schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
        let mut location = load_at(&anchor).unwrap();
        location.pending.as_mut().unwrap().delete_old_empty_folders = true;
        save(&anchor, &location).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&raw_paths(&dirs));
        for path in &defaults {
            assert!(!path.exists(), "{} still exists", path.display());
        }
        assert!(!root.path().join("default").exists());
        assert!(default_gates.iter().all(|path| !path.exists()));
        let custom_gates = canonical_paths(&raw_paths(&dirs))
            .unwrap()
            .map(|path| directory_gate_path(&path).unwrap());
        assert!(custom_gates.iter().all(|path| !path.exists()));
        assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
        // Simulate the raw paths returned by default_dirs, without recreating them.
        let mut dirs = Dirs {
            config_dir: defaults[0].clone(),
            cache_dir: defaults[1].clone(),
            data_dir: defaults[2].clone(),
        };
        activate_at(&mut dirs, &anchor).unwrap();
        assert!(!defaults[0].exists());
        schedule_at(&anchor, &dirs, Destination::Default).unwrap();
        let mut location = load_at(&anchor).unwrap();
        location.pending.as_mut().unwrap().delete_old_empty_folders = true;
        save(&anchor, &location).unwrap();
        let mut dirs = Dirs {
            config_dir: defaults[0].clone(),
            cache_dir: defaults[1].clone(),
            data_dir: defaults[2].clone(),
        };
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&raw_paths(&dirs));
        assert!(!target.exists());
        assert!(custom_gates.iter().all(|path| !path.exists()));
        assert!(default_gates.iter().all(|path| !path.exists()));
        assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
    }

    #[test]
    fn cleanup_does_not_remove_nonempty_parent() {
        let (root, mut dirs, anchor, target) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        let keep = root.path().join("default/keep.txt");
        fs::write(&keep, b"unrelated").unwrap();
        populate(&dirs);
        schedule_at(&anchor, &dirs, Destination::Custom(target)).unwrap();
        let mut location = load_at(&anchor).unwrap();
        location.pending.as_mut().unwrap().delete_old_empty_folders = true;
        save(&anchor, &location).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(fs::read(keep).unwrap(), b"unrelated");
        assert_contents(&raw_paths(&dirs));
    }

    #[test]
    fn legacy_external_gates_are_removed_without_creating_new_ones() {
        let (_root, mut dirs, anchor, target) = setup();
        let paths = canonical_paths(&raw_paths(&dirs)).unwrap();
        let gates = paths.map(|path| directory_gate_path(&path).unwrap());
        for gate in &gates {
            fs::write(gate, b"").unwrap();
        }
        fs::write(&gates[2], b"unrelated data").unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert!(!gates[0].exists());
        assert!(!gates[1].exists());
        assert_eq!(fs::read(&gates[2]).unwrap(), b"unrelated data");
        schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
        let target_gates = canonical_paths(&custom_paths(&target))
            .unwrap()
            .map(|path| directory_gate_path(&path).unwrap());
        assert!(target_gates.iter().all(|path| !path.exists()));
        activate_at(&mut dirs, &anchor).unwrap();
        assert!(target_gates.iter().all(|path| !path.exists()));
    }

    #[test]
    fn legacy_markers_upgrade_without_changing_ids_or_creating_locks() {
        let (_root, mut dirs, anchor, _target) = setup();
        let paths = canonical_paths(&raw_paths(&dirs)).unwrap();
        let id = "1234567890abcdef1234567890abcdef";
        for path in &paths {
            fs::write(path.join(LEGACY_IDENTITY_NAME), id).unwrap();
        }
        fs::write(anchor.join("location.lock"), b"").unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert!(!anchor.join("location.lock").exists());
        for path in &paths {
            assert_eq!(fs::read_to_string(path.join(IDENTITY_NAME)).unwrap(), id);
            assert!(!path.join(LEGACY_IDENTITY_NAME).exists());
        }
        // A second invocation is not excluded by a filesystem lock.
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(
            read_identities(&paths, None).unwrap(),
            [id.to_owned(), id.to_owned(), id.to_owned()]
        );
    }

    #[test]
    fn cancelled_move_stays_cancelled_after_restart_and_can_be_rescheduled() {
        let (root, mut dirs, anchor, parent) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        populate(&dirs);
        let defaults = canonical_paths(&raw_paths(&dirs)).unwrap();
        schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
        cancel_at(&anchor).unwrap();
        assert!(!parent.join("mint").exists());

        let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(canonical_paths(&raw_paths(&dirs)).unwrap(), defaults);
        assert_contents(&defaults);
        assert!(load_at(&anchor).unwrap().pending_destination().is_none());

        schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&raw_paths(&dirs));
        assert_eq!(
            raw_paths(&dirs),
            canonical_paths(&custom_paths(&parent.join("mint"))).unwrap()
        );
    }

    #[test]
    fn cancelling_reset_keeps_custom_location_and_does_not_recreate_defaults() {
        let (_root, mut dirs, anchor, target) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        let defaults = raw_paths(&dirs);
        populate(&dirs);
        schedule_at(&anchor, &dirs, Destination::Custom(target.clone())).unwrap();
        let mut location = load_at(&anchor).unwrap();
        location.pending.as_mut().unwrap().delete_old_empty_folders = true;
        save(&anchor, &location).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        let custom = raw_paths(&dirs);
        assert!(defaults.iter().all(|path| !path.exists()));

        schedule_at(&anchor, &dirs, Destination::Default).unwrap();
        cancel_at(&anchor).unwrap();
        cancel_at(&anchor).unwrap(); // Cancellation is idempotent.
        let mut dirs = Dirs {
            config_dir: defaults[0].clone(),
            cache_dir: defaults[1].clone(),
            data_dir: defaults[2].clone(),
        };
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(raw_paths(&dirs), custom);
        assert_contents(&custom);
        assert!(defaults.iter().all(|path| !path.exists()));
        assert!(load_at(&anchor).unwrap().pending_destination().is_none());
    }

    #[test]
    fn cancelling_legacy_pending_move_preserves_untracked_destination() {
        let (_root, mut dirs, anchor, parent) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        schedule_from_parent_at(&anchor, &dirs, &parent).unwrap();
        let paths = canonical_paths(&custom_paths(&parent.join("mint"))).unwrap();
        let ids = read_identities(&paths, None).unwrap();
        // Reproduce the on-disk journal format before ownership tracking existed.
        let mut value = serde_json::to_value(load_at(&anchor).unwrap()).unwrap();
        value["pending"]
            .as_object_mut()
            .unwrap()
            .remove("prepared")
            .unwrap();
        fs::write(location_file(&anchor), serde_json::to_vec(&value).unwrap()).unwrap();
        cancel_at(&anchor).unwrap();
        assert!(load_at(&anchor).unwrap().pending_destination().is_none());
        assert_eq!(read_identities(&paths, Some(&ids)).unwrap(), ids);
        assert!(paths.iter().all(|path| path.is_dir()));
    }

    #[test]
    fn failed_custom_to_custom_rollback_allows_a_fresh_relocation() {
        let (root, mut dirs, anchor, first) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        populate(&dirs);
        schedule_at(&anchor, &dirs, Destination::Custom(first.clone())).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        let original = raw_paths(&dirs);
        let second = root.path().join("second");
        fs::create_dir(&second).unwrap();
        let transaction = journal(&dirs, &anchor, &second);
        copy_verified(&transaction.moves[0]).unwrap();
        copy_verified(&transaction.moves[1]).unwrap();
        let changed = second.join("config/config.json");
        fs::write(&changed, b"destination changed").unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(raw_paths(&dirs), original);
        assert_contents(&original);
        assert_eq!(fs::read(&changed).unwrap(), b"destination changed");
        assert!(empty_directory(&second.join("cache")).unwrap());
        let location = load_at(&anchor).unwrap();
        assert!(!location.recovering());
        assert!(location.pending_destination().is_none());
        assert_eq!(location.custom_root(), first.canonicalize().ok().as_deref());
        assert!(location.last_error.is_some());

        let third = root.path().join("third");
        fs::create_dir(&third).unwrap();
        schedule_from_parent_at(&anchor, &dirs, &third).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(
            raw_paths(&dirs),
            canonical_paths(&custom_paths(&third.join("mint"))).unwrap()
        );
        assert_contents(&raw_paths(&dirs));
        assert_eq!(fs::read(changed).unwrap(), b"destination changed");
    }

    #[test]
    fn missing_source_identity_blocks_recovery_without_deleting_either_copy() {
        let (_root, mut dirs, anchor, target) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        populate(&dirs);
        let original = raw_paths(&dirs);
        let transaction = journal(&dirs, &anchor, &target);
        copy_verified(&transaction.moves[0]).unwrap();
        let marker = dirs.config_dir.join(IDENTITY_NAME);
        let identity = fs::read(&marker).unwrap();
        fs::remove_file(&marker).unwrap();
        assert!(activate_at(&mut dirs, &anchor).is_err());
        assert!(load_at(&anchor).unwrap().recovering());
        assert_contents(&original);
        assert_eq!(
            fs::read(target.join("config/config.json")).unwrap(),
            b"settings"
        );
        assert!(!marker.exists());

        fs::write(&marker, identity).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&raw_paths(&dirs));
        assert!(!load_at(&anchor).unwrap().recovering());
    }

    #[test]
    fn cancellation_cannot_discard_an_in_progress_migration_journal() {
        let (_root, mut dirs, anchor, target) = setup();
        activate_at(&mut dirs, &anchor).unwrap();
        populate(&dirs);
        let original = raw_paths(&dirs);
        let transaction = journal(&dirs, &anchor, &target);
        copy_verified(&transaction.moves[0]).unwrap();
        let before = fs::read(location_file(&anchor)).unwrap();
        assert!(cancel_at(&anchor).is_err());
        assert_eq!(fs::read(location_file(&anchor)).unwrap(), before);
        assert_contents(&original);
        activate_at(&mut dirs, &anchor).unwrap();
        assert_contents(&raw_paths(&dirs));
        assert!(!load_at(&anchor).unwrap().recovering());
    }

    fn committed_cleanup_fixture(dirs: &mut Dirs, anchor: &Path, target: &Path) -> Transaction {
        activate_at(dirs, anchor).unwrap();
        populate(dirs);
        let mut transaction = journal(dirs, anchor, target);
        for movement in &transaction.moves {
            copy_verified(movement).unwrap();
        }
        verify_copies(&transaction).unwrap();
        transaction.committed = true;
        let mut location = load_at(anchor).unwrap();
        location.active = Some(Active {
            root: fs::canonicalize(target).unwrap(),
            ids: std::array::from_fn(|i| transaction.moves[i].target_id.clone()),
        });
        location.pending = None;
        location.transaction = Some(transaction.clone());
        save(anchor, &location).unwrap();
        transaction
    }

    #[test]
    fn final_verification_detects_changes_after_all_copies() {
        let (_root, dirs, anchor, target) = setup();
        populate(&dirs);
        let transaction = journal(&dirs, &anchor, &target);
        for movement in &transaction.moves {
            copy_verified(movement).unwrap();
        }
        verify_copies(&transaction).unwrap();
        let source = dirs.config_dir.join("config.json");
        fs::write(&source, b"modified").unwrap();
        assert!(verify_copies(&transaction).is_err());
        fs::write(&source, b"settings").unwrap();
        let destination = target.join("cache/blobs/mod");
        fs::write(&destination, b"changed").unwrap();
        assert!(verify_copies(&transaction).is_err());
        fs::write(&destination, b"archive").unwrap();
        verify_copies(&transaction).unwrap();
        fs::write(target.join("data/unexpected"), b"keep").unwrap();
        assert!(verify_copies(&transaction).is_err());
        assert_contents(&raw_paths(&dirs));
    }

    #[test]
    fn committed_cleanup_can_be_retried_on_restart() {
        let (root, mut dirs, anchor, target) = setup();
        let transaction = committed_cleanup_fixture(&mut dirs, &anchor, &target);
        let keep = transaction.moves[0].source.join("unrelated");
        fs::write(&keep, b"keep").unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert!(load_at(&anchor).unwrap().cleanup_pending());
        assert_eq!(fs::read(&keep).unwrap(), b"keep");
        fs::remove_file(&keep).unwrap();
        let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert!(!load_at(&anchor).unwrap().recovering());
        assert_contents(&raw_paths(&dirs));
        for movement in &transaction.moves {
            assert!(empty_directory(&movement.source).unwrap());
        }
    }

    #[test]
    fn keep_old_files_finishes_committed_cleanup_and_allows_another_move() {
        let (root, mut dirs, anchor, target) = setup();
        let transaction = committed_cleanup_fixture(&mut dirs, &anchor, &target);
        let keep = transaction.moves[0].source.join("unrelated");
        fs::write(&keep, b"keep").unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert!(load_at(&anchor).unwrap().cleanup_pending());
        fs::write(dirs.config_dir.join("config.json"), b"live settings").unwrap();
        keep_old_files_at(&anchor, &dirs).unwrap();
        assert!(!load_at(&anchor).unwrap().recovering());
        assert!(load_at(&anchor).unwrap().last_error.is_none());
        assert_eq!(fs::read(&keep).unwrap(), b"keep");
        assert_eq!(
            fs::read(transaction.moves[0].source.join("config.json")).unwrap(),
            b"settings"
        );
        let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(
            fs::read(dirs.config_dir.join("config.json")).unwrap(),
            b"live settings"
        );
        let second = root.path().join("another");
        fs::create_dir(&second).unwrap();
        schedule_at(&anchor, &dirs, Destination::Custom(second.clone())).unwrap();
        let mut dirs = Dirs::from_path(root.path().join("default")).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert_eq!(
            raw_paths(&dirs),
            canonical_paths(&custom_paths(&second)).unwrap()
        );
        assert_eq!(
            fs::read(dirs.config_dir.join("config.json")).unwrap(),
            b"live settings"
        );
        assert_eq!(fs::read(&keep).unwrap(), b"keep");
    }

    #[test]
    fn keep_old_files_accepts_unavailable_source_but_not_changed_target() {
        let (_root, mut dirs, anchor, target) = setup();
        let transaction = committed_cleanup_fixture(&mut dirs, &anchor, &target);
        let old = &transaction.moves[0].source;
        fs::rename(old, old.with_file_name("offline-config")).unwrap();
        activate_at(&mut dirs, &anchor).unwrap();
        assert!(load_at(&anchor).unwrap().cleanup_pending());
        let marker = dirs.config_dir.join(IDENTITY_NAME);
        let original_id = fs::read(&marker).unwrap();
        fs::remove_file(&marker).unwrap();
        let before = fs::read(location_file(&anchor)).unwrap();
        assert!(keep_old_files_at(&anchor, &dirs).is_err());
        assert_eq!(fs::read(location_file(&anchor)).unwrap(), before);
        fs::write(&marker, original_id).unwrap();
        keep_old_files_at(&anchor, &dirs).unwrap();
        assert!(!load_at(&anchor).unwrap().recovering());
        assert_contents(&raw_paths(&dirs));
        assert_eq!(
            fs::read(old.with_file_name("offline-config").join("config.json")).unwrap(),
            b"settings"
        );
    }

    #[test]
    fn keep_old_files_rejects_uncommitted_transaction() {
        let (_root, dirs, anchor, target) = setup();
        populate(&dirs);
        let transaction = journal(&dirs, &anchor, &target);
        copy_verified(&transaction.moves[0]).unwrap();
        let before = fs::read(location_file(&anchor)).unwrap();
        assert!(!load_at(&anchor).unwrap().cleanup_pending());
        assert!(keep_old_files_at(&anchor, &dirs).is_err());
        assert_eq!(fs::read(location_file(&anchor)).unwrap(), before);
        assert_contents(&raw_paths(&dirs));
        assert_eq!(
            fs::read(target.join("config/config.json")).unwrap(),
            b"settings"
        );
    }

    #[test]
    fn legacy_marker_with_wrong_expected_identity_is_preserved() {
        let (_root, dirs, _anchor, _target) = setup();
        let path = fs::canonicalize(dirs.config_dir).unwrap();
        let legacy = path.join(LEGACY_IDENTITY_NAME);
        fs::write(&legacy, "1234567890abcdef1234567890abcdef").unwrap();
        assert!(directory_identity(&path, Some("00000000000000000000000000000000")).is_err());
        assert!(legacy.is_file());
        assert!(!path.join(IDENTITY_NAME).exists());
    }
}
