//! Persistent relocation state and atomic journal storage.
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::paths::sync_directory;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) enum Destination {
    Default,
    Custom(PathBuf),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Active {
    pub(super) root: PathBuf,
    pub(super) ids: [String; 3],
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Pending {
    #[serde(default)]
    pub(super) delete_old_empty_folders: bool,
    pub(super) destination: Destination,
    pub(super) ids: Option<[String; 3]>,
    #[serde(default)]
    pub(super) prepared: PreparedDestination,
}

// Only remove artifacts created by this specific scheduling operation. Older
// journals lack ownership information and deliberately keep their directories.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct PreparedDestination {
    pub(super) root_created: bool,
    pub(super) dirs_created: [bool; 3],
    pub(super) markers_created: [bool; 3],
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct Location {
    #[serde(default)]
    pub(super) default_paths: Option<[PathBuf; 3]>,
    pub(super) active: Option<Active>,
    pub(super) pending: Option<Pending>,
    pub last_error: Option<String>,
    pub(super) transaction: Option<Transaction>,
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
pub(super) struct Transaction {
    #[serde(default)]
    pub(super) delete_old_empty_folders: bool,
    pub(super) destination: Destination,
    pub(super) moves: [Transfer; 3],
    pub(super) committed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Transfer {
    pub(super) source: PathBuf,
    pub(super) target: PathBuf,
    pub(super) scratch: String,
    pub(super) source_id: String,
    pub(super) target_id: String,
    pub(super) entries: Vec<Entry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Entry {
    pub(super) path: PathBuf,
    pub(super) kind: EntryKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) enum EntryKind {
    Directory,
    File { size: u64, hash: String },
}

pub(super) fn location_file(config: &Path) -> PathBuf {
    config.join("location.json")
}

pub(super) fn load_at(config: &Path) -> io::Result<Location> {
    match fs::read(location_file(config)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Location::default()),
        Err(error) => Err(error),
    }
}

pub(super) fn save(config: &Path, location: &Location) -> io::Result<()> {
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

pub(super) fn record_error(
    anchor: &Path,
    location: &mut Location,
    error: &io::Error,
) -> io::Result<()> {
    eprintln!("mintfixed: application data relocation: {error}");
    location.last_error = Some(error.to_string());
    save(anchor, location)
}
