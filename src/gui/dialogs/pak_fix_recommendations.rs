//! Profile-scoped recommendations for direct additions and imported groups/profiles.
use crate::gui::*;
use mint_lib::mod_replacements::{GameBranch, PakFixAction, PakFixRule, pak_fix_rules};

#[derive(Clone)]
struct Recommendation {
    group: Option<String>,
    mod_id: String,
    source: ModSpecification,
    rule: &'static PakFixRule,
}

#[derive(Clone)]
struct Scan {
    revision: (u64, (u64, u64)),
    profile_id: String,
    items: Vec<Recommendation>,
}

fn entries<'a>(
    data: &'a ModData,
    name: &str,
    enabled_only: bool,
) -> Vec<(Option<&'a str>, &'a ModConfig)> {
    let mut result = Vec::new();
    if let Some(profile) = data.profiles.get(name) {
        for item in &profile.mods {
            match item {
                ModOrGroup::Individual(mc) => {
                    if !enabled_only || mc.enabled {
                        result.push((None, mc));
                    }
                }
                ModOrGroup::Group {
                    group_name,
                    enabled,
                    member_overrides,
                    ..
                } => {
                    if enabled_only && !enabled {
                        continue;
                    }
                    if let Some(group) = data.groups.get(group_name) {
                        result.extend(
                            group
                                .mods
                                .iter()
                                .filter(|mc| !enabled_only || member_overrides.enabled(mc))
                                .map(|mc| (Some(group_name.as_str()), mc)),
                        );
                    }
                }
            }
        }
    }
    result
}

fn collect(data: &ModData, name: &str, store: &ModStore) -> Vec<Recommendation> {
    let rules = pak_fix_rules();
    if rules.is_empty() {
        return Vec::new();
    }
    // Include disabled fixes in duplicate detection.
    let all_entries = entries(data, name, false);
    let outstanding: Vec<_> = rules
        .iter()
        .filter(|rule| rule.branch == GameBranch::Release)
        .filter(|rule| !all_entries.iter().any(|(_, mc)| rule.is_fix(&mc.spec)))
        .collect();
    if outstanding.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for (group, mc) in entries(data, name, true) {
        let info = store.get_mod_info(&mc.spec);
        let resolved = info
            .as_ref()
            .filter(|info| info.provider == "modio")
            .map(|info| ModSpecification::new(info.resolution.url.0.clone()));
        let version = resolved
            .as_ref()
            .and_then(|spec| store.get_version_name(spec));
        for &rule in &outstanding {
            if rule.matches(
                &mc.spec,
                info.as_ref().map(|info| info.name.as_str()),
                resolved.as_ref(),
                version.as_deref(),
            ) && seen.insert((group, mc.id.as_str(), rule.replacement.as_str()))
            {
                result.push(Recommendation {
                    group: group.map(str::to_owned),
                    mod_id: mc.id.clone(),
                    source: mc.spec.clone(),
                    rule,
                });
            }
        }
    }
    result
}

fn patch_config(original: &ModConfig, local_spec: &ModSpecification) -> Result<ModConfig, String> {
    let priority = original
        .priority
        .checked_add(1)
        .ok_or("Cannot add fix: the original mod already has the maximum priority.")?;
    Ok(ModConfig {
        id: crate::state::new_id(),
        spec: local_spec.clone(),
        description: None,
        required: false,
        member_id: None,
        enabled: original.enabled,
        priority,
    })
}

fn apply(
    data: &mut ModData,
    profile_name: &str,
    item: &Recommendation,
    local_spec: &ModSpecification,
) -> Result<(), String> {
    let rule = item.rule;
    // A shared group is referenced by multiple profiles. Refuse to introduce
    // a duplicate in any of those profiles, not merely the displayed one.
    for name in data.profiles.keys() {
        let affected = name == profile_name || item.group.as_ref().is_some_and(|group| {
            data.profiles[name].mods.iter().any(|entry| matches!(entry, ModOrGroup::Group { group_name, .. } if group_name == group))
        });
        if affected
            && entries(data, name, false)
                .iter()
                .any(|(_, mc)| rule.is_fix(&mc.spec))
        {
            return Err(format!(
                "{} is already present in profile {name}",
                rule.replacement_name
            ));
        }
    }
    if let Some(group_name) = &item.group {
        if !data.profiles.get(profile_name).is_some_and(|profile| profile.mods.iter().any(|entry| matches!(entry, ModOrGroup::Group { group_name: name, .. } if name == group_name))) {
            return Err("The original group is no longer in this profile.".into());
        }
        let group = data
            .groups
            .get_mut(group_name)
            .ok_or("The original group no longer exists.")?;
        let index = group
            .mods
            .iter()
            .position(|mc| mc.id == item.mod_id && mc.spec == item.source)
            .ok_or("The original mod changed or was removed.")?;
        if rule.action == PakFixAction::Replace {
            // Keep the stable ID, member overrides, priority and user metadata.
            group.mods[index].spec = local_spec.clone();
        } else {
            let original = group.mods[index].clone();
            let mut patch = patch_config(&original, local_spec)?;
            // Preserve effective member enabled state in every reference to the
            // shared group, without changing existing overrides.
            for profile in data.profiles.values_mut() {
                for entry in &mut profile.mods {
                    if let ModOrGroup::Group {
                        group_name: name,
                        member_overrides,
                        ..
                    } = entry
                        && name == group_name
                    {
                        let enabled = member_overrides.enabled(&original);
                        member_overrides.set(&mut patch, enabled);
                    }
                }
            }
            group.mods.insert(index, patch);
        }
    } else {
        let profile = data
            .profiles
            .get_mut(profile_name)
            .ok_or("The original profile no longer exists.")?;
        let index = profile.mods.iter().position(|entry| matches!(entry, ModOrGroup::Individual(mc) if mc.id == item.mod_id && mc.spec == item.source)).ok_or("The original mod changed or was removed.")?;
        let ModOrGroup::Individual(original) = &mut profile.mods[index] else {
            unreachable!()
        };
        if rule.action == PakFixAction::Replace {
            original.spec = local_spec.clone();
        } else {
            let patch = patch_config(original, local_spec)?;
            profile.mods.insert(index, ModOrGroup::Individual(patch));
        }
    }
    Ok(())
}

// A single in-flight job, polled even when the recommendation window is closed.
const MAX_FIX_BYTES: u64 = 256 * 1024 * 1024;

struct StagedFix {
    file: tempfile::NamedTempFile,
    destination: PathBuf,
    reuse_existing: bool,
}

#[derive(Clone)]
struct DownloadJob {
    folder: PathBuf,
    profile_id: String,
    item: Recommendation,
    result: std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<Result<StagedFix, String>>>>,
}

fn download_job_id() -> egui::Id {
    egui::Id::new("elytras-local-pak-download")
}

fn download_job(ctx: &egui::Context) -> Option<DownloadJob> {
    ctx.data(|d| d.get_temp(download_job_id()))
}

fn fix_destination(folder: &std::path::Path, rule: &PakFixRule) -> Result<PathBuf, String> {
    let filename = rule.replacement.rsplit('/').next().unwrap_or_default();
    if !filename.ends_with("_P.pak")
        || !filename
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err("Invalid fix filename".into());
    }
    Ok(folder.join(filename))
}

fn identical_file(left: &std::path::Path, right: &std::path::Path) -> std::io::Result<bool> {
    use std::io::Read;
    let metadata = std::fs::symlink_metadata(right)?;
    if !metadata.is_file() || metadata.len() != std::fs::metadata(left)?.len() {
        return Ok(false);
    }
    let mut a = std::io::BufReader::new(std::fs::File::open(left)?);
    let mut b = std::io::BufReader::new(std::fs::File::open(right)?);
    let mut left_buffer = [0u8; 8192];
    let mut right_buffer = [0u8; 8192];
    let mut remaining = metadata.len();
    while remaining != 0 {
        let count = remaining.min(left_buffer.len() as u64) as usize;
        a.read_exact(&mut left_buffer[..count])?;
        b.read_exact(&mut right_buffer[..count])?;
        if left_buffer[..count] != right_buffer[..count] {
            return Ok(false);
        }
        remaining -= count as u64;
    }
    Ok(true)
}

fn stage_fix(folder: &std::path::Path, rule: &PakFixRule) -> Result<StagedFix, String> {
    use std::io::{Read, Write};
    let folder = folder
        .canonicalize()
        .map_err(|e| format!("Invalid local mods folder: {e}"))?;
    if !folder.is_dir() {
        return Err("Configure an existing local mods folder in Settings.".into());
    }
    let destination = fix_destination(&folder, rule)?;
    // Same filesystem, no PAK extension until validated and committed.
    let mut file = tempfile::NamedTempFile::new_in(&folder).map_err(|e| e.to_string())?;
    let response = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|e| e.to_string())?
        .get(rule.replacement.as_str())
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not download {}: {e}", rule.replacement_name))?;
    if response
        .content_length()
        .is_some_and(|len| len > MAX_FIX_BYTES)
    {
        return Err("PAK fix exceeds the download size limit.".into());
    }
    let size = std::io::copy(&mut response.take(MAX_FIX_BYTES + 1), file.as_file_mut())
        .map_err(|e| format!("Could not write PAK fix: {e}"))?;
    if size == 0 || size > MAX_FIX_BYTES {
        return Err("PAK fix is empty or exceeds the download size limit.".into());
    }
    file.as_file_mut().flush().map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    repak::PakBuilder::new()
        .reader(&mut std::io::BufReader::new(
            file.reopen().map_err(|e| e.to_string())?,
        ))
        .map_err(|e| format!("Downloaded file is not a readable PAK: {e}"))?;
    let reuse_existing = match std::fs::symlink_metadata(&destination) {
        Ok(_) => {
            if !identical_file(file.path(), &destination).map_err(|e| e.to_string())? {
                return Err(format!(
                    "{} already exists with different contents. Move it aside before downloading the fix.",
                    destination.display()
                ));
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    Ok(StagedFix {
        file,
        destination,
        reuse_existing,
    })
}

fn same_recommendation(a: &Recommendation, b: &Recommendation) -> bool {
    a.mod_id == b.mod_id
        && a.group == b.group
        && a.source == b.source
        && a.rule.replacement == b.rule.replacement
}

fn show_pak_fix_confirmation(ctx: &egui::Context) {
    let id = egui::Id::new("elytras-pak-fix-added");
    let Some(message) = ctx.data(|data| data.get_temp::<String>(id)) else {
        return;
    };
    let mut open = true;
    let mut dismissed = false;
    egui::Window::new("Fix added")
        .id(id.with("window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(&message);
            ui.add_space(6.0);
            if ui.add(mint_text_button("OK")).clicked() {
                dismissed = true;
            }
        });
    if dismissed || !open {
        ctx.data_mut(|data| data.remove::<String>(id));
    }
}

impl App {
    pub(in crate::gui) fn poll_pak_fix_download(&mut self, ctx: &egui::Context) {
        show_pak_fix_confirmation(ctx);
        let Some(job) = download_job(ctx) else {
            return;
        };
        let result = match job.result.lock() {
            Ok(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(Err("PAK download worker stopped unexpectedly.".into()))
                }
            },
            Err(_) => Some(Err("PAK download worker failed.".into())),
        };
        let Some(result) = result else {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        };
        ctx.data_mut(|d| d.remove::<DownloadJob>(download_job_id()));
        let result = result.and_then(|staged| {
            if !self.state.config.elytras_pak_fix_recommendations
                || self.state.config.local_mod_folder.as_ref() != Some(&job.folder)
                || self.install_state.integrate_rid.is_some()
            {
                return Err("Fix addition cancelled: settings changed or an installation started.".into());
            }
            let profile_name = self.state.mod_data.active_profile.clone();
            if !self.state.mod_data.profiles.get(&profile_name).is_some_and(|p| p.id == job.profile_id)
                || !collect(&self.state.mod_data, &profile_name, &self.state.store)
                    .iter().any(|item| same_recommendation(item, &job.item))
            {
                return Err("Fix addition cancelled: the original profile or recommendation changed.".into());
            }
            let path = staged.destination.to_str().ok_or("Unsupported local PAK path.")?.to_owned();
            let local_spec = ModSpecification::new(path);
            let before = self.state.mod_data.deref().deref().clone();
            let mut next = before.clone();
            apply(&mut next, &profile_name, &job.item, &local_spec)?;
            // Never replace an existing PAK. If it existed at download time,
            // check it again before reusing it (including changes during the job).
            let created = if staged.reuse_existing {
                if !identical_file(staged.file.path(), &staged.destination).map_err(|e| e.to_string())? {
                    return Err("The existing PAK changed during download. Try again.".into());
                }
                false
            } else {
                staged.file.persist_noclobber(&staged.destination)
                    .map_err(|e| format!("Could not save PAK without overwriting an existing file: {e}"))?;
                true
            };
            *self.state.mod_data.deref_mut().deref_mut() = next;
            if let Err(error) = self.state.mod_data.save() {
                *self.state.mod_data.deref_mut().deref_mut() = before;
                if created && let Err(cleanup) = std::fs::remove_file(&staged.destination) {
                    return Err(format!("Could not save mod list: {error}; could not remove downloaded PAK: {cleanup}"));
                }
                return Err(format!("Could not save mod list: {error}"));
            }
            let store = self.state.store.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                store.refresh_local_files(&[local_spec]);
                ctx.request_repaint();
            });
            Ok(format!("{} {} in {}", if created { "Downloaded" } else { "Reused" }, job.item.rule.replacement_name, staged.destination.display()))
        });
        self.status_state.last_action = Some(match result {
            Ok(message) => {
                let confirmation =
                    format!("{} was added successfully.", job.item.rule.replacement_name);
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new("elytras-pak-fix-added"), confirmation)
                });
                LastAction::success(message)
            }
            Err(error) => LastAction::failure(error),
        });
        ctx.request_repaint();
    }

    pub(in crate::gui) fn show_pak_fix_recommendations(&mut self, ui: &mut Ui, profile_name: &str) {
        let Some(profile) = self.state.mod_data.profiles.get(profile_name) else {
            return;
        };
        let key = ui.make_persistent_id(("pak-fix-recommendations", &profile.id));
        if !self.state.config.elytras_pak_fix_recommendations {
            ui.data_mut(|d| d.insert_temp(key.with("open"), false));
            return;
        }
        let revision = (
            self.state.mod_data.revision(),
            self.state.store.metadata_revision(),
        );
        let scan = ui
            .data(|d| d.get_temp::<Scan>(key.with("scan")))
            .filter(|scan| scan.revision == revision && scan.profile_id == profile.id)
            .unwrap_or_else(|| {
                let scan = Scan {
                    revision,
                    profile_id: profile.id.clone(),
                    items: collect(&self.state.mod_data, profile_name, &self.state.store),
                };
                ui.data_mut(|d| d.insert_temp(key.with("scan"), scan.clone()));
                scan
            });
        if scan.items.is_empty() {
            ui.data_mut(|d| d.insert_temp(key.with("open"), false));
            return;
        }
        let mut open = ui
            .data(|d| d.get_temp::<bool>(key.with("open")))
            .unwrap_or(false);
        let count = scan.items.len();
        if ui
            .add(mint_text_button(format!("Review mod fixes ({count})")))
            .on_hover_text("Review optional, version-specific PAK fixes from Elytras")
            .clicked()
        {
            open = true;
        }
        let folder = self
            .state
            .config
            .local_mod_folder
            .clone()
            .filter(|path| path.is_dir());
        let downloading = download_job(ui.ctx()).is_some();
        let mut selected = None;
        if open {
            egui::Window::new("Recommended mod fixes")
                .id(key.with("window"))
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(570.0)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(ui.ctx(), |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.label("Optional fixes for the installed versions of your mods.");
                    if folder.is_none() {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "Set a local mods folder in Settings to download fixes.",
                        );
                    }
                    if downloading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Downloading PAK fix...");
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.hyperlink_to(
                            "Elytras / drg-pakfixes",
                            "https://github.com/Elytras/drg-pakfixes",
                        );
                        ui.weak("Review fixes after updating a mod.");
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .id_salt("pak-fix-cards")
                        .max_height(440.0)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 5.0;
                            for (index, item) in scan.items.iter().enumerate() {
                                let rule = item.rule;
                                ui.push_id(index, |ui| {
                                    let (kind, action) = match rule.action {
                                        PakFixAction::Replace => ("Replacement", "Replace mod"),
                                        PakFixAction::PatchAbove | PakFixAction::PatchAnywhere => {
                                            ("Add-on patch", "Add fix PAK")
                                        }
                                    };
                                    let card_fill = ui.visuals().faint_bg_color;
                                    let badge_fill = ui.visuals().widgets.inactive.weak_bg_fill;
                                    egui::Frame::group(ui.style())
                                        .fill(card_fill)
                                        .inner_margin(egui::Margin::symmetric(8, 6))
                                        .corner_radius(9_u8)
                                        .show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            ui.spacing_mut().item_spacing = egui::vec2(6.0, 3.0);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.label(
                                                    egui::RichText::new(&rule.original_name)
                                                        .size(16.0)
                                                        .strong(),
                                                );
                                                egui::Frame::new()
                                                    .fill(badge_fill)
                                                    .inner_margin(egui::Margin::symmetric(6, 2))
                                                    .corner_radius(5_u8)
                                                    .show(ui, |ui| {
                                                        ui.label(egui::RichText::new(kind).small());
                                                    });
                                            });
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(format!(
                                                        "Description: {}",
                                                        rule.description
                                                    ))
                                                    .size(13.0),
                                                )
                                                .wrap(),
                                            );
                                            ui.horizontal_wrapped(|ui| {
                                                let can_add = folder.is_some()
                                                    && !downloading
                                                    && self.install_state.integrate_rid.is_none();
                                                let response = ui
                                                    .add_enabled(can_add, mint_text_button(action));
                                                let response =
                                                    if rule.action == PakFixAction::Replace {
                                                        response.on_hover_text("Replace the mod")
                                                    } else {
                                                        response
                                                    };
                                                if response.clicked() {
                                                    selected = Some(index);
                                                }
                                                if ui.add(mint_text_button("Copy URL")).clicked() {
                                                    ui.ctx().copy_text(rule.replacement.clone());
                                                }
                                            });
                                        });
                                });
                            }
                        });
                });
        }
        ui.data_mut(|d| {
            d.insert_temp(key.with("open"), open);
        });
        if let Some(index) = selected {
            let item = scan.items[index].clone();
            let Some(folder) = folder else {
                return;
            };
            if download_job(ui.ctx()).is_some() || self.install_state.integrate_rid.is_some() {
                return;
            }
            let fresh = collect(&self.state.mod_data, profile_name, &self.state.store);
            if self.state.mod_data.active_profile != profile_name
                || !fresh
                    .iter()
                    .any(|current| same_recommendation(current, &item))
            {
                self.status_state.last_action = Some(LastAction::failure(
                    "The recommendation is no longer applicable.".into(),
                ));
                return;
            }
            let (sender, receiver) = std::sync::mpsc::channel();
            let job = DownloadJob {
                folder,
                profile_id: scan.profile_id.clone(),
                item,
                result: std::sync::Arc::new(std::sync::Mutex::new(receiver)),
            };
            let worker_folder = job.folder.clone();
            let rule = job.item.rule;
            let ctx = ui.ctx().clone();
            ui.ctx().data_mut(|d| d.insert_temp(download_job_id(), job));
            self.status_state.last_action = None;
            std::thread::spawn(move || {
                let result = stage_fix(&worker_folder, rule);
                let _ = sender.send(result);
                ctx.request_repaint();
            });
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Use the real filename, but a local source rather than the GitHub URL.
    fn local_fix(rule: &PakFixRule) -> ModSpecification {
        ModSpecification::new(
            fix_destination(std::path::Path::new("mods"), rule)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
        )
    }

    fn apply(data: &mut ModData, name: &str, item: &Recommendation) -> Result<(), String> {
        super::apply(data, name, item, &local_fix(item.rule))
    }

    #[test]
    fn fix_destination_preserves_filename_and_is_local() {
        let (_, item) = recommendation(None, "Enemy Radar Fix");
        let path = fix_destination(std::path::Path::new("mods"), item.rule).unwrap();
        assert_eq!(
            path,
            std::path::Path::new("mods").join("EnemyRadarFix_P.pak")
        );
        assert!(item.rule.is_fix(&local_fix(item.rule)));
        assert!(!local_fix(item.rule).url.contains("://"));
    }

    #[test]
    fn reuse_requires_identical_contents() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, b"two").unwrap();
        assert!(!identical_file(&a, &b).unwrap());
        std::fs::write(&b, b"one").unwrap();
        assert!(identical_file(&a, &b).unwrap());
        std::fs::write(&b, b"ones").unwrap();
        assert!(!identical_file(&a, &b).unwrap());
    }

    fn recommendation(group: Option<&str>, fix: &str) -> (ModConfig, Recommendation) {
        let rule = pak_fix_rules()
            .iter()
            .find(|rule| rule.replacement_name == fix)
            .unwrap();
        let original = ModConfig {
            id: "source".into(),
            spec: ModSpecification::new(
                rule.original
                    .clone()
                    .unwrap_or_else(|| "MEV_5.4_P.pak".into()),
            ),
            description: Some("user note".into()),
            required: true,
            member_id: None,
            enabled: true,
            priority: 7,
        };
        let recommendation = Recommendation {
            group: group.map(str::to_owned),
            mod_id: original.id.clone(),
            source: original.spec.clone(),
            rule,
        };
        (original, recommendation)
    }

    #[test]
    fn recommendations_only_consider_effectively_enabled_sources() {
        let (mut original, _) = recommendation(None, "Enemy Radar Fix");
        let mut data = ModData::default();
        original.enabled = false;
        let mut active = original.clone();
        active.id = "active".into();
        active.enabled = true;
        let mut disabled_group_member = active.clone();
        disabled_group_member.id = "group-member".into();
        let mut overridden_on = original.clone();
        overridden_on.id = "overridden-on".into();
        let mut overrides = MemberOverrides::default();
        overrides.set(&mut disabled_group_member, false);
        overrides.set(&mut overridden_on, true);
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .extend([disabled_group_member, overridden_on]);
        data.profiles.get_mut("default").unwrap().mods.extend([
            ModOrGroup::Individual(original),
            ModOrGroup::Individual(active),
            ModOrGroup::Group {
                id: crate::state::new_id(),
                group_name: "default".into(),
                enabled: true,
                member_overrides: overrides,
            },
        ]);
        let ids = |data: &ModData, enabled_only| {
            entries(data, "default", enabled_only)
                .into_iter()
                .map(|(_, mc)| mc.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(&data, true),
            vec!["active".to_owned(), "overridden-on".to_owned()]
        );
        // Duplicate prevention still sees disabled entries.
        assert_eq!(ids(&data, false).len(), 4);
        let ModOrGroup::Group { enabled, .. } =
            &mut data.profiles.get_mut("default").unwrap().mods[2]
        else {
            panic!()
        };
        *enabled = false;
        assert_eq!(ids(&data, true), vec!["active".to_owned()]);
        assert_eq!(ids(&data, false).len(), 4);
    }

    #[test]
    fn standalone_replacement_preserves_user_state() {
        let (original, item) = recommendation(None, "MEV Fix");
        let mut data = ModData::default();
        data.profiles
            .get_mut("default")
            .unwrap()
            .mods
            .push(ModOrGroup::Individual(original.clone()));
        apply(&mut data, "default", &item).unwrap();
        let ModOrGroup::Individual(mc) = &data.profiles["default"].mods[0] else {
            panic!()
        };
        assert_eq!(mc.id, original.id);
        assert_eq!(mc.priority, original.priority);
        assert_eq!(mc.description, original.description);
        assert_eq!(mc.spec.url, local_fix(item.rule).url);
        assert!(apply(&mut data, "default", &item).is_err());
    }

    #[test]
    fn shared_group_patch_preserves_order_and_effective_overrides() {
        let (mut original, item) = recommendation(Some("default"), "Enemy Radar Fix");
        let mut data = ModData::default();
        let mut overrides = MemberOverrides::default();
        overrides.set(&mut original, false);
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(original.clone());
        data.profiles
            .get_mut("default")
            .unwrap()
            .mods
            .push(ModOrGroup::Group {
                id: crate::state::new_id(),
                group_name: "default".into(),
                enabled: true,
                member_overrides: overrides,
            });
        let mut second = ModProfile::default();
        second.mods.push(ModOrGroup::Group {
            id: crate::state::new_id(),
            group_name: "default".into(),
            enabled: true,
            member_overrides: MemberOverrides::default(),
        });
        data.profiles.insert("second".into(), second);
        apply(&mut data, "default", &item).unwrap();
        let mods = &data.groups["default"].mods;
        assert_eq!(mods.len(), 2);
        assert_eq!(mods[0].spec.url, local_fix(item.rule).url);
        assert_eq!(mods[0].priority, original.priority + 1);
        assert_eq!(mods[1].priority, original.priority);
        assert_eq!(mods[1].id, original.id);
        for (name, expected) in [("default", false), ("second", true)] {
            let ModOrGroup::Group {
                member_overrides, ..
            } = &data.profiles[name].mods[0]
            else {
                panic!()
            };
            assert_eq!(member_overrides.enabled(&mods[0]), expected);
            assert_eq!(member_overrides.enabled(&mods[1]), expected);
        }
    }

    #[test]
    fn standalone_addons_use_one_higher_priority_for_both_patch_actions() {
        for name in ["Enemy Radar Fix", "Ally Outlines Fix"] {
            for priority in [-10, 0, 7, 999] {
                let (mut original, item) = recommendation(None, name);
                original.priority = priority;
                let mut data = ModData::default();
                data.profiles
                    .get_mut("default")
                    .unwrap()
                    .mods
                    .push(ModOrGroup::Individual(original.clone()));
                apply(&mut data, "default", &item).unwrap();
                let mods = &data.profiles["default"].mods;
                let ModOrGroup::Individual(fix) = &mods[0] else {
                    panic!()
                };
                let ModOrGroup::Individual(source) = &mods[1] else {
                    panic!()
                };
                assert_eq!(fix.priority, priority + 1);
                assert_eq!(source.priority, priority);
                assert_eq!(fix.spec.url, local_fix(item.rule).url);
            }
        }
    }

    #[test]
    fn addon_priority_overflow_does_not_change_profile() {
        let (mut original, item) = recommendation(None, "Enemy Radar Fix");
        original.priority = i32::MAX;
        let mut data = ModData::default();
        data.profiles
            .get_mut("default")
            .unwrap()
            .mods
            .push(ModOrGroup::Individual(original));
        assert!(apply(&mut data, "default", &item).is_err());
        assert_eq!(data.profiles["default"].mods.len(), 1);
    }

    #[test]
    fn duplicate_in_another_profile_blocks_shared_group_mutation() {
        let (original, item) = recommendation(Some("default"), "Enemy Radar Fix");
        let mut data = ModData::default();
        data.groups
            .get_mut("default")
            .unwrap()
            .mods
            .push(original.clone());
        let group = || ModOrGroup::Group {
            id: crate::state::new_id(),
            group_name: "default".into(),
            enabled: true,
            member_overrides: MemberOverrides::default(),
        };
        data.profiles.get_mut("default").unwrap().mods.push(group());
        let mut second = ModProfile::default();
        second.mods.push(group());
        second.mods.push(ModOrGroup::Individual(
            patch_config(&original, &local_fix(item.rule)).unwrap(),
        ));
        data.profiles.insert("second".into(), second);
        assert!(apply(&mut data, "default", &item).is_err());
        assert_eq!(data.groups["default"].mods.len(), 1);
    }
}
