use super::*;

pub struct State {
    pub dirs: Dirs,
    pub config: ConfigWrapper<VersionAnnotatedConfig>,
    pub mod_data: ConfigWrapper<VersionAnnotatedModData>,
    pub store: Arc<ModStore>,
}

impl State {
    /// Known version conflicts, including disabled profile entries.
    pub fn profile_version_warnings(&self, profile: &str) -> Vec<String> {
        crate::mod_identity::ProfileIssues::collect(&self.mod_data, profile, &self.store).versions
    }

    pub fn init(dirs: Dirs) -> Result<Self, StateError> {
        Self::init_inner(dirs, true)
    }

    pub(crate) fn init_for_gui(dirs: Dirs) -> Result<Self, StateError> {
        Self::init_inner(dirs, false)
    }

    fn init_inner(dirs: Dirs, recover_sync: bool) -> Result<Self, StateError> {
        let config_path = dirs.config_dir.join("config.json");

        let config = read_config_or_default(&config_path)?;
        let config = ConfigWrapper::<VersionAnnotatedConfig>::new(&config_path, config);
        config.save()?;

        let legacy_mod_profiles_path = dirs.config_dir.join("profiles.json");
        let mod_data_path = dirs.config_dir.join("mod_data.json");
        // Apply embedded defaults only for a genuinely new mod list.
        let fresh = !mod_data_path.exists() && !legacy_mod_profiles_path.exists();
        let mut mod_data = read_mod_data_or_default(&mod_data_path, legacy_mod_profiles_path)?;
        if fresh {
            match &mut mod_data {
                VersionAnnotatedModData::V0_1_0(data) | VersionAnnotatedModData::V0_3_0(data) => {
                    super::preinstall::apply(data)
                        .map_err(|reason| StateError::InvalidBundledPreset { reason })?;
                }
                VersionAnnotatedModData::V0_0_0(_) => unreachable!("mod data should be upgraded"),
            }
        }
        if fresh {
            config::write_atomic(&mod_data_path, &mod_data).map_err(|source| {
                StateError::CfgWriteAtPathFailed {
                    path: mod_data_path.clone(),
                    source: Box::new(source),
                }
            })?;
        }
        let mod_data = ConfigWrapper::<VersionAnnotatedModData>::new(mod_data_path, mod_data);
        // The loader commits migrations before creating an auto-saving wrapper.
        let store = ModStore::new(&dirs.cache_dir, &config.provider_parameters)?.into();
        let mut state = Self {
            dirs,
            config,
            mod_data,
            store,
        };
        if let Err(error) = crate::bitfix::persist_local_sources(&mut state) {
            tracing::warn!(%error, "Bitfix source migration incomplete");
        }
        // CLI callers have no frame loop; GUI recovery is dispatched separately.
        if recover_sync && super::local_consolidation::journal_pending(&state.dirs.config_dir) {
            let result = super::local_consolidation::recover(
                &state.mod_data,
                &state.dirs.config_dir,
                &state.dirs.cache_dir,
            )
            .and_then(|outcome| super::local_consolidation::resolve_outcome(&mut state, outcome));
            match result {
                Ok((message, true)) => tracing::info!(%message, "Local mod move recovered"),
                Ok((message, false)) => {
                    tracing::warn!(%message, "Local mod move recovery retained files")
                }
                Err(error) => tracing::warn!(%error, "Local mod move recovery incomplete"),
            }
        }
        Ok(state)
    }
}

fn read_config_or_default(config_path: &PathBuf) -> Result<VersionAnnotatedConfig, StateError> {
    Ok(match fs::read(config_path) {
        Ok(buf) => {
            let config = serde_json::from_slice::<MaybeVersionedConfig>(&buf)
                .context(CfgDeserializationFailedSnafu)?;
            match config {
                MaybeVersionedConfig::Versioned(v) => match v {
                    VersionAnnotatedConfig::V0_0_0(v) => VersionAnnotatedConfig::V0_0_0(v),
                    VersionAnnotatedConfig::Unsupported => UnsupportedCfgVersionSnafu.fail()?,
                },
                MaybeVersionedConfig::Legacy(legacy) => {
                    VersionAnnotatedConfig::V0_0_0(Config_v0_0_0 {
                        provider_parameters: legacy.provider_parameters,
                        drg_pak_path: legacy.drg_pak_path,
                        ..Default::default()
                    })
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => VersionAnnotatedConfig::default(),
        Err(e) => Err(e)?,
    })
}

fn read_mod_data_or_default(
    mod_data_path: &std::path::Path,
    legacy_mod_profiles_path: PathBuf,
) -> Result<VersionAnnotatedModData, StateError> {
    migration::load(mod_data_path, &legacy_mod_profiles_path)
}
