use crate::gui::*;
use mint_lib::mod_replacements;
use std::collections::HashSet;

#[derive(Clone, Copy)]
enum Choice {
    UseReplacement,
    KeepOriginal,
    Cancel,
}

impl App {
    pub(in crate::gui) fn show_replacement_prompt(&mut self, ctx: &egui::Context) {
        let Some(mut pending) = self.resolve_state.pending_replacement_addition.take() else {
            return;
        };
        // A pending addition must never be redirected to a different profile.
        let same_profile = self
            .state
            .mod_data
            .profiles
            .get(&self.state.mod_data.active_profile)
            .is_some_and(|p| p.id == pending.profile_id);
        if !same_profile {
            self.status_state.last_action = Some(LastAction::failure(
                "Mod addition cancelled: the active profile changed.".into(),
            ));
            return;
        }

        // Show removal-only warnings before optional replacement suggestions.
        // There is deliberately no Keep original action for a broken mod.
        if let Some(rule) = pending.specs.iter().find_map(mod_replacements::removal_for) {
            let mut choice = None;
            egui::Window::new(format!("{} — incompatible mod", rule.original_name))
                .id(egui::Id::new("mod_removal_confirmation"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_width(390.0);
                    ui.label(format!("You're trying to add {}.", rule.original_name));
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "This mod is currently broken and will not be installed.",
                    );
                    if !rule.description.is_empty()
                        && rule.description
                            != "This mod is currently broken and will not be installed."
                    {
                        ui.label(&rule.description);
                    }
                    ui.label("No replacement is currently recommended.");
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(crate::gui::mint_text_button("Skip mod")).clicked() {
                            choice = Some(true);
                        }
                        if ui.add(crate::gui::mint_text_button("Cancel")).clicked() {
                            choice = Some(false);
                        }
                    });
                });
            match choice {
                None => self.resolve_state.pending_replacement_addition = Some(pending),
                Some(false) => {
                    self.status_state.last_action =
                        Some(LastAction::info("Mod addition cancelled".into()));
                }
                Some(true) => {
                    pending.specs.retain(|spec| {
                        !mod_replacements::removal_for(spec)
                            .is_some_and(|other| other.original == rule.original)
                    });
                    // Remove only the skipped mod's URLs from the add-mod field.
                    let input = &mut self.resolve_state.resolve_mod;
                    *input = input
                        .split_inclusive('\n')
                        .filter(|line| {
                            let spec = ModSpecification::new(line.trim().to_owned());
                            !mod_replacements::removal_for(&spec)
                                .is_some_and(|other| other.original == rule.original)
                        })
                        .collect();
                    if input.trim().is_empty() {
                        input.clear();
                    }
                    let message = format!("Skipped broken mod: {}", rule.original_name);
                    tracing::warn!("{message}");
                    self.status_state.last_action = Some(LastAction::failure(message));
                    if !pending.specs.is_empty() {
                        self.resolve_state.pending_replacement_addition = Some(pending);
                    }
                    ctx.request_repaint();
                }
            }
            return;
        }

        let Some(rule) = pending
            .specs
            .iter()
            .filter(|_| !pending.is_dependency)
            .filter_map(|spec| mod_replacements::rule_for_original(spec))
            .find(|rule| !pending.decided.contains(&rule.original))
            .cloned()
        else {
            // All choices are complete. Continue through the existing add-mod path.
            message::ResolveMods::send_confirmed(self, ctx, pending.specs, pending.is_dependency);
            return;
        };
        // Use the same rule as dependency resolution, including enabled group members.
        let original = ModSpecification::new(rule.original.clone());
        let mut has_enabled_alternative = false;
        self.state.mod_data.for_each_enabled_mod(
            &self.state.mod_data.active_profile,
            |mod_config| {
                has_enabled_alternative |=
                    mod_replacements::satisfies_alternative(&mod_config.spec, &original);
            },
        );
        let mut choice = None;
        egui::Window::new(format!("{} alternative", rule.original_name))
            .id(egui::Id::new("mod_replacement_confirmation"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(390.0);
                ui.label(format!(
                    "You're trying to add {}. We recommend using {} instead.",
                    rule.original_name, rule.replacement_name
                ));
                if !rule.description.is_empty() {
                    ui.label(&rule.description);
                }
                // Advisory only: never silently remove or replace an existing mod.
                if has_enabled_alternative {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!(
                            "An alternative to {} is already enabled in this profile. Adding another may be unnecessary. Only add it if you need it.",
                            rule.original_name
                        ),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(crate::gui::mint_text_button(format!("Use {} (recommended)", rule.replacement_name)))
                        .clicked()
                    {
                        choice = Some(Choice::UseReplacement);
                    }
                    if ui.add(crate::gui::mint_text_button(format!("Keep {}", rule.original_name))).clicked() {
                        choice = Some(Choice::KeepOriginal);
                    }
                    if ui.add(crate::gui::mint_text_button("Cancel")).clicked() {
                        choice = Some(Choice::Cancel);
                    }
                });
            });
        match choice {
            None => self.resolve_state.pending_replacement_addition = Some(pending),
            Some(Choice::Cancel) => {
                self.status_state.last_action =
                    Some(LastAction::info("Mod addition cancelled".into()));
            }
            Some(selected) => {
                if matches!(selected, Choice::UseReplacement) {
                    for spec in &mut pending.specs {
                        if mod_replacements::rule_for_original(spec)
                            .is_some_and(|r| r.original == rule.original)
                        {
                            *spec = ModSpecification::new(rule.replacement.clone());
                        }
                    }
                    let mut seen = HashSet::new();
                    pending.specs.retain(|spec| seen.insert(spec.clone()));
                }
                pending.decided.insert(rule.original);
                self.resolve_state.pending_replacement_addition = Some(pending);
                ctx.request_repaint();
            }
        }
    }
}
