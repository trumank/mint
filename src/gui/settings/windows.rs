// settings and provider configuration windows; methods moved intact from gui/mod.rs.
use crate::gui::*;

use super::appdata::appdata_location_settings;

const EXPIRED_MODIO_TOKEN_MESSAGE: &str = "Your mod.io access token has expired or been revoked. Please generate a new token and enter it above.";

impl App {
    /// Report account-level failures without highlighting a particular mod.
    pub(in crate::gui) fn report_expired_modio_token(&mut self, error: &ProviderError) -> bool {
        if !error.is_expired_modio_token() {
            return false;
        }
        self.status_state.problematic_mod_id = None;
        let mut action = LastAction::failure("mod.io access token expired or revoked".into());
        action.details = Some(format!(
            "Your mod.io access token has expired or been revoked. Please generate a new token and update it in the token configuration window.\n\nTechnical details (mod.io error 11005): {error}"
        ));
        self.status_state.last_action = Some(action);

        if self.window_provider_parameters.is_none()
            && let Some(factory) =
                ModStore::get_provider_factories().find(|factory| factory.id == "modio")
        {
            let mut window = WindowProviderParameters::new(factory, &self.state);
            window.check_error = Some(EXPIRED_MODIO_TOKEN_MESSAGE.into());
            self.window_provider_parameters = Some(window);
        }
        true
    }

    pub(in crate::gui) fn show_provider_parameters(&mut self, ctx: &egui::Context) {
        let Some(window) = &mut self.window_provider_parameters else {
            return;
        };

        while let Ok((rid, res)) = window.rx.try_recv() {
            if window.check_rid.as_ref().is_some_and(|r| rid == r.0) {
                match res {
                    Ok(()) => {
                        let window = self.window_provider_parameters.take().unwrap();
                        self.state
                            .config
                            .provider_parameters
                            .insert(window.factory.id.to_string(), window.parameters);
                        self.state.config.save().unwrap();
                        self.status_state.last_action = Some(LastAction::success(format!(
                            "{} access credentials verified and saved",
                            window.factory.id
                        )));
                        return;
                    }
                    Err(e) => {
                        tracing::warn!("mod.io credential validation failed: {e}");
                        window.check_error = Some(if e.is_expired_modio_token() {
                            EXPIRED_MODIO_TOKEN_MESSAGE.into()
                        } else {
                            e.to_string()
                        });
                    }
                }
                window.check_rid = None;
            }
        }

        let mut open = true;
        let mut check = false;
        egui::Window::new(format!("Configure {} provider", window.factory.id))
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_enabled_ui(window.check_rid.is_none(), |ui| {
                    egui::Grid::new("grid").num_columns(2).show(ui, |ui| {
                        for p in window.factory.parameters {
                            if let Some(link) = p.link {
                                ui.hyperlink_to(p.name, link).on_hover_text(p.description);
                            } else {
                                ui.label(p.name).on_hover_text(p.description);
                            }
                            let res = ui.add(
                                egui::TextEdit::singleline(
                                    window.parameters.entry(p.id.to_string()).or_default(),
                                )
                                .password(true)
                                .desired_width(200.0),
                            );
                            // Validate and save when the user finishes editing (Enter, Tab,
                            // or clicking elsewhere); never persist an unchecked token.
                            if res.lost_focus()
                                && !window.parameters.values().all(|value| value.is_empty())
                                && self.state.config.provider_parameters.get(window.factory.id)
                                    != Some(&window.parameters)
                            {
                                check = true;
                            }
                            ui.end_row();
                        }
                    });

                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width().max(0.0), ui.spacing().interact_size.y),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            if ui.add(crate::gui::mint_text_button("Save")).clicked() {
                                check = true;
                            }
                            if window.check_rid.is_some() {
                                ui.spinner();
                            }
                        },
                    );
                    if let Some(error) = &window.check_error {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(error).color(ui.visuals().error_fg_color),
                            )
                            .wrap(),
                        );
                        if error == EXPIRED_MODIO_TOKEN_MESSAGE {
                            ui.hyperlink_to(
                                "Generate a new mod.io token",
                                "https://mod.io/me/access",
                            );
                        }
                    }
                });
            });
        if check {
            window.check_error = None;
            let tx = window.tx.clone();
            let ctx = ctx.clone();
            let rid = self.request_counter.next();
            let store = self.state.store.clone();
            let params = window.parameters.clone();
            let factory = window.factory;
            let handle = tokio::task::spawn(async move {
                let res = store.add_provider_checked(factory, &params).await;
                tx.send((rid, res)).await.unwrap();
                ctx.request_repaint();
            });
            window.check_rid = Some((rid, handle));
        } else if !open {
            self.window_provider_parameters = None;
        }
    }

    pub(in crate::gui) fn show_settings(&mut self, ctx: &egui::Context) {
        if self.pak_fix_downloading() {
            return;
        }
        let mut auto_save_local_folder: Option<(String, bool)> = None;
        let mut rescan_folder = false;
        let mut consolidate = false;
        let can_consolidate = super::consolidation::can_start(self);
        let moving = self.consolidation.is_some();
        if let Some(window) = &mut self.settings_window {
            let mut open = true;
            let mut try_save = false;
            egui::Window::new("Settings")
                .open(&mut open)
                .resizable(false)
                .show(ctx, |ui| {
                    if moving { ui.disable(); }
                    egui::Grid::new("grid").num_columns(2).striped(true).show(ui, |ui| {
                        ui.label("DRG pak").on_hover_cursor(egui::CursorIcon::Help).on_hover_text("Path to FSD-WindowsNoEditor.pak (FSD-WinGDK.pak for Microsoft Store version)\nLocated inside the \"Deep Rock Galactic\" installation directory under FSD/Content/Paks.");
                        ui.horizontal(|ui| {
                            let res = ui.add(
                                egui::TextEdit::singleline(
                                    &mut window.drg_pak_path
                                )
                                .desired_width(200.0),
                            );
                            if res.changed() {
                                window.drg_pak_path_err = None;
                            }
                            if res.lost_focus() {
                                try_save = true;
                            }
                            if ui.add(crate::gui::mint_text_button("Browse")).clicked()
                                && let Some(fsd_pak) = rfd::FileDialog::new()
                                    .add_filter("DRG Pak", &["pak"])
                                    .pick_file()
                                {
                                    window.drg_pak_path = fsd_pak.to_string_lossy().to_string();
                                    window.drg_pak_path_err = None;
                                try_save = true;
                                }
                        });
                        ui.end_row();

                        ui.label("Local mods folder:")
                            .on_hover_text("Choose a local mods folder. Use Import .pak/.zip beside Add mod to scan it; only explicit exclusions stay hidden.");
                        ui.horizontal(|ui| {
                            let res = ui.add(egui::TextEdit::singleline(&mut window.local_mod_folder)
                                .desired_width(200.0)
                                .hint_text("Choose a mods folder..."));
                            if res.changed() {
                                window.local_mod_folder_err = None;
                                auto_save_local_folder = Some((window.local_mod_folder.clone(), false));
                            }
                            if is_committed(&res) {
                                auto_save_local_folder = Some((window.local_mod_folder.clone(), true));
                            }
                            if ui.add(crate::gui::mint_text_button("Browse")).clicked()
                                && let Some(folder) = rfd::FileDialog::new().pick_folder()
                            {
                                window.local_mod_folder = folder.display().to_string();
                                window.local_mod_folder_err = None;
                                auto_save_local_folder = Some((window.local_mod_folder.clone(), true));
                            }
                            if let Some(error) = &window.local_mod_folder_err {
                                ui.colored_label(ui.visuals().error_fg_color, error);
                            }
                        });
                        ui.end_row();
                        ui.label("Application data location:");
                        let restart_available = !moving && self.install_state.integrate_rid.is_none()
                            && self.install_state.update_rid.is_none()
                            && self.lint_state.lint_rid.is_none()
                            && self.resolve_state.resolve_mod_rid.is_none()
                            && self.pending_group_files == 0
                            && (self.update_state.self_update_rid.is_none()
                                || self.update_state.original_exe_path.is_some())
                            && self.window_provider_parameters.as_ref().is_none_or(|window| window.check_rid.is_none());
                        appdata_location_settings(
                            ui,
                            &self.state.dirs,
                            restart_available,
                            self.update_state.original_exe_path.as_deref(),
                        );
                        ui.end_row();
                        ui.label("Shared MINT configuration:");
                        if ui.add(crate::gui::mint_text_button("Manage…"))
                            .on_hover_text("Native Mintfixed files automatically overwrite the shared files with exact copies. View synchronization status and backups.")
                            .clicked()
                        {
                            super::compatibility::request(ui.ctx());
                        }
                        ui.end_row();
                        ui.label("Move local mods:");
                        if ui.add_enabled(
                            can_consolidate && !window.local_mod_folder.trim().is_empty(),
                            crate::gui::mint_text_button("Move files…"),
                        )
                            .on_hover_text("Move local PAK and ZIP files from all profiles and groups into the configured local mods folder, and update their file references.")
                            .on_disabled_hover_text("Configure a local mods folder and wait for active operations to finish.")
                            .clicked()
                        {
                            consolidate = true;
                        }
                        ui.end_row();


                        // settings_modio_config_row_v7: keep the existing token dialog,
                        // but expose only the provider users need to configure.
                        ui.label("mod.io Personal Access token");
                        if let Some(provider_factory) = ModStore::get_provider_factories()
                            .find(|factory| factory.id == "modio")
                        {
                            let settings_icon = egui::Image::new(egui::include_image!("../../../assets/icons/settings.svg"))
                                .fit_to_exact_size(egui::vec2(14.0, 14.0))
                                .tint(ui.visuals().text_color());
                            if ui
                                .add_enabled(
                                    !provider_factory.parameters.is_empty(),
                                    egui::Button::image(settings_icon),
                                )
                                .on_hover_text("Configure mod.io access token")
                                .clicked()
                            {
                                self.window_provider_parameters = Some(
                                    WindowProviderParameters::new(provider_factory, &self.state),
                                );
                            }
                        } else {
                            ui.label("mod.io provider unavailable");
                        }
                        ui.end_row();

                        let config_dir = &self.state.dirs.config_dir;
                        let cache_dir = &self.state.dirs.cache_dir;
                        let data_dir = &self.state.dirs.data_dir;
                        // Determine Steam/WinGDK paths from the configured game pak.
                        let installation = self
                            .state
                            .config
                            .drg_pak_path
                            .as_deref()
                            .and_then(|pak| mint_lib::DRGInstallation::from_pak_path(pak).ok());

                        ui.label("Logs & diagnostics:");
                        let logs_button = ui.add(crate::gui::mint_text_button("Open diagnostics"));
                        let logs_popup_id = ui.make_persistent_id("settings_logs_popup");
                        if logs_button.clicked() {
                            ui.memory_mut(|memory| memory.toggle_popup(logs_popup_id));
                        }
                        egui::popup::popup_below_widget(
                            ui,
                            logs_popup_id,
                            &logs_button,
                            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                            |ui| {
                                logs_diagnostics_grid(ui, &self.state);
                            },
                        );
                        ui.end_row();

                        ui.label("Directories:");
                        let directories_button = ui.add(crate::gui::mint_text_button("Open directories"));
                        let directories_popup_id = ui.make_persistent_id("settings_directories_popup");
                        if directories_button.clicked() {
                            ui.memory_mut(|memory| memory.toggle_popup(directories_popup_id));
                        }
                        egui::popup::popup_below_widget(
                            ui,
                            directories_popup_id,
                            &directories_button,
                            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                            |ui| {
                                egui::Grid::new("settings_directory_shortcuts_grid")
                                    .num_columns(2)
                                    .show(ui, |ui| {
                                        path_menu_entry(ui, "Config", config_dir, true);
                                        path_menu_entry(ui, "Cache", cache_dir, true);
                                        path_menu_entry(ui, "Data", data_dir, true);
                                        path_menu_entry(ui, "Lint reports", &data_dir.join("lint-reports"), true);
                                        // Group/profile exports are saved next to the running executable.
                                        if let Some(exports_dir) = std::env::current_exe()
                                            .ok()
                                            .and_then(|exe| exe.parent().map(|parent| parent.join("mintfixed exports")))
                                            .filter(|directory| directory.is_dir())
                                        {
                                            path_menu_entry(ui, "Exports", &exports_dir, true);
                                        }

                                        if let Some(installation) = &installation {
                                            let reporter = installation.binaries_directory().join("mintfixed-bpcrash");
                                            let logs = installation.root.join("Saved").join("Logs");
                                            path_menu_entry(ui, "DRG logs", &logs, true);
                                            path_menu_entry(ui, "Crash reports", &reporter, true);
                                        }
                                    });
                            },
                        );
                        ui.end_row();

                        ui.label("GUI theme:");
                        ui.horizontal(|ui| {
                            ui.horizontal(|ui| {
                                let config = &mut self.state.config;

                                let old_theme = GuiTheme::into_egui_theme(config.gui_theme);
                                let mut theme = old_theme;
                                theme.radio_buttons(ui);
                                if theme != old_theme {
                                    ui.memory_mut(|m| m.options.theme_preference = theme);
                                    config.gui_theme = GuiTheme::from_egui_theme(theme);
                                    config.save().unwrap();
                                }
                            });
                        });
                        ui.end_row();

                        ui.label("Window size:");
                        if ui.add(crate::gui::mint_text_button("Reset window size"))
                            .on_hover_text("Restore the default window size without changing mod groups or other settings.")
                            .clicked()
                        {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(DEFAULT_WINDOW_SIZE.into()));
                        }
                        ui.end_row();

                        #[cfg(windows)]
                        {
                            ui.label("Show startup console:");
                            let config = &mut self.state.config;
                            if ui
                                .add(toggle_switch(&mut config.show_startup_console))
                                .on_hover_text("Show a separate console window with live diagnostic output when Mintfixed starts. Applies after restarting Mintfixed. Logs are saved even when this is disabled.")
                                .changed()
                                && let Err(error) = config.save() {
                                    config.show_startup_console = !config.show_startup_console;
                                    self.status_state.last_action = Some(LastAction::failure(format!("Could not save startup console setting: {error}")));
                                }
                            ui.end_row();
                        }

                        ui.label("Bundled crash reporter:");
                        let config = &mut self.state.config;
                        if ui.horizontal(|ui| {
                            let changed = ui
                                .add(toggle_switch(&mut config.bundled_crash_reporter))
                                .on_hover_text("Install and autolaunch the pinned BP-Crash-Reporter. Turn off to run your own; applied on the next Install.")
                                .changed();
                            ui.weak(format!("v{}", crate::crash_reporter::version()))
                                .on_hover_text("Bundled BP-Crash-Reporter version");
                            changed
                        }).inner
                        {
                            config.save().unwrap();
                        }
                        ui.end_row();

                        ui.label("Static Blueprint analysis:");
                        if let Some(installation) = &installation {
                            let bin = installation.binaries_directory();
                            match crate::crash_reporter::static_analysis_enabled(&bin) {
                                Ok(mut enabled) => {
                                    let busy = self.install_state.integrate_rid.is_some()
                                        || self.install_state.update_rid.is_some()
                                        || self.resolve_state.resolve_mod_rid.is_some();
                                    let changed = ui.add_enabled_ui(!busy, |ui| {
                                        ui.add(toggle_switch(&mut enabled))
                                            .on_hover_text("Enabled by default by Mintfixed. Analyzes Blueprint exports, imports and direct property writes after a crash. May take additional time; does not prove causation. Updates bpcrash.cfg immediately.")
                                            .changed()
                                    }).inner;
                                    if changed {
                                        self.status_state.last_action = Some(match crate::crash_reporter::set_static_analysis(&bin, enabled) {
                                            Ok(()) => LastAction::success(format!("Static Blueprint analysis {}", if enabled { "enabled" } else { "disabled" })),
                                            Err(error) => LastAction::failure(format!("Could not update bpcrash.cfg: {error:#}")),
                                        });
                                    }
                                }
                                Err(error) => {
                                    ui.weak("Reporter config unavailable").on_hover_text(format!("Install BP-Crash-Reporter first or check bpcrash.cfg: {error:#}"));
                                }
                            }
                        } else {
                            ui.weak("Select a DRG installation first");
                        }
                        ui.end_row();

                        ui.label("Enable Bitfix:");
                        let busy = self.install_state.integrate_rid.is_some()
                            || self.install_state.update_rid.is_some()
                            || self.resolve_state.resolve_mod_rid.is_some();
                        let config = &mut self.state.config;
                        let previous = config.bitfix_enabled;
                        let changed = ui.add_enabled_ui(!busy, |ui| {
                            ui.add(toggle_switch(&mut config.bitfix_enabled))
                                .on_hover_text("Allow native Lua binary patches. Off by default. Close DRG before changing this setting. Enabling applies on the next Install; disabling parks the DLL immediately.")
                                .changed()
                        }).inner;
                        if changed {
                            if let Err(error) = config.save() {
                                config.bitfix_enabled = previous;
                                self.status_state.last_action = Some(LastAction::failure(format!("Could not save Bitfix setting: {error}")));
                            } else if !config.bitfix_enabled
                                && let Some(pak) = config.drg_pak_path.as_ref()
                            {
                                let result = mint_lib::DRGInstallation::from_pak_path(pak)
                                    .map_err(|error| error.to_string())
                                    .and_then(|installation| crate::bitfix::disable(&installation)
                                        .map_err(|error| error.to_string()));
                                self.status_state.last_action = Some(match result {
                                    Ok(()) => LastAction::success("Bitfix disabled".into()),
                                    Err(error) => LastAction::failure(format!("Bitfix setting is off, but disabling the installed DLL failed: {error}. Close DRG and retry Install or Uninstall.")),
                                });
                            } else {
                                self.status_state.last_action = Some(LastAction::success(if config.bitfix_enabled {
                                    "Bitfix enabled — applies on next installation".into()
                                } else {
                                    "Bitfix disabled".into()
                                }));
                            }
                        }
                        ui.end_row();

                        ui.label("Stop Update cache on mod errors:");
                        let config = &mut self.state.config;
                        if ui
                            .add(toggle_switch(&mut config.strict_cache_update))
                            .on_hover_text("When a mod can't be refreshed (network, rate limit, auth), stop Update cache with an error. Off: warn and keep using the cached version. Mods removed from mod.io never stop it.")
                            .changed()
                        {
                            config.save().unwrap();
                        }
                        ui.end_row();


                        ui.label("Archive unused mods on Update cache:");
                        let config = &mut self.state.config;
                        if ui
                            .add(toggle_switch(&mut config.archive_unused_on_update))
                            .on_hover_text("Before updating, move the cached entries of mods no profile or group uses into deprecated_mods.json. Their downloads stay on disk, but adding such a mod back downloads it again. Off: every cached mod is kept and refreshed.")
                            .changed()
                        {
                            config.save().unwrap();
                        }
                        ui.end_row();
                        ui.label("Elytras PAK fix recommendations:");
                        let config = &mut self.state.config;
                        if ui
                            .add(toggle_switch(&mut config.elytras_pak_fix_recommendations))
                            .on_hover_text("Automatically recommends compatible PAK fixes from Elytras for mods in your active profile. Fixes are only downloaded and added with your approval.")
                            .changed()
                        {
                            if let Err(error) = config.save() {
                                config.elytras_pak_fix_recommendations = !config.elytras_pak_fix_recommendations;
                                self.status_state.last_action = Some(LastAction::failure(format!("Could not save PAK fix recommendation setting: {error}")));
                            }
                            ui.ctx().request_repaint();
                        }
                        ui.end_row();

                    });

                    ui.with_layout(egui::Layout::right_to_left(Align::TOP), |ui| {

                        if let Some(error) = &window.drg_pak_path_err {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                    });

                });
            if try_save && !moving {
                let folder_text = window.local_mod_folder.trim();
                let folder_result: std::io::Result<Option<PathBuf>> = if folder_text.is_empty() {
                    Ok(None)
                } else {
                    std::fs::canonicalize(folder_text).and_then(|path| {
                        if path.is_dir() {
                            Ok(Some(path))
                        } else {
                            Err(std::io::Error::other("Local mods path is not a folder"))
                        }
                    })
                };
                if let Err(error) = &folder_result {
                    window.local_mod_folder_err = Some(error.to_string());
                } else {
                    if let Err(e) = is_drg_pak(&window.drg_pak_path) {
                        window.drg_pak_path_err = Some(e.to_string());
                    } else {
                        self.state.config.drg_pak_path =
                            Some(PathBuf::from(window.drg_pak_path.clone()));
                        self.state.config.local_mod_folder = folder_result.ok().flatten();
                        rescan_folder = true;
                        self.state.config.save().unwrap();
                        self.status_state.last_action =
                            Some(LastAction::success("DRG and local mod paths saved".into()));
                    }
                }
            }
            if !open && !moving {
                self.settings_window = None;
            }
        }
        // Folder selection is independent of the DRG pak Save button.
        // Save immediately for valid paths (or clearing the field), and on Browse.
        if !moving && let Some((folder, committed)) = auto_save_local_folder {
            if folder.trim().is_empty() || PathBuf::from(folder.trim()).is_dir() {
                match folder_import::save_folder_setting(&mut self.state, &folder) {
                    Ok(changed) => {
                        if changed {
                            folder_import::reset_schedule(self);
                            self.status_state.last_action =
                                Some(LastAction::success("Local mods folder updated".into()));
                        }
                    }
                    Err(error) => {
                        if let Some(window) = &mut self.settings_window {
                            window.local_mod_folder_err = Some(error.clone());
                        }
                        self.status_state.last_action = Some(LastAction::failure(error));
                    }
                }
            } else if committed && let Some(window) = &mut self.settings_window {
                window.local_mod_folder_err = Some(format!("Not a folder: {}", folder.trim()));
            }
        }
        if rescan_folder {
            folder_import::reset_schedule(self);
        }
        if consolidate
            && self
                .settings_window
                .as_ref()
                .is_some_and(|window| window.local_mod_folder_err.is_none())
        {
            super::consolidation::start(self, ctx);
        }
    }
}

fn logs_diagnostics_id() -> egui::Id {
    egui::Id::new("mintfixed_logs_diagnostics_open")
}

pub(in crate::gui) fn request_logs_diagnostics(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(logs_diagnostics_id(), true));
    ctx.request_repaint();
}

impl App {
    pub(in crate::gui) fn show_logs_diagnostics(&self, ctx: &egui::Context) {
        let mut open = ctx.data(|data| {
            data.get_temp::<bool>(logs_diagnostics_id())
                .unwrap_or(false)
        });
        if !open {
            return;
        }
        egui::Window::new("Logs & diagnostics")
            .id(egui::Id::new("mintfixed_logs_diagnostics_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height((ctx.screen_rect().height() - 100.0).max(60.0))
                    .show(ui, |ui| logs_diagnostics_grid(ui, &self.state));
            });
        ctx.data_mut(|data| data.insert_temp(logs_diagnostics_id(), open));
    }
}

fn logs_diagnostics_grid(ui: &mut egui::Ui, state: &State) {
    let config_dir = &state.dirs.config_dir;
    let cache_dir = &state.dirs.cache_dir;
    let data_dir = &state.dirs.data_dir;
    let installation = state
        .config
        .drg_pak_path
        .as_deref()
        .and_then(|pak| mint_lib::DRGInstallation::from_pak_path(pak).ok());
    egui::Grid::new("settings_log_shortcuts_grid")
        .num_columns(2)
        .show(ui, |ui| {
            path_menu_entry(ui, "mint.log", &data_dir.join("mint.log"), false);
            if let Some(installation) = &installation {
                let bin = installation.binaries_directory();
                let logs = installation.root.join("Saved").join("Logs");
                let reporter = bin.join("mintfixed-bpcrash");
                path_menu_entry(ui, "FSD.log", &logs.join("FSD.log"), false);
                path_menu_entry(ui, "mint_hook.log", &bin.join("mint_hook.log"), false);
                path_menu_entry(ui, "bitfix.txt", &bin.join("bitfix.txt"), false);
                path_menu_entry(
                    ui,
                    "bpcrash-loader.log",
                    &reporter.join("bpcrash-loader.log"),
                    false,
                );
                path_menu_entry(
                    ui,
                    "bpcrash_status.txt",
                    &reporter.join("bpcrash_status.txt"),
                    false,
                );
                let latest = diagnostics_latest_reports(ui.ctx(), &reporter);
                let unavailable = match &latest {
                    None => "Looking for reports…",
                    Some(Err(error)) => error.as_str(),
                    Some(Ok(_)) => "No matching report found",
                };
                let reports = latest.as_ref().and_then(|result| result.as_ref().ok());
                report_menu_entry(
                    ui,
                    "bpcrash_*.txt (crash log)",
                    reports.and_then(|reports| reports.crash.as_deref()),
                    unavailable,
                );
                report_menu_entry(
                    ui,
                    "bpcrash_*.txt (self-test)",
                    reports.and_then(|reports| reports.self_test.as_deref()),
                    unavailable,
                );
                path_menu_entry(
                    ui,
                    "crash_context.json",
                    &reporter.join("crash_context.json"),
                    false,
                );
                path_menu_entry(
                    ui,
                    "package_ownership.json",
                    &reporter.join("package_ownership.json"),
                    false,
                );
            }
            path_menu_entry(
                ui,
                "mintfixed-mod_data.json",
                &crate::state::compatibility::native_mod_data_path(config_dir),
                false,
            );
            path_menu_entry(
                ui,
                "mintfixed-cache.json",
                &crate::providers::native_cache_path(cache_dir),
                false,
            );
            path_menu_entry(
                ui,
                "cache.json (shared)",
                &cache_dir.join("cache.json"),
                false,
            );
            path_menu_entry(
                ui,
                "deprecated_mods.json",
                &cache_dir.join("deprecated_mods.json"),
                false,
            );
            // settings_lint_exports_v8: most recent completed lint run across profiles.
            if let Some(report) = latest_lint_report(&data_dir.join("lint-reports")) {
                path_menu_entry(ui, "lint_*.txt", &report, false);
            } else {
                ui.add_enabled(false, crate::gui::mint_text_button("lint_*.txt"))
                    .on_disabled_hover_text("No saved lint reports yet");
                ui.end_row();
            }
            if installation.is_none() {
                ui.label("Configure a DRG pak to show game files");
                ui.end_row();
            }
        });
}

type LatestDiagnosticsResult = Result<crash_history::LatestReports, String>;

#[derive(Clone)]
struct DiagnosticsReportLookup {
    directory: PathBuf,
    started: Instant,
    result: std::sync::Arc<std::sync::OnceLock<LatestDiagnosticsResult>>,
    previous: Option<LatestDiagnosticsResult>,
}

// Both diagnostics entry points share this cache. Never scan report headers on
// the GUI thread or start another worker while the current lookup is pending.
fn diagnostics_latest_reports(
    ctx: &egui::Context,
    directory: &std::path::Path,
) -> Option<LatestDiagnosticsResult> {
    const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
    let id = egui::Id::new("mintfixed_diagnostics_latest_reports");
    let cached = ctx
        .data(|data| data.get_temp::<DiagnosticsReportLookup>(id))
        .filter(|lookup| lookup.directory.as_path() == directory);
    let refresh = cached.as_ref().is_none_or(|lookup| {
        lookup.result.get().is_some() && lookup.started.elapsed() >= REFRESH_INTERVAL
    });
    let lookup = if refresh {
        let previous = cached.and_then(|lookup| lookup.result.get().cloned());
        let lookup = DiagnosticsReportLookup {
            directory: directory.to_owned(),
            started: Instant::now(),
            result: Default::default(),
            previous,
        };
        ctx.data_mut(|data| data.insert_temp(id, lookup.clone()));
        let worker_result = lookup.result.clone();
        let worker_directory = lookup.directory.clone();
        let repaint = ctx.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("mintfixed-diagnostics-reports".to_owned())
            .spawn(move || {
                let result = crash_history::latest_reports(&worker_directory)
                    .map_err(|error| format!("Could not read crash reports: {error}"));
                let _ = worker_result.set(result);
                repaint.request_repaint();
            })
        {
            let _ = lookup
                .result
                .set(Err(format!("Could not start report lookup: {error}")));
        }
        lookup
    } else {
        cached.expect("refresh is required when no lookup is cached")
    };
    ctx.request_repaint_after(REFRESH_INTERVAL);
    lookup.result.get().cloned().or(lookup.previous)
}

fn report_menu_entry(
    ui: &mut egui::Ui,
    label: &str,
    path: Option<&std::path::Path>,
    unavailable: &str,
) {
    if let Some(path) = path {
        path_menu_entry(ui, label, path, false);
    } else {
        ui.add_enabled(false, egui::Button::new(label))
            .on_disabled_hover_text(unavailable);
        ui.add_enabled(false, crate::gui::mint_text_button("Copy path"))
            .on_disabled_hover_text(unavailable);
        ui.end_row();
    }
}

// Open only existing log files. Paths can be copied even for absent files.
fn path_menu_entry(ui: &mut egui::Ui, label: &str, path: &std::path::Path, directory: bool) {
    let available = if directory {
        path.is_dir()
    } else {
        path.is_file()
    };
    let path_text = path.display().to_string();
    let response = ui
        .add_enabled(available, egui::Button::new(label))
        .on_hover_text(path_text.as_str())
        .on_disabled_hover_text(format!("Not available: {path_text}"));

    if response.clicked()
        && let Err(error) = opener::open(path)
    {
        tracing::warn!("Could not open {}: {error}", path.display());
        LastAction::queue_failure(ui.ctx(), format!("Could not open {label}: {error}"));
    }

    if ui
        .add(crate::gui::mint_text_button("Copy path"))
        .on_hover_text(path_text.as_str())
        .clicked()
    {
        ui.ctx().copy_text(path_text);
        LastAction::queue_success(ui.ctx(), format!("Copied {label} path to clipboard"));
    }
    ui.end_row();
}

// Find the most recently *created* lint report, regardless of profile name.
// Filenames are lint_<profile>_<unix_milliseconds>_<counter>.txt.
fn latest_lint_report(directory: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::read_dir(directory)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let path = entry.path();
            let filename = path.file_name()?.to_str()?;
            let trimmed = filename.strip_prefix("lint_")?.strip_suffix(".txt")?;
            let (prefix, index) = trimmed.rsplit_once('_')?;
            let (_, timestamp) = prefix.rsplit_once('_')?;
            Some((
                (
                    timestamp.parse::<u128>().ok()?,
                    index.parse::<usize>().ok()?,
                ),
                path,
            ))
        })
        .max_by_key(|(sort_key, _)| *sort_key)
        .map(|(_, path)| path)
}
