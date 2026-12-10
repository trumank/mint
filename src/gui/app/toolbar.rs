// Main frame concern extracted from app/frame.rs; original statements and ordering preserved.
use crate::gui::*;

impl App {
    pub(in crate::gui) fn frame_toolbar(&mut self, ctx: &egui::Context) {
        // The record is invalidated before installation starts. Do not treat
        // that temporary state as pending changes or verify files being written.
        // Once the job finishes or is cancelled, normal verification resumes.
        let pending_installation = self.install_state.integrate_rid.is_none()
            && self
                .install_state
                .installation_tracker
                .refresh(&self.state, ctx);
        let installation_tooltip = self.install_state.installation_tracker.tooltip();
        let launch_dialog_id = egui::Id::new("mintfixed_pending_installation_launch");
        let mut confirm_launch = ctx
            .data(|data| data.get_temp::<bool>(launch_dialog_id))
            .unwrap_or(false);
        let mut launch_requested = false;
        egui::TopBottomPanel::bottom("bottom_panel").show(ctx, |ui| {
            if self.consolidation.is_some() {
                ui.disable();
            }
            ui.horizontal(|ui| {
                // Tighten button gaps without changing the two toolbar groups.
                ui.spacing_mut().item_spacing.x = 4.0;
                // Keep launching DRG next to the Crash Logger on the left.
                ui.add_enabled_ui(
                    !self.pak_fix_downloading() && self.install_state.integrate_rid.is_none()
                        && self.install_state.update_rid.is_none()
                        && self.lint_state.lint_rid.is_none()
                        && self.update_state.self_update_rid.is_none()
                        && self.state.config.drg_pak_path.is_some(),
                    |ui| {
                        if ui
                            .add(crate::gui::mint_text_button("Start DRG"))
                            .on_hover_text(if self.args.is_some() {
                                "Launch using Mintfixed's custom launch command"
                            } else {
                                "Launch Deep Rock Galactic through Steam"
                            })
                            .clicked()
                        {
                            if pending_installation {
                                confirm_launch = true;
                            } else {
                                launch_requested = true;
                            }
                        }
                    },
                );
                super::help_window::toolbar_button(ui);
                if crash_history::toolbar_button(ui) {
                    self.crash_history.open(&self.state);
                }
                if bitfix_menu::toolbar_button(ui) {
                    self.bitfix_menu.open = true;
                }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(
                    !self.pak_fix_downloading() && self.install_state.integrate_rid.is_none()
                        && self.install_state.update_rid.is_none()
                        && self.lint_state.lint_rid.is_none()
                        && self.update_state.self_update_rid.is_none()
                        && self.state.config.drg_pak_path.is_some(),
                    |ui| {
                        ui.add_enabled_ui(self.state.config.drg_pak_path.is_some(), |ui| {
                            let install_button = if pending_installation {
                                crate::gui::mint_text_button(
                                    RichText::new("Install mods").color(ui.visuals().warn_fg_color),
                                )
                                .stroke(egui::Stroke::new(1.0, ui.visuals().warn_fg_color))
                            } else {
                                crate::gui::mint_text_button("Install mods")
                            };
                            let mut button = ui.add(install_button).on_hover_text(
                                if pending_installation {
                                    installation_tooltip.as_str()
                                } else {
                                    "Install all enabled mods in the active profile"
                                },
                            );
                            // This toolbar is right-to-left, so the next widget sits
                            // immediately to the left of Install mods.
                            if pending_installation && self.install_state.integrate_rid.is_none() {
                                ui.add(
                                    egui::Image::new(egui::include_image!(
                                        "../../../assets/icons/warning.svg"
                                    ))
                                    .fit_to_exact_size(egui::vec2(14.0, 14.0))
                                    .tint(ui.visuals().warn_fg_color)
                                    .sense(egui::Sense::hover()),
                                )
                                .on_hover_text(installation_tooltip.as_str());
                            }
                            if self.state.config.drg_pak_path.is_none() {
                                button = button.on_disabled_hover_text(
                                    "DRG install not found. Configure it in the settings menu.",
                                );
                            }

                            if button.clicked() {
                                if !self.preflight_unavailable_mods(false) {
                                    return;
                                }
                                if !self.preflight_bitfix_proxy() {
                                    return;
                                }
                                let data = &self.state.mod_data;
                                let mods = match data.try_ordered_install_entries(&data.active_profile) {
                                    Ok(mods) => mods,
                                    Err(error) => {
                                        self.status_state.last_action = Some(LastAction::failure(error.to_string()));
                                        return;
                                    }
                                };
                                self.status_state.last_action = None;
                                self.install_state.cache_install_rid = None;
                                self.install_state.cache_install_notice = None;
                                self.install_state.cache_install_details = None;
                                self.install_state.cache_install_locations.clear();
                                self.install_state.install_phase = message::InstallPhase::Resolving;
                                let fsd_pak = self.state.config.drg_pak_path.as_ref().unwrap().clone();
                                self.start_integrate_job(ctx, mods, fsd_pak);
                                self.status_state.problematic_mod_id = None;
                            }
                        });

                        ui.add_enabled_ui(self.state.config.drg_pak_path.is_some(), |ui| {
                            let mut button = ui
                                .add(crate::gui::mint_text_button("Uninstall mods"))
                                .on_hover_text("Remove installed mods from the game");
                            if self.state.config.drg_pak_path.is_none() {
                                button = button.on_disabled_hover_text(
                                    "DRG install not found. Configure it in the settings menu.",
                                );
                            }
                            if button.clicked() {
                                if !self.preflight_bitfix_sources() {
                                    return;
                                }
                                self.status_state.last_action = None;
                                if let Some(pak_path) = &self.state.config.drg_pak_path {
                                    let mut mods = HashSet::default();
                                    let active_profile = self.state.mod_data.active_profile.clone();
                                    self.state.mod_data.for_each_enabled_mod(
                                        &active_profile,
                                        |mc| {
                                            if let Some(modio_id) = self
                                                .state
                                                .store
                                                .get_mod_info(&mc.spec)
                                                .and_then(|i| i.modio_id)
                                            {
                                                mods.insert(modio_id);
                                            }
                                        },
                                    );

                                    self.install_state.installation_tracker.invalidate(&self.state);
                                    debug!("uninstalling mods: pak_path = {}", pak_path.display());
                                    self.status_state.last_action = Some(match uninstall(pak_path, mods) {
                                        Ok(()) => LastAction::success(
                                            "Successfully uninstalled mods".to_string(),
                                        ),
                                        Err(e) => LastAction::failure(format!(
                                            "Failed to uninstall mods: {e}"
                                        )),
                                    })
                                }
                            }
                        });

                        if ui
                            .add(crate::gui::mint_text_button("Update cache"))
                            .on_hover_text(
                                "Check cached mods for updates, then install the active profile",
                            )
                            .clicked()
                        {
                            // By default mods no profile uses stay cached, so adding one back needs no
                            // download; a failure to refresh one is only a warning
                            // (ModProvider::update_cache). Archiving them first is the opt-in setting.
                            let mut archived = Ok(0);
                            if self.state.config.archive_unused_on_update {
                                let referenced = crate::mod_identity::all_specs(&self.state.mod_data);
                                archived = self.state.store.archive_unreferenced(&referenced);
                            }
                            match archived {
                                Ok(archived) => {
                                    message::UpdateCache::send(self, ctx);
                                    if archived > 0 {
                                        self.status_state.last_action = Some(LastAction::success(format!(
                                            "Archived {archived} unused cached mods; updating cache"
                                        )));
                                    }
                                    self.status_state.problematic_mod_id = None;
                                }
                                Err(error) => {
                                    self.status_state.last_action = Some(LastAction::failure(format!(
                                        "Cache cleanup failed: {error}"
                                    )));
                                }
                            }
                        }
                    },
                );
                self.show_pak_fix_download_progress(ui);
                if self.install_state.integrate_rid.is_some() {
                    let cancellable = self.install_state.install_gate.cancellable();
                    if ui.add_enabled(cancellable, crate::gui::mint_text_button("Cancel"))
                        .on_disabled_hover_text("Installation is writing game files; wait for it to finish")
                        .clicked()
                        && self.install_state.install_gate.cancel()
                    {
                        self.install_state.integrate_rid.take().unwrap().handle.abort();
                        self.install_state.install_phase = message::InstallPhase::Resolving;
                        if self.install_state.cache_install_rid.take().is_some() {
                            let notice = self.install_state.cache_install_notice.take()
                                .unwrap_or_else(|| "Cache updated".to_string());
                            let mut action = LastAction::info(format!(
                                "{notice}; installation cancelled"
                            ));
                            action.details = self.install_state.cache_install_details.take()
                                .map(|details| format!("{details}\n\nInstallation cancelled"));
                            action.unavailable_locations = std::mem::take(&mut self.install_state.cache_install_locations);
                            self.status_state.last_action = Some(action);
                        } else {
                            self.status_state.last_action = Some(LastAction::info("Installation cancelled".into()));
                        }
                    }
                    ui.spinner();
                }
                if self.install_state.update_rid.is_some() {
                    if ui.add(crate::gui::mint_text_button("Cancel")).clicked() {
                        self.install_state.update_rid.take().unwrap().handle.abort();
                        self.install_state.cache_recovery_progress = None;
                        self.install_state.cache_recovery_last_advance = None;
                        self.status_state.last_action = Some(LastAction::info("Cache update cancelled".to_string()));
                    }
                    ui.spinner();
                }
                if ui
                    .add(crate::gui::mint_text_button("Lint mods"))
                    .on_hover_text("Lint mods in the current profile")
                    .clicked()
                {
                    let mods = self.enabled_lint_specs();
                    self.lint_state.lint_selected_mods = mods.iter().cloned().collect();
                    self.lint_state.lint_focus = mods.first().cloned();
                    self.lint_state.lint_filter.clear();
                    self.lint_state.lints_toggle_window = Some(WindowLintsToggle);
                }
                let settings_icon = egui::Image::new(egui::include_image!("../../../assets/icons/settings.svg"))
                    .fit_to_exact_size(egui::vec2(14.0, 14.0))
                    .tint(ui.visuals().text_color());
                if ui
                    .add(egui::Button::image(settings_icon))
                    .on_hover_text("Open settings")
                    .clicked()
                {
                    self.settings_window = Some(WindowSettings::new(&self.state));
                }
                if let Some(available_update) = &self.update_state.available_update
                    && ui
                        .button(egui::RichText::new("\u{26A0}").color(ui.visuals().warn_fg_color))
                        .on_hover_text(format!(
                            "Update available: {}\n{}",
                            available_update.tag_name, available_update.html_url
                        ))
                        .clicked()
                {
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab(&available_update.html_url));
                }
                // Render fixed action buttons first (right-to-left), then confine
                // status text to the actual remainder of the toolbar row.
                let status_width = ui.available_width().max(0.0);
                if status_width >= 24.0 {
                    ui.allocate_ui_with_layout(
                        egui::vec2(status_width, ui.spacing().interact_size.y),
                        egui::Layout::left_to_right(Align::Center),
                        |ui| {
                            if self.install_state.update_rid.is_some() {
                                let progress = if let Some((completed, total)) = self.install_state.cache_recovery_progress {
                                    // Repaint when the inactivity threshold expires, even if
                                    // mod.io hasn't sent another progress event.
                                    let waiting = completed < total
                                        && self.install_state.cache_recovery_last_advance.is_some_and(|last| {
                                            let elapsed = last.elapsed();
                                            let threshold = Duration::from_secs(10);
                                            if elapsed < threshold {
                                                ui.ctx().request_repaint_after(threshold - elapsed);
                                                false
                                            } else {
                                                true
                                            }
                                        });
                                    format!(
                                        "Recovering mod.io metadata: ({completed}/{total}){}",
                                        if waiting { " (waiting for mod.io)" } else { "" }
                                    )
                                } else {
                                    "Updating provider caches...".to_owned()
                                };
                                if status_message(ui, &progress) {
                                    self.status_state.status_details = Some(progress);
                                    self.status_state.status_locations.clear();
                                    self.status_state.live_unavailable_details = false;
                                }
                            } else if self.install_state.integrate_rid.is_some() {
                                let progress = match self.install_state.install_phase {
                                    message::InstallPhase::Resolving => "mod.io rate limits may slow version / dependency checks...",
                                    message::InstallPhase::Downloading => "mod.io rate limits may slow downloads / cache checks...",
                                    message::InstallPhase::Integrating => "Writing mods_P.pak...",
                                };
                                if status_message(ui, progress) {
                                    self.status_state.status_details = Some(progress.to_owned());
                                    self.status_state.status_locations.clear();
                                    self.status_state.live_unavailable_details = false;
                                }
                            } else if self.resolve_state.resolve_mod_rid.is_some() || self.lint_state.lint_rid.is_some() {
                                let progress = if self.resolve_state.resolve_mod_rid.is_some() {
                                    "Resolving mods and dependencies..."
                                } else {
                                    "Running lint checks..."
                                };
                                if status_message(ui, progress) {
                                    self.status_state.status_details = Some(progress.to_owned());
                                    self.status_state.status_locations.clear();
                                    self.status_state.live_unavailable_details = false;
                                }
                            } else if let Some(last_action) = &self.status_state.last_action {
                                // Hide the badge as well if no room remains for it.
                                if ui.available_width() >= 64.0 {
                                    let (color, message, outcome) = match &last_action.status {
                                        LastActionStatus::Success(message) => (Color32::LIGHT_GREEN, message, "Success"),
                                        LastActionStatus::Failure(message) => (Color32::LIGHT_RED, message, "Error"),
                                        LastActionStatus::Info(message) => (Color32::LIGHT_BLUE, message, "Info"),
                                        LastActionStatus::Warning(message) => (Color32::from_rgb(223, 186, 97), message, "Warning"),
                                    };
                                    ui.label(
                                        egui::RichText::new(outcome.to_ascii_uppercase())
                                            .color(Color32::BLACK)
                                            .background_color(color),
                                    );
                                    ui.ctx().request_repaint_after(Duration::from_secs(1));
                                    let summary = format!("({}): {}", last_action.timeago(), message);
                                    if status_message(ui, &summary) {
                                        self.status_state.live_unavailable_details = false;
                                        self.status_state.status_locations = last_action.unavailable_locations.clone();
                                        self.status_state.status_details = Some(last_action.details.clone().unwrap_or_else(|| format!("{outcome} {summary}")));
                                    }
                                }
                            }
                        },
                    );
                }
            });
            });
        });

        // Show only on an explicit launch request; never interrupt normal edits.
        if confirm_launch {
            let can_launch = self.consolidation.is_none()
                && !self.pak_fix_downloading()
                && self.install_state.integrate_rid.is_none()
                && self.install_state.update_rid.is_none()
                && self.lint_state.lint_rid.is_none()
                && self.update_state.self_update_rid.is_none()
                && self.state.config.drg_pak_path.is_some();
            let modal = egui::Modal::new(launch_dialog_id).show(ctx, |ui| {
                ui.set_max_width(300.0);
                ui.heading(
                    RichText::new("Installation required").color(ui.visuals().warn_fg_color),
                );
                ui.label("Install mods to apply pending changes.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let cancel = ui.add(mint_text_button("Cancel")).clicked();
                    let start = ui
                        .add_enabled(can_launch, mint_text_button("Start anyway"))
                        .clicked();
                    (cancel, start)
                })
                .inner
            });
            let (cancel, start) = modal.inner;
            if cancel || start || modal.should_close() {
                confirm_launch = false;
            }
            if start {
                launch_requested = true;
            }
        }
        ctx.data_mut(|data| {
            if confirm_launch {
                data.insert_temp(launch_dialog_id, true);
            } else {
                data.remove::<bool>(launch_dialog_id);
            }
        });
        if launch_requested {
            self.launch_drg();
        }
    }

    fn launch_drg(&mut self) {
        let result = if let Some(args) = &self.args {
            match args.split_first() {
                Some((program, command_args)) => std::process::Command::new(program)
                    .args(command_args)
                    .spawn()
                    .map(|_| ())
                    .map_err(|err| err.to_string()),
                None => Err("No launch command was provided".to_owned()),
            }
        } else {
            opener::open("steam://rungameid/548430").map_err(|err| err.to_string())
        };
        self.status_state.last_action = Some(match result {
            Ok(()) => LastAction::info(if self.args.is_some() {
                "Requested DRG launch using custom command".into()
            } else {
                "Requested DRG launch through Steam".into()
            }),
            Err(err) => LastAction::failure(format!("Failed to launch DRG: {err}")),
        });
    }
}
