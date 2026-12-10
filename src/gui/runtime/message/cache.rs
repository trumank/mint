use super::{Message, MessageHandle};
use crate::gui::{App, LastAction, WindowProviderParameters, request_counter::RequestID};
use crate::providers::ProviderError;
use tracing::{error, info, warn};

#[derive(Debug)]
pub struct UpdateCache {
    rid: RequestID,
    // (references still missing metadata, cached mods, unavailable mod.io slugs)
    result: Result<(usize, usize, usize), ProviderError>,
}

impl UpdateCache {
    pub fn send(app: &mut App, ctx: &egui::Context) {
        let rid = app.request_counter.next();
        let tx = app.tx.clone();
        let ctx = ctx.clone();
        let store = app.state.store.clone();
        let referenced = crate::mod_identity::all_specs(&app.state.mod_data);
        let strict = app.state.config.strict_cache_update;
        let mut in_active_profile = Vec::new();
        let data = &app.state.mod_data;
        data.for_each_mod(&data.active_profile, |mc| {
            in_active_profile.push(mc.spec.clone())
        });
        let update = crate::providers::CacheUpdate {
            strict,
            referenced: in_active_profile,
        };
        let handle = tokio::spawn(async move {
            let res = async {
                store.update_cache(&update).await?;
                let mut missing = referenced
                    .into_iter()
                    .filter(|spec| spec.url.starts_with("https://mod.io/g/drg/m/"))
                    .filter(|spec| store.get_mod_info(spec).is_none())
                    // An unavailable mod is asked about on the same retry
                    // interval as in update_cache.
                    .filter(|spec| store.modio_retry_due(spec))
                    .collect::<Vec<_>>();
                missing.sort_by(|a, b| a.url.cmp(&b.url));
                info!("recovering metadata for {} mod.io entries", missing.len());
                tx.send(Message::CacheRecoveryProgress {
                    rid,
                    completed: 0,
                    total: missing.len(),
                })
                .await
                .ok();
                ctx.request_repaint();
                for (index, spec) in missing.iter().enumerate() {
                    info!(
                        "recovering metadata {}/{}: {}",
                        index + 1,
                        missing.len(),
                        spec.url
                    );
                    match store.resolve_mod(spec.clone(), false).await {
                        Ok(_) => store.clear_modio_unavailable(spec),
                        Err(error) if crate::providers::modio::is_unavailable_error(&error) => {
                            warn!(
                                "mod.io mod unavailable during metadata recovery: {} ({error})",
                                spec.url
                            );
                            store.mark_modio_unavailable(spec);
                        }
                        Err(error) if strict || error.is_expired_modio_token() => {
                            return Err(error);
                        }
                        // Counted in `remaining` below and reported there.
                        Err(error) => {
                            warn!("could not recover metadata for {} ({error})", spec.url);
                        }
                    }
                    tx.send(Message::CacheRecoveryProgress {
                        rid,
                        completed: index + 1,
                        total: missing.len(),
                    })
                    .await
                    .ok();
                    ctx.request_repaint();
                }
                let remaining = missing
                    .iter()
                    .filter(|spec| store.get_mod_info(spec).is_none())
                    .count();
                let (cached, unavailable) = store.modio_cache_counts();
                store.save_cache_metadata()?;
                Ok::<(usize, usize, usize), ProviderError>((remaining, cached, unavailable))
            }
            .await;
            tx.send(Message::UpdateCache(UpdateCache { rid, result: res }))
                .await
                .unwrap();
            ctx.request_repaint();
        });
        app.install_state.cache_recovery_progress = None;
        app.install_state.cache_recovery_last_advance = None;
        app.status_state.last_action = None;
        app.install_state.update_rid = Some(MessageHandle {
            rid,
            handle,
            state: (),
        });
    }

    pub(super) fn receive(self, app: &mut App) {
        if Some(self.rid) == app.install_state.update_rid.as_ref().map(|r| r.rid) {
            let unavailable_details = match &self.result {
                Ok((_, _, unavailable)) if *unavailable > 0 => {
                    Some(crate::gui::unavailable_mods::entries(
                        &app.state.mod_data,
                        |spec| app.state.store.is_modio_unavailable(spec),
                        |spec| {
                            app.state
                                .store
                                .get_mod_info(spec)
                                .map(|info| info.name)
                                .unwrap_or_else(|| spec.url.clone())
                        },
                    ))
                }
                _ => None,
            };
            match self.result {
                Ok((0, cached, 0)) => {
                    info!("cache update complete; referenced mod.io metadata recovered");
                    app.status_state.last_action = Some(LastAction::success(format!(
                        "Cache updated: {cached} cached mod.io mods ready"
                    )));
                }
                Ok((0, cached, unavailable)) => {
                    warn!("cache updated with {unavailable} unavailable mod.io mods");
                    app.status_state.last_action = Some(LastAction::success(format!(
                        "Cache updated: {cached} cached mod.io mods, {unavailable} unavailable (cached files preserved)"
                    )));
                }
                Ok((remaining, cached, unavailable)) => {
                    warn!(
                        "cache updated with {remaining} references missing metadata and {unavailable} unavailable mods"
                    );
                    // A missing active mod cannot be safely installed after updating.
                    // The failure status prevents the automatic install from starting.
                    app.status_state.last_action = Some(LastAction::failure(format!(
                        "Cache updated: {cached} cached mod.io mods, {unavailable} unavailable; {remaining} entries lack metadata"
                    )));
                }
                Err(ProviderError::NoProvider { url: _, factory }) => {
                    app.window_provider_parameters =
                        Some(WindowProviderParameters::new(factory, &app.state));
                    app.status_state.last_action =
                        Some(LastAction::failure("no provider".to_string()));
                }
                Err(e) => {
                    error!("{}", e);
                    if !app.report_expired_modio_token(&e) {
                        app.status_state.problematic_mod_id = e.opt_mod_id();
                        app.status_state.last_action = Some(LastAction::failure(e.to_string()));
                    }
                }
            }
            for location in unavailable_details.iter().flatten() {
                warn!(
                    "mod.io no longer lists a mod a profile uses; integrating its cached files: {}",
                    location.label.replace('\n', " ")
                );
            }
            if let (Some(details), Some(action)) =
                (unavailable_details, app.status_state.last_action.as_mut())
            {
                let summary = match &action.status {
                    crate::gui::LastActionStatus::Success(message)
                    | crate::gui::LastActionStatus::Failure(message)
                    | crate::gui::LastActionStatus::Info(message)
                    | crate::gui::LastActionStatus::Warning(message) => message,
                };
                action.details = Some(format!(
                    "{summary}\n\n{}",
                    crate::gui::unavailable_mods::describe(&details)
                ));
                action.unavailable_locations = details;
            }
            app.install_state.update_rid = None;
        }
    }
}
