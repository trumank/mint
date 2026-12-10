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
        let config_path = compatibility::native_config_path(&dirs.config_dir);
        let mod_data_path = compatibility::native_mod_data_path(&dirs.config_dir);
        let shared_config = dirs.config_dir.join("config.json");
        let shared_mod_data = dirs.config_dir.join("mod_data.json");
        let legacy_mod_profiles_path = dirs.config_dir.join("profiles.json");
        compatibility::resume_initialization(&dirs.config_dir)?;
        let has_config = config_path.try_exists()?;
        let has_mod_data = mod_data_path.try_exists()?;
        // A missing native file after initialization is data loss, not a fresh install.
        if compatibility::baseline_exists(&dirs.config_dir)? && (!has_config || !has_mod_data) {
            return Err(validation::invalid(
                "Native Mintfixed configuration is missing; restore it from a backup before starting",
            ));
        }
        let config = if has_config {
            read_config(&config_path, false)?
        } else {
            read_config(&shared_config, true)?
        };
        let fallback = if shared_mod_data.try_exists()? {
            shared_mod_data
        } else {
            legacy_mod_profiles_path
        };
        let fresh = !has_mod_data && !fallback.try_exists()?;
        let mut mod_data = if has_mod_data {
            // Never fall back to another manager's data once native state exists.
            migration::load_existing(&mod_data_path)?
        } else if fresh {
            VersionAnnotatedModData::default()
        } else {
            migration::decode(&fs::read(&fallback)?)?.0
        };
        if fresh {
            match &mut mod_data {
                VersionAnnotatedModData::V0_1_0(data) | VersionAnnotatedModData::V0_3_0(data) => {
                    super::preinstall::apply(data)
                        .map_err(|reason| StateError::InvalidBundledPreset { reason })?;
                }
                VersionAnnotatedModData::V0_0_0(_) => unreachable!("mod data should be upgraded"),
            }
        }
        // Validate both sources before creating the native files. Shared files are
        // never migration destinations and remain available to other managers.
        if has_config != has_mod_data {
            return Err(validation::invalid(
                "Only one native configuration file exists; restore the missing file before starting",
            ));
        }
        if !has_config {
            compatibility::begin_initialization(&dirs.config_dir, &config, &mod_data)?;
        }
        compatibility::ensure_baseline(&dirs.config_dir)?;
        if recover_sync {
            match compatibility::status(&dirs.config_dir) {
                Ok(status) if status.changed() => tracing::warn!(
                    "Shared configuration changed; using protected native Mintfixed state"
                ),
                Err(error) => {
                    tracing::warn!(%error, "Could not inspect shared configuration; using protected native Mintfixed state")
                }
                _ => {}
            }
        }
        let config = ConfigWrapper::<VersionAnnotatedConfig>::new(&config_path, config)
            .with_shared_writer(compatibility::mirror_config);
        let mod_data = ConfigWrapper::<VersionAnnotatedModData>::new(mod_data_path, mod_data)
            .with_shared_writer(compatibility::mirror_mod_data);
        let store = ModStore::new(&dirs.cache_dir, &config.provider_parameters)?.into();
        // Refresh both shared copies immediately on startup, not only on exit.
        config.save()?;
        mod_data.save()?;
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

fn read_config(
    config_path: &PathBuf,
    allow_missing: bool,
) -> Result<VersionAnnotatedConfig, StateError> {
    let buf = match fs::read(config_path) {
        Ok(buf) => buf,
        Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(VersionAnnotatedConfig::default());
        }
        Err(e) => return Err(e.into()),
    };
    let value: serde_json::Value =
        serde_json::from_slice(&buf).context(CfgDeserializationFailedSnafu)?;
    let object = value
        .as_object()
        .ok_or_else(|| validation::invalid("Configuration must be a JSON object"))?;
    match object.get("version") {
        Some(serde_json::Value::String(version))
            if matches!(version.as_str(), "0.0.0" | "0.1.0") =>
        {
            match serde_json::from_slice::<VersionAnnotatedConfig>(&buf)
                .context(CfgDeserializationFailedSnafu)?
            {
                VersionAnnotatedConfig::V0_0_0(v) => Ok(VersionAnnotatedConfig::V0_0_0(v)),
                VersionAnnotatedConfig::Unsupported => UnsupportedCfgVersionSnafu.fail(),
            }
        }
        None if allow_missing => Ok(VersionAnnotatedConfig::V0_0_0(
            serde_json::from_slice::<Config_v0_0_0>(&buf).context(CfgDeserializationFailedSnafu)?,
        )),
        _ => UnsupportedCfgVersionSnafu.fail(),
    }
}

#[cfg(test)]
mod mirror_loading_tests {
    use super::*;

    #[test]
    fn dual_config_strict_native_read_never_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("native.json");
        assert!(read_config(&path, false).is_err());
        assert!(read_config(&path, true).is_ok());
        for bytes in [
            br#"{"version":null}"#.as_slice(),
            br#"{"version":"99.0.0"}"#,
            b"invalid",
        ] {
            fs::write(&path, bytes).unwrap();
            assert!(read_config(&path, false).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        fs::remove_file(&path).unwrap();
        assert!(migration::load_existing(&path).is_err());
    }
}
