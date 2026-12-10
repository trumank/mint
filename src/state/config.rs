use std::io::Write;
use std::path::Path;

use serde::de::DeserializeOwned;

use super::*;

pub trait ConfigTrait: std::fmt::Debug + Default + Serialize + DeserializeOwned {}
impl<T> ConfigTrait for T where T: std::fmt::Debug + Default + Serialize + DeserializeOwned {}

pub(crate) type SharedWriter<C> = fn(&Path, &C) -> Result<(), StateError>;

/// Wrapper around an object that is written to a file when dropped
#[derive(Debug)]
pub struct ConfigWrapper<C: ConfigTrait> {
    shared_writer: Option<SharedWriter<C>>,
    save_revision: std::sync::atomic::AtomicU64,
    path: Option<PathBuf>,
    config: C,
}

impl<C: ConfigTrait> ConfigWrapper<C> {
    /// Creates a new file backed config object that is automatically saved when dropped
    pub fn new<P: AsRef<Path>>(path: P, config: C) -> Self {
        Self {
            config,
            save_revision: Default::default(),
            path: Some(path.as_ref().to_path_buf()),
            shared_writer: None,
        }
    }

    /// Create wrapper that lives only in memory and has no file backing
    pub fn memory(config: C) -> Self {
        Self {
            save_revision: Default::default(),
            config,
            path: None,
            shared_writer: None,
        }
    }

    /// Attach a compatibility writer to this file-backed native configuration.
    pub(crate) fn with_shared_writer(mut self, writer: SharedWriter<C>) -> Self {
        self.shared_writer = Some(writer);
        self
    }

    /// Try our best to ensure that the config written is complete to protect against partial
    /// or broken config writes if the tool crashes or is killed.
    ///
    /// This is achieved, best-effort, by writing to a temporary file then replacing the target file
    /// with the temporary file.
    ///
    /// See <https://stackoverflow.com/questions/70362352/atomic-file-create-write>.
    pub fn save(&self) -> Result<(), StateError> {
        if let Err(error) = self.save_with_shared_result()? {
            // Native persistence already succeeded. Returning a shared-write error
            // would cause callers to roll back memory while native disk state is committed.
            tracing::warn!(%error, "Native configuration saved; shared compatibility copy could not be synchronized");
        }
        Ok(())
    }

    pub(crate) fn save_with_shared_result(&self) -> Result<Result<(), StateError>, StateError> {
        if let Some(final_path) = &self.path {
            write_atomic(final_path, &self.config).map_err(|source| {
                StateError::CfgWriteAtPathFailed {
                    path: final_path.clone(),
                    source: Box::new(source),
                }
            })?;
        }
        self.save_revision
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(match (&self.path, self.shared_writer) {
            (Some(path), Some(write)) => write(path, &self.config),
            _ => Ok(()),
        })
    }

    pub fn revision(&self) -> u64 {
        self.save_revision
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl<C: ConfigTrait> std::ops::Deref for ConfigWrapper<C> {
    type Target = C;
    fn deref(&self) -> &Self::Target {
        &self.config
    }
}

impl<C: ConfigTrait> std::ops::DerefMut for ConfigWrapper<C> {
    fn deref_mut(&mut self) -> &mut C {
        &mut self.config
    }
}

impl<C: ConfigTrait> Drop for ConfigWrapper<C> {
    fn drop(&mut self) {
        if let Err(error) = self.save() {
            // Drop must not panic, especially while unwinding another error.
            let _ = writeln!(
                std::io::stderr(),
                "mintfixed: configuration auto-save failed: {error}"
            );
            tracing::error!(%error, "configuration auto-save failed");
        }
    }
}

/// Sync the complete temporary file before atomically replacing the destination.
pub(super) fn write_atomic(path: &Path, value: &impl Serialize) -> Result<(), StateError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&serde_json::to_vec_pretty(value).context(CfgSerializationFailedSnafu)?)
        .context(CfgSaveFailedSnafu)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[obake::versioned]
#[obake(version("0.0.0"))]
#[derive(Debug, Serialize, Deserialize)]
pub struct Config {
    pub provider_parameters: HashMap<String, HashMap<String, String>>,
    pub drg_pak_path: Option<PathBuf>,
    /// When configured, newly discovered local mods are added to the active profile.
    #[serde(default)]
    pub local_mod_folder: Option<PathBuf>,
    pub gui_theme: Option<GuiTheme>,
    pub sorting_config: Option<SortingConfig>,
    // notag's config "0.1.0" adds these two; kept (unused here) so a notag install gets its settings back.
    #[serde(default = "default_true")]
    pub confirm_deletion: bool,
    #[serde(default = "default_true")]
    pub show_changelog: bool,
    /// Install and autolaunch the pinned BP-Crash-Reporter on integrate.
    #[serde(default = "default_true")]
    pub bundled_crash_reporter: bool,
    /// Native Lua binary patches are explicitly opt-in, including for existing configs.
    #[serde(default)]
    pub bitfix_enabled: bool,
    /// Open a separate Windows console for GUI launches, on the next restart.
    #[serde(default)]
    pub show_startup_console: bool,
    /// Stop Update cache when a mod can't be refreshed for a reason that may
    /// pass (network, rate limit, auth) instead of warning and keeping its
    /// cached version. Mods mod.io has removed never stop it.
    #[serde(default)]
    pub strict_cache_update: bool,
    /// Before Update cache, move the cache entries of mods no profile or
    /// group references into deprecated_mods.json. Off by default: those
    /// mods stay cached and are refreshed best-effort like any other.
    #[serde(default)]
    pub archive_unused_on_update: bool,
    /// Opt-in recommendations for external Elytras PAK fixes only.
    #[serde(default)]
    pub elytras_pak_fix_recommendations: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SortingConfig {
    pub sort_category: SortBy,
    pub is_ascending: bool,
}

impl Default for SortingConfig {
    fn default() -> Self {
        Self {
            sort_category: SortBy::Enabled,
            is_ascending: true,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "version")]
pub enum VersionAnnotatedConfig {
    // notag's "0.1.0" is this layout plus the two flags above; read it too. We still write our own "0.0.0".
    #[serde(rename = "0.0.0", alias = "0.1.0")]
    V0_0_0(Config!["0.0.0"]),
    #[serde(other)]
    Unsupported,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MaybeVersionedConfig {
    Versioned(VersionAnnotatedConfig),
    Legacy(Config!["0.0.0"]),
}

impl Default for MaybeVersionedConfig {
    fn default() -> Self {
        MaybeVersionedConfig::Versioned(Default::default())
    }
}

impl Default for VersionAnnotatedConfig {
    fn default() -> Self {
        VersionAnnotatedConfig::V0_0_0(Default::default())
    }
}

impl Deref for VersionAnnotatedConfig {
    type Target = Config!["0.0.0"];

    fn deref(&self) -> &Self::Target {
        match self {
            VersionAnnotatedConfig::V0_0_0(cfg) => cfg,
            VersionAnnotatedConfig::Unsupported => unreachable!(),
        }
    }
}

impl DerefMut for VersionAnnotatedConfig {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            VersionAnnotatedConfig::V0_0_0(cfg) => cfg,
            VersionAnnotatedConfig::Unsupported => unreachable!(),
        }
    }
}

impl Default for Config!["0.0.0"] {
    fn default() -> Self {
        Self {
            provider_parameters: Default::default(),
            drg_pak_path: DRGInstallation::find()
                .as_ref()
                .map(DRGInstallation::main_pak),
            local_mod_folder: None,
            gui_theme: Some(GuiTheme::Dark),
            sorting_config: None,
            confirm_deletion: true,
            show_changelog: true,
            bundled_crash_reporter: true,
            bitfix_enabled: false,
            show_startup_console: false,
            strict_cache_update: false,
            archive_unused_on_update: false,
            elytras_pak_fix_recommendations: false,
        }
    }
}

impl From<&VersionAnnotatedConfig> for MetaConfig {
    fn from(value: &VersionAnnotatedConfig) -> Self {
        MetaConfig {
            bundled_crash_reporter: value.bundled_crash_reporter,
            bitfix_enabled: value.bitfix_enabled,
        }
    }
}

#[cfg(test)]
mod state_config_save_failure_tests {
    use super::*;

    #[test]
    fn bitfix_defaults_to_off_for_new_and_legacy_configurations() {
        let fresh = <Config!["0.0.0"]>::default();
        assert!(!fresh.bitfix_enabled);
        let mut legacy = serde_json::to_value(&fresh).unwrap();
        legacy.as_object_mut().unwrap().remove("bitfix_enabled");
        let loaded: Config!["0.0.0"] = serde_json::from_value(legacy).unwrap();
        assert!(!loaded.bitfix_enabled);
    }

    #[test]
    fn startup_console_is_opt_in_and_persisted() {
        let mut config = VersionAnnotatedConfig::default();
        assert!(!config.show_startup_console);
        let mut old = serde_json::to_value(&config).unwrap();
        old.as_object_mut().unwrap().remove("show_startup_console");
        let old: VersionAnnotatedConfig = serde_json::from_value(old).unwrap();
        assert!(!old.show_startup_console);
        config.show_startup_console = true;
        let loaded: VersionAnnotatedConfig =
            serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        assert!(loaded.show_startup_console);
    }

    #[test]
    fn elytras_pak_fixes_are_opt_in_and_persisted() {
        let mut config = VersionAnnotatedConfig::default();
        assert!(!config.elytras_pak_fix_recommendations);
        let mut legacy = serde_json::to_value(&config).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("elytras_pak_fix_recommendations");
        let legacy: VersionAnnotatedConfig = serde_json::from_value(legacy).unwrap();
        assert!(!legacy.elytras_pak_fix_recommendations);
        config.elytras_pak_fix_recommendations = true;
        let saved: VersionAnnotatedConfig =
            serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        assert!(saved.elytras_pak_fix_recommendations);
    }

    #[test]
    fn failed_save_reports_exact_file_and_drop_does_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("missing-parent").join("config.json");
        let wrapper = ConfigWrapper::new(&target, serde_json::Value::Null);
        let error = wrapper.save().unwrap_err();
        assert!(error.to_string().contains(&target.display().to_string()));
        assert_eq!(wrapper.revision(), 0);
        // This used to panic in Drop when its temporary file could not be created.
        drop(wrapper);
    }

    #[test]
    fn successful_explicit_save_advances_revision_and_persists_json() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("config.json");
        let wrapper = ConfigWrapper::new(&target, serde_json::Value::Null);
        wrapper.save().unwrap();
        assert_eq!(wrapper.revision(), 1);
        assert_eq!(std::fs::read_to_string(&target).unwrap().trim(), "null");
    }
}
