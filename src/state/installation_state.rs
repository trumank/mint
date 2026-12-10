//! Persistent installation verification shared by the GUI and CLI.
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

use mint_lib::{DRGInstallation, mod_info::MetaConfig};
use serde::{Deserialize, Serialize};

use super::{InstallEntry, State, config::write_atomic};
use crate::providers::ModSpecification;

const SCHEMA: u32 = 2;
const FILE_NAME: &str = "installation_state.json";
const RECHECK_INTERVAL: Duration = Duration::from_secs(5);
type Revision = (u64, u64, (u64, u64));

/// One-way gate for a single job. Once integration starts, cancellation must
/// not detach a live spawn_blocking writer and permit another installation.
#[derive(Default)]
pub(crate) struct InstallGate(AtomicU8);
impl InstallGate {
    pub(crate) fn cancellable(&self) -> bool {
        self.0.load(Ordering::Acquire) == 0
    }
    pub(crate) fn cancel(&self) -> bool {
        self.0
            .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    pub(crate) fn begin_writes(&self) -> bool {
        self.0
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    size: u64,
    modified: SystemTime,
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        Some(Self {
            size: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }
}

type Digest = [u8; 32];
type DigestCache = HashMap<PathBuf, (FileStamp, Digest)>;
static LOCAL_DIGESTS: OnceLock<Mutex<DigestCache>> = OnceLock::new();
static BUILD_DIGEST: OnceLock<Option<Digest>> = OnceLock::new();

fn build_digest() -> Option<Digest> {
    // Hash source/build inputs rather than nondeterministic executable bytes.
    *BUILD_DIGEST.get_or_init(|| {
        hex::decode(env!("MINTFIXED_INSTALL_BUILD_ID"))
            .ok()?
            .try_into()
            .ok()
    })
}

// Always hash actual source files for a completed install. UI background checks
// reuse the digest only while file metadata is unchanged. No archive reads on the GUI thread.
fn local_digest(path: &Path, force: bool) -> Option<Digest> {
    let stamp = FileStamp::read(path)?;
    let cache = LOCAL_DIGESTS.get_or_init(Default::default);
    if !force
        && let Some((old, digest)) = cache.lock().ok()?.get(path)
        && old == &stamp
    {
        return Some(*digest);
    }
    let digest = crate::mod_identity::local_digest(path).ok()?;
    if FileStamp::read(path)? != stamp {
        return None;
    }
    let mut cache = cache.lock().ok()?;
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(path.to_owned(), (stamp, digest));
    Some(digest)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    specification: String,
    resolved: Option<String>,
    local_digest: Option<Digest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Fingerprint {
    mintfixed_version: String,
    build_digest: Digest,
    game_pak: PathBuf,
    game_file: FileStamp,
    bundled_crash_reporter: bool,
    bitfix_enabled: bool,
    entries: Vec<Entry>,
}

impl Fingerprint {
    pub(crate) fn capture(
        game_pak: &Path,
        config: &MetaConfig,
        entries: &[InstallEntry],
        resolution: impl FnMut(&ModSpecification) -> Option<String>,
    ) -> Option<Self> {
        Self::capture_inner(game_pak, config, entries, resolution, true)
    }

    fn capture_inner(
        game_pak: &Path,
        config: &MetaConfig,
        entries: &[InstallEntry],
        mut resolution: impl FnMut(&ModSpecification) -> Option<String>,
        force: bool,
    ) -> Option<Self> {
        let entries = entries
            .iter()
            .filter(|entry| config.bitfix_enabled || !crate::bitfix::is_patch_spec(&entry.spec))
            .filter(|entry| mint_lib::mod_replacements::removal_for(&entry.spec).is_none())
            .map(|entry| {
                let local = !entry.spec.url.contains("://");
                Some(Entry {
                    specification: entry.spec.url.clone(),
                    resolved: if local {
                        None
                    } else {
                        Some(resolution(&entry.spec)?)
                    },
                    local_digest: if local {
                        Some(local_digest(Path::new(&entry.spec.url), force)?)
                    } else {
                        None
                    },
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            mintfixed_version: mint_lib::built_info::version().to_owned(),
            build_digest: build_digest()?,
            game_pak: game_pak.to_owned(),
            game_file: FileStamp::read(game_pak)?,
            bundled_crash_reporter: config.bundled_crash_reporter,
            bitfix_enabled: config.bitfix_enabled,
            entries,
        })
    }
}

// Record only install-owned outputs or Lua scripts that actually affect Bitfix.
// Never include volatile logs, crash reports, or process/status files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ComponentStamp {
    metadata: FileStamp,
    digest: Option<Digest>,
}

fn same_component(
    old: Option<&Option<ComponentStamp>>,
    new: Option<&Option<ComponentStamp>>,
) -> bool {
    match (old.and_then(Option::as_ref), new.and_then(Option::as_ref)) {
        (None, None) => true,
        (Some(old), Some(new)) => match (old.digest, new.digest) {
            (Some(old_hash), Some(new_hash)) => old_hash == new_hash,
            (None, None) => old.metadata == new.metadata,
            _ => false,
        },
        _ => false,
    }
}

fn components(
    desired: &Fingerprint,
    force: bool,
) -> Option<BTreeMap<PathBuf, Option<ComponentStamp>>> {
    let installation = DRGInstallation::from_pak_path(&desired.game_pak).ok()?;
    let bin = installation.binaries_directory();
    let mut files = BTreeMap::new();
    let mut add = |path: PathBuf, required: bool| -> Option<()> {
        let stamp = match FileStamp::read(&path) {
            Some(metadata) => {
                // The merged PAK may be several GB; do not hash it for status checks.
                let digest = if path.file_name().is_some_and(|n| n == "mods_P.pak") {
                    None
                } else {
                    Some(local_digest(&path, force)?)
                };
                Some(ComponentStamp { metadata, digest })
            }
            None if required => return None,
            None => None,
        };
        files.insert(path, stamp);
        Some(())
    };
    add(installation.paks_path().join("mods_P.pak"), true)?;
    #[cfg(feature = "hook")]
    {
        add(
            bin.join(installation.installation_type.hook_dll_name()),
            true,
        )?;
        let reporter = bin.join("mintfixed-bpcrash");
        add(
            reporter.join("disabled"),
            !desired.bundled_crash_reporter && reporter.is_dir(),
        )?;
        if desired.bundled_crash_reporter {
            if reporter.join("disabled").exists() {
                return None;
            }
            add(reporter.join("bpcrash.exe"), true)?;
            add(crate::crash_reporter::installation_marker(&bin), true)?;
            add(reporter.join("crash_context.json"), true)?;
        }
    }
    if desired.bitfix_enabled {
        let dir = bin.join("bitfix");
        let mut has_lua = false;
        add(bin.join("d3d9.dll.disabled"), false)?;
        add(dir.join("mint_installed.txt"), false)?;
        match fs::read_dir(&dir) {
            Ok(entries) => {
                for entry in entries {
                    let path = entry.ok()?.path();
                    if path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("lua"))
                    {
                        has_lua = true;
                        add(path, true)?;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        add(
            bin.join("d3d9.dll"),
            has_lua
                && matches!(
                    installation.installation_type,
                    mint_lib::DRGInstallationType::Steam
                ),
        )?;
    }
    Some(files)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    schema: u32,
    fingerprint: Fingerprint,
    components: BTreeMap<PathBuf, Option<ComponentStamp>>,
}

impl Record {
    pub(crate) fn capture(fingerprint: Fingerprint) -> Option<Self> {
        let components = components(&fingerprint, true)?;
        Some(Self {
            schema: SCHEMA,
            fingerprint,
            components,
        })
    }

    fn reasons(
        &self,
        desired: &Fingerprint,
        actual: Option<BTreeMap<PathBuf, Option<ComponentStamp>>>,
    ) -> Vec<String> {
        let before = &self.fingerprint;
        let mut reasons = Vec::new();
        if before.build_digest != desired.build_digest
            || before.mintfixed_version != desired.mintfixed_version
        {
            reasons.push("Mintfixed build changed".into());
        }
        if before.game_pak != desired.game_pak {
            reasons.push("DRG installation changed".into());
        } else if before.game_file != desired.game_file {
            reasons.push("DRG game PAK changed".into());
        }
        if before.bundled_crash_reporter != desired.bundled_crash_reporter {
            reasons.push("Crash reporter setting changed".into());
        }
        // Compare Bitfix scripts separately from normal mods, without changing
        // the stored fingerprint or the pending-installation check.
        let is_bitfix = |entry: &&Entry| {
            crate::bitfix::is_patch_spec(&ModSpecification::new(entry.specification.clone()))
        };
        let (old_bitfix, old_mods): (Vec<_>, Vec<_>) = before.entries.iter().partition(is_bitfix);
        let (new_bitfix, new_mods): (Vec<_>, Vec<_>) = desired.entries.iter().partition(is_bitfix);
        if before.bitfix_enabled != desired.bitfix_enabled
            || old_bitfix != new_bitfix
            || (old_mods == new_mods && before.entries != desired.entries)
        {
            reasons.push("Bitfix changed".into());
        }
        if old_mods != new_mods {
            let mut old = old_mods
                .iter()
                .map(|e| &e.specification)
                .collect::<Vec<_>>();
            let mut new = new_mods
                .iter()
                .map(|e| &e.specification)
                .collect::<Vec<_>>();
            old.sort();
            new.sort();
            if old != new {
                reasons.push("Enabled mod selection changed".into());
            } else {
                if old_mods
                    .iter()
                    .map(|e| &e.specification)
                    .ne(new_mods.iter().map(|e| &e.specification))
                {
                    reasons.push("Mod load order changed".into());
                }
                let mut old_versions = old_mods
                    .iter()
                    .map(|e| (&e.specification, &e.resolved, &e.local_digest))
                    .collect::<Vec<_>>();
                let mut new_versions = new_mods
                    .iter()
                    .map(|e| (&e.specification, &e.resolved, &e.local_digest))
                    .collect::<Vec<_>>();
                old_versions.sort();
                new_versions.sort();
                if old_versions != new_versions {
                    reasons.push("Mod versions or local file contents changed".into());
                }
            }
        }
        match actual {
            None => reasons.push("An installed component is missing or unreadable".into()),
            Some(actual) => {
                for path in self
                    .components
                    .keys()
                    .chain(actual.keys())
                    .collect::<std::collections::BTreeSet<_>>()
                {
                    if !same_component(self.components.get(path), actual.get(path)) {
                        reasons.push(format!(
                            "Installed file changed: {}",
                            path.file_name()
                                .map(|name| name.to_string_lossy())
                                .unwrap_or_else(|| path.to_string_lossy())
                        ));
                    }
                }
            }
        }
        reasons
    }
}

fn read_record(path: &Path) -> Option<Record> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice::<Option<Record>>(&bytes)
        .ok()
        .flatten()
        .filter(|r| r.schema == SCHEMA)
}

pub(crate) fn persist(state: &State, record: &Option<Record>) -> bool {
    let path = state.dirs.data_dir.join(FILE_NAME);
    if let Err(error) = write_atomic(&path, record) {
        tracing::warn!(%error, path = %path.display(), "Could not persist installation state");
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "Could not remove stale installation state");
        }
        return false;
    }
    true
}

#[derive(Default)]
pub(crate) struct Tracker {
    record_path: Option<PathBuf>,
    persistence_failed: bool,
    last_checked: Option<Instant>,
    revisions: Option<Revision>,
    checking: Option<(Revision, mpsc::Receiver<Vec<String>>)>,
    reasons: Vec<String>,
}

impl Tracker {
    /// A pending verification is independent of the last confirmed result.
    fn installation_required(&self) -> bool {
        !self.reasons.is_empty()
    }

    pub(crate) fn tooltip(&self) -> String {
        if self.reasons.is_empty() {
            return "Install all enabled mods in the active profile".into();
        }
        format!(
            "Installation required\n{}\n\nPress Install mods to apply changes.",
            self.reasons
                .iter()
                .take(8)
                .map(|s| format!("• {s}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    }

    pub(crate) fn refresh(&mut self, state: &State, ctx: &egui::Context) -> bool {
        let path = state.dirs.data_dir.join(FILE_NAME);
        if self.record_path.as_ref() != Some(&path) {
            self.persistence_failed = false;
            self.record_path = Some(path);
            self.last_checked = None;
            self.checking = None;
            self.revisions = None;
            self.reasons.clear();
        }
        let Some(game_pak) = state.config.drg_pak_path.clone() else {
            self.reasons.clear();
            self.checking = None;
            self.last_checked = None;
            return false;
        };
        let revisions = (
            state.mod_data.revision(),
            state.config.revision(),
            state.store.metadata_revision(),
        );
        if let Some((revision, rx)) = &self.checking {
            match rx.try_recv() {
                Ok(reasons) => {
                    if *revision == revisions {
                        self.reasons = reasons;
                    } else {
                        self.last_checked = None;
                    }
                    self.checking = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if *revision == revisions {
                        self.reasons = vec!["Installation verification failed".into()];
                    } else {
                        self.last_checked = None;
                    }
                    self.checking = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    // A worker being busy is not evidence that installation is required.
                    return self.installation_required();
                }
            }
        }
        if self.revisions != Some(revisions)
            || self
                .last_checked
                .is_none_or(|t| t.elapsed() >= RECHECK_INTERVAL)
        {
            let Ok(entries) = state
                .mod_data
                .try_ordered_install_entries(&state.mod_data.active_profile)
            else {
                self.reasons = vec!["Invalid profile references".into()];
                return true;
            };
            let config: MetaConfig = (&*state.config).into();
            let resolutions: HashMap<_, _> = entries
                .iter()
                .filter_map(|e| {
                    state
                        .store
                        .get_mod_info(&e.spec)
                        .map(|info| (e.spec.clone(), info.resolution.url.0))
                })
                .collect();
            let record_path = self.record_path.clone().expect("record path initialized");
            let persistence_failed = self.persistence_failed;
            let (tx, rx) = mpsc::channel();
            let repaint = ctx.clone();
            // Keep the last confirmed result while the new check runs.
            // On startup there is no confirmed warning yet.
            self.revisions = Some(revisions);
            self.last_checked = Some(Instant::now());
            self.checking = Some((revisions, rx));
            std::thread::spawn(move || {
                let desired = Fingerprint::capture_inner(
                    &game_pak,
                    &config,
                    &entries,
                    |spec| resolutions.get(spec).cloned(),
                    false,
                );
                let known = record_path.exists();
                let record = read_record(&record_path);
                let reasons = if persistence_failed {
                    vec!["Could not save installation verification state".into()]
                } else {
                    match desired {
                        None => {
                            vec!["A selected mod or installation file could not be verified".into()]
                        }
                        Some(desired) => match record {
                            Some(record) => record.reasons(&desired, components(&desired, false)),
                            None => {
                                let archive = DRGInstallation::from_pak_path(&game_pak)
                                    .ok()
                                    .is_some_and(|i| i.paks_path().join("mods_P.pak").exists());
                                if known || !desired.entries.is_empty() || archive {
                                    vec!["No verified installation record".into()]
                                } else {
                                    Vec::new()
                                }
                            }
                        },
                    }
                };
                let _ = tx.send(reasons);
                repaint.request_repaint();
            });
        }
        ctx.request_repaint_after(RECHECK_INTERVAL);
        self.installation_required()
    }

    pub(crate) fn invalidate(&mut self, state: &State) {
        self.set_record(state, None);
    }

    pub(crate) fn set_record(&mut self, state: &State, record: Option<Record>) -> bool {
        self.record_path = Some(state.dirs.data_dir.join(FILE_NAME));
        self.last_checked = None;
        self.checking = None;
        self.persistence_failed = !persist(state, &record);
        self.reasons = if self.persistence_failed {
            vec!["Could not save installation verification state".into()]
        } else if record.is_some() {
            Vec::new()
        } else {
            vec!["No verified installation record".into()]
        };
        !self.persistence_failed && record.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Fingerprint {
        Fingerprint {
            mintfixed_version: "v2.0".into(),
            build_digest: [1; 32],
            game_pak: "game.pak".into(),
            game_file: FileStamp {
                size: 1,
                modified: SystemTime::UNIX_EPOCH,
            },
            bundled_crash_reporter: true,
            bitfix_enabled: false,
            entries: vec![
                Entry {
                    specification: "first".into(),
                    resolved: Some("first#1".into()),
                    local_digest: None,
                },
                Entry {
                    specification: "second".into(),
                    resolved: Some("second#1".into()),
                    local_digest: None,
                },
            ],
        }
    }

    #[test]
    fn installation_state_pending_verification_is_not_a_reinstall() {
        let mut tracker = Tracker::default();
        let revision = (1, 2, (3, 4));
        let (_tx, rx) = mpsc::channel();
        tracker.checking = Some((revision, rx));
        assert!(!tracker.installation_required());
        assert_eq!(
            tracker.tooltip(),
            "Install all enabled mods in the active profile"
        );
        tracker.reasons.push("Mintfixed build changed".into());
        assert!(tracker.installation_required());
        tracker.reasons.clear();
        assert!(!tracker.installation_required());
    }

    #[test]
    fn installation_state_component_content_not_timestamp() {
        let before = fixture();
        let old = Some(ComponentStamp {
            metadata: before.game_file.clone(),
            digest: Some([1; 32]),
        });
        let mut new = old.clone();
        new.as_mut().unwrap().metadata.modified += Duration::from_secs(10);
        assert!(same_component(Some(&old), Some(&new)));
        new.as_mut().unwrap().digest = Some([2; 32]);
        assert!(!same_component(Some(&old), Some(&new)));
        assert!(!same_component(Some(&old), None));
        let mut old_pak = old.clone();
        old_pak.as_mut().unwrap().digest = None;
        new.as_mut().unwrap().digest = None;
        assert!(!same_component(Some(&old_pak), Some(&new)));
    }

    #[test]
    fn installation_state_reasons_build_order_version_and_component_changes() {
        let before = fixture();
        let record = Record {
            schema: SCHEMA,
            fingerprint: before.clone(),
            components: BTreeMap::new(),
        };
        assert!(record.reasons(&before, Some(BTreeMap::new())).is_empty());
        let mut after = before.clone();
        after.build_digest = [2; 32];
        after.entries.swap(0, 1);
        after.entries[0].resolved = Some("second#2".into());
        let reasons = record.reasons(&after, None).join("\n");
        for expected in [
            "build changed",
            "load order changed",
            "versions or local",
            "missing or unreadable",
        ] {
            assert!(reasons.contains(expected), "{reasons}");
        }
        assert!(record.reasons(&before, Some(BTreeMap::new())).is_empty());
    }

    #[test]
    fn installation_state_settings_selection_and_component_changes() {
        let before = fixture();
        let path: PathBuf = "hook.dll".into();
        let stamp = ComponentStamp {
            metadata: before.game_file.clone(),
            digest: Some([3; 32]),
        };
        let mut components = BTreeMap::new();
        components.insert(path.clone(), Some(stamp.clone()));
        let record = Record {
            schema: SCHEMA,
            fingerprint: before.clone(),
            components: components.clone(),
        };
        let mut after = before.clone();
        after.game_pak = "other.pak".into();
        after.bitfix_enabled = true;
        after.bundled_crash_reporter = false;
        after.entries.pop();
        components.insert(path, None);
        let reasons = record.reasons(&after, Some(components)).join("\n");
        for expected in [
            "DRG installation changed",
            "Bitfix changed",
            "Crash reporter setting changed",
            "Enabled mod selection changed",
            "hook.dll",
        ] {
            assert!(reasons.contains(expected), "{reasons}");
        }
    }

    #[test]
    fn installation_state_bitfix_changes_are_reported_separately() {
        let mut before = fixture();
        before.bitfix_enabled = true;
        for name in [
            r"\\?\C:\mods\first.lua",
            "https://example.test/second.LUA?download=1",
        ] {
            before.entries.push(Entry {
                specification: name.into(),
                resolved: None,
                local_digest: Some([1; 32]),
            });
        }
        let record = Record {
            schema: SCHEMA,
            fingerprint: before.clone(),
            components: BTreeMap::new(),
        };
        let changes = |after: &Fingerprint| record.reasons(after, Some(BTreeMap::new()));

        let mut after = before.clone();
        after.entries.pop();
        assert_eq!(changes(&after), ["Bitfix changed"]);

        let mut after = before.clone();
        after.entries.remove(2);
        assert_eq!(changes(&after), ["Bitfix changed"]);

        let mut after = before.clone();
        after.entries.swap(2, 3);
        assert_eq!(changes(&after), ["Bitfix changed"]);

        let mut after = before.clone();
        after.entries[2].local_digest = Some([2; 32]);
        assert_eq!(changes(&after), ["Bitfix changed"]);

        after.entries.remove(0);
        assert_eq!(
            changes(&after),
            ["Bitfix changed", "Enabled mod selection changed"]
        );

        let mut after = before.clone();
        after.bitfix_enabled = false;
        after.entries.truncate(2);
        assert_eq!(changes(&after), ["Bitfix changed"]);

        let mut after = before.clone();
        after.entries.swap(1, 2);
        assert_eq!(changes(&after), ["Bitfix changed"]);
    }

    #[test]
    fn installation_state_gate_never_cancels_active_writer() {
        let active = InstallGate::default();
        assert!(active.cancellable());
        assert!(active.begin_writes());
        assert!(!active.cancel());
        assert!(!active.cancellable());
        let cancelled = InstallGate::default();
        assert!(cancelled.cancel());
        assert!(!cancelled.begin_writes());
    }

    #[test]
    fn installation_state_forced_digest_detects_same_size_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.pak");
        fs::write(&path, b"aaaa").unwrap();
        let first = local_digest(&path, true).unwrap();
        fs::write(&path, b"bbbb").unwrap();
        assert_ne!(first, local_digest(&path, true).unwrap());
    }

    #[test]
    fn installation_state_rejects_old_schema_and_invalidated_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mut record = Record {
            schema: SCHEMA,
            fingerprint: fixture(),
            components: BTreeMap::new(),
        };
        write_atomic(&path, &Some(record.clone())).unwrap();
        assert_eq!(read_record(&path), Some(record.clone()));
        record.schema = 1;
        write_atomic(&path, &Some(record)).unwrap();
        assert!(read_record(&path).is_none());
        write_atomic(&path, &Option::<Record>::None).unwrap();
        assert!(read_record(&path).is_none());
    }
}
