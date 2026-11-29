//! Application data location and recovery dialogs.

// Keep dismissal policy independent of rendering and of the global relocation journal.
enum AppdataPopupDismissal {
    Change {
        pending_move: bool,
        restart_requested: bool,
        recovering: bool,
    },
    Reset,
}

fn dismiss_appdata_popup(
    dismissal: AppdataPopupDismissal,
    change_popup_open: &mut bool,
    reset_popup_open: &mut bool,
    error: &mut Option<String>,
    cancel: impl FnOnce() -> std::io::Result<()>,
) {
    match dismissal {
        AppdataPopupDismissal::Change {
            pending_move,
            restart_requested,
            recovering,
        } => {
            *change_popup_open = false;
            if pending_move && !restart_requested && !*reset_popup_open && !recovering {
                match cancel() {
                    Ok(()) => *error = None,
                    Err(err) => {
                        *error = Some(err.to_string());
                        *change_popup_open = true;
                    }
                }
            }
        }
        AppdataPopupDismissal::Reset => {
            *reset_popup_open = false;
            *change_popup_open = true;
        }
    }
}

#[cfg(test)]
#[path = "appdata_modal_tests.rs"]
mod appdata_modal_tests;

// TextEdit uses the noninteractive frame style when interactive(false) is set.
// Locally use the normal idle input frame instead, retaining its native padding,
// text clipping and size without allowing focus, selection or modification.
fn appdata_readonly_path(ui: &mut egui::Ui, path: &str, width: f32) {
    ui.scope(|ui| {
        let idle = ui.visuals().widgets.inactive;
        ui.visuals_mut().widgets.noninteractive = idle;
        let mut display = path.to_owned();
        ui.add(
            egui::TextEdit::singleline(&mut display)
                .desired_width(width)
                .interactive(false),
        )
        .on_hover_text(path);
    });
}

// Application data location controls use the same path-field layout as the
// DRG pak and local mods folder settings. Folder selection and reset confirmation
// are deliberately handled in separate windows.
pub(super) fn appdata_location_settings(
    ui: &mut egui::Ui,
    dirs: &crate::Dirs,
    restart_available: bool,
    updated_executable: Option<&std::path::Path>,
) {
    use crate::appdata_location::{self, Destination};

    if !appdata_location::enabled() {
        ui.label("Controlled by --appdata");
        return;
    }

    let location = match appdata_location::load() {
        Ok(location) => location,
        Err(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            return;
        }
    };

    let error_id = ui.make_persistent_id("appdata_location_settings_error");
    let change_popup_id = ui.make_persistent_id("appdata_location_change_popup");
    let reset_popup_id = ui.make_persistent_id("appdata_location_reset_popup");
    let mut error = ui.data_mut(|data| data.get_temp::<String>(error_id));
    let mut change_popup_open =
        ui.data_mut(|data| data.get_temp::<bool>(change_popup_id).unwrap_or(false));
    let mut reset_popup_open =
        ui.data_mut(|data| data.get_temp::<bool>(reset_popup_id).unwrap_or(false));

    let can_change = !location.recovering() && location.pending_destination().is_none();
    let current_path = location
        .custom_root()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "System default directories".to_owned());

    // Match the other path inputs without allowing edits or keyboard focus.
    ui.horizontal(|ui| {
        appdata_readonly_path(ui, &current_path, 200.0);

        let change = ui.add(crate::gui::mint_text_button("Change"));
        let change = if location.pending_destination().is_some() {
            change.on_hover_text("A move is pending. Open to restart or cancel the move.")
        } else {
            change
        };
        if change.clicked() && !reset_popup_open {
            change_popup_open = true;
        }
    });

    if !ui.is_enabled() {
        return;
    }
    // The modal backdrop blocks input to Settings and the rest of the application.
    if change_popup_open && !reset_popup_open {
        let mut close_change_popup = false;
        let mut restart_requested = false;
        let mut pending_move = location.pending_destination().is_some();
        let modal = egui::Modal::new(change_popup_id).show(ui.ctx(), |ui| {
                ui.set_width(420.0_f32.min(ui.ctx().screen_rect().width() - 40.0).max(1.0));
                ui.horizontal(|ui| {
                    ui.heading("Change application data location");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("×").on_hover_text("Close").clicked() {
                            close_change_popup = true;
                        }
                    });
                });
                ui.separator();
                ui.label("Current location:");
                ui.horizontal(|ui| {
                    appdata_readonly_path(ui, &current_path, 240.0);
                    if location.custom_root().is_some()
                        && ui.add(crate::gui::mint_text_button("Copy path")).clicked()
                    {
                        ui.ctx().copy_text(current_path.clone());
                        crate::gui::LastAction::queue_success(ui.ctx(), "Application data path copied to clipboard".into());
                    }
                });
                ui.separator();
                if location.cleanup_pending() {
                    ui.label("The move completed, but some old files could not be removed.");
                    ui.label("Retry cleanup on restart, or keep the remaining files and finish the move.");
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(restart_available, crate::gui::mint_text_button("Retry cleanup"))
                            .on_hover_text("Restart mintfixed and retry removing the verified old files.")
                            .on_disabled_hover_text("Wait for active operations to finish.")
                            .clicked()
                        {
                            let executable = match updated_executable {
                                Some(path) => Ok(path.to_path_buf()),
                                None => std::env::current_exe(),
                            };
                            match executable.and_then(appdata_location::request_restart) {
                                Ok(()) => {
                                    restart_requested = true;
                                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                                }
                                Err(err) => error = Some(err.to_string()),
                            }
                        }
                        if !restart_requested
                            && ui.add(crate::gui::mint_text_button("Keep remaining old files"))
                                .on_hover_text("Stop retrying cleanup. Remaining files will not be deleted, and the location can be changed again.")
                                .clicked()
                        {
                            error = appdata_location::keep_old_files(dirs).err().map(|err| err.to_string());
                            ui.ctx().request_repaint();
                        }
                    });
                } else if let Some(pending) = location.pending_destination() {
                    let destination = match pending {
                        Destination::Default => "System default directories".to_owned(),
                        Destination::Custom(path) => path.display().to_string(),
                    };

                    ui.label("Pending destination:");
                    ui.horizontal(|ui| {
                        appdata_readonly_path(ui, &destination, 240.0);
                        if matches!(pending, Destination::Custom(_))
                            && ui.add(crate::gui::mint_text_button("Copy path")).clicked()
                        {
                            ui.ctx().copy_text(destination.clone());
                            crate::gui::LastAction::queue_success(ui.ctx(), "Application data path copied to clipboard".into());
                        }
                    });
                    let mut delete_old = location.delete_old_empty_folders();
                    if ui.add_enabled(!location.recovering(), egui::Checkbox::new(&mut delete_old, "Delete old folders if empty"))
                        .on_hover_text("After a successful move, remove the old empty application data folders. Unrelated files and the relocation journal are kept.")
                        .changed()
                    {
                        error = appdata_location::set_delete_old_empty_folders(delete_old).err().map(|err| err.to_string());
                        ui.ctx().request_repaint();
                    }
                    ui.label("Restart mintfixed to move settings, cache and data.");
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                restart_available,
                                crate::gui::mint_text_button("Restart now"),
                            )
                            .on_disabled_hover_text(
                                "Wait for installation, cache updates, linting or other active operations to finish.",
                            )
                            .clicked()
                        {
                            let executable = match updated_executable {
                                Some(path) => Ok(path.to_path_buf()),
                                None => std::env::current_exe(),
                            };
                            match executable.and_then(appdata_location::request_restart) {
                                Ok(()) => {
                                    restart_requested = true;
                                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                                }
                                Err(err) => error = Some(err.to_string()),
                            }
                        }

                        if ui
                            .add_enabled(
                                !location.recovering(),
                                crate::gui::mint_text_button("Cancel move"),
                            )
                            .clicked()
                        {
                            close_change_popup = true;
                        }
                    });
                } else {
                    ui.label("Choose the parent folder for mintfixed application data.");
                    ui.label("A folder named \"mint\" will be created inside it.");
                    ui.label("Settings, profiles, cache and data will move there after restart.");
                    ui.separator();
                    ui.horizontal(|ui| {
                        let mut move_scheduled = false;
                        if ui
                            .add_enabled(
                                can_change,
                                crate::gui::mint_text_button("Choose parent folder..."),
                            )
                            .clicked()
                            && let Some(folder) = rfd::FileDialog::new()
                                .set_title("Choose a parent folder for mintfixed")
                                .pick_folder()
                        {
                            match appdata_location::schedule(dirs, Destination::Custom(folder)) {
                                Ok(()) => {
                                    error = None;
                                    crate::gui::LastAction::queue(ui.ctx(), crate::gui::LastActionStatus::Info("Application data move scheduled — restart required".into()));
                                    move_scheduled = true;
                                    pending_move = true;
                                    ui.ctx().request_repaint();
                                }
                                Err(err) => error = Some(err.to_string()),
                            }
                        }
                        if ui
                            .add_enabled(
                                can_change && !move_scheduled && location.custom_root().is_some(),
                                crate::gui::mint_text_button("Reset to default"),
                            )
                            .clicked()
                        {
                            reset_popup_open = true;
                            close_change_popup = true;
                        }
                    });
                }
                if let Some(message) = error.as_ref().or(location.last_error.as_ref()) {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                }
                ui.separator();
                if ui.add(crate::gui::mint_text_button("Close")).clicked() {
                    close_change_popup = true;
                }
            });

        // X, Close, Cancel move, Escape and backdrop clicks use the same path.
        if close_change_popup || modal.should_close() {
            dismiss_appdata_popup(
                AppdataPopupDismissal::Change {
                    pending_move,
                    restart_requested,
                    recovering: location.recovering(),
                },
                &mut change_popup_open,
                &mut reset_popup_open,
                &mut error,
                || {
                    let result = appdata_location::cancel();
                    match &result {
                        Ok(()) => crate::gui::LastAction::queue(
                            ui.ctx(),
                            crate::gui::LastActionStatus::Info(
                                "Application data move cancelled".into(),
                            ),
                        ),
                        Err(error) => crate::gui::LastAction::queue_failure(
                            ui.ctx(),
                            format!("Could not cancel application data move: {error}"),
                        ),
                    }
                    result
                },
            );
            ui.ctx().request_repaint();
        }
    } else if reset_popup_open {
        // Render only one modal per frame. Dismissing reset returns to the
        // location dialog without scheduling a move.
        let mut close_reset_popup = false;
        let modal = egui::Modal::new(reset_popup_id).show(ui.ctx(), |ui| {
            ui.set_width(
                420.0_f32
                    .min(ui.ctx().screen_rect().width() - 40.0)
                    .max(1.0),
            );
            ui.horizontal(|ui| {
                ui.heading("Reset application data location?");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("×").on_hover_text("Close").clicked() {
                        close_reset_popup = true;
                    }
                });
            });
            ui.separator();
            ui.label("Move mintfixed back to its system default directories?");
            ui.label("Your settings, profiles, cache and data will be moved back on restart.");
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        can_change && location.custom_root().is_some(),
                        crate::gui::mint_text_button("Reset to default"),
                    )
                    .clicked()
                {
                    match appdata_location::schedule(dirs, Destination::Default) {
                        Ok(()) => {
                            error = None;
                            crate::gui::LastAction::queue(ui.ctx(), crate::gui::LastActionStatus::Info("Default application data location scheduled — restart required".into()));
                            close_reset_popup = true;
                        }
                        Err(err) => error = Some(err.to_string()),
                    }
                }

                if ui.add(crate::gui::mint_text_button("Cancel")).clicked() {
                    close_reset_popup = true;
                }
            });
            if let Some(message) = error.as_ref().or(location.last_error.as_ref()) {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
        });

        if close_reset_popup || modal.should_close() {
            dismiss_appdata_popup(
                AppdataPopupDismissal::Reset,
                &mut change_popup_open,
                &mut reset_popup_open,
                &mut error,
                appdata_location::cancel,
            );
            ui.ctx().request_repaint();
        }
    }

    ui.data_mut(|data| {
        if let Some(error) = error {
            data.insert_temp(error_id, error);
        } else {
            data.remove::<String>(error_id);
        }
        data.insert_temp(change_popup_id, change_popup_open);
        data.insert_temp(reset_popup_id, reset_popup_open);
    });
}
