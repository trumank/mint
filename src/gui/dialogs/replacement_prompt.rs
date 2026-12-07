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
        let Some(rule) = pending
            .specs
            .iter()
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
