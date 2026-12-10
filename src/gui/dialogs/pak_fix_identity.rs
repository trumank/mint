//! Content identity of standalone Elytras PAKs; disk I/O belongs on workers.
use crate::gui::*;
use mint_lib::mod_replacements::{PakFixRule, pak_fix_rules};
use sha1::{Digest, Sha1};
use std::io::Read;
use std::path::Path;

pub(super) type Identities = HashMap<String, String>;
pub(super) type Revision = (u64, (u64, u64));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FixVersion {
    Current,
    Previous,
    UnverifiedLegacyUrl,
}

/// The Git tree provides both the object ID and the file size. Only files
/// with a candidate size need to be read; names never establish identity.
pub(super) fn git_blob(path: &Path) -> std::io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(std::io::Error::other("Expected a regular file"));
    }
    let mut digest = Sha1::new();
    digest.update(format!("blob {}\0", before.len()).as_bytes());
    let mut buf = [0; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let count = file.read(&mut buf)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if size > before.len() {
            return Err(std::io::Error::other("File grew during identity check"));
        }
        digest.update(&buf[..count]);
    }
    let after = std::fs::metadata(path)?;
    if size != before.len() || size != after.len() || before.modified()? != after.modified()? {
        return Err(std::io::Error::other("File changed during identity check"));
    }
    Ok((hex::encode(digest.finalize()), size))
}

pub(super) fn scan(specs: &[ModSpecification]) -> Identities {
    let mut known: HashMap<u64, HashSet<&str>> = HashMap::new();
    for rule in pak_fix_rules() {
        for blob in std::iter::once(&rule.blob).chain(&rule.previous_blobs) {
            known.entry(blob.size).or_default().insert(&blob.oid);
        }
    }
    let mut found = HashMap::new();
    for spec in specs {
        if spec.url.starts_with("http://") || spec.url.starts_with("https://") {
            continue;
        }
        let path = Path::new(&spec.url);
        // Only standalone PAK files, including renamed ones.
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pak"))
        {
            continue;
        }
        let Ok(meta) = path.metadata() else {
            continue;
        };
        if !meta.is_file() || !known.contains_key(&meta.len()) {
            continue;
        }
        if let Ok((oid, size)) = git_blob(path)
            && known
                .get(&size)
                .is_some_and(|ids| ids.contains(oid.as_str()))
        {
            found.insert(spec.url.clone(), oid);
        }
    }
    found
}

pub(super) fn version(
    rule: &PakFixRule,
    spec: &ModSpecification,
    identities: &Identities,
) -> Option<FixVersion> {
    if let Some(oid) = identities.get(&spec.url) {
        if *oid == rule.blob.oid {
            return Some(FixVersion::Current);
        }
        if rule.previous_blobs.iter().any(|blob| blob.oid == *oid) {
            return Some(FixVersion::Previous);
        }
    }
    // A pinned URL refers to immutable content. Do not fetch arbitrary URLs
    // simply to look for duplicates. Preserve exact legacy upstream main URLs
    // as unverified, rather than silently installing another copy beside them.
    const ROOT: &str = "https://github.com/Elytras/drg-pakfixes/raw/";
    const RAW: &str = "https://raw.githubusercontent.com/Elytras/drg-pakfixes/";
    if let Some((commit, path)) = rule
        .replacement
        .strip_prefix(ROOT)
        .and_then(|s| s.split_once('/'))
    {
        let url = spec.url.split(['?', '#']).next().unwrap_or(&spec.url);
        if url == rule.replacement || url == format!("{RAW}{commit}/{path}") {
            return Some(FixVersion::Current);
        }
        // Recognize the previous shipped snapshot, including the three PAKs
        // that moved out of experimental/ without changing their bytes.
        const SEASON_SEVEN: &str = "1f6c60af107a2c799fbeb195033d8b92744c7a31";
        const FAST_JSON: &str = "e60f02563d798aa9ec511dbf4242b9a527833b9f";
        // The Fast JSON snapshot retained every previously shipped blob.
        // Its two new files did not belong to the older catalog.
        if commit == FAST_JSON
            && !matches!(path, "CD2FastJson_P.pak" | "DRGLibFastJson_P.pak")
            && (url == format!("{ROOT}{SEASON_SEVEN}/{path}")
                || url == format!("{RAW}{SEASON_SEVEN}/{path}"))
        {
            return Some(FixVersion::Current);
        }
        if commit == SEASON_SEVEN
            || (commit == FAST_JSON
                && !matches!(path, "CD2FastJson_P.pak" | "DRGLibFastJson_P.pak"))
        {
            const PREVIOUS: &str = "2f85916a331dbd5bfcdb4c63bbd1995b1cb7af35";
            let old_path = match path {
                "SeasonChallengesFix_P.pak"
                | "VanityEraserFix_P.pak"
                | "AllCampaignsList_P.pak" => format!("experimental/{path}"),
                _ => path.to_owned(),
            };
            if url == format!("{ROOT}{PREVIOUS}/{old_path}")
                || url == format!("{RAW}{PREVIOUS}/{old_path}")
            {
                return Some(if path == "CombinedPresetsFix_P.pak" {
                    FixVersion::Previous
                } else {
                    FixVersion::Current
                });
            }
            if url == format!("{ROOT}main/{old_path}") || url == format!("{RAW}main/{old_path}") {
                return Some(FixVersion::UnverifiedLegacyUrl);
            }
        }
        if url == format!("{ROOT}main/{path}") || url == format!("{RAW}main/{path}") {
            return Some(FixVersion::UnverifiedLegacyUrl);
        }
    }
    None
}

pub(in crate::gui) struct IdentitySnapshot {
    pub(super) rid: RequestID,
    pub(super) revision: Revision,
    pub(super) result: Result<Identities, String>,
}

#[derive(Debug)]
pub struct PakFixScan {
    rid: RequestID,
    revision: Revision,
    result: Result<Identities, String>,
}

impl PakFixScan {
    pub(super) fn send(app: &mut App, ctx: &egui::Context, revision: Revision) {
        let specs = crate::mod_identity::all_specs(&app.state.mod_data);
        let rid = app.request_counter.next();
        let tx = app.tx.clone();
        let ctx = ctx.clone();
        let handle = tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || scan(&specs))
                .await
                .map_err(|err| format!("PAK identity scan failed: {err}"));
            let _ = tx
                .send(message::Message::PakFixScan(Self {
                    rid,
                    revision,
                    result,
                }))
                .await;
            ctx.request_repaint();
        });
        app.install_state.pak_fix_scan = Some(MessageHandle {
            rid,
            handle,
            state: (),
        });
    }

    pub(in crate::gui) fn receive(self, app: &mut App) {
        if app
            .install_state
            .pak_fix_scan
            .as_ref()
            .is_some_and(|job| job.rid == self.rid)
        {
            app.install_state.pak_fix_scan = None;
            app.install_state.pak_fix_identities = Some(IdentitySnapshot {
                rid: self.rid,
                revision: self.revision,
                result: self.result,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn computes_git_blob_object_id_not_plain_sha1() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("renamed.pak");
        std::fs::write(&path, b"hello\n").unwrap();
        assert_eq!(
            git_blob(&path).unwrap(),
            ("ce013625030ba8dba906f756967f9e9ca394464a".into(), 6)
        );
    }
    #[test]
    fn local_filename_is_not_identity() {
        let rule = pak_fix_rules()
            .iter()
            .find(|r| r.replacement_name == "Enemy Radar Fix")
            .unwrap();
        let unrelated = ModSpecification::new("/mods/EnemyRadarFix_P.pak".into());
        let renamed = ModSpecification::new("/mods/renamed.pak".into());
        let identities = HashMap::from([(renamed.url.clone(), rule.blob.oid.clone())]);
        assert_eq!(version(rule, &unrelated, &identities), None);
        assert_eq!(
            version(rule, &renamed, &identities),
            Some(FixVersion::Current)
        );
    }
    #[test]
    fn previous_season_seven_snapshot_urls_keep_their_identity() {
        let old = "2f85916a331dbd5bfcdb4c63bbd1995b1cb7af35";
        for (name, path, expected) in [
            (
                "Combined Presets Fix",
                "CombinedPresetsFix_P.pak",
                FixVersion::Previous,
            ),
            (
                "Season Challenges Fix",
                "experimental/SeasonChallengesFix_P.pak",
                FixVersion::Current,
            ),
            (
                "Enemy Radar Fix",
                "EnemyRadarFix_P.pak",
                FixVersion::Current,
            ),
        ] {
            let rule = pak_fix_rules()
                .iter()
                .find(|r| r.replacement_name == name)
                .unwrap();
            for root in [
                "https://github.com/Elytras/drg-pakfixes/raw/",
                "https://raw.githubusercontent.com/Elytras/drg-pakfixes/",
            ] {
                let spec = ModSpecification::new(format!("{root}{old}/{path}"));
                assert_eq!(version(rule, &spec, &HashMap::new()), Some(expected));
            }
        }
    }

    #[test]
    fn fast_json_snapshot_preserves_only_known_older_urls() {
        let old = "1f6c60af107a2c799fbeb195033d8b92744c7a31";
        for rule in pak_fix_rules() {
            let path = rule.replacement.rsplit('/').next().unwrap();
            let expected = if matches!(path, "CD2FastJson_P.pak" | "DRGLibFastJson_P.pak") {
                None
            } else {
                Some(FixVersion::Current)
            };
            for root in [
                "https://github.com/Elytras/drg-pakfixes/raw/",
                "https://raw.githubusercontent.com/Elytras/drg-pakfixes/",
            ] {
                let spec = ModSpecification::new(format!("{root}{old}/{path}"));
                assert_eq!(version(rule, &spec, &HashMap::new()), expected);
            }
        }
    }

    #[test]
    fn only_catalogued_previous_content_is_updatable() {
        let mut rule = pak_fix_rules()[0].clone();
        let old = "a".repeat(40);
        rule.previous_blobs
            .push(mint_lib::mod_replacements::PakFixBlob {
                oid: old.clone(),
                size: 1,
            });
        let spec = ModSpecification::new("/mods/old.pak".into());
        let ids = HashMap::from([(spec.url.clone(), old)]);
        assert_eq!(version(&rule, &spec, &ids), Some(FixVersion::Previous));
        assert_eq!(version(&rule, &spec, &HashMap::new()), None);
    }
}
