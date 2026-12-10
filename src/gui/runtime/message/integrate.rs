use super::{InstallPhase, Message, MessageHandle};
use crate::gui::{
    App, LastAction, SpecFetchProgress, WindowProviderParameters,
    request_counter::{RequestCounter, RequestID},
};
use crate::integrate::IntegrationError;
use crate::providers::{
    FetchProgress, ModInfo, ModResolution, ModSpecification, ModStore, ProviderError,
};
use crate::state::installation_state::{Fingerprint, Record};
use mint_lib::mod_info::MetaConfig;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
use tokio::sync::mpsc::{self, Sender};
use tracing::{error, warn};

#[derive(Debug)]
pub struct Integrate {
    rid: RequestID,
    result: Result<(crate::installation::report::InstallReport, Option<Record>), IntegrationError>,
}

impl Integrate {
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        rc: &mut RequestCounter,
        store: Arc<ModStore>,
        entries: Vec<crate::state::InstallEntry>,
        fsd_pak: PathBuf,
        config: MetaConfig,
        tx: Sender<Message>,
        ctx: egui::Context,
        gate: Arc<crate::state::installation_state::InstallGate>,
    ) -> MessageHandle<HashMap<ModSpecification, SpecFetchProgress>> {
        let rid = rc.next();
        MessageHandle {
            rid,
            handle: tokio::task::spawn(async move {
                let res = integrate_async(
                    store,
                    ctx.clone(),
                    entries,
                    fsd_pak,
                    config,
                    rid,
                    tx.clone(),
                    gate,
                )
                .await;
                tx.send(Message::Integrate(Integrate { rid, result: res }))
                    .await
                    .unwrap();
                ctx.request_repaint();
            }),
            state: Default::default(),
        }
    }

    pub(super) fn receive(self, app: &mut App) {
        if Some(self.rid) == app.install_state.integrate_rid.as_ref().map(|r| r.rid) {
            match self.result {
                Ok((report, record)) => {
                    let complete = app
                        .install_state
                        .installation_tracker
                        .set_record(&app.state, record);
                    let mut action = if complete {
                        LastAction::success(report.summary())
                    } else {
                        LastAction::warning(format!(
                            "{} Installation verification incomplete; retry Install mods.",
                            report.summary()
                        ))
                    };
                    action.details = Some(report.details());
                    app.status_state.last_action = Some(action);
                }
                Err(ref e)
                    if let IntegrationError::ProviderError { source } = e
                        && let ProviderError::NoProvider { url: _, factory } = source =>
                {
                    app.window_provider_parameters =
                        Some(WindowProviderParameters::new(factory, &app.state));
                    app.status_state.last_action =
                        Some(LastAction::failure("no provider".to_string()));
                }
                Err(e) => {
                    error!("{}", e);
                    let expired_token = match &e {
                        IntegrationError::ProviderError { source } => {
                            app.report_expired_modio_token(source)
                        }
                        _ => false,
                    };
                    if !expired_token {
                        app.status_state.problematic_mod_id = e.opt_mod_id();
                        app.status_state.last_action = Some(LastAction::failure(e.to_string()));
                    }
                }
            }
            app.install_state.integrate_rid = None;
        }
    }
}

#[derive(Debug)]
pub struct FetchModProgress {
    pub(super) rid: RequestID,
    pub(super) spec: ModSpecification,
    pub(super) progress: SpecFetchProgress,
}

impl FetchModProgress {
    pub(super) fn receive(self, app: &mut App) {
        if let Some(MessageHandle { rid, state, .. }) = &mut app.install_state.integrate_rid
            && *rid == self.rid
        {
            state.insert(self.spec, self.progress);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn integrate_async(
    store: Arc<ModStore>,
    ctx: egui::Context,
    entries: Vec<crate::state::InstallEntry>,
    fsd_pak: PathBuf,
    config: MetaConfig,
    rid: RequestID,
    message_tx: Sender<Message>,
    gate: Arc<crate::state::installation_state::InstallGate>,
) -> Result<(crate::installation::report::InstallReport, Option<Record>), IntegrationError> {
    let mut entries = entries;
    if !config.bitfix_enabled {
        entries.retain(|entry| !crate::bitfix::is_patch_spec(&entry.spec));
    }
    let mut refreshed = HashSet::new();
    let (selection, paths, resolved) = loop {
        match prepare_installation(&store, ctx.clone(), &entries, rid, message_tx.clone()).await {
            Ok(prepared) => break prepared,
            Err(error) => {
                let Some(spec) = missing_file_refresh_spec(&error, &mut refreshed) else {
                    return Err(error);
                };
                warn!(
                    "{error}; refreshing {} and resolving the original profile again",
                    spec.url
                );
                // Bypass the event cursor and refresh only the affected mod. Keep the
                // original entries unchanged: explicit pins must never follow Latest.
                store.resolve_mod(spec, true).await?;
                store.save_cache_metadata()?;
            }
        }
    };
    // Commit the non-cancellable phase before spawning the blocking writer.
    if !gate.begin_writes() {
        return Err(IntegrationError::GenericError {
            msg: "Installation cancelled before writing game files".into(),
        });
    }
    message_tx
        .send(Message::InstallPhase {
            rid,
            phase: InstallPhase::Integrating,
        })
        .await
        .ok();
    ctx.request_repaint();

    tokio::task::spawn_blocking(move || {
        let fingerprint = Fingerprint::capture(&fsd_pak, &config, &entries, |spec| {
            resolved.get(spec).map(|info| info.resolution.url.0.clone())
        });
        let report = crate::integrate::integrate_with_report(
            fsd_pak,
            config,
            selection.mods.into_iter().zip(paths).collect(),
            selection.locations,
            selection.skipped,
        )?;
        let record = if report.diagnostics_errors.is_empty() {
            fingerprint.and_then(Record::capture)
        } else {
            None
        };
        Ok((report, record))
    })
    .await?
}

/// Claim one targeted refresh per mod, not per file, for this installation.
fn missing_file_refresh_spec(
    error: &IntegrationError,
    refreshed: &mut HashSet<u32>,
) -> Option<ModSpecification> {
    let IntegrationError::ProviderError {
        source: ProviderError::DrgModioError { source },
    } = error
    else {
        return None;
    };
    let (mod_id, file_id, url) = source.missing_file()?;
    if crate::providers::modio::pinned_file(url) != Some((mod_id, file_id)) {
        return None;
    }
    let (base, _) = url.split_once('#')?;
    if !refreshed.insert(mod_id) {
        return None;
    }
    Some(ModSpecification::new(format!("{base}#{mod_id}")))
}

async fn prepare_installation(
    store: &ModStore,
    ctx: egui::Context,
    entries: &[crate::state::InstallEntry],
    rid: RequestID,
    message_tx: Sender<Message>,
) -> Result<
    (
        crate::installation::validation::InstallSelection,
        Vec<PathBuf>,
        HashMap<ModSpecification, ModInfo>,
    ),
    IntegrationError,
> {
    let update = false;
    let mod_specs: Vec<_> = entries
        .iter()
        .filter(|entry| mint_lib::mod_replacements::removal_for(&entry.spec).is_none())
        .map(|entry| entry.spec.clone())
        .collect();

    let mods = store.resolve_mods(&mod_specs, update).await?;

    let selection = crate::installation::validation::select_installation_inputs(entries, &mods)?;
    let to_integrate = &selection.mods;
    // Report phases from the actual async operation, not from guessed download progress.
    message_tx
        .send(Message::InstallPhase {
            rid,
            phase: InstallPhase::Downloading,
        })
        .await
        .ok();
    ctx.request_repaint();
    // Index aliases once so every represented row receives fetch progress.
    let identity = |info: &ModInfo| {
        use crate::mod_identity::Artifact;
        match crate::providers::modio::pinned_file(&info.resolution.url.0) {
            Some((id, file)) if info.provider == "modio" => Artifact::Modio(id, file),
            _ => Artifact::Specification(ModSpecification {
                url: info.resolution.url.0.clone(),
            }),
        }
    };
    let mut aliases = HashMap::<_, Vec<ModSpecification>>::new();
    for spec in &mod_specs {
        let info = &mods[spec];
        aliases
            .entry((info.provider, identity(info)))
            .or_default()
            .push(spec.clone());
    }
    let res_map: HashMap<ModResolution, Vec<ModSpecification>> = to_integrate
        .iter()
        .map(|info| {
            (
                info.resolution.clone(),
                aliases
                    .remove(&(info.provider, identity(info)))
                    .unwrap_or_default(),
            )
        })
        .collect();
    let urls = to_integrate
        .iter()
        .map(|m| &m.resolution)
        .collect::<Vec<_>>();

    let (tx, mut rx) = mpsc::channel::<FetchProgress>(10);

    let progress_task = tokio::spawn(async move {
        while let Some(progress) = rx.recv().await {
            if let Some(specs) = res_map.get(progress.resolution()) {
                let progress: SpecFetchProgress = progress.into();
                for spec in specs {
                    message_tx
                        .send(Message::FetchModProgress(FetchModProgress {
                            rid,
                            spec: spec.clone(),
                            progress: progress.clone(),
                        }))
                        .await
                        .unwrap();
                }
                ctx.request_repaint();
            }
        }
    });

    let paths = store.fetch_mods_ordered(&urls, update, Some(tx)).await;
    // Drain the first attempt's progress before a retry can publish new progress.
    let _ = progress_task.await;
    Ok((selection, paths?, mods))
}

#[cfg(test)]
mod missing_file_recovery_tests {
    use super::*;
    use crate::providers::modio::DrgModioError;

    fn missing(file: u32) -> IntegrationError {
        ProviderError::DrgModioError {
            source: DrgModioError::ModFileNotFound {
                url: format!("https://mod.io/g/drg/m/example#7/{file}"),
                mod_id: 7,
                modfile_id: file,
            },
        }
        .into()
    }

    #[test]
    fn missing_file_refreshes_latest_only_once_per_mod() {
        let mut refreshed = HashSet::new();
        let spec = missing_file_refresh_spec(&missing(42), &mut refreshed).unwrap();
        assert_eq!(spec.url, "https://mod.io/g/drg/m/example#7");
        assert!(missing_file_refresh_spec(&missing(43), &mut refreshed).is_none());
    }

    #[test]
    fn unrelated_errors_do_not_trigger_refresh() {
        let mut refreshed = HashSet::new();
        let error = ProviderError::DrgModioError {
            source: DrgModioError::MissingOauthToken,
        }
        .into();
        assert!(missing_file_refresh_spec(&error, &mut refreshed).is_none());
        assert!(refreshed.is_empty());
    }
}
