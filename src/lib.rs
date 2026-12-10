#![feature(if_let_guard)]
pub mod appdata_location;
mod bitfix;
mod crash_context;
mod crash_reporter;
pub mod gui;
mod installation;
pub mod integrate;
mod mod_identity;
pub mod mod_lints;
mod packages;
pub mod providers;
pub mod state;

use std::ops::Deref;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;
use fs_err as fs;
use integrate::IntegrationError;
use providers::{ModResolution, ModSpecification, ProviderError, ProviderFactory};
use snafu::prelude::*;
use state::{State, StateError};
use tracing::*;

#[derive(Debug, Snafu)]
pub enum MintError {
    #[snafu(transparent)]
    IoError { source: std::io::Error },
    #[snafu(transparent)]
    RepakError { source: repak::Error },
    #[snafu(transparent)]
    ProviderError { source: ProviderError },
    #[snafu(transparent)]
    IntegrationError { source: IntegrationError },
    #[snafu(transparent)]
    GenericError {
        source: mint_lib::error::GenericError,
    },
    #[snafu(transparent)]
    StateError { source: StateError },
    #[snafu(display("invalid DRG pak path: {path}"))]
    InvalidDrgPak { path: String },
}

#[derive(Debug)]
pub struct Dirs {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Dirs {
    pub fn default_xdg() -> Result<Self, MintError> {
        let legacy_dirs = ProjectDirs::from("", "", "drg-mod-integration")
            .expect("failed to construct project dirs");

        let project_dirs =
            ProjectDirs::from("", "", "mint").expect("failed to construct project dirs");

        Self::from_paths(
            Some(legacy_dirs.config_dir())
                .filter(|p| p.exists())
                .unwrap_or(project_dirs.config_dir()),
            Some(legacy_dirs.cache_dir())
                .filter(|p| p.exists())
                .unwrap_or(project_dirs.cache_dir()),
            Some(legacy_dirs.data_dir())
                .filter(|p| p.exists())
                .unwrap_or(project_dirs.data_dir()),
        )
    }

    pub fn from_path<P: AsRef<Path>>(path: P) -> Result<Self, MintError> {
        Self::from_paths(
            path.as_ref().join("config"),
            path.as_ref().join("cache"),
            path.as_ref().join("data"),
        )
    }

    fn from_paths<P: AsRef<Path>>(
        config_dir: P,
        cache_dir: P,
        data_dir: P,
    ) -> Result<Self, MintError> {
        fs::create_dir_all(&config_dir)?;
        fs::create_dir_all(&cache_dir)?;
        fs::create_dir_all(&data_dir)?;

        Ok(Self {
            config_dir: config_dir.as_ref().to_path_buf(),
            cache_dir: cache_dir.as_ref().to_path_buf(),
            data_dir: data_dir.as_ref().to_path_buf(),
        })
    }
}

pub fn is_drg_pak<P: AsRef<Path>>(path: P) -> Result<(), MintError> {
    let mut reader = std::io::BufReader::new(fs::File::open(path.as_ref())?);
    let pak = repak::PakBuilder::new().reader(&mut reader)?;
    pak.get("FSD/FSD.uproject", &mut reader)?;
    Ok(())
}

pub async fn resolve_unordered_and_integrate<P: AsRef<Path>>(
    game_path: P,
    state: &State,
    mod_specs: &[ModSpecification],
    update: bool,
) -> Result<(), IntegrationError> {
    let entries = state::InstallEntry::requested(mod_specs);
    resolve_selection_and_integrate(game_path, state, &entries, update).await
}

async fn resolve_selection_and_integrate<P: AsRef<Path>>(
    game_path: P,
    state: &State,
    entries: &[state::InstallEntry],
    update: bool,
) -> Result<(), IntegrationError> {
    let entries: Vec<_> = entries
        .iter()
        .filter(|entry| state.config.bitfix_enabled || !crate::bitfix::is_patch_spec(&entry.spec))
        .cloned()
        .collect();
    let mod_specs: Vec<_> = entries
        .iter()
        .filter(|entry| mint_lib::mod_replacements::removal_for(&entry.spec).is_none())
        .map(|entry| entry.spec.clone())
        .collect();
    let mods = state.store.resolve_mods(&mod_specs, update).await?;
    let selection = installation::validation::select_installation_inputs(&entries, &mods)?;
    let to_integrate = selection.mods;

    let missing_deps =
        installation::validation::missing_dependencies(mod_specs.iter().map(|spec| &mods[spec]));
    if !missing_deps.is_empty() {
        warn!("the following dependencies are missing:");
        for d in missing_deps {
            warn!("  {d}");
        }
    }

    let urls = to_integrate
        .iter()
        .map(|m| &m.resolution)
        .collect::<Vec<_>>();

    info!("fetching mods...");
    let paths = state.store.fetch_mods_ordered(&urls, update, None).await?;

    use state::installation_state::{Fingerprint, Record, persist};
    let config = state.config.deref().into();
    let fingerprint = Fingerprint::capture(game_path.as_ref(), &config, &entries, |spec| {
        mods.get(spec).map(|info| info.resolution.url.0.clone())
    });
    persist(state, &None);
    let report = integrate::integrate_with_report(
        game_path,
        config,
        to_integrate.into_iter().zip(paths).collect(),
        selection.locations,
        selection.skipped,
    )?;
    let record = if report.diagnostics_errors.is_empty() {
        fingerprint.and_then(Record::capture)
    } else {
        None
    };
    if record.is_none() {
        warn!("Installation verification incomplete: {}", report.details());
    }
    persist(state, &record);
    Ok(())
}

async fn resolve_into_urls(
    state: &State,
    mod_specs: &[ModSpecification],
) -> Result<Vec<ModResolution>, MintError> {
    let mods = state.store.resolve_mods(mod_specs, false).await?;

    let missing_deps =
        installation::validation::missing_dependencies(mod_specs.iter().map(|spec| &mods[spec]));
    if !missing_deps.is_empty() {
        warn!("the following dependencies are missing:");
        for d in missing_deps {
            warn!("  {d}");
        }
    }

    let urls = mod_specs
        .iter()
        .map(|u| mods[u].clone())
        .map(|m| m.resolution)
        .collect::<Vec<_>>();

    Ok(urls)
}

pub async fn resolve_ordered(
    state: &State,
    mod_specs: &[ModSpecification],
) -> Result<Vec<PathBuf>, MintError> {
    let urls = resolve_into_urls(state, mod_specs).await?;
    Ok(state
        .store
        .fetch_mods(&urls.iter().collect::<Vec<_>>(), false, None)
        .await?)
}

pub async fn resolve_unordered_and_integrate_with_provider_init<P, F>(
    game_path: P,
    state: &mut State,
    mod_specs: &[ModSpecification],
    update: bool,
    init: F,
) -> Result<(), MintError>
where
    P: AsRef<Path>,
    F: Fn(&mut State, String, &ProviderFactory) -> Result<(), MintError>,
{
    let entries = state::InstallEntry::requested(mod_specs);
    resolve_selection_and_integrate_with_provider_init(game_path, state, &entries, update, init)
        .await
}

/// Keep captured profile locations through provider setup and retry.
pub async fn resolve_selection_and_integrate_with_provider_init<P, F>(
    game_path: P,
    state: &mut State,
    entries: &[state::InstallEntry],
    update: bool,
    init: F,
) -> Result<(), MintError>
where
    P: AsRef<Path>,
    F: Fn(&mut State, String, &ProviderFactory) -> Result<(), MintError>,
{
    loop {
        match resolve_selection_and_integrate(&game_path, state, entries, update).await {
            Ok(()) => return Ok(()),
            Err(ref e)
                if let IntegrationError::ProviderError { source } = e
                    && let ProviderError::NoProvider { url, factory } = source =>
            {
                init(state, url.clone(), factory)?
            }
            Err(e) => Err(e)?,
        }
    }
}

#[allow(clippy::needless_pass_by_ref_mut)]
pub async fn resolve_ordered_with_provider_init<F>(
    state: &mut State,
    mod_specs: &[ModSpecification],
    init: F,
) -> Result<Vec<PathBuf>, MintError>
where
    F: Fn(&mut State, String, &ProviderFactory) -> Result<(), MintError>,
{
    loop {
        match resolve_ordered(state, mod_specs).await {
            Ok(mod_paths) => return Ok(mod_paths),
            Err(ref e)
                if let MintError::IntegrationError { source } = e
                    && let IntegrationError::ProviderError { source } = source
                    && let ProviderError::NoProvider { url, factory } = source =>
            {
                init(state, url.clone(), factory)?
            }
            Err(e) => Err(e)?,
        }
    }
}
