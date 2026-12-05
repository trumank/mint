//! Validation of the on-disk contract consumed by BP-Crash-Reporter 1.8.0.
use serde_json::Value;
use std::collections::BTreeSet;

const MAX_MODS: usize = 4096;
const MAX_PACKAGES: usize = 300_000;
const MAX_DEPTH: usize = 24;
const MAX_FIELDS: usize = MAX_MODS + 16;

pub(super) fn canonical_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.contains(['\\', ':'])
        && path.contains("/content/")
        && path == path.to_ascii_lowercase()
        && !path.bytes().any(|byte| byte < 32 || byte == 127)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn cooked_stem(file: &str) -> Option<&str> {
    [
        ".m.ubulk", ".o.ubulk", ".uptnl", ".uasset", ".umap", ".uexp", ".ubulk",
    ]
    .into_iter()
    .find_map(|suffix| file.strip_suffix(suffix))
}

fn valid_text(value: &Value, limit: usize) -> bool {
    value.as_str().is_some_and(|s| {
        !s.is_empty() && s.len() <= limit && !s.bytes().any(|byte| byte < 32 || byte == 127)
    })
}

fn valid_id(value: Option<&Value>) -> bool {
    value.is_some_and(|v| {
        v.is_null()
            || v.as_str().is_some_and(|s| {
                !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_digit())
            })
    })
}

fn validate_tree(value: &Value, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    match value {
        Value::Object(map) => {
            map.len() <= MAX_FIELDS && map.values().all(|v| validate_tree(v, depth + 1))
        }
        Value::Array(values) => {
            values.len() <= MAX_PACKAGES && values.iter().all(|v| validate_tree(v, depth + 1))
        }
        Value::Number(number) => number.as_u64().is_some(),
        _ => true,
    }
}

pub(super) fn validate_sources(value: &Value) -> Result<usize, &'static str> {
    let mods = value.as_array().ok_or("invalid source_mods array")?;
    if mods.len() > MAX_MODS {
        return Err("too many ownership source mods");
    }
    // The writer emits a contiguous, zero-based source table in integration order.
    for (index, entry) in mods.iter().enumerate() {
        if entry["integration_order"].as_u64() != Some(index as u64)
            || !valid_text(&entry["name"], 4096)
            || !valid_text(&entry["provider"], 128)
            || !valid_id(entry.get("modio_mod_id"))
            || !valid_id(entry.get("modio_file_id"))
        {
            return Err("invalid ownership source mod identity");
        }
    }
    Ok(mods.len())
}

fn validate_package(entry: &Value, package: &str, mod_count: usize) -> Result<(), &'static str> {
    let files = entry["files"].as_object().ok_or("invalid package files")?;
    if files.is_empty() || files.len() > 8 {
        return Err("invalid package file count");
    }
    let mut providers = BTreeSet::new();
    let mut headers = 0;
    let mut ambiguous = false;
    for (path, file) in files {
        if !canonical_path(path) || cooked_stem(path) != Some(package) {
            return Err("invalid ownership package file path");
        }
        let provider = file
            .get("effective_provider")
            .ok_or("missing effective_provider")?;
        let mut winner = None;
        if !provider.is_null() {
            let kind = provider["kind"]
                .as_str()
                .ok_or("invalid effective provider")?;
            match kind {
                "mod" => {
                    let order = provider["integration_order"]
                        .as_u64()
                        .ok_or("invalid mod order")?;
                    if order >= mod_count as u64 {
                        return Err("unknown effective mod");
                    }
                    winner = Some(order);
                }
                "generated" => {}
                "ambiguous" => ambiguous = true,
                _ => return Err("unknown effective provider"),
            }
            providers.insert((kind, winner));
            if path.ends_with(".uasset") || path.ends_with(".umap") {
                headers += 1;
            }
        }
        let candidates = file["candidates"].as_object().ok_or("invalid candidates")?;
        if candidates.len() > MAX_MODS {
            return Err("too many source candidates");
        }
        let mut saw_winner = false;
        for (key, state) in candidates {
            let order = key.parse::<u64>().map_err(|_| "invalid candidate order")?;
            if order.to_string() != key.as_str() || order >= mod_count as u64 {
                return Err("unknown source candidate");
            }
            match state.as_str() {
                Some("won") if winner == Some(order) => saw_winner = true,
                Some("overwritten" | "rejected" | "generated_input" | "ambiguous") => {}
                _ => return Err("invalid or inconsistent candidate status"),
            }
        }
        if winner.is_some() && !saw_winner {
            return Err("missing winning candidate");
        }
    }
    let (status, order) = if providers.is_empty() {
        ("not_installed", None)
    } else if ambiguous {
        ("unknown", None)
    } else if providers.len() > 1 {
        ("mixed", None)
    } else if headers != 1 {
        ("unknown", None)
    } else if let Some(("mod", order)) = providers.iter().next().copied() {
        ("effective", order)
    } else {
        ("generated", None)
    };
    if entry["status"].as_str() != Some(status) {
        return Err("inconsistent package status");
    }
    let claimed = entry
        .get("effective_mod_order")
        .ok_or("missing package winner")?;
    match order {
        Some(order) if claimed.as_u64() == Some(order) => Ok(()),
        None if claimed.is_null() => Ok(()),
        _ => Err("inconsistent package winner"),
    }
}

pub(super) fn validate_manifest(value: &Value) -> Result<(), &'static str> {
    if !validate_tree(value, 0)
        || value["schema_version"].as_u64() != Some(1)
        || value["producer"].as_str() != Some("mintfixed")
        || value["captured_after_successful_install"].as_bool() != Some(true)
        || value["generated_unix_ms"].as_u64().is_none()
    {
        return Err("unsupported or incomplete ownership schema");
    }
    let pak = &value["installed_pak"];
    if !pak["path"]
        .as_str()
        .is_some_and(|s| !s.is_empty() && !s.contains('\0'))
        || pak["exists"].as_bool() != Some(true)
        || pak["byte_size"].as_u64().is_none()
        || pak["modified_unix_ms"].as_u64().is_none()
    {
        return Err("invalid installed PAK fingerprint");
    }
    let mod_count = validate_sources(&value["source_mods"])?;
    let packages = value["packages"]
        .as_array()
        .ok_or("invalid packages array")?;
    if packages.len() > MAX_PACKAGES {
        return Err("too many ownership packages");
    }
    let mut seen = BTreeSet::new();
    for entry in packages {
        let package = entry["package"]
            .as_str()
            .ok_or("invalid ownership package")?;
        if !canonical_path(package) || !seen.insert(package) {
            return Err("invalid or duplicate ownership package path");
        }
        validate_package(entry, package, mod_count)?;
    }
    Ok(())
}

// Our own writer emits compact serde_json Value output (or pretty output in
// older local builds). A byte-for-byte round trip also rejects duplicate JSON
// object keys that serde_json::Value would otherwise silently collapse.
pub(super) fn canonical_bytes(value: &Value, bytes: &[u8]) -> bool {
    serde_json::to_vec(value).is_ok_and(|v| v.as_slice() == bytes)
        || serde_json::to_vec_pretty(value).is_ok_and(|v| v.as_slice() == bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> Value {
        json!({
            "schema_version": 1, "producer": "mintfixed",
            "generated_unix_ms": 1, "captured_after_successful_install": true,
            "installed_pak": {"path": "C:/FSD/Content/Paks/mods_P.pak", "exists": true,
                "byte_size": 10, "modified_unix_ms": 1},
            "source_mods": [{"integration_order": 0, "name": "Mod", "provider": "local",
                "modio_mod_id": null, "modio_file_id": null}],
            "packages": [{"package": "fsd/content/test", "status": "effective",
                "effective_mod_order": 0, "files": {"fsd/content/test.uasset": {
                    "effective_provider": {"kind": "mod", "integration_order": 0},
                    "candidates": {"0": "won"}}}}]
        })
    }

    #[test]
    fn ownership_validation_matches_reporter_contract() {
        let mut snapshot = manifest();
        assert!(validate_manifest(&snapshot).is_ok());
        snapshot["packages"][0]["effective_mod_order"] = json!(1);
        assert!(validate_manifest(&snapshot).is_err());
        snapshot = manifest();
        snapshot["packages"][0]["files"]["fsd/content/test.uasset"]["candidates"] = json!({});
        assert!(validate_manifest(&snapshot).is_err());
        snapshot = manifest();
        snapshot["source_mods"][0]["name"] = json!("");
        assert!(validate_manifest(&snapshot).is_err());
    }

    #[test]
    fn ownership_validation_rejects_noncanonical_paths_and_duplicate_packages() {
        for path in [
            "/fsd/content/a",
            "fsd/content/../a",
            "fsd/content//a",
            "fsd/content/a:b",
            "fsd/content/./a",
            "fsd/content/A",
            "fsd/content/a/",
        ] {
            assert!(!canonical_path(path), "{path}");
        }
        assert!(canonical_path("fsd/content/a"));
        let mut snapshot = manifest();
        let duplicate = snapshot["packages"][0].clone();
        snapshot["packages"].as_array_mut().unwrap().push(duplicate);
        assert!(validate_manifest(&snapshot).is_err());
    }

    #[test]
    fn ownership_recovery_preserves_valid_fast_path_and_repairs_missing_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let fsd = temp.path().join("FSD");
        let paks = fsd.join("Content").join("Paks");
        let reporter = fsd.join("Binaries").join("Win64").join("mintfixed-bpcrash");
        std::fs::create_dir_all(&paks).unwrap();
        let vanilla = paks.join("FSD-WindowsNoEditor.pak");
        let merged = paks.join("mods_P.pak");
        std::fs::write(&merged, b"pak").unwrap();
        assert!(!super::super::package_ownership_needs_rebuild(
            &vanilla,
            &merged,
            &[],
            false
        ));
        std::fs::create_dir_all(&reporter).unwrap();
        std::fs::write(reporter.join("bpcrash.exe"), b"test").unwrap();
        assert!(super::super::package_ownership_needs_rebuild(
            &vanilla,
            &merged,
            &[],
            true
        ));
        let ownership = super::super::PackageOwnership::default();
        super::super::publish_package_ownership(&vanilla, &merged, &[], Some(&ownership)).unwrap();
        assert!(!super::super::package_ownership_needs_rebuild(
            &vanilla,
            &merged,
            &[],
            true
        ));
        let path = reporter.join("package_ownership.json");
        let super::super::OwnershipReuse::Verified(proof) =
            super::super::check_package_ownership(&vanilla, &merged, &[], true)
        else {
            panic!("expected a validated reuse proof");
        };
        assert!(proof.still_current(&vanilla, &merged));
        std::fs::write(&path, b"{}").unwrap();
        assert!(!proof.still_current(&vanilla, &merged));
        assert!(super::super::package_ownership_needs_rebuild(
            &vanilla,
            &merged,
            &[],
            true
        ));
    }

    #[test]
    fn ownership_validation_rejects_duplicate_json_fields_on_reuse() {
        let bytes = br#"{"key":1,"key":1}"#;
        let parsed: Value = serde_json::from_slice(bytes).unwrap();
        assert!(!canonical_bytes(&parsed, bytes));
        let valid = serde_json::to_vec(&manifest()).unwrap();
        let parsed: Value = serde_json::from_slice(&valid).unwrap();
        assert!(canonical_bytes(&parsed, &valid));
    }
}
