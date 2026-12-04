// Main eframe UI frame and event handling; extracted without changing behavior.
use crate::gui::*;

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        self.title_bar_icon.update(frame);
        if self.consolidation.is_none() {
            group_controls::update_external_file_drag(ctx, frame);
        }
        self.frame_begin(ctx);
        self.refresh_unavailable_overview();
        self.frame_overlays(ctx);
        self.frame_toolbar(ctx);
        self.frame_status_details(ctx);
        self.frame_main_panel(ctx);
        super::help_window::show(ctx);
        self.show_logs_diagnostics(ctx);
        if !self.pak_fix_downloading() && self.consolidation.is_none() {
            self.show_group_mod_removal_confirmation(ctx);
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.edit_history
                .sync(&self.state.mod_data, self.state.mod_data.revision());
        }
        // Paint one foreground modal after the normal UI, including Settings.
        settings::consolidation::show(self, ctx);
        if self.consolidation.is_none() {
            settings::compatibility::show(self, ctx);
        }
        if let Some(action) = LastAction::take_queued(ctx) {
            self.status_state.last_action = Some(action);
        }
    }
}
