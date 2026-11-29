// GUI profile rows and group rendering. Extracted without changing behavior.
use crate::gui::*;

impl App {
    pub(in crate::gui) fn ui_profile(
        &mut self,
        ui: &mut Ui,
        profile: &str,
    ) -> Option<(String, group_controls::GroupFilePosition)> {
        if egui::DragAndDrop::payload::<Drag>(ui.ctx()).is_some() {
            ui.style_mut().interaction.selectable_labels = false;
        }
        let profile_name = profile;
        let mut sorting_config = self.get_sorting_config();
        if sorting_config.is_some() && ui.button("Switch to Manual to move mods").clicked() {
            self.update_sorting_config(None, false);
            sorting_config = None;
        }

        Drag::begin_selection_frame(ui, profile_name, sorting_config.is_none());
        Drag::retain_valid_selection(ui.ctx(), profile_name, &self.state.mod_data);
        if sorting_config.is_none() && Drag::selection_mode(ui.ctx(), profile_name) {
            let mut bulk_enabled = None;
            let count = Drag::selected_ids(ui.ctx(), profile_name).len();
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("{count} selected"));
                if ui.button("Select all").on_hover_text("Select all mods in the expanded list (Ctrl+A)").clicked() {
                    Drag::select_visible(ui.ctx(), profile_name);
                }
                if ui.add_enabled(count > 0, egui::Button::new("Clear")).clicked() {
                    Drag::clear_selected(ui.ctx(), profile_name);
                }
                if ui.add_enabled(count > 0, egui::Button::new("Enable")).on_hover_text("Enable selected mods in this profile; does not enable a disabled parent group").clicked() {
                    bulk_enabled = Some(true);
                }
                if ui.add_enabled(count > 0, egui::Button::new("Disable")).on_hover_text("Disable selected mods in this profile").clicked() {
                    bulk_enabled = Some(false);
                }
            });
            ui.weak(concat!(
                "Ctrl+click: toggle individual mods. ",
                "Shift+click: select a range. Ctrl+A: select all mods in expanded groups and the profile list.",
            ));
            if let Some(enabled) = bulk_enabled {
                let ids = Drag::selected_ids(ui.ctx(), profile_name);
                let before = self.state.mod_data.deref().deref().clone();
                let mut changed = 0;
                {
                    let ModData {
                        profiles, groups, ..
                    } = self.state.mod_data.deref_mut().deref_mut();
                    if let Some(profile) = profiles.get_mut(profile_name) {
                        for item in &mut profile.mods {
                            match item {
                                ModOrGroup::Individual(mc)
                                    if ids.contains(&mc.id) && mc.enabled != enabled =>
                                {
                                    mc.enabled = enabled;
                                    changed += 1;
                                }
                                ModOrGroup::Group {
                                    group_name,
                                    member_overrides,
                                    ..
                                } => {
                                    if let Some(group) = groups.get_mut(group_name) {
                                        for mc in &mut group.mods {
                                            if ids.contains(&mc.id)
                                                && member_overrides.enabled(mc) != enabled
                                            {
                                                member_overrides.set(mc, enabled);
                                                changed += 1;
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if changed > 0 {
                    match self.state.mod_data.save() {
                        Ok(()) => {
                            self.status_state.last_action = Some(LastAction::success(format!(
                                "{} {changed} mods",
                                if enabled { "Enabled" } else { "Disabled" }
                            )));
                        }
                        Err(error) => {
                            *self.state.mod_data.deref_mut().deref_mut() = before;
                            self.status_state.last_action = Some(LastAction::failure(format!(
                                "Could not save selection changes: {error}"
                            )));
                        }
                    }
                    ui.ctx().request_repaint();
                }
            }
        }
        // Scan every member, including collapsed imported groups.
        self.show_pak_fix_recommendations(ui, profile_name);
        let revision = (
            self.state.mod_data.revision(),
            self.state.store.metadata_revision(),
        );
        if self.profile_issues.get(profile).map(|entry| entry.0) != Some(revision) {
            let issues = crate::mod_identity::ProfileIssues::collect(
                &self.state.mod_data,
                profile,
                &self.state.store,
            );
            self.profile_issues
                .insert(profile.to_owned(), (revision, issues));
        }
        let issues = &self.profile_issues[profile].1;
        for warning in &issues.versions {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        }
        if !issues.pending.is_empty() {
            ui.label(format!(
                "{} mod.io entries awaiting version metadata",
                issues.pending.len()
            ))
            .on_hover_text(issues.pending.join("\n"));
        }

        let ModData {
            profiles, groups, ..
        } = self.state.mod_data.deref_mut().deref_mut();

        struct Ctx {
            needs_save: bool,
            show_target: Option<unavailable_mods::ResolvedTarget>,
            scroll_to_match: bool,
            btn_remove: Option<(Option<String>, usize)>,
            add_deps: Option<Vec<ModSpecification>>,
            drag: Option<(Drag, Target)>,
            file_group: Option<(String, group_controls::GroupFilePosition)>,
        }
        let mut ctx = Ctx {
            needs_save: false,
            show_target: self
                .status_state
                .show_mod_target
                .clone()
                .filter(|target| target.profile == profile_name),
            scroll_to_match: self.search.scroll_to_match,
            btn_remove: None,
            add_deps: None,
            drag: None,
            file_group: None,
        };

        let mut ui_profile = |ui: &mut Ui, profile: &mut ModProfile| {
            let group_tint_snapshot: std::collections::BTreeMap<String, Option<String>> = groups
                .iter()
                .map(|(name, group)| (name.clone(), group.tint_color.clone()))
                .collect();

            let mut ui_mod = include!("mod_row.rs");
            let mut ui_item = include!("group_or_mod_row.rs");
            if sorting_config.is_some() {
                let order = sorted_mod_indices(
                    None,
                    profile.mods.iter().map(|item| match item {
                        ModOrGroup::Individual(mc) => Some(mc),
                        ModOrGroup::Group { .. } => None,
                    }),
                    sorting_config.as_ref(),
                    |spec| self.state.store.get_mod_info(spec),
                );
                let mut previous_group_row_tint: Option<&str> = None;
                let mut matching_color_run_offset: usize = 0;
                for (visual_index, store_index) in order.into_iter().enumerate() {
                    // Compare only consecutive visible rows, not unrelated groups.
                    let current_group_row_tint = match &profile.mods[store_index] {
                        ModOrGroup::Group { group_name, .. } => group_tint_snapshot
                            .get(group_name)
                            .and_then(|tint| tint.as_deref()),
                        _ => None,
                    };
                    let same_color_as_previous = mod_list_style::same_selected_color(
                        previous_group_row_tint,
                        current_group_row_tint,
                    );
                    matching_color_run_offset = if same_color_as_previous {
                        matching_color_run_offset + 1
                    } else {
                        0
                    };
                    let stripe_matching_color =
                        current_group_row_tint.is_some() && matching_color_run_offset % 2 == 1;
                    previous_group_row_tint = current_group_row_tint;

                    if matches!(&profile.mods[store_index], ModOrGroup::Individual(mc) if bitfix_menu::is_lua_spec(&mc.spec))
                    {
                        continue;
                    }
                    let frame = match &profile.mods[store_index] {
                        ModOrGroup::Group { group_name, .. } => mod_list_style::row_frame(
                            ui,
                            visual_index,
                            true,
                            group_tint_snapshot
                                .get(group_name)
                                .and_then(|tint| tint.as_deref()),
                            false,
                            stripe_matching_color,
                        ),
                        _ => mod_list_style::row_frame(ui, visual_index, false, None, false, false),
                    };
                    frame.show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui_item(&mut ctx, ui, &mut profile.mods[store_index], store_index);
                        });
                    });
                }
            } else {
                let mut previous_group_row_tint: Option<&str> = None;
                let mut matching_color_run_offset: usize = 0;
                for (index, item) in profile.mods.iter_mut().enumerate() {
                    // Compare only consecutive visible rows, not unrelated groups.
                    let current_group_row_tint = match &*item {
                        ModOrGroup::Group { group_name, .. } => group_tint_snapshot
                            .get(group_name)
                            .and_then(|tint| tint.as_deref()),
                        _ => None,
                    };
                    let same_color_as_previous = mod_list_style::same_selected_color(
                        previous_group_row_tint,
                        current_group_row_tint,
                    );
                    matching_color_run_offset = if same_color_as_previous {
                        matching_color_run_offset + 1
                    } else {
                        0
                    };
                    let stripe_matching_color =
                        current_group_row_tint.is_some() && matching_color_run_offset % 2 == 1;
                    previous_group_row_tint = current_group_row_tint;

                    if matches!(&*item, ModOrGroup::Individual(mc) if bitfix_menu::is_lua_spec(&mc.spec))
                    {
                        continue;
                    }
                    let frame = match item {
                        ModOrGroup::Group { group_name, .. } => mod_list_style::row_frame(
                            ui,
                            index,
                            true,
                            group_tint_snapshot
                                .get(group_name)
                                .and_then(|tint| tint.as_deref()),
                            false,
                            stripe_matching_color,
                        ),
                        _ => mod_list_style::row_frame(ui, index, false, None, false, false),
                    };
                    let frame = if matches!(&*item, ModOrGroup::Individual(mc)
                        if Drag::is_selected(ui.ctx(), profile_name, &mc.id))
                    {
                        mod_list_style::selected_row_frame(ui, frame)
                    } else {
                        frame
                    };
                    let drag_preview_key = match &*item {
                        ModOrGroup::Individual(mc) => mc.id.clone(),
                        ModOrGroup::Group { id, .. } => id.clone(),
                    };
                    let row =
                        Drag::paint_row(ui, profile_name, None, index, &drag_preview_key, |ui| {
                            frame.show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let (key, is_group) = match item {
                                        ModOrGroup::Individual(mc) => (mc.id.as_str(), false),
                                        ModOrGroup::Group { id, .. } => (id.as_str(), true),
                                    };
                                    Drag::handle(ui, profile_name, None, index, key, is_group);
                                    ui_item(&mut ctx, ui, item, index);
                                });
                            })
                        });
                    // The group header already handles its three drop zones.
                    // Do not paint a second, competing profile-row marker on top
                    // of its highlight. Still handle gaps between rows and group drags.
                    let mut group_row_area = row.response.rect;
                    group_row_area.min.x = ui.max_rect().left();
                    group_row_area.max.x = ui.max_rect().right();
                    let group_handles_mod_drop = matches!(item, ModOrGroup::Group { .. })
                        && egui::DragAndDrop::payload::<Drag>(ui.ctx())
                            .is_some_and(|drag| !drag.is_group)
                        && ui.rect_contains_pointer(group_row_area);
                    if !group_handles_mod_drop {
                        group_controls::row_target(ui, &row.response, &mut ctx.drag, None, index);
                    }
                }
                // Treat all visible empty space below the last row as a top-level
                // insertion target. A single label only provided one row of hit area,
                // making it difficult to drag a mod out of the last expanded group.
                if sorting_config.is_none()
                    && ctx.drag.is_none()
                    && let Some(source) = egui::DragAndDrop::payload::<Drag>(ui.ctx())
                {
                    let viewport = ui.clip_rect();
                    let top = ui.cursor().top().max(viewport.top());
                    if top < viewport.bottom() {
                        let end_area = egui::Rect::from_min_max(
                            egui::pos2(viewport.left(), top),
                            viewport.right_bottom(),
                        );
                        if ui.rect_contains_pointer(end_area) {
                            // Keep the insertion indicator at the end of the list,
                            // regardless of how far into the blank area we hover.
                            let marker = egui::Rect::from_center_size(
                                egui::pos2(end_area.center().x, top),
                                egui::vec2((end_area.width() - 16.0).max(0.0), 3.0),
                            );
                            ui.painter().rect_filled(
                                marker,
                                egui::CornerRadius::same(2),
                                ui.visuals().selection.stroke.color,
                            );
                            if ui.input(|input| input.pointer.any_released()) {
                                ctx.drag = Some((
                                    (*source).clone(),
                                    Target {
                                        group: None,
                                        slot: profile.mods.len(),
                                    },
                                ));
                            }
                        }
                    }
                }
            }
        };

        egui::ScrollArea::vertical().show(ui, |ui| {
            group_controls::auto_scroll(ui, profile_name, sorting_config.is_none());
            if let Some(profile) = profiles.get_mut(profile) {
                ui_profile(ui, profile);
            } else {
                ui.label("no such profile");
            }
        });

        let mut removal_feedback = None;
        if let Some((target, index)) = ctx.btn_remove {
            if let Some(name) = target {
                // The duplicate-entry warning uses this path too: always confirm.
                if let Some(mc) = groups.get(&name).and_then(|group| group.mods.get(index)) {
                    self.pending_group_mod_removal = Some(PendingGroupModRemoval {
                        group_name: name,
                        mod_id: mc.id.clone(),
                        mod_name: self
                            .state
                            .store
                            .get_mod_info(&mc.spec)
                            .map(|info| info.name)
                            .unwrap_or_else(|| mc.spec.url.clone()),
                    });
                }
            } else {
                let removed = profiles.get_mut(profile).unwrap().mods.remove(index);
                let message = match &removed {
                    ModOrGroup::Individual(mc) => {
                        let name = self
                            .state
                            .store
                            .get_mod_info(&mc.spec)
                            .map(|info| info.name)
                            .unwrap_or_else(|| mc.spec.url.clone());
                        format!("Removed mod \"{name}\" from profile \"{profile}\"")
                    }
                    ModOrGroup::Group { group_name, .. } => {
                        format!("Detached group \"{group_name}\" from profile \"{profile}\"")
                    }
                };
                removal_feedback = Some((index, removed, message));
                ctx.needs_save = true;
            }
        }

        if let Some((source, dest)) = ctx.drag {
            let before = self.state.mod_data.deref().deref().clone();
            let destination_group = dest.group.clone();
            let selected_ids = Drag::dragged_mod_ids(ui.ctx(), &source);
            let batch_size = selected_ids.len();
            let result = if !source.is_group && batch_size > 1 {
                source.apply_batch(
                    &mut self.state.mod_data,
                    profile,
                    dest,
                    &self.state.store,
                    &selected_ids,
                )
            } else {
                source
                    .apply(&mut self.state.mod_data, profile, dest, &self.state.store)
                    .map(|_| (1, 0))
            };
            match result {
                Ok((moved, skipped)) => {
                    let feedback = if skipped > 0 {
                        Some(LastAction::warning(format!(
                            "Moved {moved} mods; skipped {skipped} duplicate(s)"
                        )))
                    } else if batch_size > 1 && moved > 0 {
                        Some(LastAction::success(match &destination_group {
                            Some(name) => format!("Moved {moved} mods to \"{name}\""),
                            None => format!("Moved {moved} mods to the profile list"),
                        }))
                    } else {
                        None
                    };
                    if let Some(name) = destination_group {
                        self.groups_to_open.insert((profile.to_owned(), name));
                        ui.ctx().request_repaint();
                    }
                    match self.state.mod_data.save() {
                        Ok(()) => {
                            ctx.needs_save = false;
                            if let Some(action) = feedback {
                                self.status_state.last_action = Some(action);
                            }
                            ui.ctx().request_repaint();
                        }
                        Err(error) => {
                            *self.state.mod_data.deref_mut().deref_mut() = before;
                            self.status_state.last_action =
                                Some(LastAction::failure(format!("Could not save move: {error}")));
                        }
                    }
                }
                Err(error) => {
                    self.status_state.last_action = Some(LastAction::failure(error.into()))
                }
            }
        }

        if let Some(add_deps) = ctx.add_deps {
            message::ResolveMods::send(self, ui.ctx(), add_deps, true);
            self.status_state.problematic_mod_id = None;
        }

        self.search.scroll_to_match = ctx.scroll_to_match;
        if self
            .status_state
            .show_mod_target
            .as_ref()
            .is_some_and(|target| target.profile == profile_name)
        {
            self.status_state.show_mod_target = ctx.show_target;
        }

        if ctx.needs_save {
            match self.state.mod_data.save() {
                Ok(()) => {
                    if let Some((_, _, message)) = removal_feedback {
                        self.status_state.last_action = Some(LastAction::success(message));
                    }
                }
                Err(error) => {
                    if let Some((index, removed, _)) = removal_feedback
                        && let Some(profile_data) = self.state.mod_data.profiles.get_mut(profile)
                    {
                        let index = index.min(profile_data.mods.len());
                        profile_data.mods.insert(index, removed);
                    }
                    self.status_state.last_action = Some(LastAction::failure(format!(
                        "Could not save mod-list changes: {error}"
                    )));
                }
            }
            ui.ctx().request_repaint();
        }
        ctx.file_group
    }
}
