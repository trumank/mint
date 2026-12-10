//! Profile-scoped recommendations for direct additions and imported groups/profiles.
use super::pak_fix_identity::{
    FixVersion, Identities, PakFixScan, Revision, git_blob, scan as scan_identities,
    version as fix_version,
};
use crate::gui::*;
use mint_lib::mod_replacements::{GameBranch, PakFixAction, PakFixRule, pak_fix_rules};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, OnceLock};

#[derive(Clone)]
struct Recommendation {
    group: Option<String>,
    mod_id: String,
    source: ModSpecification,
    rule: &'static PakFixRule,
    update: bool,
}

#[derive(Clone)]
struct Scan {
    revision: Revision,
    generation: RequestID,
    profile_id: String,
    items: Vec<Recommendation>,
}

// A mutable upstream listing is only an existence gate. Downloads still use
// the immutable catalogue URL and its expected Git blob identity and size.
const UPSTREAM_CONTENTS: &str =
    "https://api.github.com/repos/Elytras/drg-pakfixes/contents?ref=main";
const UPSTREAM_MAX_AGE: Duration = Duration::from_secs(300);

type UpstreamFiles = Arc<HashSet<String>>;
type LocalFixes = HashMap<String, PathBuf>;

#[derive(Clone)]
struct AvailableFixes {
    upstream: UpstreamFiles,
    local: Arc<LocalFixes>,
}

#[derive(Clone)]
struct UpstreamCheck {
    generation: RequestID,
    folder: Option<PathBuf>,
    started: Instant,
    result: Arc<OnceLock<Result<AvailableFixes, String>>>,
}

#[derive(serde::Deserialize)]
struct UpstreamEntry {
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

fn upstream_paths(entries: Vec<UpstreamEntry>) -> HashSet<String> {
    entries
        .into_iter()
        .filter(|entry| entry.kind == "file")
        .map(|entry| entry.path)
        .collect()
}

async fn fetch_upstream_files() -> Result<UpstreamFiles, String> {
    let client = reqwest::Client::builder()
        .user_agent("mintfixed")
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(UPSTREAM_CONTENTS)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| error.to_string())?;
    let entries = response
        .json::<Vec<UpstreamEntry>>()
        .await
        .map_err(|error| error.to_string())?;
    Ok(Arc::new(upstream_paths(entries)))
}

fn upstream_has_fix(rule: &PakFixRule, files: &HashSet<String>) -> bool {
    rule.replacement
        .strip_prefix("https://github.com/Elytras/drg-pakfixes/raw/")
        .and_then(|url| url.split_once('/'))
        .is_some_and(|(_, path)| files.contains(path))
}

// Discover loose files before displaying recommendations. Only exact current
// blob identities qualify for reuse, even if the PAK has been renamed.
fn scan_local_fixes(
    folder: Option<&std::path::Path>,
    rules: &[PakFixRule],
) -> Result<LocalFixes, String> {
    let Some(folder) = folder else {
        return Ok(HashMap::new());
    };
    let folder = folder
        .canonicalize()
        .map_err(|error| format!("Invalid local mods folder: {error}"))?;
    let entries = std::fs::read_dir(&folder)
        .map_err(|error| format!("Could not read local mods folder: {error}"))?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry.file_type().is_ok_and(|kind| kind.is_file())
            && entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pak"))
        {
            paths.push(entry.path());
        }
    }
    paths.sort();
    let mut found = HashMap::new();
    for path in paths {
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file()
            || !rules.iter().any(|rule| rule.blob.size == metadata.len())
        {
            continue;
        }
        let Ok((oid, size)) = git_blob(&path) else {
            continue;
        };
        if let Some(rule) = rules
            .iter()
            .find(|rule| rule.blob.oid == oid && rule.blob.size == size)
        {
            // Prefer the canonical filename when both it and a renamed copy
            // exist; otherwise keep the first deterministic matching path.
            if path == fix_destination(&folder, rule)? {
                found.insert(oid, path);
            } else {
                found.entry(oid).or_insert(path);
            }
        }
    }
    Ok(found)
}

fn unverified_named_fix(
    rule: &PakFixRule,
    spec: &ModSpecification,
    identities: &Identities,
) -> bool {
    !spec.url.starts_with("http://")
        && !spec.url.starts_with("https://")
        && rule.is_fix(spec)
        && fix_version(rule, spec, identities).is_none()
}

fn upstream_check_key() -> egui::Id {
    egui::Id::new("elytras-pak-fix-upstream-check")
}

fn clear_upstream_check(ui: &Ui) {
    ui.data_mut(|data| data.remove::<UpstreamCheck>(upstream_check_key()));
}

// Do not block the GUI, query on each frame, or recommend unconfirmed files.
// A new scan gets a new check; a long-lived scan is refreshed periodically.
fn available_fixes(
    ui: &mut Ui,
    generation: RequestID,
    folder: Option<&PathBuf>,
) -> Option<AvailableFixes> {
    let key = upstream_check_key();
    let check = ui
        .data(|data| data.get_temp::<UpstreamCheck>(key))
        .filter(|check| {
            check.generation == generation
                && check.folder.as_ref() == folder
                && !(check.result.get().is_some_and(Result::is_ok)
                    && check.started.elapsed() >= UPSTREAM_MAX_AGE)
        })
        .unwrap_or_else(|| {
            let check = UpstreamCheck {
                generation,
                folder: folder.cloned(),
                started: Instant::now(),
                result: Arc::new(OnceLock::new()),
            };
            let result = check.result.clone();
            let folder = check.folder.clone();
            let ctx = ui.ctx().clone();
            let _handle = tokio::spawn(async move {
                let local = tokio::task::spawn_blocking(move || {
                    scan_local_fixes(folder.as_deref(), pak_fix_rules())
                })
                .await
                .map_err(|error| format!("Local PAK scan failed: {error}"))
                .and_then(|result| result);
                let available = match local {
                    Ok(local) => fetch_upstream_files().await.map(|upstream| AvailableFixes {
                        upstream,
                        local: Arc::new(local),
                    }),
                    Err(error) => Err(error),
                };
                let _ = result.set(available);
                ctx.request_repaint();
            });
            ui.data_mut(|data| data.insert_temp(key, check.clone()));
            check
        });

    match check.result.get() {
        Some(Ok(files)) => {
            ui.ctx()
                .request_repaint_after(UPSTREAM_MAX_AGE.saturating_sub(check.started.elapsed()));
            Some(files.clone())
        }
        Some(Err(error)) => {
            ui.label("Could not verify local or upstream PAK fixes.")
                .on_hover_text(error.as_str());
            if ui.button("Retry PAK check").clicked() {
                clear_upstream_check(ui);
                ui.ctx().request_repaint();
            }
            None
        }
        None => {
            ui.weak("Checking local and upstream PAK fixes...");
            None
        }
    }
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

fn matches_original(rule: &PakFixRule, mc: &ModConfig, store: &ModStore) -> bool {
    let info = store.get_mod_info(&mc.spec);
    let resolved = info
        .as_ref()
        .filter(|info| info.provider == "modio")
        .map(|info| ModSpecification::new(info.resolution.url.0.clone()));
    let version = resolved
        .as_ref()
        .and_then(|spec| store.get_version_name(spec));
    rule.matches(
        &mc.spec,
        info.as_ref().map(|info| info.name.as_str()),
        resolved.as_ref(),
        version.as_deref(),
    )
}

fn collect(
    data: &ModData,
    name: &str,
    store: &ModStore,
    identities: &Identities,
) -> Vec<Recommendation> {
    let all_entries = entries(data, name, false);
    let enabled = entries(data, name, true);
    let mut outstanding = Vec::new();
    let mut result = Vec::new();
    for rule in pak_fix_rules()
        .iter()
        .filter(|rule| rule.branch == GameBranch::Release)
    {
        // A manually added, same-named but unknown revision is not proof of
        // identity. Avoid offering a second copy until the conflict is resolved.
        if all_entries
            .iter()
            .any(|(_, mc)| unverified_named_fix(rule, &mc.spec, identities))
        {
            continue;
        }
        let installed: Vec<_> = all_entries
            .iter()
            .filter_map(|(group, mc)| {
                fix_version(rule, &mc.spec, identities).map(|version| (*group, *mc, version))
            })
            .collect();
        if installed.is_empty() {
            outstanding.push(rule);
        } else if let [(group, mc, FixVersion::Previous)] = installed.as_slice()
            && (rule.action == PakFixAction::Replace
                || enabled.iter().any(|(_, original)| {
                    fix_version(rule, &original.spec, identities).is_none()
                        && matches_original(rule, original, store)
                }))
        {
            // Only a recognized previous blob may be upgraded. Multiple copies
            // are ambiguous and should be resolved manually first.
            result.push(Recommendation {
                group: group.map(str::to_owned),
                mod_id: mc.id.clone(),
                source: mc.spec.clone(),
                rule,
                update: true,
            });
        }
    }
    if outstanding.is_empty() {
        return result;
    }
    let mut seen = HashSet::new();
    for (group, mc) in enabled {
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
                    update: false,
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
    identities: &Identities,
) -> Result<(), String> {
    let rule = item.rule;
    if item.update && fix_version(rule, &item.source, identities) != Some(FixVersion::Previous) {
        return Err("The previous fix is no longer recognized; refusing to update it.".into());
    }
    // A shared group is referenced by multiple profiles. Refuse to introduce
    // a duplicate in any of those profiles, not merely the displayed one.
    for name in data.profiles.keys() {
        let affected = name == profile_name || item.group.as_ref().is_some_and(|group| {
            data.profiles[name].mods.iter().any(|entry| matches!(entry, ModOrGroup::Group { group_name, .. } if group_name == group))
        });
        if affected
            && entries(data, name, false).iter().any(|(group, mc)| {
                let target = item.update
                    && *group == item.group.as_deref()
                    && mc.id == item.mod_id
                    && mc.spec == item.source;
                !target
                    && (fix_version(rule, &mc.spec, identities).is_some()
                        || unverified_named_fix(rule, &mc.spec, identities))
            })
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
        if item.update || rule.action == PakFixAction::Replace {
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
        if item.update || rule.action == PakFixAction::Replace {
            original.spec = local_spec.clone();
        } else {
            let patch = patch_config(original, local_spec)?;
            profile.mods.insert(index, ModOrGroup::Individual(patch));
        }
    }
    Ok(())
}

// A single request owned by the app, not egui temporary data. Cancellation is
// cooperative: the request stays busy until its blocking worker has returned.
const MAX_FIX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug)]
struct StagedFix {
    file: tempfile::NamedTempFile,
    destination: PathBuf,
    reuse_existing: bool,
}

#[derive(Clone, Default)]
struct DownloadProgress {
    cancelled: std::sync::Arc<AtomicBool>,
    bytes: std::sync::Arc<AtomicU64>,
}

impl DownloadProgress {
    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(AtomicOrdering::Relaxed) {
            Err("PAK fix download cancelled.".into())
        } else {
            Ok(())
        }
    }
}

pub(in crate::gui) struct DownloadJob {
    folder: PathBuf,
    profile_id: String,
    revision: Revision,
    item: Recommendation,
    progress: DownloadProgress,
    ctx: egui::Context,
}

#[derive(Debug)]
pub struct PakFixDownload {
    rid: RequestID,
    result: Result<(StagedFix, Identities), String>,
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

fn stage_fix(
    folder: &std::path::Path,
    rule: &PakFixRule,
    progress: &DownloadProgress,
    local_only: bool,
) -> Result<StagedFix, String> {
    use std::io::{Read, Write};
    progress.check()?;
    let folder = folder
        .canonicalize()
        .map_err(|e| format!("Invalid local mods folder: {e}"))?;
    if !folder.is_dir() {
        return Err("Configure an existing local mods folder in Settings.".into());
    }
    if rule.blob.size == 0 || rule.blob.size > MAX_FIX_BYTES {
        return Err("Invalid pinned PAK fix size.".into());
    }
    let local = scan_local_fixes(Some(&folder), std::slice::from_ref(rule))?
        .remove(&rule.blob.oid);
    if local_only && local.is_none() {
        return Err("The verified local PAK is no longer available. Recheck files.".into());
    }
    progress.check()?;
    let mut destination = match &local {
        Some(path) => path.clone(),
        None => fix_destination(&folder, rule)?,
    };
    let mut file = tempfile::NamedTempFile::new_in(&folder).map_err(|e| e.to_string())?;
    let source: Box<dyn Read> = if let Some(path) = &local {
        Box::new(std::fs::File::open(path).map_err(|e| e.to_string())?)
    } else {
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
            .is_some_and(|len| len != rule.blob.size)
        {
            return Err("PAK fix size does not match the pinned Git blob.".into());
        }
        Box::new(response)
    };
    let mut response = source.take(rule.blob.size + 1);
    let mut buffer = [0; 64 * 1024];
    let mut size = 0_u64;
    loop {
        progress.check()?;
        let count = response
            .read(&mut buffer)
            .map_err(|e| format!("Could not read PAK fix: {e}"))?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if size > rule.blob.size {
            return Err("PAK fix exceeds expected size.".into());
        }
        file.as_file_mut()
            .write_all(&buffer[..count])
            .map_err(|e| e.to_string())?;
        progress.bytes.store(size, AtomicOrdering::Relaxed);
    }
    progress.check()?;
    if size != rule.blob.size {
        return Err("Incomplete PAK fix download.".into());
    }
    file.as_file_mut().flush().map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    let (oid, size) = git_blob(file.path()).map_err(|e| e.to_string())?;
    if oid != rule.blob.oid || size != rule.blob.size {
        return Err("Downloaded PAK does not match the pinned Git blob.".into());
    }
    repak::PakBuilder::new()
        .reader(&mut std::io::BufReader::new(
            file.reopen().map_err(|e| e.to_string())?,
        ))
        .map_err(|e| format!("Downloaded file is not a readable PAK: {e}"))?;
    progress.check()?;

    // Keep the old file (possibly referenced by other profiles or undo history).
    // If the canonical filename is occupied by different bytes, use a stable
    // content-qualified name in the same configured local mods folder.
    let reusable = |path: &std::path::Path| -> Result<Option<bool>, String> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => identical_file(file.path(), path)
                .map(Some)
                .map_err(|e| e.to_string()),
            Ok(_) => Ok(Some(false)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    };
    if local.is_some() && reusable(&destination)? != Some(true) {
        return Err("The verified local PAK changed during preparation. Recheck files.".into());
    }
    if reusable(&destination)? == Some(false) {
        let stem = destination
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|name| name.strip_suffix("_P.pak"))
            .ok_or("Invalid fix filename")?;
        destination = folder.join(format!("{stem}_{}_P.pak", rule.blob.oid));
    }
    let reuse_existing = match reusable(&destination)? {
        Some(true) => true,
        Some(false) => {
            return Err(format!(
                "{} already exists with different contents. No file was overwritten.",
                destination.display()
            ));
        }
        None => false,
    };
    progress.check()?;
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
        && a.update == b.update
}

fn show_pak_fix_confirmation(ctx: &egui::Context) {
    let id = egui::Id::new("elytras-pak-fix-added");
    let Some(message) = ctx.data(|data| data.get_temp::<String>(id)) else {
        return;
    };
    let mut open = true;
    let mut dismissed = false;
    egui::Window::new("PAK fix")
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

impl PakFixDownload {
    pub(in crate::gui) fn receive(self, app: &mut App) {
        if !app
            .install_state
            .pak_fix_download
            .as_ref()
            .is_some_and(|job| job.rid == self.rid)
        {
            return; // Stale request completion; dropping it also drops the temp file.
        }
        let job = app.install_state.pak_fix_download.take().unwrap().state;
        let ctx = job.ctx.clone();
        // A cancelled blocking task is kept busy until it has actually stopped.
        let result = job.progress.check().and(self.result).and_then(|(staged, identities)| {
            if !app.state.config.elytras_pak_fix_recommendations
                || app.state.config.local_mod_folder.as_ref() != Some(&job.folder)
                || !app.can_start_pak_fix_download()
            {
                return Err("Fix addition cancelled: settings changed or another operation started.".into());
            }
            let profile_name = app.state.mod_data.active_profile.clone();
            let revision = (app.state.mod_data.revision(), app.state.store.metadata_revision());
            if revision != job.revision
                || app.state.mod_data.profiles.get(&profile_name).is_none_or(|p| p.id != job.profile_id)
                || !collect(&app.state.mod_data, &profile_name, &app.state.store, &identities)
                    .iter().any(|item| same_recommendation(item, &job.item))
            {
                return Err("Fix addition cancelled: the original profile or recommendation changed.".into());
            }
            let path = staged.destination.to_str().ok_or("Unsupported local PAK path.")?.to_owned();
            let local_spec = ModSpecification::new(path);
            let before = app.state.mod_data.deref().deref().clone();
            let mut next = before.clone();
            apply(&mut next, &profile_name, &job.item, &local_spec, &identities)?;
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
            *app.state.mod_data.deref_mut().deref_mut() = next;
            if let Err(error) = app.state.mod_data.save() {
                *app.state.mod_data.deref_mut().deref_mut() = before;
                if created && let Err(cleanup) = std::fs::remove_file(&staged.destination) {
                    return Err(format!("Could not save mod list: {error}; could not remove downloaded PAK: {cleanup}"));
                }
                return Err(format!("Could not save mod list: {error}"));
            }
            let store = app.state.store.clone();
            let refresh_ctx = ctx.clone();
            std::thread::spawn(move || {
                store.refresh_local_files(&[local_spec]);
                refresh_ctx.request_repaint();
            });
            Ok(format!("{} {} in {}", if created { "Downloaded" } else { "Reused" }, job.item.rule.replacement_name, staged.destination.display()))
        });
        app.install_state.pak_fix_identities = None;
        app.status_state.last_action = Some(match result {
            Ok(message) => {
                let confirmation = format!(
                    "{} was {} successfully.",
                    job.item.rule.replacement_name,
                    if job.item.update { "updated" } else { "added" }
                );
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new("elytras-pak-fix-added"), confirmation)
                });
                LastAction::success(message)
            }
            Err(error) => LastAction::failure(error),
        });
        ctx.request_repaint();
    }
}

impl App {
    pub(in crate::gui) fn pak_fix_downloading(&self) -> bool {
        self.install_state.pak_fix_download.is_some()
    }

    fn can_start_pak_fix_download(&self) -> bool {
        self.consolidation.is_none()
            && !self.pak_fix_downloading()
            && self.install_state.integrate_rid.is_none()
            && self.install_state.update_rid.is_none()
            && self.lint_state.lint_rid.is_none()
            && self.update_state.self_update_rid.is_none()
            && self.resolve_state.resolve_mod_rid.is_none()
            && self.resolve_state.pending_replacement_addition.is_none()
            && self.pending_group_files == 0
            && !self.needs_restart
    }

    pub(in crate::gui) fn show_pak_fix_download_progress(&mut self, ui: &mut Ui) {
        let Some(job) = &self.install_state.pak_fix_download else {
            return;
        };
        let progress = &job.state.progress;
        let cancelled = progress.cancelled.load(AtomicOrdering::Relaxed);
        if ui
            .add_enabled(
                !cancelled,
                mint_text_button(if cancelled {
                    "Cancelling..."
                } else {
                    "Cancel fix download"
                }),
            )
            .clicked()
        {
            progress.cancelled.store(true, AtomicOrdering::Relaxed);
        }
        let bytes = progress.bytes.load(AtomicOrdering::Relaxed);
        let total = job.state.item.rule.blob.size;
        ui.add(
            egui::ProgressBar::new((bytes as f32 / total.max(1) as f32).min(1.0))
                .desired_width(110.0)
                .show_percentage(),
        );
        ui.ctx().request_repaint_after(Duration::from_millis(150));
    }

    pub(in crate::gui) fn poll_pak_fix_download(&mut self, ctx: &egui::Context) {
        show_pak_fix_confirmation(ctx);
    }

    pub(in crate::gui) fn show_pak_fix_recommendations(&mut self, ui: &mut Ui, profile_name: &str) {
        let Some(profile) = self.state.mod_data.profiles.get(profile_name) else {
            return;
        };
        let profile_id = profile.id.clone();
        let key = ui.make_persistent_id(("pak-fix-recommendations", &profile_id));
        if !self.state.config.elytras_pak_fix_recommendations {
            clear_upstream_check(ui);
            self.install_state.pak_fix_identities = None;
            ui.data_mut(|d| d.insert_temp(key.with("open"), false));
            return;
        }
        let revision = (
            self.state.mod_data.revision(),
            self.state.store.metadata_revision(),
        );
        if self
            .install_state
            .pak_fix_identities
            .as_ref()
            .is_none_or(|snapshot| snapshot.revision != revision)
        {
            if self.consolidation.is_none()
                && self.install_state.pak_fix_scan.is_none()
                && !self.pak_fix_downloading()
            {
                PakFixScan::send(self, ui.ctx(), revision);
            }
            ui.weak("Checking PAK fixes...");
            return;
        }
        let snapshot = self.install_state.pak_fix_identities.as_ref().unwrap();
        let generation = snapshot.rid;
        let identities = match &snapshot.result {
            Ok(ids) => ids,
            Err(error) => {
                ui.label(error);
                if ui.button("Retry PAK check").clicked() {
                    self.install_state.pak_fix_identities = None;
                }
                return;
            }
        };
        let scan = ui
            .data(|d| d.get_temp::<Scan>(key.with("scan")))
            .filter(|scan| {
                scan.revision == revision
                    && scan.generation == generation
                    && scan.profile_id == profile_id
            })
            .unwrap_or_else(|| {
                let scan = Scan {
                    revision,
                    generation,
                    profile_id: profile_id.clone(),
                    items: collect(
                        &self.state.mod_data,
                        profile_name,
                        &self.state.store,
                        identities,
                    ),
                };
                ui.data_mut(|d| d.insert_temp(key.with("scan"), scan.clone()));
                scan
            });
        if scan.items.is_empty() {
            ui.data_mut(|d| d.insert_temp(key.with("open"), false));
            return;
        }
        let folder = self.state.config.local_mod_folder.clone();
        let Some(available) = available_fixes(ui, generation, folder.as_ref()) else {
            return;
        };
        let mut scan = scan;
        scan.items
            .retain(|item| upstream_has_fix(item.rule, &available.upstream));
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
        // Rendering must not probe the filesystem. The download worker
        // canonicalizes and validates this directory before network I/O.
        let downloading = self.pak_fix_downloading();
        let mut selected = None;
        let mut recheck = false;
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
                        if ui.add_enabled(!downloading, mint_text_button("Recheck files")).clicked() {
                            recheck = true;
                        }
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
                                    let local = available.local.contains_key(&rule.blob.oid);
                                    let (kind, action) = if local {
                                        ("Local file available", "Use local fix")
                                    } else if item.update {
                                        ("Update available", "Update fix PAK")
                                    } else {
                                        match rule.action {
                                            PakFixAction::Replace => ("Replacement", "Replace mod"),
                                            PakFixAction::PatchAbove | PakFixAction::PatchAnywhere => ("Add-on patch", "Add fix PAK"),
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
                                                let can_add = folder.is_some() && self.can_start_pak_fix_download();
                                                let response = ui
                                                    .add_enabled(can_add, mint_text_button(action));
                                                let response =
                                                    if item.update {
                                                        response.on_hover_text("Update this entry; the old file is kept on disk")
                                                    } else if rule.action == PakFixAction::Replace {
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
        if recheck && selected.is_none() {
            clear_upstream_check(ui);
            self.install_state.pak_fix_identities = None;
            ui.ctx().request_repaint();
            return;
        }
        if let Some(index) = selected {
            let item = scan.items[index].clone();
            let Some(folder) = folder else {
                return;
            };
            if !self.can_start_pak_fix_download() {
                return;
            }
            let fresh = collect(
                &self.state.mod_data,
                profile_name,
                &self.state.store,
                identities,
            );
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
            let revision = (
                self.state.mod_data.revision(),
                self.state.store.metadata_revision(),
            );
            let specs = crate::mod_identity::all_specs(&self.state.mod_data);
            let rid = self.request_counter.next();
            let progress = DownloadProgress::default();
            let worker_progress = progress.clone();
            let worker_folder = folder.clone();
            let rule = item.rule;
            let local_only = available.local.contains_key(&rule.blob.oid);
            let ctx = ui.ctx().clone();
            let worker_ctx = ctx.clone();
            let tx = self.tx.clone();
            let handle = tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    let staged = stage_fix(&worker_folder, rule, &worker_progress, local_only)?;
                    worker_progress.check()?;
                    let identities = scan_identities(&specs);
                    worker_progress.check()?;
                    Ok((staged, identities))
                })
                .await
                .unwrap_or_else(|err| Err(format!("PAK fix worker failed: {err}")));
                let _ = tx
                    .send(message::Message::PakFixDownload(PakFixDownload {
                        rid,
                        result,
                    }))
                    .await;
                worker_ctx.request_repaint();
            });
            self.install_state.pak_fix_download = Some(MessageHandle {
                rid,
                handle,
                state: DownloadJob {
                    folder,
                    profile_id: scan.profile_id.clone(),
                    revision,
                    item,
                    progress,
                    ctx,
                },
            });
            self.status_state.last_action = None;
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_listing_only_accepts_existing_exact_paths() {
        let (_, item) = recommendation(None, "Enemy Radar Fix");
        let files = upstream_paths(
            serde_json::from_str(
                r#"[{"path":"EnemyRadarFix_P.pak","type":"file"},
                    {"path":"CD2FrozenFix_P.pak","type":"dir"},
                    {"path":"experimental/CombinedPresetsFix_P.pak","type":"file"}]"#,
            )
            .unwrap(),
        );
        assert!(upstream_has_fix(item.rule, &files));
        let (_, removed) = recommendation(None, "CD2 Frozen Fix");
        assert!(!upstream_has_fix(removed.rule, &files));
        let (_, moved) = recommendation(None, "Combined Presets Fix");
        assert!(!upstream_has_fix(moved.rule, &files));
        assert!(!upstream_has_fix(item.rule, &HashSet::new()));
    }

    #[test]
    fn upstream_filter_applies_to_new_fixes_and_updates_without_changing_pins() {
        let (_, mut item) = recommendation(None, "Enemy Radar Fix");
        let pinned = item.rule.replacement.clone();
        let blob = item.rule.blob.oid.clone();
        let mut update = item.clone();
        update.update = true;
        let mut items = vec![item.clone(), update];
        let files = HashSet::from(["EnemyRadarFix_P.pak".to_owned()]);
        items.retain(|entry| upstream_has_fix(entry.rule, &files));
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|entry| entry.rule.replacement == pinned));
        assert!(items.iter().all(|entry| entry.rule.blob.oid == blob));
        items.retain(|entry| upstream_has_fix(entry.rule, &HashSet::new()));
        assert!(items.is_empty());
        item.update = true;
        assert!(!upstream_has_fix(item.rule, &HashSet::new()));
    }

    #[test]
    fn local_scan_detects_renamed_current_pak_and_prefers_canonical_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (_, item) = recommendation(None, "Combined Presets Fix");
        let mut rule = item.rule.clone();
        let renamed = dir.path().join("manual-download.PAK");
        std::fs::write(&renamed, b"known contents").unwrap();
        let (oid, size) = git_blob(&renamed).unwrap();
        rule.blob.oid = oid.clone();
        rule.blob.size = size;
        let canonical = fix_destination(dir.path(), &rule).unwrap();
        std::fs::write(&canonical, b"wrong contents").unwrap();
        let scan = || scan_local_fixes(Some(dir.path()), std::slice::from_ref(&rule)).unwrap();
        assert_eq!(scan()[&oid], renamed.canonicalize().unwrap());
        std::fs::copy(&renamed, &canonical).unwrap();
        assert_eq!(scan()[&oid], canonical.canonicalize().unwrap());
        std::fs::remove_file(renamed).unwrap();
        std::fs::write(canonical, b"wrong contents").unwrap();
        assert!(scan().is_empty());
    }

    #[test]
    fn unverified_manual_profile_fix_is_a_conflict_not_an_identity() {
        let (_, item) = recommendation(None, "Combined Presets Fix");
        let spec = local_fix(item.rule);
        assert!(unverified_named_fix(item.rule, &spec, &HashMap::new()));
        let identities = HashMap::from([(spec.url.clone(), item.rule.blob.oid.clone())]);
        assert!(!unverified_named_fix(item.rule, &spec, &identities));
        assert!(!unverified_named_fix(
            item.rule,
            &ModSpecification::new("other.pak".into()),
            &HashMap::new(),
        ));
    }

    #[test]
    fn local_only_action_never_downloads_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let (_, item) = recommendation(None, "Combined Presets Fix");
        let error = stage_fix(dir.path(), item.rule, &DownloadProgress::default(), true)
            .unwrap_err();
        assert!(error.contains("verified local PAK is no longer available"));
    }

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
        let spec = local_fix(item.rule);
        let identities = HashMap::from([(spec.url.clone(), item.rule.blob.oid.clone())]);
        super::apply(data, name, item, &spec, &identities)
    }

    #[test]
    fn updates_only_known_previous_blob_and_preserves_entry_state() {
        let (mut original, mut item) = recommendation(None, "Enemy Radar Fix");
        let mut updated_rule = item.rule.clone();
        let old_oid = "a".repeat(40);
        updated_rule
            .previous_blobs
            .push(mint_lib::mod_replacements::PakFixBlob {
                oid: old_oid.clone(),
                size: 100,
            });
        item.rule = Box::leak(Box::new(updated_rule));
        original.spec = ModSpecification::new("/mods/renamed-old-fix.pak".into());
        original.enabled = false;
        item.source = original.spec.clone();
        item.update = true;
        let mut data = ModData::default();
        data.profiles
            .get_mut("default")
            .unwrap()
            .mods
            .push(ModOrGroup::Individual(original.clone()));
        let spec = local_fix(item.rule);
        assert!(super::apply(&mut data, "default", &item, &spec, &HashMap::new()).is_err());
        let identities = HashMap::from([(original.spec.url.clone(), old_oid)]);
        super::apply(&mut data, "default", &item, &spec, &identities).unwrap();
        assert_eq!(data.profiles["default"].mods.len(), 1);
        let ModOrGroup::Individual(mc) = &data.profiles["default"].mods[0] else {
            panic!()
        };
        assert_eq!(mc.id, original.id);
        assert_eq!(mc.priority, original.priority);
        assert_eq!(mc.enabled, original.enabled);
        assert_eq!(mc.description, original.description);
        assert_eq!(mc.spec, spec);
    }

    #[test]
    fn download_rejects_deleted_local_mod_folder_before_network() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("mods");
        std::fs::create_dir(&folder).unwrap();
        std::fs::remove_dir(&folder).unwrap();
        let (_, item) = recommendation(None, "Enemy Radar Fix");
        let error = stage_fix(&folder, item.rule, &DownloadProgress::default(), false).unwrap_err();
        assert!(error.starts_with("Invalid local mods folder:"), "{error}");
        assert!(!folder.exists());
    }

    #[test]
    fn download_rejects_local_mod_folder_replaced_by_file_before_network() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("mods");
        std::fs::write(&folder, b"keep me").unwrap();
        let (_, item) = recommendation(None, "Enemy Radar Fix");
        let error = stage_fix(&folder, item.rule, &DownloadProgress::default(), false).unwrap_err();
        assert!(error.contains("existing local mods folder"), "{error}");
        assert_eq!(std::fs::read(&folder).unwrap(), b"keep me");
    }

    #[test]
    fn cancellation_is_checked_before_commit() {
        let progress = DownloadProgress::default();
        assert!(progress.check().is_ok());
        progress.cancelled.store(true, AtomicOrdering::Relaxed);
        assert!(progress.check().is_err());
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
            update: false,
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
