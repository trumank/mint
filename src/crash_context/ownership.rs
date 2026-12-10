//! Optional post-install provenance for BP-Crash-Reporter. No bytecode analysis.
use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use super::{
    clean_modio_ids, installed_pak_metadata, now_ms, reporter_directory, write_atomically,
};
use crate::providers::ModInfo;

pub(super) const FILENAME: &str = "package_ownership.json";
const SCHEMA_VERSION: u32 = 1;
const MAX_BYTES: usize = 64 * 1024 * 1024;
mod validation;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Won,
    Overwritten,
    Rejected,
    GeneratedInput,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Provider {
    Mod { integration_order: usize },
    Generated,
    Ambiguous,
}

#[derive(Default, Serialize)]
struct FileOwnership {
    effective_provider: Option<Provider>,
    // Keys are the zero-based integration_order values in source_mods.
    candidates: BTreeMap<usize, Status>,
    #[serde(skip)]
    output_path: Option<String>,
    #[serde(skip)]
    deferred_input: Option<usize>,
}

impl FileOwnership {
    // The writer case-normalizes known game paths, but distinct new spellings
    // can still share our canonical key. Do not select one in that case.
    fn claim_output(&mut self, path: &str) -> bool {
        if self.effective_provider == Some(Provider::Ambiguous)
            || self
                .output_path
                .as_deref()
                .is_some_and(|previous| previous != path)
        {
            self.effective_provider = Some(Provider::Ambiguous);
            for status in self.candidates.values_mut() {
                if matches!(*status, Status::Won | Status::GeneratedInput) {
                    *status = Status::Ambiguous;
                }
            }
            return false;
        }
        self.output_path = Some(path.to_owned());
        true
    }
}

#[derive(Default)]
pub(crate) struct PackageOwnership {
    packages: BTreeMap<String, BTreeMap<String, FileOwnership>>,
}

fn package_key(path: &str) -> Option<(String, String)> {
    let file = path.replace('\\', "/").to_ascii_lowercase();
    if !validation::canonical_path(&file) {
        return None;
    }
    let stem = [
        ".m.ubulk", ".o.ubulk", ".uptnl", ".uasset", ".umap", ".uexp", ".ubulk",
    ]
    .iter()
    .find_map(|suffix| file.strip_suffix(suffix))?;
    if !validation::canonical_path(stem) {
        return None;
    }
    Some((stem.to_owned(), file))
}

impl PackageOwnership {
    fn file(&mut self, path: &str) -> Option<&mut FileOwnership> {
        let (package, file) = package_key(path)?;
        Some(
            self.packages
                .entry(package)
                .or_default()
                .entry(file)
                .or_default(),
        )
    }

    pub(crate) fn rejected(&mut self, path: &str, mod_index: usize) {
        if let Some(file) = self.file(path) {
            file.candidates.insert(mod_index, Status::Rejected);
        }
    }

    pub(crate) fn overwritten(&mut self, path: &str, mod_index: usize) {
        if let Some(file) = self.file(path) {
            file.candidates.insert(mod_index, Status::Overwritten);
        }
    }

    // Deferred inputs are separate from writes to the final PAK. Later inputs
    // replace earlier ones exactly as the deferred selection loop does.
    pub(crate) fn deferred(&mut self, path: &str, mod_index: usize) {
        if let Some(file) = self.file(path) {
            if let Some(previous) = file.deferred_input.replace(mod_index)
                && previous != mod_index
            {
                file.candidates.insert(previous, Status::Overwritten);
            }
            file.candidates.insert(mod_index, Status::GeneratedInput);
        }
    }

    // Call only after a successful ordinary write, with the actual output path.
    pub(crate) fn selected(&mut self, path: &str, mod_index: usize) {
        if let Some(file) = self.file(path) {
            if !file.claim_output(path) {
                file.candidates.insert(mod_index, Status::Ambiguous);
                return;
            }
            if let Some(Provider::Mod { integration_order }) = file.effective_provider
                && integration_order != mod_index
            {
                file.candidates
                    .insert(integration_order, Status::Overwritten);
            }
            file.candidates.insert(mod_index, Status::Won);
            file.effective_provider = Some(Provider::Mod {
                integration_order: mod_index,
            });
        }
    }

    // A rewritten deferred asset may derive from a selected mod input. Do not
    // claim that input supplied the final bytes unchanged. Bundled integration
    // assets, by contrast, replace any previous mod input outright.
    pub(crate) fn generated(&mut self, path: &str, derived_from_input: bool) {
        if let Some(file) = self.file(path) {
            if !file.claim_output(path) {
                return;
            }
            if let Some(Provider::Mod { integration_order }) = file.effective_provider {
                file.candidates
                    .insert(integration_order, Status::Overwritten);
            }
            if let Some(input) = file.deferred_input {
                if derived_from_input {
                    file.candidates.insert(input, Status::GeneratedInput);
                } else {
                    file.candidates.insert(input, Status::Overwritten);
                    file.deferred_input = None;
                }
            }
            file.effective_provider = Some(Provider::Generated);
        }
    }

    #[cfg(test)]
    fn generated_asset(&mut self, stem: &str, derived_from_input: bool) {
        self.generated(&format!("{stem}.uasset"), derived_from_input);
        self.generated(&format!("{stem}.uexp"), derived_from_input);
    }
}

#[derive(Serialize)]
struct PackageRecord<'a> {
    package: &'a str,
    status: &'static str,
    effective_mod_order: Option<usize>,
    files: &'a BTreeMap<String, FileOwnership>,
}

fn package_record<'a>(
    package: &'a str,
    files: &'a BTreeMap<String, FileOwnership>,
) -> PackageRecord<'a> {
    let mut providers = files.values().filter_map(|file| file.effective_provider);
    let first = providers.next();
    let mixed = providers.any(|provider| Some(provider) != first);
    let headers = files
        .iter()
        .filter(|(path, file)| {
            (path.ends_with(".uasset") || path.ends_with(".umap"))
                && file.effective_provider.is_some()
        })
        .count();
    let ambiguous = files
        .values()
        .any(|file| file.effective_provider == Some(Provider::Ambiguous));
    let (status, effective_mod_order) = match first {
        None => ("not_installed", None),
        Some(_) if ambiguous => ("unknown", None),
        Some(_) if mixed => ("mixed", None),
        Some(_) if headers != 1 => ("unknown", None),
        Some(Provider::Generated) => ("generated", None),
        Some(Provider::Mod { integration_order }) => ("effective", Some(integration_order)),
        Some(Provider::Ambiguous) => ("unknown", None),
    };
    PackageRecord {
        package,
        status,
        effective_mod_order,
        files,
    }
}

fn source_mods(mods: &[(ModInfo, std::path::PathBuf)]) -> serde_json::Value {
    serde_json::Value::Array(
        mods.iter()
            .enumerate()
            .map(|(index, (info, _))| {
                let (mod_id, file_id) = if info.provider == "modio" {
                    clean_modio_ids(&info.resolution.url.0)
                } else {
                    (None, None)
                };
                serde_json::json!({
                    "integration_order": index,
                    "name": info.name,
                    "provider": info.provider,
                    "modio_mod_id": mod_id,
                    "modio_file_id": file_id,
                })
            })
            .collect(),
    )
}

fn remove_if_present(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("remove {}: {err}", path.display())),
    }
}

fn reusable(path: &Path, fingerprint: &serde_json::Value, mods: &serde_json::Value) -> bool {
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_BYTES as u64) {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    if validation::validate_manifest(&json).is_err() || !validation::canonical_bytes(&json, &bytes)
    {
        return false;
    }
    json["schema_version"] == SCHEMA_VERSION
        && json["producer"] == "mintfixed"
        && json["captured_after_successful_install"] == true
        && json.get("installed_pak") == Some(fingerprint)
        && json.get("source_mods") == Some(mods)
        && json["packages"].is_array()
}

/// Proof that the unchanged installation had a valid manifest. Recheck cheap
/// file metadata before skipping a second JSON parse; a changed file falls back
/// to normal publication checks. The reporter still validates the full snapshot.
pub(crate) struct VerifiedOwnership {
    path: std::path::PathBuf,
    stamp: (u64, std::time::SystemTime),
    pak: serde_json::Value,
}

fn file_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.len(), meta.modified().ok()?))
}

impl VerifiedOwnership {
    pub(crate) fn still_current(&self, vanilla_pak: &Path, merged_pak: &Path) -> bool {
        reporter_directory(vanilla_pak).is_ok_and(|dir| dir.join(FILENAME) == self.path)
            && file_stamp(&self.path) == Some(self.stamp)
            && serde_json::to_value(installed_pak_metadata(merged_pak))
                .is_ok_and(|pak| pak == self.pak)
    }
}

pub(crate) enum OwnershipReuse {
    Rebuild,
    Verified(VerifiedOwnership),
    Unavailable,
}

/// An unchanged merged PAK is not sufficient when its provenance is absent.
/// Do not force rebuilds for users who have no reporter installed or requested.
pub(crate) fn check_package_ownership(
    vanilla_pak: &Path,
    merged_pak: &Path,
    mods: &[(ModInfo, std::path::PathBuf)],
    requested: bool,
) -> OwnershipReuse {
    let dir = match reporter_directory(vanilla_pak) {
        Ok(dir) if requested || dir.join("bpcrash.exe").is_file() => dir,
        Ok(_) => return OwnershipReuse::Unavailable,
        Err(_) if requested => return OwnershipReuse::Rebuild,
        Err(_) => return OwnershipReuse::Unavailable,
    };
    let Ok(fingerprint) = serde_json::to_value(installed_pak_metadata(merged_pak)) else {
        return OwnershipReuse::Unavailable;
    };
    if fingerprint["exists"] != true
        || fingerprint["byte_size"].is_null()
        || fingerprint["modified_unix_ms"].is_null()
    {
        return OwnershipReuse::Unavailable;
    }
    let sources = source_mods(mods);
    if validation::validate_sources(&sources).is_err() {
        return OwnershipReuse::Unavailable;
    }
    let path = dir.join(FILENAME);
    if let Some(stamp) = file_stamp(&path)
        && reusable(&path, &fingerprint, &sources)
        && file_stamp(&path) == Some(stamp)
    {
        return OwnershipReuse::Verified(VerifiedOwnership {
            path,
            stamp,
            pak: fingerprint,
        });
    }
    tracing::info!(
        "Package ownership missing or invalid; rebuilding mods_P.pak to recover provenance"
    );
    OwnershipReuse::Rebuild
}

#[cfg(test)]
fn package_ownership_needs_rebuild(
    vanilla_pak: &Path,
    merged_pak: &Path,
    mods: &[(ModInfo, std::path::PathBuf)],
    requested: bool,
) -> bool {
    matches!(
        check_package_ownership(vanilla_pak, merged_pak, mods, requested),
        OwnershipReuse::Rebuild
    )
}

pub(crate) fn publish_package_ownership(
    vanilla_pak: &Path,
    merged_pak: &Path,
    mods: &[(ModInfo, std::path::PathBuf)],
    ownership: Option<&PackageOwnership>,
) -> Result<(), String> {
    let dir = reporter_directory(vanilla_pak)?;
    let latest = dir.join(FILENAME);
    let fingerprint =
        serde_json::to_value(installed_pak_metadata(merged_pak)).map_err(|err| err.to_string())?;
    let mods = source_mods(mods);
    if fingerprint["exists"] != true
        || fingerprint["byte_size"].is_null()
        || fingerprint["modified_unix_ms"].is_null()
    {
        remove_if_present(&latest)?;
        return Err("installed PAK fingerprint unavailable".into());
    }
    let Some(ownership) = ownership else {
        // No-op installs have no selection ledger. Never reconstruct ownership
        // from archive names or priority, nor certify an invalid old snapshot.
        if !reusable(&latest, &fingerprint, &mods) {
            remove_if_present(&latest)?;
            tracing::info!(
                "Package ownership unavailable for unchanged PAK; rebuild to regenerate"
            );
        }
        return Ok(());
    };
    // The PAK was replaced successfully. Invalidate previous provenance even
    // if serialization or publishing below fails.
    remove_if_present(&latest)?;
    let packages: Vec<_> = ownership
        .packages
        .iter()
        .map(|(package, files)| package_record(package, files))
        .collect();
    let snapshot = serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "producer": "mintfixed",
        "generated_unix_ms": now_ms()?,
        "captured_after_successful_install": true,
        "installed_pak": fingerprint,
        "source_mods": mods,
        "packages": packages,
    });
    validation::validate_manifest(&snapshot)
        .map_err(|err| format!("invalid ownership manifest: {err}"))?;
    let bytes = serde_json::to_vec(&snapshot).map_err(|err| err.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("package ownership exceeds 64 MiB limit".into());
    }
    write_atomically(&latest, &bytes)?;
    tracing::info!("Package ownership generated: {}", latest.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "FSD/Content/Test/BP_Test.uasset";
    const EXPORT: &str = "FSD/Content/Test/BP_Test.uexp";
    const KEY: &str = "fsd/content/test/bp_test";

    fn record(ledger: &PackageOwnership) -> PackageRecord<'_> {
        package_record(KEY, &ledger.packages[KEY])
    }

    #[test]
    fn normal_first_winner_and_rejected_inputs() {
        let mut ledger = PackageOwnership::default();
        ledger.selected(HEADER, 0);
        ledger.selected(EXPORT, 0);
        ledger.overwritten(HEADER, 1);
        ledger.rejected(EXPORT, 2);
        let package = record(&ledger);
        assert_eq!(package.status, "effective");
        assert_eq!(package.effective_mod_order, Some(0));
        assert_eq!(
            package.files[&HEADER.to_ascii_lowercase()].candidates[&1],
            Status::Overwritten
        );
        assert_eq!(
            package.files[&EXPORT.to_ascii_lowercase()].candidates[&2],
            Status::Rejected
        );
    }

    #[test]
    fn deferred_last_winner_is_only_generated_input() {
        let mut ledger = PackageOwnership::default();
        ledger.deferred(HEADER, 0);
        ledger.deferred(HEADER, 1);
        ledger.deferred(EXPORT, 1);
        ledger.generated_asset("FSD/Content/Test/BP_Test", true);
        let package = record(&ledger);
        assert_eq!(package.status, "generated");
        assert_eq!(package.effective_mod_order, None);
        let header = &package.files[&HEADER.to_ascii_lowercase()];
        assert_eq!(header.candidates[&0], Status::Overwritten);
        assert_eq!(header.candidates[&1], Status::GeneratedInput);
    }

    #[test]
    fn bundled_asset_replaces_mod_without_claiming_contribution() {
        let mut ledger = PackageOwnership::default();
        ledger.selected(HEADER, 0);
        ledger.generated_asset("FSD/Content/Test/BP_Test", false);
        let package = record(&ledger);
        assert_eq!(package.status, "generated");
        assert_eq!(
            package.files[&HEADER.to_ascii_lowercase()].candidates[&0],
            Status::Overwritten
        );
    }

    #[test]
    fn mixed_and_sidecar_only_packages_have_no_single_owner() {
        let mut ledger = PackageOwnership::default();
        ledger.selected(EXPORT, 1);
        assert_eq!(record(&ledger).status, "unknown");
        ledger.selected(HEADER, 0);
        assert_eq!(record(&ledger).status, "mixed");
        assert_eq!(record(&ledger).effective_mod_order, None);
    }

    #[test]
    fn distinct_output_spellings_are_not_certified_as_one_provider() {
        let mut ledger = PackageOwnership::default();
        ledger.selected(HEADER, 0);
        ledger.generated(&HEADER.to_ascii_lowercase(), false);
        let package = record(&ledger);
        assert_eq!(package.status, "unknown");
        assert_eq!(package.effective_mod_order, None);
        assert_eq!(
            package.files[&HEADER.to_ascii_lowercase()].effective_provider,
            Some(Provider::Ambiguous)
        );
    }

    #[test]
    fn ordinary_write_is_not_confused_with_deferred_generated_input() {
        let mut ledger = PackageOwnership::default();
        ledger.deferred(HEADER, 0);
        ledger.selected(HEADER, 1);
        ledger.generated(HEADER, true);
        let package = record(&ledger);
        assert_eq!(package.status, "generated");
        let file = &package.files[&HEADER.to_ascii_lowercase()];
        assert_eq!(file.candidates[&0], Status::GeneratedInput);
        assert_eq!(file.candidates[&1], Status::Overwritten);
    }

    #[test]
    fn rejected_package_has_no_installed_provider() {
        let mut ledger = PackageOwnership::default();
        ledger.rejected(HEADER, 0);
        ledger.rejected(EXPORT, 0);
        assert_eq!(record(&ledger).status, "not_installed");
        assert_eq!(record(&ledger).effective_mod_order, None);
    }

    #[test]
    fn normalizes_case_and_bulk_suffix_and_ignores_metadata() {
        assert_eq!(
            package_key("FSD/Content/Test/BP_Test.m.ubulk").unwrap().0,
            KEY
        );
        assert!(package_key("FSD/AssetRegistry.bin").is_none());
        assert!(package_key("meta").is_none());
    }

    #[test]
    fn unchanged_snapshot_requires_matching_fingerprint_and_source_mods() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(FILENAME);
        let fingerprint = serde_json::json!({"path":"C:/FSD/Content/Paks/mods_P.pak","exists":true,"byte_size":10,"modified_unix_ms":100});
        let mods = serde_json::json!([]);
        let snapshot = serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "producer": "mintfixed",
            "generated_unix_ms": 1,
            "captured_after_successful_install": true,
            "installed_pak": fingerprint,
            "source_mods": mods,
            "packages": [],
        });
        std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        assert!(reusable(&path, &fingerprint, &mods));
        assert!(!reusable(
            &path,
            &serde_json::json!({"byte_size":11}),
            &mods
        ));
        assert!(!reusable(
            &path,
            &fingerprint,
            &serde_json::json!([{"integration_order":0}])
        ));
    }
}
