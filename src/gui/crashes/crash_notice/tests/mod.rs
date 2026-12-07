use super::*;

const ATTRIBUTION: &str = "\n--- mintfixed mod attribution (bpcrash.exe) ---\nranked_mods.total : 2\nrank[1].mod : Custom Difficulty\nrank[2].mod : Enemy Variety: Expanded\nresult.snapshot_crash_match: installed_pak_size_and_mtime_match\n";

#[test]
fn reads_ranked_mods_and_rejects_unverified_attribution() {
    assert_eq!(
        parse_mod_attribution("rank[1].mod : Fake"),
        ModAttribution::Pending
    );
    assert_eq!(
        parse_mod_attribution(ATTRIBUTION),
        ModAttribution::Candidates(vec![
            "Custom Difficulty".to_owned(),
            "Enemy Variety: Expanded".to_owned(),
        ])
    );
    assert_eq!(
        parse_mod_attribution(&format!(
            "{ATTRIBUTION_MARKER}\nstatus : stale_context\nrank[1].mod : Old"
        )),
        ModAttribution::Unavailable
    );
    assert_eq!(
        parse_mod_attribution(&format!(
            "{ATTRIBUTION_MARKER}\nstatus : no_recognized_assets_or_missing_functions\n"
        )),
        ModAttribution::NoMatch
    );
    assert_eq!(
        parse_mod_attribution(&format!("{ATTRIBUTION_MARKER}\nrank[1].mod : Incomplete\n")),
        ModAttribution::Pending
    );
}

#[test]
fn reads_blueprint_evidence_when_no_ranked_mods() {
    let report = format!(
        "{ATTRIBUTION_MARKER}\nranked_mods.total : 0\nresult.snapshot_crash_match: installed_pak_size_and_mtime_match\n{BLUEPRINT_MARKER}\nmod_evidence[1].name : Blueprint Mod\nmod_evidence[1].caller_package : present\n"
    );
    assert_eq!(
        parse_mod_attribution(&report),
        ModAttribution::Candidates(vec!["Blueprint Mod".to_owned()])
    );
}

#[test]
fn attribution_appended_after_crash_refreshes_notice_once() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let name = "bpcrash_20261107_090509_1_03_t1.txt";
    write_report(temp.path(), name, "first-chance exception #1", "error");
    let seen = temp.path().join("ack.txt");
    let crash = find_latest_unseen_report(temp.path(), &seen).unwrap();
    assert_eq!(crash.attribution, ModAttribution::Pending);
    let path = crash.path.clone();
    let stamp = report_stamp(&path);
    let mut watched = vec![(crash, stamp)];
    let mut events = Vec::new();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(ATTRIBUTION.as_bytes())
        .unwrap();
    refresh_attributions(&mut watched, |event| events.push(event));
    assert!(
        matches!(events.as_slice(), [CrashEvent::Attribution(found, ModAttribution::Candidates(names))] if found == &path && names[0] == "Custom Difficulty")
    );
    events.clear();
    refresh_attributions(&mut watched, |event| events.push(event));
    assert!(events.is_empty());
    std::fs::write(&seen, path.to_string_lossy().as_bytes()).unwrap();
    refresh_attributions(&mut watched, |event| events.push(event));
    assert!(watched.is_empty());
    assert!(events.is_empty());
}

fn write_report(dir: &Path, name: &str, reason: &str, detail: &str) {
    std::fs::write(
        dir.join(name),
        format!("=== BPCrashHandler report ===\nreason  : {reason}\n\nassert  : {detail}\n"),
    )
    .unwrap();
}

#[test]
fn self_tests_are_ignored_and_latest_crash_is_shown() {
    let temp = tempfile::tempdir().unwrap();
    let reports = temp.path().join("reporter");
    std::fs::create_dir(&reports).unwrap();
    write_report(
        &reports,
        "bpcrash_20261107_090400_1_01_t1.txt",
        "load-time self test (armed)",
        "",
    );
    write_report(
        &reports,
        "bpcrash_20261107_090509_1_02_t1.txt",
        "first-chance exception #1",
        "older error",
    );
    write_report(
        &reports,
        "bpcrash_20261107_115333_2_03_t2.txt",
        "first-chance exception #1",
        "missing parent",
    );
    let seen = temp.path().join("ack.txt");
    let latest = find_latest_unseen_report(&reports, &seen).unwrap();
    assert!(latest.name.contains("115333"));
    assert_eq!(latest.info.detail.as_deref(), Some("missing parent"));
    assert_eq!(latest.timestamp, "2026-11-07 11:53:33");
}

#[test]
fn acknowledged_crash_does_not_reappear_but_new_one_does() {
    let temp = tempfile::tempdir().unwrap();
    let reports = temp.path().join("reporter");
    std::fs::create_dir(&reports).unwrap();
    let first = "bpcrash_20261107_090509_1_03_t1.txt";
    write_report(&reports, first, "first-chance exception #1", "error");
    let seen = temp.path().join("ack.txt");
    let crash = find_latest_unseen_report(&reports, &seen).unwrap();
    std::fs::write(&seen, crash.path.to_string_lossy().as_bytes()).unwrap();
    assert!(find_latest_unseen_report(&reports, &seen).is_none());
    write_report(
        &reports,
        "bpcrash_20261107_100000_2_03_t2.txt",
        "first-chance exception #1",
        "new error",
    );
    assert!(find_latest_unseen_report(&reports, &seen).is_some());
}

#[test]
fn newest_crash_behind_self_tests_is_found() {
    let temp = tempfile::tempdir().unwrap();
    let reports = temp.path().join("reporter");
    std::fs::create_dir(&reports).unwrap();
    write_report(
        &reports,
        "bpcrash_20261116_120000_1_01_t1.txt",
        "first-chance exception #1",
        "older crash",
    );
    write_report(
        &reports,
        "bpcrash_20261116_235903_2_03_t2.txt",
        "first-chance exception #1",
        "newest crash",
    );
    for day in 17..=22 {
        for (n, reason) in [
            (1, "load-time self test (armed, engine not resolved yet)"),
            (2, "load-time self test (armed)"),
        ] {
            let name = format!("bpcrash_202611{day}_000000_{day}_0{n}_t1.txt");
            write_report(&reports, &name, reason, "");
        }
    }
    std::fs::write(reports.join("bpcrash_status.txt"), "not a report").unwrap();
    let seen = temp.path().join("ack.txt");
    let latest = find_latest_unseen_report(&reports, &seen).unwrap();
    assert!(latest.name.contains("235903"));
    assert_eq!(latest.info.detail.as_deref(), Some("newest crash"));
}

#[test]
fn reads_the_reporters_bitfix_section_and_refreshes_it() {
    const SECTION: &str = "
--- bitfix patches (written by bpcrash.exe from bitfix.txt) ---
session : 2026-11-15 18:00:31  bitfix v0.1.0, 7 patches ran, 57 bytes written
observed: cap/1 wrote 1 of the 16 bytes at the crash address, and they were still there
verdict : the crash is on code a bitfix script rewrote (observed above).

--- next ---
verdict : not ours
";
    assert_eq!(
        parse_bitfix(SECTION),
        [
            "• Patched crash bytes: cap/1 wrote 1 of the 16 bytes at the crash address, and they were still there",
            "the crash is on code a bitfix script rewrote (observed above)."
        ]
    );
    assert!(
        parse_bitfix(
            "verdict : no section here
"
        )
        .is_empty()
    );

    // The reporter appends the section after the game exits, so a watched report picks it up.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bpcrash_20261115_180032_1_01_t1.txt");
    std::fs::write(
        &path,
        "=== BPCrashHandler report ===
reason  : crash
",
    )
    .unwrap();
    let crash = RecentCrash {
        path: path.clone(),
        seen_file: dir.path().join("seen"),
        name: String::new(),
        timestamp: String::new(),
        attribution: read_mod_attribution(&path),
        bitfix: read_bitfix(&path),
        info: parse_report_info(&std::fs::read_to_string(&path).unwrap()),
        open_error: None,
    };
    assert!(crash.bitfix.is_empty());
    let mut watched = vec![(crash, report_stamp(&path))];
    let mut body = std::fs::read_to_string(&path).unwrap();
    body.push_str(SECTION);
    std::fs::write(&path, body).unwrap();
    let mut events = Vec::new();
    refresh_attributions(&mut watched, |event| events.push(event));
    assert!(
        matches!(events.as_slice(), [CrashEvent::Bitfix(found, lines)] if found == &path && lines.len() == 2)
    );
}

#[test]
fn pak_compatibility_recovers_no_match_and_deduplicates_names() {
    let report = format!(
        "{ATTRIBUTION_MARKER}\nstatus : no_recognized_assets_or_missing_functions\n\
         {PAK_COMPAT_MARKER}\nchild[1].mod[1] : EMM (integration_order 2)\n\
         verdict : parent_package_not_installed\n"
    );
    assert_eq!(
        parse_mod_attribution(&report),
        ModAttribution::Candidates(vec!["EMM".into()])
    );
    let report = format!(
        "{ATTRIBUTION}\n{PAK_COMPAT_MARKER}\n\
         stale_copy[1].mod[1] : Other (integration_order 3)\n\
         stale_copy[1].relation : not_named_by_target_class\n\
         stale_copy[2].mod[1] : Custom Difficulty (integration_order 1)\n\
         stale_copy[2].relation : target_class\nverdict : stale_copy\n"
    );
    assert_eq!(
        parse_mod_attribution(&report),
        ModAttribution::Candidates(vec![
            "Custom Difficulty".into(),
            "Enemy Variety: Expanded".into(),
            "Other".into(),
        ])
    );
}

#[test]
fn pak_compatibility_requires_valid_context_and_completed_verdict() {
    let evidence = format!(
        "{PAK_COMPAT_MARKER}\nchild[1].mod[1] : Old (integration_order 1)\n\
         verdict : parent_package_not_installed\n"
    );
    assert_eq!(parse_mod_attribution(&evidence), ModAttribution::Pending);
    assert_eq!(
        parse_mod_attribution(&format!(
            "{ATTRIBUTION_MARKER}\nstatus : stale_context\n{evidence}"
        )),
        ModAttribution::Unavailable
    );
    let report = format!(
        "{ATTRIBUTION_MARKER}\nstatus : no_recognized_assets_or_missing_functions\n\
         {PAK_COMPAT_MARKER}\nchild[1].mod[1] : Incomplete (integration_order 1)\n"
    );
    assert_eq!(parse_mod_attribution(&report), ModAttribution::Pending);
}

#[test]
fn unrelated_sections_do_not_hide_later_compatibility_or_inject_candidates() {
    let report = format!(
        "{ATTRIBUTION_MARKER}\nstatus : no_recognized_assets_or_missing_functions\n\
         --- unrelated ---\nchild[1].mod[1] : Fake (integration_order 1)\n\
         {PAK_COMPAT_MARKER}\nchild[1].mod[1] : Child (integration_order 2)\n\
         parent[1].mod[1] : Parent (integration_order 3)\n\
         verdict : parent_package_present\n\
         {BITFIX_MARKER}\nobserved: script/1 wrote bytes\n"
    );
    assert_eq!(
        parse_mod_attribution(&report),
        ModAttribution::Candidates(vec!["Child".into(), "Parent".into()])
    );
    assert_eq!(
        parse_bitfix(&report),
        ["• Patched crash bytes: script/1 wrote bytes"]
    );
}

#[test]
fn bitfix_evidence_categories_remain_distinct() {
    let report = format!(
        "{BITFIX_MARKER}\nobserved: a/1\nchanged : b/1\nnear : c/1\nframe : d/1\n\
         verdict : candidates, not causes\n--- other ---\nobserved: fake\n"
    );
    assert_eq!(
        parse_bitfix(&report),
        [
            "• Patched crash bytes: a/1",
            "• Bytes changed since patch: b/1",
            "• Nearby patch (candidate): c/1",
            "• Near raw stack address (candidate): d/1",
            "candidates, not causes",
        ]
    );
}

#[test]
fn report_info_reads_version_and_only_explicit_compatibility_verdicts() {
    let body = format!(
        "=== BPCrashHandler report ===\ntime    : 2026-12-04 22:00:00\nversion : 1.7.0\nreason  : crash\n\n\
         {PAK_COMPAT_MARKER}\nverdict : parent_package_not_installed\n\
         {BITFIX_MARKER}\nverdict : stale_copy\n"
    );
    let info = parse_report_info(&body);
    assert_eq!(info.version.as_deref(), Some("1.7.0"));
    assert_eq!(
        info.compatibility,
        ["Required parent package not found by the reporter."]
    );
    assert_eq!(parse_report_info("version : 1.7.0").version, None);
}

#[test]
fn partial_verdict_is_not_published_and_later_read_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.txt");
    let partial = format!(
        "{ATTRIBUTION_MARKER}\nstatus : no_recognized_assets_or_missing_functions\n{PAK_COMPAT_MARKER}\nchild[1].mod[1] : Example (integration_order 1)\nverdict : parent_package_not_installed"
    );
    std::fs::write(&path, &partial).unwrap();
    let (attribution, _, info) = read_attributions(&path);
    assert_eq!(attribution, ModAttribution::Pending);
    assert!(info.compatibility.is_empty());
    std::fs::write(&path, format!("{partial}\n")).unwrap();
    let (attribution, _, info) = read_attributions(&path);
    assert_eq!(
        attribution,
        ModAttribution::Candidates(vec!["Example".into()])
    );
    assert_eq!(info.compatibility.len(), 1);
}

#[test]
fn crash_detail_prefers_assertion_then_native_code_then_reason() {
    let header = "=== BPCrashHandler report ===\nreason  : first-chance exception #1\n";
    let native = format!(
        "{header}--- native context ---\ncode    : 0xC0000005 ACCESS_VIOLATION\naccess  : read at 0x0000000000000000\n"
    );
    assert_eq!(
        parse_crash_detail(&native).as_deref(),
        Some("0xC0000005 ACCESS_VIOLATION\nAccess: read at 0x0000000000000000")
    );
    let assertion = format!("{native}assert  : Required Blueprint missing\n");
    assert_eq!(
        parse_crash_detail(&assertion).as_deref(),
        Some("Required Blueprint missing")
    );
    assert_eq!(
        parse_crash_detail(header).as_deref(),
        Some("first-chance exception #1")
    );
    assert_eq!(
        parse_crash_detail(&format!(
            "{header}--- native context ---\ncode : 0xC000001D ILLEGAL_INSTRUCTION\nassert : \n"
        ))
        .as_deref(),
        Some("0xC000001D ILLEGAL_INSTRUCTION")
    );
    assert_eq!(
        parse_crash_detail(&format!(
            "{native}--- other section ---\nassert : not a native assertion\ncode : fake\n"
        )),
        parse_crash_detail(&native)
    );
    assert_eq!(parse_crash_detail("code : fake"), None);
}

#[test]
fn native_error_details_refresh_when_report_is_appended() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let name = "bpcrash_20261204_224829_1_03_t1.txt";
    let path = dir.path().join(name);
    let seen = dir.path().join("seen");
    std::fs::write(
        &path,
        "=== BPCrashHandler report ===\nreason  : first-chance exception #1\n",
    )
    .unwrap();
    let crash = find_latest_unseen_report(dir.path(), &seen).unwrap();
    assert_eq!(
        crash.info.detail.as_deref(),
        Some("first-chance exception #1")
    );
    let mut watched = vec![(crash, report_stamp(&path))];
    let mut events = Vec::new();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"--- native context ---\ncode : 0xC0000005 ACCESS_VIOLATION\n")
        .unwrap();
    refresh_attributions(&mut watched, |event| events.push(event));
    assert!(matches!(
        events.as_slice(),
        [CrashEvent::Info(found, info)]
            if found == &path && info.detail.as_deref() == Some("0xC0000005 ACCESS_VIOLATION")
    ));
}

#[test]
fn static_evidence_is_separate_and_requires_verified_ownership() {
    let body = concat!(
        "--- static Blueprint symbol evidence (bpcrash.exe) ---\n",
        "analysis.ownership : verified_current_installation\n",
        "static_mod_evidence.coverage : capped_time\n",
        "static_mod_evidence.export_definition[1].mod : Exporter (integration_order=0)\n",
        "static_mod_evidence.resolved_import[1].mod : Importer (integration_order=1)\n",
        "static_write[1].ownership : effective\n",
        "static_write[1].mod : Writer\n",
        "static_write[2].ownership : mixed\n",
        "static_write[2].mod : Not an effective owner\n",
        "symbol_match[1].ownership : effective\n",
        "symbol_match[1].mod : Owner\n",
        "generated_match[1].mod : Generated input\n",
        "--- unrelated ---\n",
        "static_write[3].ownership : effective\n",
        "static_write[3].mod : Fake\n",
    );
    let info = parse_static_evidence(body);
    assert!(info.analysis_verified);
    assert_eq!(info.exports, vec!["Exporter"]);
    assert_eq!(info.imports, vec!["Importer"]);
    assert_eq!(info.writes, vec!["Writer"]);
    assert_eq!(info.owners, vec!["Writer", "Owner"]);
    assert_eq!(info.coverage.as_deref(), Some("capped_time"));
    assert_eq!(parse_mod_attribution(body), ModAttribution::Pending);
    for status in ["stale", "invalid", "unavailable"] {
        let stale = parse_static_evidence(&body.replace("verified_current_installation", status));
        assert!(!stale.analysis_verified);
        assert!(
            stale.exports.is_empty()
                && stale.imports.is_empty()
                && stale.writes.is_empty()
                && stale.owners.is_empty()
        );
    }
}

#[test]
fn static_evidence_does_not_infer_ownership_from_old_context_or_unrelated_sections() {
    let body = concat!(
        "--- mintfixed mod attribution (bpcrash.exe) ---\n",
        "ownership.status : verified_current_installation\n",
        "--- static Blueprint symbol evidence (bpcrash.exe) ---\n",
        "static_mod_evidence.export_definition[1].mod : Mod (integration_order=0)\n",
        "static_write[1].mod : Mod\n",
    );
    let info = parse_static_evidence(body);
    assert!(info.analysis_seen);
    assert!(!info.analysis_verified);
    assert!(info.exports.is_empty() && info.writes.is_empty());
}

#[test]
fn crash_notice_keeps_all_reported_candidates() {
    let mut body = format!("{ATTRIBUTION_MARKER}\n");
    for (i, name) in ["A", "B", "C", "D", "E", "B"].iter().enumerate() {
        body.push_str(&format!("rank[{}].mod : {name}\n", i + 1));
    }
    body.push_str("result.snapshot_crash_match: installed_pak_size_and_mtime_match\n");
    assert_eq!(
        parse_mod_attribution(&body),
        ModAttribution::Candidates(
            ["A", "B", "C", "D", "E"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        )
    );
}

#[test]
fn crash_notice_keeps_all_static_names_and_reports_upstream_omissions() {
    let mut body = format!("{STATIC_MARKER}\nanalysis.ownership : verified_current_installation\n");
    for i in 1..=7 {
        body.push_str(&format!(
            "static_mod_evidence.resolved_import[{i}].mod : Mod {i} (integration_order={i})\n"
        ));
        body.push_str(&format!(
            "symbol_match[{i}].ownership : effective\nsymbol_match[{i}].mod : Mod {i}\n"
        ));
    }
    body.push_str("static_mod_evidence.resolved_import.omitted : 0\n");
    let info = parse_static_evidence(&body);
    assert_eq!(info.imports.len(), 7);
    assert_eq!(info.owners.len(), 7);
    assert!(!info.report_omitted);
    body.push_str("symbol_match.omitted : 2\n");
    assert!(parse_static_evidence(&body).report_omitted);
}
