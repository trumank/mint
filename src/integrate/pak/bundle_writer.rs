// Archive writing and case-preserving path normalization for the integrated mod pak.
// The implementation is intentionally unchanged from integrate.rs.
use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, Write};
use std::path::PathBuf;

use mint_lib::mod_info::{ApprovalStatus, Meta, MetaConfig, MetaMod};
use repak::PakWriter;
use uasset_utils::paths::{PakPath, PakPathBuf, PakPathComponentTrait};
use unreal_asset::Asset;

use super::IntegrationError;
use crate::providers::ModInfo;

pub(super) struct ModBundleWriter<W: Write + Seek> {
    pak_writer: PakWriter<W>,
    directories: HashMap<String, Dir>,
}

impl<W: Write + Seek> ModBundleWriter<W> {
    pub(super) fn new(writer: W, fsd_paths: &[String]) -> Result<Self, IntegrationError> {
        let mut directories: HashMap<String, Dir> = HashMap::new();
        for f in fsd_paths {
            let mut dir = &mut directories;
            for c in PakPath::new(f).components() {
                dir = &mut dir
                    .entry(c.as_str().to_ascii_lowercase())
                    .or_insert(Dir {
                        name: c.to_string(),
                        children: Default::default(),
                    })
                    .children;
            }
        }

        Ok(Self {
            pak_writer: repak::PakBuilder::new()
                .compression([repak::Compression::Zlib])
                .writer(writer, repak::Version::V11, "../../../".to_string(), None),
            directories,
        })
    }
    /// Used to normalize match path case to existing files in the DRG pak.
    pub(super) fn normalize_path(&self, path_str: &str) -> PakPathBuf {
        let mut dir = Some(&self.directories);
        let path = PakPath::new(path_str);
        let mut normalized_path = PakPathBuf::new();
        for c in path.components() {
            if let Some(entry) = dir.and_then(|d| d.get(&c.as_str().to_ascii_lowercase())) {
                normalized_path.push(&entry.name);
                dir = Some(&entry.children);
            } else {
                normalized_path.push(c);
            }
        }
        normalized_path
    }

    pub(super) fn write_file(&mut self, data: &[u8], path: &str) -> Result<(), IntegrationError> {
        self.pak_writer
            .write_file(self.normalize_path(path).as_str(), false, data)?;
        Ok(())
    }

    /// Hashes an entry off the writer's thread; `write_entry` then appends it in order.
    pub(super) fn entry_builder(&self) -> repak::EntryBuilder {
        self.pak_writer.entry_builder()
    }

    pub(super) fn write_entry<D: AsRef<[u8]>>(
        &mut self,
        entry: repak::PartialEntry<D>,
        path: &str,
    ) -> Result<(), IntegrationError> {
        let path = self.normalize_path(path).as_str().to_string();
        self.pak_writer.write_entry(path, entry)?;
        Ok(())
    }

    pub(super) fn write_asset<C: Read + Seek>(
        &mut self,
        asset: Asset<C>,
        path: &str,
    ) -> Result<(), IntegrationError> {
        let mut data_out = (Cursor::new(vec![]), Cursor::new(vec![]));

        asset.write_data(&mut data_out.0, Some(&mut data_out.1))?;
        data_out.0.rewind()?;
        data_out.1.rewind()?;

        self.write_file(&data_out.0.into_inner(), &format!("{path}.uasset"))?;
        self.write_file(&data_out.1.into_inner(), &format!("{path}.uexp"))?;

        Ok(())
    }

    pub(super) fn finish(self) -> Result<(), IntegrationError> {
        self.pak_writer.write_index()?;
        Ok(())
    }
}

/// The pak's `meta` entry (read by the hook): MINT's version, the settings, the mod list and
/// whether bitfix is active. A mod without mod.io tags (a local or http file) is recorded as
/// Sandbox, so it tags the lobby as modded.
pub(super) fn meta_bytes(config: MetaConfig, bitfix: bool, mods: &[(ModInfo, PathBuf)]) -> Vec<u8> {
    let meta = Meta {
        version: mint_lib::built_info::version().into(),
        config,
        bitfix,
        mods: mods
            .iter()
            .map(|(info, _)| MetaMod {
                name: info.name.clone(),
                version: "TODO".into(), // TODO
                author: "TODO".into(),  // TODO
                required: info.suggested_require,
                url: info.resolution.get_resolvable_url_or_name().to_string(),
                approval: info
                    .modio_tags
                    .as_ref()
                    .map(|t| t.approval_status)
                    .unwrap_or(ApprovalStatus::Sandbox),
            })
            .collect(),
    };
    postcard::to_allocvec(&meta).unwrap()
}

#[derive(Debug, Default)]
struct Dir {
    name: String,
    children: HashMap<String, Dir>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_normalizes_existing_path_case() {
        let known = vec!["FSD/Content/Game/BP_GameInstance.uasset".to_string()];
        let bundle = ModBundleWriter::new(Cursor::new(Vec::<u8>::new()), &known).unwrap();
        assert_eq!(
            bundle
                .normalize_path("fsd/content/game/bp_gameinstance.uasset")
                .as_str(),
            "FSD/Content/Game/BP_GameInstance.uasset"
        );
    }

    fn meta_for(mods: &[(Option<ApprovalStatus>, &str)], bitfix: bool) -> Meta {
        use crate::providers::{ModResolution, ModSpecification};
        use mint_lib::mod_info::{ModioTags, RequiredStatus};
        let mods: Vec<_> = mods
            .iter()
            .map(|&(approval, url)| {
                let info = ModInfo {
                    provider: if approval.is_some() { "modio" } else { "file" },
                    name: url.into(),
                    spec: ModSpecification::new(url.into()),
                    versions: vec![],
                    resolution: ModResolution::resolvable(url.to_owned().into()),
                    suggested_require: false,
                    suggested_dependencies: vec![],
                    modio_tags: approval.map(|approval_status| ModioTags {
                        qol: false,
                        gameplay: false,
                        audio: false,
                        visual: false,
                        framework: false,
                        versions: Default::default(),
                        required_status: RequiredStatus::Optional,
                        approval_status,
                    }),
                    modio_id: None,
                };
                (info, PathBuf::new())
            })
            .collect();
        let config = MetaConfig {
            bundled_crash_reporter: false,
            bitfix_enabled: bitfix,
        };
        postcard::from_bytes(&meta_bytes(config, bitfix, &mods)).unwrap()
    }

    #[test]
    fn meta_tags_the_lobby_only_past_verified_mod_io_mods() {
        let verified = (
            Some(ApprovalStatus::Verified),
            "https://mod.io/g/drg/m/a#1/2",
        );
        assert!(!meta_for(&[verified], false).needs_modded_tag());
        assert!(meta_for(&[verified], true).needs_modded_tag());
        assert!(
            meta_for(
                &[
                    verified,
                    (Some(ApprovalStatus::Approved), "https://mod.io/g/drg/m/b")
                ],
                false
            )
            .needs_modded_tag()
        );
        // A local pak has no mod.io tags; it lands as Sandbox and tags the lobby.
        let local = meta_for(&[verified, (None, "C:/mods/Local.pak")], false);
        assert_eq!(local.mods[1].approval, ApprovalStatus::Sandbox);
        assert!(local.needs_modded_tag());
    }

    #[test]
    fn writer_preserves_new_file_names() {
        let known = vec!["FSD/Content/Game/BP_GameInstance.uasset".to_string()];
        let bundle = ModBundleWriter::new(Cursor::new(Vec::<u8>::new()), &known).unwrap();
        assert_eq!(
            bundle
                .normalize_path("fsd/content/game/Added.uasset")
                .as_str(),
            "FSD/Content/Game/Added.uasset"
        );
    }
}
