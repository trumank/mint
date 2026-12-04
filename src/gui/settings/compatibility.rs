//! Shared configuration diagnostics and explicit retry; routine saves mirror automatically.
use crate::gui::*;
use crate::state::compatibility::{self, SharedStatus};

type Status = Result<SharedStatus, String>;

fn window_id() -> egui::Id {
    egui::Id::new("mintfixed_shared_config_window")
}

fn status_id() -> egui::Id {
    window_id().with("status")
}

fn read_status(state: &State) -> Status {
    compatibility::sync_status(state).map_err(|error| error.to_string())
}

pub(in crate::gui) fn request(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.insert_temp(window_id(), true);
        data.remove::<Status>(status_id());
    });
    ctx.request_repaint();
}

pub(in crate::gui) fn check_startup(state: &State, ctx: &egui::Context) {
    let status = read_status(state);
    if status.as_ref().map_or(true, |status| status.changed()) {
        tracing::warn!("Shared MINT configuration could not be fully synchronized at startup");
        request(ctx);
        ctx.data_mut(|data| data.insert_temp(status_id(), status));
    }
}

pub(in crate::gui) fn show(app: &mut App, ctx: &egui::Context) {
    let mut open = ctx.data(|data| data.get_temp::<bool>(window_id()).unwrap_or(false));
    if !open {
        return;
    }
    let mut status = ctx
        .data(|data| data.get_temp::<Status>(status_id()))
        .unwrap_or_else(|| read_status(&app.state));
    let mut retry = false;
    let mut import = false;
    let mut import_backup = false;
    let busy = app.install_state.integrate_rid.is_some()
        || app.install_state.update_rid.is_some()
        || app.resolve_state.resolve_mod_rid.is_some()
        || app.lint_state.lint_rid.is_some()
        || app.pending_group_files != 0
        || app.pak_fix_downloading()
        || app.window_provider_parameters.is_some();
    egui::Window::new("Shared MINT configuration")
        .id(window_id())
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label("Mintfixed is authoritative. Both native and shared files are saved automatically. External changes are backed up before replacement and are never automatically imported.");
            ui.label(app.state.dirs.config_dir.display().to_string());
            match &status {
                Ok(s) => {
                    if s.changed() {
                        ui.colored_label(ui.visuals().warn_fg_color, "Shared copies differ from the current Mintfixed configuration.");
                    } else {
                        ui.label("Shared configuration is synchronized.");
                    }
                    ui.label(format!("config.json: {}", if !s.shared_config_exists { "missing" } else if s.config_changed { "different" } else { "synchronized" }));
                    ui.label(format!("mod_data.json: {}", if !s.shared_mod_data_exists { "missing" } else if s.mod_data_changed { "different" } else { "synchronized" }));
                    ui.label(format!("cache.json: {}", if !s.shared_cache_exists { "missing" } else if s.cache_changed { "different" } else { "synchronized" }));
                }
                Err(error) => { ui.colored_label(ui.visuals().error_fg_color, format!("Cannot inspect shared configuration: {error}")); }
            }
            if ui.button("Refresh status").clicked() {
                status = read_status(&app.state);
            }
            if ui.add_enabled(!busy, crate::gui::mint_text_button("Synchronize now")).clicked() {
                retry = true;
            }
            ui.separator();
            ui.label("Import independent profile and group copies with their metadata. Existing profiles, settings and global Bitfix scripts are unchanged.");
            if ui.add_enabled(!busy && status.as_ref().is_ok_and(|s| s.shared_mod_data_exists && s.mod_data_changed), crate::gui::mint_text_button("Import profile copies")).clicked() {
                import = true;
            }
            if ui.add_enabled(!busy, crate::gui::mint_text_button("Import profiles from backup…")).clicked() {
                import_backup = true;
            }
            if ui.button("Open backups").clicked() {
                let root = app.state.dirs.config_dir.join("mintfixed-compatibility-backups");
                if let Err(error) = std::fs::create_dir_all(&root).and_then(|_| opener::open(&root).map_err(|error| std::io::Error::other(error.to_string()))) {
                    LastAction::queue_failure(ctx, format!("Could not open configuration backups: {error}"));
                }
            }
            ui.label("Shared files and configuration backups may contain mod.io credentials. Up to 50 configuration backups are kept; the cache keeps one external snapshot. Shared files are exact native copies. Other managers may not support this format. Close other managers before using Mintfixed.");
        });
    let backup_path = if import_backup {
        rfd::FileDialog::new()
            .set_directory(
                app.state
                    .dirs
                    .config_dir
                    .join("mintfixed-compatibility-backups"),
            )
            .add_filter("Mod data JSON", &["json"])
            .pick_file()
    } else {
        None
    };
    if import || backup_path.is_some() {
        let result = if let Some(path) = backup_path {
            compatibility::import_profiles_from(&mut app.state, &path)
        } else {
            compatibility::import_profiles(&mut app.state)
        };
        match result {
            Ok(()) => {
                app.profile_issues.clear();
                app.status_state.last_action = Some(LastAction::success(
                    "Shared profiles imported as independent copies".into(),
                ));
                let specs = crate::mod_identity::all_specs(&app.state.mod_data);
                let store = app.state.store.clone();
                let repaint = ctx.clone();
                std::thread::spawn(move || {
                    store.refresh_local_files(&specs);
                    repaint.request_repaint();
                });
            }
            Err(error) => {
                app.status_state.last_action = Some(LastAction::failure(format!(
                    "Shared profile import failed: {error}"
                )));
            }
        }
        status = read_status(&app.state);
    }
    if retry {
        app.status_state.last_action = Some(match compatibility::export(&app.state) {
            Ok(()) => LastAction::success("Shared configuration synchronized".into()),
            Err(error) => LastAction::failure(format!(
                "Shared configuration synchronization incomplete: {error}"
            )),
        });
        status = read_status(&app.state);
    }
    ctx.data_mut(|data| {
        data.insert_temp(window_id(), open);
        data.insert_temp(status_id(), status);
    });
}
