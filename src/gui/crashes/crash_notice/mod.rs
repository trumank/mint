//! Detect BP-Crash-Reporter crash reports on Mintfixed startup.
//! Keep this independent of the reporter installer and the in-game hook.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::state::State;
use mint_lib::DRGInstallation;

const MAX_REPORT_READ: u64 = 128 * 1024;
const MAX_ATTRIBUTION_READ: u64 = 32 * 1024 * 1024;
const MAX_STARTUP_SCAN: usize = 50;
const SEEN_FILE: &str = "bpcrash-last-acknowledged.txt";
const ATTRIBUTION_MARKER: &str = "--- mintfixed mod attribution (bpcrash.exe) ---";
const BITFIX_MARKER: &str = "--- bitfix patches (written by bpcrash.exe from bitfix.txt) ---";
const BLUEPRINT_MARKER: &str = "--- blueprint function compatibility (mintfixed) ---";
const PAK_COMPAT_MARKER: &str = "--- blueprint compatibility (bpcrash.exe, from the paks) ---";
const STATIC_MARKER: &str = "--- static Blueprint symbol evidence (bpcrash.exe) ---";

#[derive(Clone, Debug, PartialEq, Eq)]
enum ModAttribution {
    Pending,
    Unavailable,
    NoMatch,
    Candidates(Vec<String>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ReportInfo {
    version: Option<String>,
    detail: Option<String>,
    compatibility: Vec<String>,
    static_evidence: StaticEvidence,
}

#[derive(Clone)]
pub(in crate::gui) struct RecentCrash {
    path: PathBuf,
    seen_file: PathBuf,
    name: String,
    timestamp: String,
    attribution: ModAttribution,
    bitfix: Vec<String>,
    info: ReportInfo,
    open_error: Option<String>,
}

/// Only look inside the selected DRG installation; never scan arbitrary folders.
/// A report is acknowledged when the user closes the popup or clicks Dismiss.
pub(in crate::gui) fn find_recent_unseen(state: &State) -> Option<RecentCrash> {
    let pak = state.config.drg_pak_path.as_deref()?;
    let installation = DRGInstallation::from_pak_path(pak).ok()?;
    let reports_dir = installation.binaries_directory().join("mintfixed-bpcrash");
    let seen_file = state.dirs.data_dir.join(SEEN_FILE);
    find_latest_unseen_report(&reports_dir, &seen_file)
}

fn find_latest_unseen_report(reports_dir: &Path, seen_file: &Path) -> Option<RecentCrash> {
    // Names contain the reporter's local timestamp, so lexical ordering
    // ignores the later modification time caused by post-exit triage. Walk
    // newest first and stop at the first real crash: every game start writes
    // two self-test reports, so opening the whole folder grows without bound.
    let mut names = report_paths(reports_dir);
    names.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    // Only the newest names count as "recent"; a crash behind more
    // than this many later reports (about 25 clean game starts) is not shown.
    let latest = names
        .into_iter()
        .take(MAX_STARTUP_SCAN)
        .find_map(|(name, path)| {
            let file = std::fs::File::open(&path).ok()?;
            let mut bytes = Vec::new();
            file.take(MAX_REPORT_READ).read_to_end(&mut bytes).ok()?;
            let body = String::from_utf8_lossy(&bytes);
            if !is_crash_report(&body) {
                return None;
            }
            Some((name, path))
        });
    let (name, path) = latest?;
    // Full path disambiguates multiple DRG installations using the same appdata.
    let id = path.to_string_lossy();
    if std::fs::read_to_string(seen_file)
        .ok()
        .is_some_and(|seen| seen.trim() == id.as_ref() as &str)
    {
        return None;
    }
    let (attribution, bitfix, info) = read_attributions(&path);
    Some(RecentCrash {
        timestamp: format_report_timestamp(&name).unwrap_or_else(|| name.clone()),
        name,
        attribution,
        bitfix,
        info,
        path,
        seen_file: seen_file.to_path_buf(),
        open_error: None,
    })
}

fn read_attributions(path: &Path) -> (ModAttribution, Vec<String>, ReportInfo) {
    let Ok(file) = std::fs::File::open(path) else {
        return (ModAttribution::Pending, Vec::new(), ReportInfo::default());
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_ATTRIBUTION_READ + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return (ModAttribution::Pending, Vec::new(), ReportInfo::default());
    }
    if bytes.len() as u64 > MAX_ATTRIBUTION_READ {
        // Keep the basic error description even if attribution exceeds its size limit.
        let header = String::from_utf8_lossy(&bytes[..MAX_REPORT_READ as usize]);
        let complete = header
            .rsplit_once('\n')
            .map_or("", |(complete, _)| complete);
        return (
            ModAttribution::Unavailable,
            Vec::new(),
            ReportInfo {
                detail: parse_crash_detail(complete),
                ..ReportInfo::default()
            },
        );
    }
    let body = String::from_utf8_lossy(&bytes);
    // Ignore a trailing partial line while the reporter appends its findings.
    let complete = body.rsplit_once('\n').map_or("", |(complete, _)| complete);
    (
        parse_mod_attribution(complete),
        parse_bitfix(complete),
        parse_report_info(complete),
    )
}

// Present the reporter's recorded error fields, without interpreting exception codes.
// Assertions take precedence; native exception details and the header reason are fallbacks.
fn parse_crash_detail(body: &str) -> Option<String> {
    if !body.starts_with("=== BPCrashHandler report ===") {
        return None;
    }
    let mut in_header = true;
    let mut in_native = false;
    let mut reason = None;
    let mut code = None;
    let mut access = None;
    for line in body.lines().skip(1).map(str::trim) {
        if line.starts_with("---") {
            in_header = false;
            in_native = line == "--- native context ---";
            continue;
        }
        if !in_header && !in_native {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key.trim() {
            // Older reports and fixtures may put the assertion before any section.
            "assert" => return Some(value.to_owned()),
            "reason" if in_header && reason.is_none() => reason = Some(value),
            "code" if in_native && code.is_none() => code = Some(value),
            "access" if in_native && access.is_none() => access = Some(value),
            _ => {}
        }
    }
    match (code, access) {
        (Some(code), Some(access)) => Some(format!("{code}\nAccess: {access}")),
        (Some(code), None) => Some(code.to_owned()),
        (None, _) => reason.map(str::to_owned),
    }
}

// Translate only the reporter's explicit verdicts. Do not infer a diagnosis from
// package names, stack addresses or the current mod profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct StaticEvidence {
    ownership: Option<String>,
    analysis_seen: bool,
    analysis_verified: bool,
    coverage: Option<String>,
    report_omitted: bool,
    exports: Vec<String>,
    imports: Vec<String>,
    writes: Vec<String>,
    owners: Vec<String>,
}

fn static_evidence_name(value: &str) -> Option<&str> {
    let (name, order) = value.rsplit_once(" (integration_order=")?;
    order.strip_suffix(')')?.parse::<u64>().ok()?;
    let name = name.trim();
    (!name.is_empty() && name.len() <= 4096).then_some(name)
}

fn parse_static_evidence(body: &str) -> StaticEvidence {
    use std::collections::BTreeMap;
    let mut result = StaticEvidence::default();
    let mut section = "";
    let mut analysis_status = None;
    let mut exports = BTreeMap::new();
    let mut imports = BTreeMap::new();
    // A mod field alone is not ownership evidence; require the paired effective status.
    let mut records: BTreeMap<(u8, usize), (bool, Option<&str>)> = BTreeMap::new();
    for line in body.lines().map(str::trim) {
        if line.starts_with("---") {
            section = line;
            if section == STATIC_MARKER {
                result.analysis_seen = true;
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if section == ATTRIBUTION_MARKER && key == "ownership.status" {
            if matches!(value, "verified_current_installation" | "stale" | "invalid") {
                result.ownership = Some(value.to_owned());
            }
            continue;
        }
        if section != STATIC_MARKER {
            continue;
        }
        match key {
            "analysis.ownership" => {
                analysis_status = Some(value);
                if matches!(
                    value,
                    "verified_current_installation" | "stale" | "invalid" | "unavailable"
                ) {
                    result.ownership = Some(value.to_owned());
                }
            }
            "static_mod_evidence.export_definition.omitted"
            | "static_mod_evidence.resolved_import.omitted"
            | "static_write.omitted"
            | "symbol_match.omitted"
            | "frame_map.omitted" => {
                result.report_omitted |= value.parse::<u64>().is_ok_and(|count| count > 0);
            }
            "static_mod_evidence.coverage" => {
                if value.len() <= 128 {
                    result.coverage = Some(value.to_owned());
                }
            }
            _ => {
                for (prefix, group) in [
                    ("static_mod_evidence.export_definition[", &mut exports),
                    ("static_mod_evidence.resolved_import[", &mut imports),
                ] {
                    if let Some(index) = indexed_key(key, prefix, "].mod")
                        && index <= 15
                        && let Some(name) = static_evidence_name(value)
                    {
                        group.insert(index, name);
                    }
                }
                for (kind, prefix, limit) in [
                    (0, "static_write[", 15),
                    (1, "symbol_match[", 15),
                    (2, "frame_map[", 32),
                ] {
                    if let Some(index) = indexed_key(key, prefix, "].ownership")
                        && index <= limit
                    {
                        records.entry((kind, index)).or_default().0 = value == "effective";
                    }
                    if let Some(index) = indexed_key(key, prefix, "].mod")
                        && index <= limit
                        && !value.is_empty()
                        && value.len() <= 4096
                    {
                        records.entry((kind, index)).or_default().1 = Some(value);
                    }
                }
            }
        }
    }
    result.analysis_verified = analysis_status == Some("verified_current_installation");
    if result.analysis_verified {
        fn add(group: &mut Vec<String>, name: &str) {
            if !group.iter().any(|existing| existing == name) {
                group.push(name.to_owned());
            }
        }
        for name in exports.into_values() {
            add(&mut result.exports, name);
        }
        for name in imports.into_values() {
            add(&mut result.imports, name);
        }
        for ((kind, _), (effective, name)) in records {
            if effective && let Some(name) = name {
                if kind == 0 {
                    add(&mut result.writes, name);
                }
                add(&mut result.owners, name);
            }
        }
    }
    result
}

fn parse_report_info(body: &str) -> ReportInfo {
    let mut info = ReportInfo {
        detail: parse_crash_detail(body),
        static_evidence: parse_static_evidence(body),
        ..ReportInfo::default()
    };
    if body.starts_with("=== BPCrashHandler report ===") {
        info.version = body
            .lines()
            .take(8)
            .take_while(|line| !line.trim_start().starts_with("---"))
            .filter_map(|line| line.split_once(':'))
            .find_map(|(key, value)| {
                let value = value.trim();
                (key.trim() == "version" && !value.is_empty() && value.len() <= 128)
                    .then(|| value.to_owned())
            });
    }
    let mut in_compat = false;
    for line in body.lines().map(str::trim) {
        if line.starts_with("---") {
            in_compat = line == PAK_COMPAT_MARKER;
        } else if in_compat
            && let Some((key, value)) = line.split_once(':')
            && key.trim() == "verdict"
        {
            let description = match value.trim() {
                "stale_copy" => "Outdated Blueprint replacement detected.",
                "probable_stale_copy" => "Potential outdated Blueprint replacement.",
                "no_stale_copy_found" => "No stale Blueprint replacement found by the reporter.",
                "parent_package_not_installed" => {
                    "Required parent package not found by the reporter."
                }
                "parent_package_present" => {
                    "Parent package present; possible dependency version mismatch."
                }
                _ => continue,
            };
            if !info.compatibility.iter().any(|item| item == description) {
                info.compatibility.push(description.to_owned());
            }
        }
    }
    info
}

#[cfg(test)]
fn read_mod_attribution(path: &Path) -> ModAttribution {
    read_attributions(path).0
}

#[cfg(test)]
fn read_bitfix(path: &Path) -> Vec<String> {
    read_attributions(path).1
}

/// Only read the reporter's own section, and retain the evidence category.
/// The reporter analyses the crashed session; Mintfixed only presents its findings.
fn parse_bitfix(body: &str) -> Vec<String> {
    body.lines()
        .skip_while(|line| line.trim() != BITFIX_MARKER)
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with("---"))
        .filter_map(|line| line.split_once(':'))
        .filter_map(|(key, value)| {
            let value = value.trim();
            if value.is_empty() {
                return None;
            }
            match key.trim() {
                "observed" => Some(format!("• Patched crash bytes: {value}")),
                "changed" => Some(format!("• Bytes changed since patch: {value}")),
                "near" => Some(format!("• Nearby patch (candidate): {value}")),
                "frame" => Some(format!("• Near raw stack address (candidate): {value}")),
                "verdict" => Some(value.to_owned()),
                _ => None,
            }
        })
        .collect()
}

fn indexed_key(key: &str, prefix: &str, suffix: &str) -> Option<usize> {
    key.strip_prefix(prefix)?
        .strip_suffix(suffix)?
        .parse::<usize>()
        .ok()
        .filter(|index| *index > 0)
}

// The 1.5+ PAK analysis emits names as "name (integration_order N)".
// Strip only a valid numeric suffix so names can be deduplicated against 1.3+ evidence.
fn compatibility_mod_name(value: &str) -> Option<&str> {
    let (name, order) = value.rsplit_once(" (integration_order ")?;
    order.strip_suffix(')')?.parse::<u64>().ok()?;
    let name = name.trim();
    (!name.is_empty()).then_some(name)
}

// Parse all recognized report sections, not only the first attribution block.
// Never trust arbitrary stack text or an explicitly stale/invalid context.
fn parse_mod_attribution(body: &str) -> ModAttribution {
    use std::collections::BTreeMap;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        Other,
        Attribution,
        Blueprint,
        PakCompatibility,
    }

    let mut section = Section::Other;
    let mut status = None;
    let mut snapshot_matches = false;
    let mut ranked = BTreeMap::new();
    let mut blueprint = BTreeMap::new();
    let mut stale = BTreeMap::new();
    let mut relations = BTreeMap::new();
    let mut children = BTreeMap::new();
    let mut parents = BTreeMap::new();
    let mut stale_verdict = false;
    let mut parent_verdict = None;
    let mut compatibility_started = false;
    let mut compatibility_verdict = false;
    for line in body.lines().map(str::trim) {
        if line == PAK_COMPAT_MARKER {
            compatibility_started = true;
        }
        if line.starts_with("---") {
            section = match line {
                ATTRIBUTION_MARKER => Section::Attribution,
                BLUEPRINT_MARKER => Section::Blueprint,
                PAK_COMPAT_MARKER => Section::PakCompatibility,
                _ => Section::Other,
            };
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if value.is_empty() {
            continue;
        }
        match section {
            Section::Attribution => match key {
                "status" => status = Some(value),
                "result.snapshot_crash_match" => {
                    snapshot_matches = value == "installed_pak_size_and_mtime_match";
                }
                _ => {
                    if let Some(index) = indexed_key(key, "rank[", "].mod") {
                        ranked.insert(index, value);
                    }
                }
            },
            Section::Blueprint => {
                if let Some(index) = indexed_key(key, "mod_evidence[", "].name") {
                    blueprint.insert(index, value);
                }
            }
            Section::PakCompatibility => {
                if key == "verdict" {
                    compatibility_verdict = true;
                    match value {
                        "stale_copy" | "probable_stale_copy" => stale_verdict = true,
                        "parent_package_not_installed" => parent_verdict = Some(false),
                        "parent_package_present" => parent_verdict = Some(true),
                        _ => {}
                    }
                } else if let Some(index) = indexed_key(key, "stale_copy[", "].relation") {
                    relations.insert(index, value);
                } else if let Some((package, mod_index)) = key.split_once(".mod[")
                    && let Some(index) = indexed_key(mod_index, "", "]")
                    && let Some(name) = compatibility_mod_name(value)
                {
                    if let Some(package_index) = indexed_key(package, "stale_copy[", "]") {
                        stale.insert((package_index, index), name);
                    } else if let Some(package_index) = indexed_key(package, "child[", "]") {
                        children.insert((package_index, index), name);
                    } else if let Some(package_index) = indexed_key(package, "parent[", "]") {
                        parents.insert((package_index, index), name);
                    }
                }
            }
            Section::Other => {}
        }
    }

    // In the no-assets case, the reporter has already validated the context but
    // does not emit the snapshot match field. The independent PAK analysis can
    // still provide mod names. All other failure statuses remain unavailable.
    let no_assets = status == Some("no_recognized_assets_or_missing_functions");
    if status.is_some() && !no_assets {
        return ModAttribution::Unavailable;
    }
    if !snapshot_matches && !no_assets {
        return ModAttribution::Pending;
    }

    let mut names = Vec::new();
    let mut add = |name: &str| {
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    };
    // Prefer compatibility evidence tied to the failing class over broad overlap.
    if stale_verdict {
        for (&(package, _), &name) in &stale {
            if matches!(
                relations.get(&package).copied(),
                Some("target_class" | "named_by_target_class")
            ) {
                add(name);
            }
        }
    }
    if parent_verdict.is_some() {
        for &name in children.values() {
            add(name);
        }
    }
    if snapshot_matches {
        for name in ranked.into_values().chain(blueprint.into_values()) {
            add(name);
        }
    }
    if stale_verdict {
        for name in stale.into_values() {
            add(name);
        }
    }
    // A present parent is a possible version mismatch, not proof it caused the crash.
    if parent_verdict == Some(true) {
        for name in parents.into_values() {
            add(name);
        }
    }
    if names.is_empty() {
        if compatibility_started && !compatibility_verdict {
            ModAttribution::Pending
        } else {
            // Legacy reporters do not provide a global completion marker.
            // The UI presents this as provisional, not a final diagnosis.
            ModAttribution::NoMatch
        }
    } else {
        ModAttribution::Candidates(names)
    }
}

fn is_crash_report(text: &str) -> bool {
    if !text.starts_with("=== BPCrashHandler report ===") {
        return false;
    }
    let Some(reason) = text
        .lines()
        .take(8)
        .find_map(|line| line.trim().strip_prefix("reason  :"))
    else {
        return false;
    };
    // Ignore the two load-time self-tests generated on every successful game start.
    let reason = reason.trim().to_ascii_lowercase();
    !reason.contains("self test")
        && !reason.contains("self-test")
        && (reason.contains("exception") || reason.contains("fatal") || reason.contains("crash"))
}

fn format_report_timestamp(name: &str) -> Option<String> {
    let date = name.get(8..16)?;
    let time = name.get(17..23)?;
    if !date.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    if name.as_bytes().get(16) != Some(&b'_') {
        return None;
    }
    Some(format!(
        "{}-{}-{} {}:{}:{}",
        &date[..4],
        &date[4..6],
        &date[6..8],
        &time[..2],
        &time[2..4],
        &time[4..6]
    ))
}

// Use the application's current visuals instead of a separate crash popup palette.
fn crash_notice_section(
    ui: &mut egui::Ui,
    title: egui::RichText,
    content: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::group(ui.style())
        .fill(ui.visuals().faint_bg_color)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width().max(0.0));
            ui.label(title.size(14.0));
            content(ui);
        });
}

pub(in crate::gui) fn show(ctx: &egui::Context, recent: &mut Option<RecentCrash>) {
    let Some(crash) = recent.as_mut() else {
        return;
    };
    let mut open = true;
    let mut dismissed = false;
    let viewport = ctx.screen_rect().size();
    let max_width = (viewport.x - 24.0).clamp(1.0, 780.0);
    let max_height = (viewport.y - 24.0).max(1.0);
    // Reserve room for the title, margins, filename and wrapped footer buttons.
    let compact = viewport.y < 400.0 || viewport.x < 480.0;
    let body_height = (max_height - 210.0).clamp(40.0, 680.0);
    egui::Window::new("Recent DRG crash")
        .id(egui::Id::new("mintfixed-recent-crash-compact-v2"))
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .collapsible(false)
        .constrain(true)
        .default_width(380.0_f32.min(max_width))
        .min_width(340.0_f32.min(max_width))
        .max_width(max_width)
        .max_height(max_height)
        .resizable([true, false])
        .vscroll(compact)
        .open(&mut open)
        .show(ctx, |ui| {
            {
                let spacing = ui.spacing_mut();
                spacing.item_spacing.x = 6.0;
                spacing.item_spacing.y = 4.0;
                spacing.interact_size.y = spacing.interact_size.y.max(20.0);
            }
            let details = |ui: &mut egui::Ui| {
                ui.horizontal_wrapped(|ui| {
                    let _ = crate::gui::icon_buttons::mod_error_badge(ui);
                    ui.label(format!("Crash: {}", crash.timestamp));
                    if let Some(version) = &crash.info.version {
                        ui.label(format!("BP-Crash-Reporter: {version}"));
                    }
                });
                if let Some(detail) = &crash.info.detail {
                    // Soften the error accent with the active theme's normal text color.
                    let error = ui.visuals().error_fg_color;
                    let text = ui.visuals().text_color();
                    let mix = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
                    let accent = egui::Color32::from_rgb(
                        mix(error.r(), text.r()),
                        mix(error.g(), text.g()),
                        mix(error.b(), text.b()),
                    );
                    let title = egui::RichText::new("Error").color(accent);
                    crash_notice_section(ui, title, |ui| {
                        ui.add(egui::Label::new(detail.as_str()).wrap());
                    });
                }
                crash_notice_section(ui, egui::RichText::new("Possible culprit PAK mods"), |ui| {
                    match &crash.attribution {
                        ModAttribution::Candidates(names) => {
                            ui.label(format!("{} candidate(s)", names.len()));
                            for name in names {
                                ui.add(egui::Label::new(format!("• {name}")).wrap());
                            }
                            ui.label("Based on crash evidence; not a confirmed cause.");
                        }
                        ModAttribution::Pending => {
                            ui.label(
                                "Attribution not available yet (analysis runs after game exit).",
                            );
                        }
                        ModAttribution::Unavailable => {
                            ui.label("PAK mod attribution unavailable for this report.");
                        }
                        ModAttribution::NoMatch => {
                            ui.label("No matching PAK mod reported so far.");
                        }
                    }
                });
                if !crash.info.compatibility.is_empty() {
                    crash_notice_section(
                        ui,
                        egui::RichText::new("Detected compatibility issues"),
                        |ui| {
                            for finding in &crash.info.compatibility {
                                ui.add(egui::Label::new(finding.as_str()).wrap());
                            }
                            ui.label("Reported by BP-Crash-Reporter; not a confirmed cause.");
                        },
                    );
                }
                if crash.bitfix.len() == 1
                    && crash.bitfix[0]
                        .trim()
                        .trim_end_matches('.')
                        .eq_ignore_ascii_case("no bitfix patch is at or near this crash")
                {
                    ui.label("Bitfix: no patch detected at or near this crash.");
                } else if !crash.bitfix.is_empty() {
                    crash_notice_section(ui, egui::RichText::new("Bitfix patch evidence"), |ui| {
                        for line in &crash.bitfix {
                            ui.add(egui::Label::new(line.as_str()).wrap());
                        }
                        ui.label("Patch evidence is not a confirmed cause.");
                    });
                }
            };
            if compact {
                // On an extremely short viewport, allow the entire window to scroll.
                details(ui);
            } else {
                // Only the evidence body scrolls. Keep the report actions below it.
                egui::ScrollArea::vertical()
                    .id_salt("mintfixed-crash-notice-details")
                    .max_height(body_height)
                    .auto_shrink([false, true])
                    .show(ui, details);
            }
            ui.separator();
            ui.label(egui::RichText::new("Crash report").size(14.0));
            if ui
                .link(crash.name.as_str())
                .on_hover_text(crash.path.display().to_string())
                .clicked()
                && let Err(e) = opener::open(&crash.path)
            {
                crash.open_error = Some(format!("Could not open report: {e}"));
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(crate::gui::mint_text_button("Open report"))
                    .clicked()
                    && let Err(e) = opener::open(&crash.path)
                {
                    crash.open_error = Some(format!("Could not open report: {e}"));
                }
                if ui
                    .add(crate::gui::mint_text_button("Open folder"))
                    .clicked()
                    && let Some(dir) = crash.path.parent()
                    && let Err(e) = opener::open(dir)
                {
                    crash.open_error = Some(format!("Could not open folder: {e}"));
                }
                if ui.add(crate::gui::mint_text_button("Copy path")).clicked() {
                    ui.ctx().copy_text(crash.path.display().to_string());
                    crate::gui::LastAction::queue_success(
                        ui.ctx(),
                        "Crash report path copied to clipboard".into(),
                    );
                }
                if ui.add(crate::gui::mint_text_button("Dismiss")).clicked() {
                    dismissed = true;
                }
            });
            if let Some(err) = &crash.open_error {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "Could not open report or folder.",
                )
                .on_hover_text(err.as_str());
            }
        });
    if dismissed || !open {
        if let Err(e) = std::fs::write(&crash.seen_file, crash.path.to_string_lossy().as_bytes()) {
            tracing::warn!("Could not save acknowledged DRG crash report: {e}");
        }
        *recent = None;
    }
}

#[cfg(test)]
mod tests;

// Check for new crash reports without causing periodic GUI repaints or blocking
// the UI thread on filesystem access. The worker is parked between checks.
const CRASH_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

// Refreshes only update an existing notice; they must never reopen one.
enum CrashEvent {
    New(RecentCrash),
    Attribution(PathBuf, ModAttribution),
    Bitfix(PathBuf, Vec<String>),
    Info(PathBuf, ReportInfo),
}

type ReportStamp = (u64, std::time::SystemTime);

fn report_stamp(path: &Path) -> Option<ReportStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

fn refresh_attributions(
    watched: &mut Vec<(RecentCrash, Option<ReportStamp>)>,
    mut send: impl FnMut(CrashEvent),
) {
    watched.retain_mut(|(crash, stamp)| {
        if std::fs::read_to_string(&crash.seen_file)
            .ok()
            .is_some_and(|seen| seen.trim() == crash.path.to_string_lossy().as_ref() as &str)
        {
            return false;
        }
        let Some(current) = report_stamp(&crash.path) else {
            return false;
        };
        if *stamp != Some(current) {
            let (attribution, bitfix, info) = read_attributions(&crash.path);
            // Do not publish a snapshot if the writer changed the file during the read.
            if report_stamp(&crash.path) != Some(current) {
                return true;
            }
            *stamp = Some(current);
            if crash.attribution != attribution {
                crash.attribution = attribution.clone();
                send(CrashEvent::Attribution(crash.path.clone(), attribution));
            }
            if crash.bitfix != bitfix {
                crash.bitfix = bitfix.clone();
                send(CrashEvent::Bitfix(crash.path.clone(), bitfix));
            }
            if crash.info != info {
                crash.info = info.clone();
                send(CrashEvent::Info(crash.path.clone(), info));
            }
        }
        true
    });
}

pub(in crate::gui) struct CrashMonitor {
    pak_path: Option<PathBuf>,
    received: std::sync::mpsc::Receiver<CrashEvent>,
    stop: Option<std::sync::mpsc::Sender<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
    pending: Option<RecentCrash>,
}

impl CrashMonitor {
    pub(in crate::gui) fn start(state: &State, ctx: &egui::Context) -> Self {
        let pak_path = state.config.drg_pak_path.clone();
        let reports_dir = pak_path
            .as_deref()
            .and_then(|pak| DRGInstallation::from_pak_path(pak).ok())
            .map(|installation| installation.binaries_directory().join("mintfixed-bpcrash"));
        let seen_file = state.dirs.data_dir.join(SEEN_FILE);
        let (send_report, received) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel();

        let worker = reports_dir.and_then(|reports_dir| {
            let repaint = ctx.clone();
            match std::thread::Builder::new()
                .name("mintfixed-crash-monitor".to_owned())
                .spawn(move || {
                    // Seed existing filenames. Startup detection is handled by
                    // find_recent_unseen; the worker only reports later files.
                    let mut known = std::collections::HashSet::new();
                    for (name, path) in report_paths(&reports_dir) {
                        // Reports written during startup can still have an
                        // incomplete header. Recheck these rather than losing
                        // a crash that races with the monitor's creation.
                        let just_written = std::fs::metadata(&path)
                            .and_then(|meta| meta.modified())
                            .ok()
                            .and_then(|time| time.elapsed().ok())
                            .is_some_and(|age| age < std::time::Duration::from_secs(10));
                        if !just_written {
                            known.insert(name);
                        }
                    }
                    let mut watched: Vec<(RecentCrash, Option<ReportStamp>)> = Vec::new();
                    if let Some(crash) = find_latest_unseen_report(&reports_dir, &seen_file) {
                        // The startup notice may have been read before attribution was appended.
                        // Send the worker's first observation even if the file is already complete.
                        let _ = send_report.send(CrashEvent::Attribution(
                            crash.path.clone(),
                            crash.attribution.clone(),
                        ));
                        let _ = send_report
                            .send(CrashEvent::Bitfix(crash.path.clone(), crash.bitfix.clone()));
                        let _ = send_report
                            .send(CrashEvent::Info(crash.path.clone(), crash.info.clone()));
                        repaint.request_repaint();
                        watched.push((crash, None));
                    }
                    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                        stop_rx.recv_timeout(CRASH_POLL_INTERVAL)
                    {
                        if let Some(crash) = find_new_report(&reports_dir, &seen_file, &mut known) {
                            watched.retain(|(previous, _)| previous.path != crash.path);
                            // Bound retained reports even if several crashes arrive before dismissal.
                            if watched.len() >= 8 {
                                watched.remove(0);
                            }
                            watched.push((crash.clone(), None));
                            if send_report.send(CrashEvent::New(crash)).is_err() {
                                break;
                            }
                            repaint.request_repaint();
                        }
                        refresh_attributions(&mut watched, |event| {
                            if send_report.send(event).is_ok() {
                                repaint.request_repaint();
                            }
                        });
                    }
                }) {
                Ok(worker) => Some(worker),
                Err(error) => {
                    tracing::warn!("Could not start DRG crash monitor: {error}");
                    None
                }
            }
        });
        Self {
            pak_path,
            received,
            stop: worker.as_ref().map(|_| stop_tx),
            worker,
            pending: None,
        }
    }

    pub(in crate::gui) fn matches_installation(&self, state: &State) -> bool {
        self.pak_path.as_ref() == state.config.drg_pak_path.as_ref()
    }

    pub(in crate::gui) fn poll(&mut self, shown: &mut Option<RecentCrash>) {
        while let Ok(event) = self.received.try_recv() {
            let report = match event {
                CrashEvent::New(report) => report,
                CrashEvent::Attribution(path, attribution) => {
                    if let Some(current) = shown.as_mut().filter(|report| report.path == path) {
                        current.attribution = attribution.clone();
                    }
                    if let Some(pending) =
                        self.pending.as_mut().filter(|report| report.path == path)
                    {
                        pending.attribution = attribution;
                    }
                    continue;
                }
                CrashEvent::Bitfix(path, bitfix) => {
                    for report in [shown.as_mut(), self.pending.as_mut()]
                        .into_iter()
                        .flatten()
                    {
                        if report.path == path {
                            report.bitfix = bitfix.clone();
                        }
                    }
                    continue;
                }
                CrashEvent::Info(path, info) => {
                    for report in [shown.as_mut(), self.pending.as_mut()]
                        .into_iter()
                        .flatten()
                    {
                        if report.path == path {
                            report.info = info.clone();
                        }
                    }
                    continue;
                }
            };
            if let Some(current) = shown.as_mut().filter(|current| current.path == report.path) {
                current.attribution = report.attribution;
                current.bitfix = report.bitfix;
                current.info = report.info;
                continue;
            }
            // If multiple reports arrive together, prefer the newest. Keep
            // it pending while another popup is on screen.
            if self
                .pending
                .as_ref()
                .is_none_or(|previous| report.name > previous.name)
            {
                self.pending = Some(report);
            }
        }
        if shown.is_none()
            && let Some(report) = self.pending.take()
        {
            // The user may have dismissed this report since it was sent
            // by the worker; check only when there is a pending report.
            let id = report.path.to_string_lossy();
            let acknowledged = std::fs::read_to_string(&report.seen_file)
                .ok()
                .is_some_and(|seen| seen.trim() == &*id);
            if !acknowledged {
                *shown = Some(report);
            }
        }
    }
}

impl Drop for CrashMonitor {
    fn drop(&mut self) {
        // Wake the parked worker immediately so quitting Mintfixed does not
        // wait for the 5-second timeout.
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// Listing filenames is cheap; no report contents are touched unless the name
// is new. Ignore unrelated files (status, pid, loader logs, etc.).
fn report_paths(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with("bpcrash_")
                || !name.ends_with(".txt")
                || format_report_timestamp(&name).is_none()
            {
                return None;
            }
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            Some((name, entry.path()))
        })
        .collect()
}

fn find_new_report(
    reports_dir: &Path,
    seen_file: &Path,
    known: &mut std::collections::HashSet<String>,
) -> Option<RecentCrash> {
    let mut new_files: Vec<_> = report_paths(reports_dir)
        .into_iter()
        .filter(|(name, _)| !known.contains(name))
        .collect();
    // Fixed-width timestamps make names sortable independently of last-write
    // timestamps (the reporter can append native triage later).
    new_files.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut newest: Option<RecentCrash> = None;
    for (name, path) in new_files {
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if file.take(MAX_REPORT_READ).read_to_end(&mut bytes).is_err() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        // A newly created report may still be written. Retry an incomplete
        // header next tick instead of permanently dropping the crash.
        if !text.starts_with("=== BPCrashHandler report ===")
            || !text
                .lines()
                .take(8)
                .any(|line| line.trim().starts_with("reason  :"))
        {
            continue;
        }
        known.insert(name.clone());
        if !is_crash_report(&text) {
            continue;
        }
        let id = path.to_string_lossy();
        if std::fs::read_to_string(seen_file)
            .ok()
            .is_some_and(|acknowledged| acknowledged.trim() == &*id)
        {
            continue;
        }
        let (attribution, bitfix, info) = read_attributions(&path);
        let report = RecentCrash {
            timestamp: format_report_timestamp(&name).unwrap_or_else(|| name.clone()),
            name,
            attribution,
            bitfix,
            info,
            path,
            seen_file: seen_file.to_path_buf(),
            open_error: None,
        };
        if newest
            .as_ref()
            .is_none_or(|previous| report.name > previous.name)
        {
            newest = Some(report);
        }
    }
    newest
}

#[cfg(test)]
#[path = "tests/live_crash_monitor_tests.rs"]
mod live_crash_monitor_tests;
