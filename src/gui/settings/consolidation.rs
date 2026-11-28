//! Settings-driven local mod consolidation, with filesystem work on a worker.
use crate::gui::*;
use crate::state::local_consolidation::{self as relocation, Journal, Plan};
use std::sync::mpsc::{self as channel, Receiver as WorkerReceiver, TryRecvError};

pub(in crate::gui) enum Consolidation {
    Scanning(WorkerReceiver<Result<Plan, String>>),
    Preview(Plan),
    Copying {
        rx: WorkerReceiver<CopyEvent>,
        done: usize,
        total: usize,
    },
    Cleaning(WorkerReceiver<Result<String, String>>),
    Result {
        message: String,
        success: bool,
    },
}

pub(in crate::gui) enum CopyEvent {
    Progress(usize, usize),
    Finished(Result<Journal, String>),
}

pub(in crate::gui) fn start(app: &mut App, ctx: &egui::Context) {
    let Some(folder) = app.state.config.local_mod_folder.clone() else {
        return;
    };
    if !folder.is_dir() || app.consolidation.is_some() {
        return;
    }
    let data: ModData = (**app.state.mod_data).clone();
    let cache_dir = app.state.dirs.cache_dir.clone();
    let config_dir = app.state.dirs.config_dir.clone();
    let (tx, rx) = channel::channel();
    egui::DragAndDrop::clear_payload(ctx);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = relocation::recover(&data, &config_dir, &cache_dir)
            .and_then(|()| relocation::plan(&data, &folder, &cache_dir));
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    app.consolidation = Some(Consolidation::Scanning(rx));
}

fn failure(message: String) -> Consolidation {
    Consolidation::Result {
        message,
        success: false,
    }
}

fn begin_copy(app: &App, ctx: &egui::Context, plan: Plan) -> Consolidation {
    let total = plan.sources.len();
    let config_dir = app.state.dirs.config_dir.clone();
    let (tx, rx) = channel::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = relocation::prepare(plan, &config_dir, |done, total| {
            let _ = tx.send(CopyEvent::Progress(done, total));
            ctx.request_repaint();
        });
        let _ = tx.send(CopyEvent::Finished(result));
        ctx.request_repaint();
    });
    Consolidation::Copying { rx, done: 0, total }
}

fn commit(app: &mut App, ctx: &egui::Context, journal: Journal) -> Consolidation {
    let old: ModData = (**app.state.mod_data).clone();
    journal.apply(&mut app.state.mod_data);
    if let Err(error) = app.state.mod_data.save() {
        **app.state.mod_data = old;
        return failure(format!(
            "Could not save updated mod paths: {error}. Originals were not removed."
        ));
    }
    // Undo snapshots contain obsolete paths; do not let Undo resurrect them.
    app.edit_history
        .reset(&app.state.mod_data, app.state.mod_data.revision());
    app.profile_issues.clear();
    app.install_state.pak_fix_identities = None;
    let mappings = journal.mappings();
    app.lint_state.lint_selected_mods = std::mem::take(&mut app.lint_state.lint_selected_mods)
        .into_iter()
        .map(|mut spec| {
            if let Some((url, _)) = mappings.get(&spec.url) {
                spec.url.clone_from(url);
            }
            spec
        })
        .collect();
    if let Some(spec) = &mut app.lint_state.lint_focus
        && let Some((url, _)) = mappings.get(&spec.url)
    {
        spec.url.clone_from(url);
    }
    folder_import::reset_schedule(app);
    let data: ModData = (**app.state.mod_data).clone();
    let config_dir = app.state.dirs.config_dir.clone();
    let cache_dir = app.state.dirs.cache_dir.clone();
    let store = app.state.store.clone();
    let (tx, rx) = channel::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = relocation::finish(&journal, &data, &config_dir, &cache_dir);
        store.remap_local_files(&mappings, result.is_ok());
        if result.is_err() {
            let specs: Vec<_> = mappings
                .values()
                .map(|(url, _)| ModSpecification::new(url.clone()))
                .collect();
            store.refresh_local_files(&specs);
        }
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    Consolidation::Cleaning(rx)
}

/// Render the consolidation modal over the normal frame. The modal blocks
/// widgets; the frame's busy guards block global shortcuts and other jobs.
/// Copying and hashing stay on workers; commit uses the existing atomic save.
pub(in crate::gui) fn show(app: &mut App, ctx: &egui::Context) -> bool {
    let Some(mut state) = app.consolidation.take() else {
        return false;
    };
    state = match state {
        Consolidation::Scanning(rx) => match rx.try_recv() {
            Ok(Ok(plan)) => Consolidation::Preview(plan),
            Ok(Err(error)) => failure(error),
            Err(TryRecvError::Empty) => Consolidation::Scanning(rx),
            Err(TryRecvError::Disconnected) => {
                failure("Local mod scan stopped unexpectedly".into())
            }
        },
        Consolidation::Copying {
            rx,
            mut done,
            mut total,
        } => loop {
            match rx.try_recv() {
                Ok(CopyEvent::Progress(d, t)) => {
                    done = d;
                    total = t;
                }
                Ok(CopyEvent::Finished(Ok(journal))) => break commit(app, ctx, journal),
                Ok(CopyEvent::Finished(Err(error))) => {
                    break failure(format!(
                        "{error}\nNo original files were removed. Verified copies may remain in the destination."
                    ));
                }
                Err(TryRecvError::Empty) => break Consolidation::Copying { rx, done, total },
                Err(TryRecvError::Disconnected) => {
                    break failure("Copy worker stopped; original files were retained.".into());
                }
            }
        },
        Consolidation::Cleaning(rx) => match rx.try_recv() {
            Ok(Ok(message)) => Consolidation::Result {
                message,
                success: true,
            },
            Ok(Err(error)) => failure(format!(
                "Mod paths were saved, but cleanup could not finish: {error}\nRestart Mintfixed to retry recovery."
            )),
            Err(TryRecvError::Empty) => Consolidation::Cleaning(rx),
            Err(TryRecvError::Disconnected) => {
                failure("Cleanup stopped; restart Mintfixed to recover.".into())
            }
        },
        other => other,
    };
    let mut header_close = false;
    let mut close = false;
    let mut confirm = false;
    let id = egui::Id::new("local_mod_consolidation");
    let modal = egui::Modal::new(id).backdrop_color(egui::Color32::from_black_alpha(60)).show(ctx, |ui| {
        ui.set_width(420.0_f32.min(ui.ctx().screen_rect().width() - 40.0).max(1.0));
        ui.horizontal(|ui| {
    ui.heading("Move local mods");
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let can_close = matches!(
            &state,
            Consolidation::Preview(_) | Consolidation::Result { .. }
        );

        if ui.add_enabled(can_close, egui::Button::new("×"))
            .on_hover_text("Close")
            .clicked()
        {
            header_close = true;
        }
    });
});
        ui.separator();
        match &state {
            Consolidation::Scanning(_) => { ui.horizontal(|ui| { ui.spinner(); ui.label("Scanning all profiles and groups…"); }); }
            Consolidation::Preview(plan) => {
                ui.label("Move referenced local PAK and ZIP files into your configured mods folder.");
                ui.add_space(4.0);
                ui.weak("Destination folder");
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(plan.destination.display().to_string())
                            .monospace()
                            .small(),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                ui.separator();
                let rows = [
                    ("Files to move", plan.sources.len().to_string()),
                    ("Already in destination", plan.already_inside.to_string()),
                    ("Missing or skipped", plan.skipped.len().to_string()),
                    ("Potential filename conflicts", plan.conflicts.to_string()),
                    (
                        "Estimated transfer size",
                        format!("{:.2} MiB", plan.bytes as f64 / 1_048_576.0),
                    ),
                ];
                for (index, (label, value)) in rows.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let response = ui.label(*label);
                        if *label == "Estimated transfer size" {
                            response.on_hover_text(
                                "Upper estimate before identical destination files are reused.",
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(egui::RichText::new(value.as_str()).strong());
                        });
                    });
                    if index + 1 < rows.len() {
                        ui.separator();
                    }
                }
                ui.add_space(4.0);
                if !plan.conflict_details.is_empty() {
                    egui::CollapsingHeader::new(format!("View filename conflicts ({})", plan.conflict_details.len()))
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.small("Matching contents are reused; different files receive unique names.");
                            egui::ScrollArea::vertical()
                                .id_salt("local_move_conflict_details")
                                .max_height(160.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for (index, conflict) in plan.conflict_details.iter().enumerate() {
                                        if index > 0 {
                                            ui.separator();
                                        }
                                        let filename = conflict.incoming.file_name()
                                            .map(|name| name.to_string_lossy())
                                            .unwrap_or_else(|| conflict.incoming.to_string_lossy());
                                        ui.strong(&*filename);
                                        let path_line = |ui: &mut egui::Ui, label: &str, path: &std::path::Path| {
                                            ui.weak(label);
                                            let full = path.display().to_string();
                                            ui.add(egui::Label::new(egui::RichText::new(&full).small().monospace()).wrap())
                                                .on_hover_text(full);
                                        };
                                        path_line(ui, "Incoming file", &conflict.incoming);
                                        if let Some(existing) = &conflict.existing {
                                            path_line(ui, "Already in destination", existing);
                                        }
                                        if let Some(other) = &conflict.other_source {
                                            path_line(ui, "Other incoming file", other);
                                        }
                                    }
                                });
                        });
                }
                if !plan.skipped.is_empty() {
                    egui::CollapsingHeader::new("Skipped files").show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(140.0).auto_shrink([false, true]).show(ui, |ui| {
                            for item in &plan.skipped { ui.small(item); }
                        });
                    });
                }
                ui.small("Identical files are reused. Filename conflicts are resolved automatically. References are updated before originals are removed. Undo history is reset.");
                ui.separator();
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width().max(0.0), ui.spacing().interact_size.y),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                    confirm = ui.add_enabled(!plan.sources.is_empty(), mint_text_button("Move mods")).clicked();
                    close = ui.add(mint_text_button("Cancel")).clicked();
                });
            }
            Consolidation::Copying { done, total, .. } => {
                ui.label("Copying and verifying local files…");
                ui.add(egui::ProgressBar::new(*done as f32 / (*total).max(1) as f32).text(format!("{done} / {total}")));
                ui.small("Original files are still in place.");
            }
            Consolidation::Cleaning(_) => {
                ui.horizontal(|ui| { ui.spinner(); ui.label("Updating cache and removing verified originals…"); });
            }
            Consolidation::Result { message, success } => {
                if *success { ui.label(message); } else { ui.colored_label(ui.visuals().error_fg_color, message); }
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width().max(0.0), ui.spacing().interact_size.y),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| { close = ui.add(mint_text_button("Close")).clicked(); });
            }
        }
    });
    // Escape and clicking outside may dismiss a preview or completed result,
    // but never abandon a worker or interrupt a transaction.
    if !confirm
        && matches!(
            &state,
            Consolidation::Preview(_) | Consolidation::Result { .. }
        )
        && modal.should_close()
    {
        close = true;
    }
    if !close && !header_close {
        app.consolidation = Some(match state {
            Consolidation::Preview(plan) if confirm => begin_copy(app, ctx, plan),
            other => other,
        });
    }
    ctx.request_repaint_after(Duration::from_millis(150));
    true
}
