//! Global bitfix Lua management UI, independent of ordinary mod profiles.
use crate::gui::*;

pub(in crate::gui) const REDIRECT_HINT: &str = "Bitfix Lua scripts cannot be added here. Open the Bitfix menu using the button in the bottom-left corner.";

#[derive(Default)]
pub(in crate::gui) struct BitfixMenu {
    pub(in crate::gui) open: bool,
    pub(in crate::gui) input: String,
    /// Tracks the target through the final native drop frame.
    drop_hovered: bool,
    discovery_done: bool,
    // Keep a snapshot so the confirmation cannot delete a DLL silently changed in the meantime.
    pub(in crate::gui) pending_conflict: Option<(PathBuf, Vec<u8>)>,
}

pub(in crate::gui) fn is_lua_spec(spec: &ModSpecification) -> bool {
    crate::bitfix::is_patch_spec(spec)
}

/// Display the original script filename, regardless of source storage or URL.
fn script_display_name(source: &str) -> &str {
    let path = if source.contains("://") {
        source.split(['?', '#']).next().unwrap_or(source)
    } else {
        source
    };
    path.rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(source)
}

/// Strip Windows verbatim prefixes for display only; never change the stored path.
fn script_display_path(source: &str) -> String {
    if let Some(path) = source.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{path}")
    } else if let Some(path) = source.strip_prefix(r"\\?\")
        && path.as_bytes().get(1) == Some(&b':')
    {
        path.to_owned()
    } else {
        source.to_owned()
    }
}

pub(in crate::gui) fn toolbar_button(ui: &mut Ui) -> bool {
    let icon = egui::Image::new(egui::include_image!("../../../assets/icons/bitfix.svg"))
        .fit_to_exact_size(egui::vec2(14.0, 14.0))
        .tint(ui.visuals().text_color());
    ui.add(egui::Button::image(icon))
        .on_hover_text("Manage Bitfix Lua scripts")
        .clicked()
}

fn conflict_for_active(state: &State) -> Result<Option<PathBuf>, String> {
    if !state.config.bitfix_enabled {
        return Ok(None);
    }
    let profile = &state.mod_data.active_profile;
    if !state
        .mod_data
        .ordered_install_entries(profile)
        .iter()
        .any(|entry| is_lua_spec(&entry.spec))
    {
        return Ok(None);
    }
    let pak = state
        .config
        .drg_pak_path
        .as_ref()
        .ok_or("DRG installation is not configured")?;
    let installation = mint_lib::DRGInstallation::from_pak_path(pak)
        .map_err(|e| format!("Failed to locate DRG for Bitfix: {e}"))?;
    crate::bitfix::conflicting_proxy(&installation)
        .map_err(|e| format!("Unable to inspect existing d3d9.dll: {e}"))
}

/// Validate an entire OS drop before importing any scripts.
/// Mixed file types and non-local drops must not result in partial additions.
fn dropped_lua_paths(files: &[egui::DroppedFile]) -> Result<Vec<PathBuf>, &'static str> {
    files
        .iter()
        .map(|file| {
            let path = file.path.as_ref().ok_or(
                "Only local .lua files can be dropped here. Paste a URL into the field instead.",
            )?;
            if !path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
            {
                return Err(
                    "Only .lua files are accepted in the Bitfix window. No files were added.",
                );
            }
            Ok(path.clone())
        })
        .collect()
}

impl App {
    pub(in crate::gui) fn preflight_bitfix_proxy(&mut self) -> bool {
        match conflict_for_active(&self.state) {
            Ok(None) => true,
            Ok(Some(path)) => match std::fs::read(&path) {
                Ok(bytes) => {
                    self.bitfix_menu.pending_conflict = Some((path, bytes));
                    self.status_state.last_action = Some(LastAction::failure(
                        "Conflicting d3d9.dll detected. Confirm or cancel in the warning window."
                            .into(),
                    ));
                    false
                }
                Err(error) => {
                    self.status_state.last_action = Some(LastAction::failure(format!(
                        "Could not inspect d3d9.dll: {error}"
                    )));
                    false
                }
            },
            Err(message) => {
                self.status_state.last_action = Some(LastAction::failure(message));
                false
            }
        }
    }

    pub(in crate::gui) fn start_integrate_job(
        &mut self,
        ctx: &egui::Context,
        mods: Vec<crate::state::InstallEntry>,
        fsd_pak: PathBuf,
    ) {
        self.install_state
            .installation_tracker
            .invalidate(&self.state);
        let gate = std::sync::Arc::new(crate::state::installation_state::InstallGate::default());
        self.install_state.install_gate = gate.clone();
        self.install_state.integrate_rid = Some(message::Integrate::send(
            &mut self.request_counter,
            self.state.store.clone(),
            mods,
            fsd_pak,
            self.state.config.deref().into(),
            self.tx.clone(),
            ctx.clone(),
            gate,
        ));
    }

    pub(in crate::gui) fn start_install_for_active(&mut self, ctx: &egui::Context) {
        if self.install_state.integrate_rid.is_some() || self.install_state.update_rid.is_some() {
            return;
        }
        if !self.preflight_unavailable_mods(false) || !self.preflight_bitfix_proxy() {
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
        let Some(fsd_pak) = self.state.config.drg_pak_path.clone() else {
            self.status_state.last_action =
                Some(LastAction::failure("DRG install not configured".into()));
            return;
        };
        self.status_state.last_action = None;
        self.install_state.cache_install_rid = None;
        self.install_state.install_phase = message::InstallPhase::Resolving;
        self.start_integrate_job(ctx, mods, fsd_pak);
        self.status_state.problematic_mod_id = None;
    }

    pub(in crate::gui) fn show_bitfix_menu(&mut self, ctx: &egui::Context) {
        if !self.bitfix_menu.open {
            self.bitfix_menu.discovery_done = false;
            return;
        }
        let mut open = self.bitfix_menu.open;
        if !self.state.config.bitfix_enabled {
            self.bitfix_menu.drop_hovered = false;
            egui::Window::new("Manage Bitfix scripts")
                .open(&mut open)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label("Enable Bitfix in Settings to use this feature.");
                });
            self.bitfix_menu.open = open;
            if !open {
                self.bitfix_menu.discovery_done = false;
            }
            return;
        }
        if !self.bitfix_menu.discovery_done {
            self.bitfix_menu.discovery_done = true;
            if self.install_state.integrate_rid.is_some()
                || self.install_state.update_rid.is_some()
                || self.resolve_state.resolve_mod_rid.is_some()
            {
                self.status_state.last_action = Some(LastAction::failure(
                    "Reopen Bitfix after the current operation to discover existing scripts."
                        .into(),
                ));
            } else {
                match crate::bitfix::import_existing(&mut self.state) {
                    Ok(result) if !result.conflicts.is_empty() => {
                        self.status_state.last_action = Some(LastAction::warning(format!(
                            "Imported {} Bitfix script(s). Conflicting script names: {}",
                            result.added,
                            result.conflicts.join(", "),
                        )));
                    }
                    Ok(result) if result.added > 0 => {
                        self.status_state.last_action = Some(LastAction::success(format!(
                            "Discovered and imported {} Bitfix script(s)",
                            result.added
                        )));
                    }
                    Ok(_) => (),
                    Err(error) => {
                        self.status_state.last_action = Some(LastAction::failure(format!(
                            "Unable to discover existing Bitfix scripts: {error}"
                        )));
                    }
                }
            }
        }
        let mut add = false;
        let mut install = false;
        let mut changed = false;
        let mut removed_scripts = Vec::new();
        let before = self.state.mod_data.deref().deref().clone();
        let window_response = egui::Window::new("Manage Bitfix scripts")
            // Use a new ID so the old, oversized persisted geometry is not reused.
            .id(egui::Id::new("mintfixed_bitfix_scripts_compact"))
            .open(&mut open)
            .default_width(380.0)
            .min_width(340.0)
            .resizable(true)
            .show(ctx, |ui| {
                if self.install_state.integrate_rid.is_some() || self.install_state.update_rid.is_some()
                    || self.resolve_state.resolve_mod_rid.is_some() { ui.disable(); }
                ui.label("Bitfix Lua scripts are shared across all profiles.");
                ui.label("Paste local .lua paths or .lua URLs (one per line):");
                if ui.input(|i| !i.raw.hovered_files.is_empty())
                    && ui.ctx().pointer_hover_pos()
                        .is_some_and(|pos| ui.max_rect().contains(pos)) {
                    ui.colored_label(ui.visuals().selection.stroke.color,
                        "Release to import .lua scripts into the global Bitfix list");
                } else {
                    ui.small("You can also drag and drop .lua files anywhere in this window.");
                }
                ui.add(egui::TextEdit::multiline(&mut self.bitfix_menu.input)
                    .desired_rows(1)
                    .desired_width(f32::INFINITY));
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(
                        self.resolve_state.resolve_mod_rid.is_none() && !self.bitfix_menu.input.trim().is_empty(),
                        Button::new("Add scripts")
                    ).clicked() { add = true; }
                    if ui.button("Browse .lua files").clicked()
                        && let Some(files) = rfd::FileDialog::new()
                            .add_filter("Bitfix Lua scripts", &["lua"]).pick_files() {
                            self.bitfix_menu.input = files.iter()
                                .map(|f| f.to_string_lossy().into_owned())
                                .collect::<Vec<_>>().join("\n");
                            add = true;
                        }
                    if ui.add_enabled(
                        self.resolve_state.resolve_mod_rid.is_none() && self.install_state.integrate_rid.is_none()
                            && self.install_state.update_rid.is_none()
                            && self.state.config.drg_pak_path.is_some(),
                        Button::new("Install mods and Bitfix")
                    ).on_hover_text("Install the active mod profile with globally enabled Bitfix scripts")
                    .clicked() { install = true; }
                });
                ui.separator();
                ui.label(RichText::new("Global Bitfix scripts").strong());
                let mut removed = Vec::new();
                for (index, mc) in self.state.mod_data.bitfix_scripts.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.add(toggle_switch(&mut mc.enabled))
                            .on_hover_text("Enable or disable this Bitfix script")
                            .changed()
                        {
                            changed = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Remove").clicked() { removed.push(index); }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.add(egui::Label::new(script_display_name(&mc.spec.url)).truncate())
                                    .on_hover_text(script_display_path(&mc.spec.url));
                            });
                        });
                    });
                }
                for index in removed.into_iter().rev() {
                    let script = self.state.mod_data.bitfix_scripts.remove(index);
                    removed_scripts.push(script_display_name(&script.spec.url).to_string());
                    changed = true;
                }
                if self.state.mod_data.bitfix_scripts.is_empty() {
                    ui.label("No Bitfix scripts added yet.");
                }
                ui.separator();
                ui.add(egui::Label::new(RichText::new(
                    "Changes apply to every profile. Click Install mods and Bitfix to update DRG. Close DRG first."
                ).small()).wrap());
            });
        self.bitfix_menu.open = open;
        if !open {
            self.bitfix_menu.discovery_done = false;
        }
        if changed {
            match self.state.mod_data.save() {
                Ok(()) if !removed_scripts.is_empty() => {
                    self.status_state.last_action = Some(LastAction::success(format!(
                        "Removed Bitfix script(s): {} — applies on next installation",
                        removed_scripts.join(", ")
                    )));
                }
                Ok(()) => {}
                Err(error) => {
                    *self.state.mod_data.deref_mut().deref_mut() = before;
                    self.status_state.last_action = Some(LastAction::failure(format!(
                        "Unable to save Bitfix script changes: {error}"
                    )));
                }
            }
        }
        if add {
            let specs: Vec<_> = self
                .bitfix_menu
                .input
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| ModSpecification::new(line.to_owned()))
                .collect();
            message::ResolveMods::send_bitfix(self, ctx, specs);
        }
        if install {
            self.start_install_for_active(ctx);
        }
        // The main mod list processes native drops later in the same frame.
        // Consume a drop over this window first, so it cannot also be imported
        // as a normal profile mod or dropped into a group.
        if let Some(window) = window_response {
            let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
            let pointer_in_window = ctx
                .pointer_hover_pos()
                .map(|pos| window.response.rect.contains(pos));
            if hovering_files && let Some(over) = pointer_in_window {
                self.bitfix_menu.drop_hovered = over;
            }
            // Windows native file drops may not report pointer_hover_pos().
            // While this menu is open, claim drops before the normal importer.
            let dropped_here = ctx.input(|i| !i.raw.dropped_files.is_empty());
            if dropped_here {
                let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
                self.bitfix_menu.drop_hovered = false;
                if self.resolve_state.resolve_mod_rid.is_some()
                    || self.install_state.integrate_rid.is_some()
                    || self.install_state.update_rid.is_some()
                {
                    self.status_state.last_action = Some(LastAction::failure(
                        "Wait for the current operation before dropping Bitfix scripts.".into(),
                    ));
                } else {
                    match dropped_lua_paths(&dropped) {
                        Ok(paths) if !paths.is_empty() => {
                            // Match Browse .lua files: use the existing global
                            // Bitfix resolver, including its duplicate handling.
                            self.bitfix_menu.input = paths
                                .iter()
                                .map(|path| path.to_string_lossy().into_owned())
                                .collect::<Vec<_>>()
                                .join("\n");
                            let specs = paths
                                .into_iter()
                                .map(|path| {
                                    ModSpecification::new(path.to_string_lossy().into_owned())
                                })
                                .collect();
                            message::ResolveMods::send_bitfix(self, ctx, specs);
                        }
                        Ok(_) => {}
                        Err(error) => {
                            self.status_state.last_action = Some(LastAction::failure(error.into()));
                        }
                    }
                }
            } else if !hovering_files {
                self.bitfix_menu.drop_hovered = false;
            }
        } else {
            self.bitfix_menu.drop_hovered = false;
        }
    }

    pub(in crate::gui) fn show_bitfix_conflict(&mut self, ctx: &egui::Context) {
        if !self.state.config.bitfix_enabled {
            self.bitfix_menu.pending_conflict = None;
            return;
        }
        let Some((path, original_bytes)) = self.bitfix_menu.pending_conflict.as_ref() else {
            return;
        };
        let mut cancel = false;
        let mut delete = false;
        egui::Window::new("Conflicting Bitfix DLL")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "A different d3d9.dll is already installed. It could belong to another mod or graphics tool.",
                );
                ui.label(path.display().to_string());
                ui.label("Deleting it may disable that tool. This cannot be undone by Mintfixed.");
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() { cancel = true; }
                    if ui.button("Delete old DLL and install").clicked() { delete = true; }
                });
            });
        if cancel {
            self.bitfix_menu.pending_conflict = None;
        } else if delete {
            let result = match std::fs::read(path) {
                Ok(now) if now == *original_bytes => std::fs::remove_file(path)
                    .map_err(|e| format!("Failed to delete conflicting d3d9.dll: {e}")),
                Ok(_) => Err("d3d9.dll changed since the warning opened. Nothing was deleted. Retry installation.".into()),
                Err(e) => Err(format!("Cannot recheck d3d9.dll: {e}")),
            };
            self.bitfix_menu.pending_conflict = None;
            match result {
                Ok(()) => self.start_install_for_active(ctx),
                Err(e) => self.status_state.last_action = Some(LastAction::failure(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitfix_display_names_keep_only_original_filename() {
        for (source, expected) in [
            (
                r"\\?\C:\mint\data\bitfix-scripts\abc\test_discovery.lua",
                "test_discovery.lua",
            ),
            (r"C:\mods\fix.lua", "fix.lua"),
            (r"\\server\share\fix.lua", "fix.lua"),
            ("/home/user/mint/data/bitfix-scripts/abc/fix.LUA", "fix.LUA"),
            ("https://example.com/fix.lua?download=1#fragment", "fix.lua"),
            ("fix.lua", "fix.lua"),
        ] {
            assert_eq!(script_display_name(source), expected);
        }
    }

    #[test]
    fn bitfix_display_paths_remove_only_windows_verbatim_prefixes() {
        for (source, expected) in [
            (r"\\?\C:\mods\fix.lua", r"C:\mods\fix.lua"),
            (r"\\?\UNC\server\share\fix.lua", r"\\server\share\fix.lua"),
            (r"C:\mods\fix.lua", r"C:\mods\fix.lua"),
            ("/home/user/fix.lua", "/home/user/fix.lua"),
            (
                "https://example.com/fix.lua?download=1",
                "https://example.com/fix.lua?download=1",
            ),
        ] {
            assert_eq!(script_display_path(source), expected);
        }
    }

    #[test]
    fn dropped_lua_files_validate_as_one_batch() {
        let lua = egui::DroppedFile {
            path: Some(PathBuf::from("C:/mods/fix.LUA")),
            ..Default::default()
        };
        let pak = egui::DroppedFile {
            path: Some(PathBuf::from("C:/mods/other.pak")),
            ..Default::default()
        };
        let unsupported = egui::DroppedFile::default();
        assert_eq!(
            dropped_lua_paths(std::slice::from_ref(&lua)).unwrap().len(),
            1
        );
        assert!(dropped_lua_paths(&[lua, pak]).is_err());
        assert!(dropped_lua_paths(&[unsupported]).is_err());
    }

    #[test]
    fn recognizes_bitfix_script_paths_and_urls() {
        for value in [
            "C:\\mods\\fix.lua",
            "/tmp/fix.LUA",
            "https://site.example/fix.lua?download=1",
        ] {
            assert!(is_lua_spec(&ModSpecification::new(value.into())));
        }
        for value in ["C:\\mods\\mod.pak", "https://site.example/fix.lua.zip"] {
            assert!(!is_lua_spec(&ModSpecification::new(value.into())));
        }
    }
}
