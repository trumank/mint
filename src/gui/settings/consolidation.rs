//! Settings-driven local mod consolidation, with filesystem work on a worker.
use crate::gui::*;
use crate::state::local_consolidation::{self as relocation, Journal, Plan};
use std::sync::mpsc::{self as channel, Receiver as WorkerReceiver, TryRecvError};

pub(in crate::gui) enum Consolidation {
    Recovering(WorkerReceiver<Result<relocation::FinishOutcome, String>>),
    Scanning(WorkerReceiver<Result<Plan, String>>),
    Preview(Plan),
    Copying {
        rx: WorkerReceiver<CopyEvent>,
        done: usize,
        total: usize,
    },
    Cleaning(WorkerReceiver<Result<relocation::FinishOutcome, String>>),
    Result {
        message: String,
        success: bool,
    },
}

pub(in crate::gui) enum CopyEvent {
    Progress(usize, usize),
    Finished(Result<Journal, String>),
}

pub(in crate::gui) fn can_start(app: &App) -> bool {
    app.consolidation.is_none()
        && !app.needs_restart
        && !app.pak_fix_downloading()
        && app.install_state.integrate_rid.is_none()
        && app.install_state.update_rid.is_none()
        && app.install_state.pak_fix_scan.is_none()
        && app.lint_state.lint_rid.is_none()
        && app.resolve_state.resolve_mod_rid.is_none()
        && app.resolve_state.pending_replacement_addition.is_none()
        && app.pending_group_files == 0
        && app.pending_group_mod_removal.is_none()
        && app.update_state.self_update_rid.is_none()
        && app
            .window_provider_parameters
            .as_ref()
            .is_none_or(|window| window.check_rid.is_none())
}

pub(in crate::gui) fn startup_recovery(
    state: &State,
    ctx: &egui::Context,
) -> Option<Consolidation> {
    if !relocation::journal_pending(&state.dirs.config_dir) {
        return None;
    }
    let data: ModData = (**state.mod_data).clone();
    let config_dir = state.dirs.config_dir.clone();
    let cache_dir = state.dirs.cache_dir.clone();
    let (tx, rx) = channel::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = relocation::recover(&data, &config_dir, &cache_dir);
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    Some(Consolidation::Recovering(rx))
}

pub(in crate::gui) fn start(app: &mut App, ctx: &egui::Context) {
    if !can_start(app) {
        return;
    }
    if crate::appdata_location::enabled() {
        match crate::appdata_location::load() {
            Ok(location) if location.recovering() || location.pending_destination().is_some() => {
                app.consolidation = Some(failure(
                    "Finish or cancel the pending application data move first.".into(),
                ));
                return;
            }
            Err(error) => {
                app.consolidation = Some(failure(format!(
                    "Could not check application data relocation: {error}"
                )));
                return;
            }
            _ => {}
        }
    }
    egui::DragAndDrop::clear_payload(ctx);
    if relocation::journal_pending(&app.state.dirs.config_dir) {
        // Recovery must not reason from an unsaved reference snapshot.
        if let Err(error) = app.state.mod_data.save() {
            app.consolidation = Some(failure(format!(
                "Could not save current paths before recovery: {error}"
            )));
        } else {
            app.consolidation = startup_recovery(&app.state, ctx);
        }
        return;
    }
    let Some(folder) = app.state.config.local_mod_folder.clone() else {
        return;
    };
    if !folder.is_dir() {
        return;
    }
    let data: ModData = (**app.state.mod_data).clone();
    let cache_dir = app.state.dirs.cache_dir.clone();
    let (tx, rx) = channel::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = relocation::plan(&data, &folder, &cache_dir);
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
    if !journal.matches_sources(
        &app.state.mod_data,
        app.state.config.local_mod_folder.as_deref(),
    ) {
        return failure("The local mods folder or mod references changed during the move. No original files were removed; verified copies may remain. Retry recovery before moving again.".into());
    }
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
        let verified = matches!(&result, Ok(relocation::FinishOutcome::Complete(_)));
        store.remap_local_files(&mappings, verified);
        if !verified {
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

fn complete(
    app: &mut App,
    ctx: &egui::Context,
    outcome: relocation::FinishOutcome,
) -> Consolidation {
    let repairs = matches!(&outcome, relocation::FinishOutcome::Repair { .. });
    let result = relocation::resolve_outcome(&mut app.state, outcome);
    if repairs {
        app.edit_history
            .reset(&app.state.mod_data, app.state.mod_data.revision());
        app.profile_issues.clear();
        app.install_state.pak_fix_identities = None;
        app.lint_state.lint_selected_mods.clear();
        app.lint_state.lint_focus = None;
        folder_import::reset_schedule(app);
        let specs = crate::mod_identity::all_specs(&app.state.mod_data);
        let store = app.state.store.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            store.refresh_local_files(&specs);
            ctx.request_repaint();
        });
    }
    match result {
        Ok((message, success)) => Consolidation::Result { message, success },
        Err(error) => failure(error),
    }
}

fn poll_cleanup(
    app: &mut App,
    ctx: &egui::Context,
    rx: WorkerReceiver<Result<relocation::FinishOutcome, String>>,
    recovering: bool,
) -> Consolidation {
    match rx.try_recv() {
        Ok(Ok(outcome)) => complete(app, ctx, outcome),
        Ok(Err(error)) => failure(format!(
            "Recovery or cleanup could not finish: {error}\nRemaining files were retained where possible. Retry recovery or keep files and clear the journal."
        )),
        Err(TryRecvError::Empty) if recovering => Consolidation::Recovering(rx),
        Err(TryRecvError::Empty) => Consolidation::Cleaning(rx),
        Err(TryRecvError::Disconnected) => {
            failure("Recovery worker stopped. Retry recovery before moving more files.".into())
        }
    }
}

/// Render the consolidation modal over the normal frame. The modal blocks
/// widgets; the frame's busy guards block global shortcuts and other jobs.
/// Copying and hashing stay on workers; commit uses the existing atomic save.
pub(in crate::gui) fn show(app: &mut App, ctx: &egui::Context) -> bool {
    let Some(mut state) = app.consolidation.take() else {
        return false;
    };
    state = match state {
        Consolidation::Recovering(rx) => poll_cleanup(app, ctx, rx, true),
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
        Consolidation::Cleaning(rx) => poll_cleanup(app, ctx, rx, false),
        other => other,
    };
    let mut header_close = false;
    let mut close = false;
    let mut confirm = false;
    let mut clear_recovery = false;
    let mut retry_recovery = false;
    let pending_recovery = matches!(&state, Consolidation::Result { success: false, .. })
        && relocation::journal_pending(&app.state.dirs.config_dir);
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
            Consolidation::Recovering(_) => { ui.horizontal(|ui| { ui.spinner(); ui.label("Recovering previous local mod move…"); }); }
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
                                        let comparison = |same: Option<bool>| match same {
                                            Some(true) => "Identical contents",
                                            Some(false) => "Different contents",
                                            None => "Contents could not be compared",
                                        };
                                        if let Some(existing) = &conflict.existing {
                                            path_line(ui, "Already in destination", existing);
                                            ui.small(comparison(conflict.existing_identical));
                                        }
                                        if let Some(other) = &conflict.other_source {
                                            path_line(ui, "Other incoming file", other);
                                            ui.small(comparison(conflict.other_identical));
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
                egui::ScrollArea::vertical().id_salt("local_move_result").max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                    if *success { ui.label(message); } else { ui.colored_label(ui.visuals().error_fg_color, message); }
                });
                if pending_recovery {
                    ui.small("Clearing recovery keeps all remaining files but does not repair missing references.");
                    ui.horizontal_wrapped(|ui| {
                        retry_recovery = ui.add(mint_text_button("Retry recovery")).clicked();
                        clear_recovery = ui.add(mint_text_button("Keep files and clear recovery")).clicked();
                    });
                }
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
    if clear_recovery {
        app.consolidation = Some(match relocation::discard(&app.state.dirs.config_dir) {
            Ok(()) => Consolidation::Result {
                message: "Recovery cleared. All remaining files were kept.".into(),
                success: true,
            },
            Err(error) => failure(format!("Could not clear recovery: {error}")),
        });
    } else if retry_recovery {
        app.consolidation = match app.state.mod_data.save() {
            Ok(()) => startup_recovery(&app.state, ctx),
            Err(error) => Some(failure(format!(
                "Could not save paths before recovery: {error}"
            ))),
        };
    } else if !close && !header_close {
        app.consolidation = Some(match state {
            Consolidation::Preview(plan) if confirm => begin_copy(app, ctx, plan),
            other => other,
        });
    } else if let Consolidation::Result { message, success } = state {
        let mut action = if success {
            LastAction::success("Local mod relocation completed".into())
        } else {
            LastAction::failure("Local mod relocation did not complete".into())
        };
        action.details = Some(message);
        app.status_state.last_action = Some(action);
    }
    // Workers notify on progress and completion; only animate active work.
    if matches!(
        &app.consolidation,
        Some(
            Consolidation::Scanning(_)
                | Consolidation::Recovering(_)
                | Consolidation::Copying { .. }
                | Consolidation::Cleaning(_)
        )
    ) {
        ctx.request_repaint_after(Duration::from_millis(150));
    } else if app.consolidation.is_none() || clear_recovery || retry_recovery {
        ctx.request_repaint();
    }
    true
}
