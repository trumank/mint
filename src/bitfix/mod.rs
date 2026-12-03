//! bitfix (<https://github.com/trumank/bitfix>): a proxy DLL that applies Lua byte patches to the
//! game exe at startup. A profile entry whose name ends in `.lua` (a local path or a URL) is a
//! bitfix patch rather than a pak. Integration copies the selected patches into
//! `Binaries/Win64/bitfix/` and installs the DLL as `d3d9.dll` beside the exe; the mint hook
//! already holds `x3daudio1_7.dll`. Patches are tracked in a manifest so that disabling them, or
//! uninstalling, removes exactly what mint placed and never a hand-installed file.
//! The bundled proxy is parked as `d3d9.dll.disabled` while Bitfix is disabled or uninstalled.
//!
//! The DLL is the official CI build of trumank/bitfix@7cd8ee9 (release asset
//! `bitfix-7cd8ee9.zip`), bundled in `assets/bitfix/` with its MIT license. bitfix only publishes a
//! rolling `latest` pre-release that CI re-cuts on every push, so a pinned download URL would rot.
//! To update: replace `assets/bitfix/bitfix.dll` and bump `DLL_SHA256` below.

use crate::providers::{ModInfo, ModSpecification};

mod crash;
mod discovery;
mod proxy;
mod sync;

pub(crate) use crash::{ScriptBlame, blame_scripts};
pub(crate) use discovery::import_existing;
pub use proxy::conflicting_proxy;
pub use sync::{disable, sync};

const DLL: &[u8] = include_bytes!("../../assets/bitfix/bitfix.dll");
#[cfg(test)]
const DLL_SHA256: &str = "b07861dac526f3617cd9652bc31e157b2240da65c66ab2fa64135ba7ba0ca5f6";
const PROXY_NAME: &str = "d3d9.dll";
const DISABLED_PROXY_NAME: &str = "d3d9.dll.disabled";
const PATCH_DIR: &str = "bitfix";
const MANIFEST: &str = "mint_installed.txt";

pub fn is_patch(info: &ModInfo) -> bool {
    info.name.to_ascii_lowercase().ends_with(".lua")
}

pub(crate) fn is_patch_spec(spec: &ModSpecification) -> bool {
    spec.url
        .split(['?', '#'])
        .next()
        .unwrap_or(&spec.url)
        .to_ascii_lowercase()
        .ends_with(".lua")
}

/// What a BP-Crash-Reporter report says about bitfix in the crashed process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CrashEvidence {
    /// The bundled DLL was loaded, so its Lua patches were applied to the game's code.
    Loaded,
    /// The faulting instruction or the native call stack is inside a `d3d9.dll`.
    InStack,
}

/// `SizeOfImage` from a PE header: the size the reporter lists for a loaded module.
fn image_size(dll: &[u8]) -> Option<u64> {
    let pe = u32::from_le_bytes(dll.get(0x3c..0x40)?.try_into().ok()?) as usize;
    Some(u32::from_le_bytes(dll.get(pe + 80..pe + 84)?.try_into().ok()?).into())
}

/// Read a crash report for signs of bitfix. The game loads the system `d3d9.dll` under the same
/// name, so the proxy is told apart by its image size in the report's module list.
// ponytail: only the bundled build is recognised; keep a list of sizes if hand-installed or
// older builds need detecting. A stack frame cannot say which d3d9.dll it is in, so with the
// proxy loaded any d3d9.dll frame counts.
pub(crate) fn crash_evidence(report: &str) -> Option<CrashEvidence> {
    let ours = image_size(DLL)?;
    let (mut section, mut loaded, mut in_stack) = ("", false, false);
    for line in report.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("--- ") {
            section = name;
            continue;
        }
        let is_proxy_name = line.to_ascii_lowercase().contains("d3d9.dll");
        if section.starts_with("loaded modules") {
            let mut fields = line.split_whitespace();
            let size = fields
                .nth(1)
                .and_then(|size| u64::from_str_radix(size.trim_start_matches("0x"), 16).ok());
            loaded |= is_proxy_name && size == Some(ours);
        } else if section.starts_with("faulting instruction")
            || section.starts_with("native call stack")
        {
            in_stack |= is_proxy_name;
        }
    }
    loaded.then_some(if in_stack {
        CrashEvidence::InStack
    } else {
        CrashEvidence::Loaded
    })
}

/// Names of the `*.lua` patches now in the game's bitfix folder, managed or hand-installed.
pub(crate) fn installed_script_names(bin: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(bin.join(PATCH_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.to_ascii_lowercase().ends_with(".lua"))
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use fs_err as fs;
    use mint_lib::{DRGInstallation, DRGInstallationType};
    #[test]
    fn conflicting_proxy_does_not_delete_previous_patches() {
        let tmp = tempfile::tempdir().unwrap();
        let installation = DRGInstallation {
            root: tmp.path().join("FSD"),
            installation_type: DRGInstallationType::Steam,
        };
        let bin = installation.binaries_directory();
        let dir = bin.join(PATCH_DIR);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("old.lua"), "return {}").unwrap();
        fs::write(dir.join(MANIFEST), "old.lua").unwrap();
        fs::write(bin.join(PROXY_NAME), "other tool").unwrap();
        let source = tmp.path().join("new.lua");
        fs::write(&source, "return {}").unwrap();
        assert!(sync(&installation, &[("new.lua", &source)]).is_err());
        assert_eq!(
            fs::read_to_string(dir.join("old.lua")).unwrap(),
            "return {}"
        );
        assert_eq!(fs::read_to_string(dir.join(MANIFEST)).unwrap(), "old.lua");
        assert_eq!(fs::read(bin.join(PROXY_NAME)).unwrap(), b"other tool");
    }
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn crash_evidence_tells_the_proxy_from_the_system_d3d9() {
        let size = image_size(DLL).unwrap();
        let report = |modules: &str, frame: &str| {
            format!(
                "=== BPCrashHandler report ===\n--- loaded modules ---\n  0x00007FF618D60000  \
                 0x06D32000  FSD-Win64-Shipping.exe\n{modules}\n--- faulting instruction ---\n\
                 FSD-Win64-Shipping.exe!Foo+0xC\n\n--- native call stack (probable return \
                 addresses, any module) ---\n   0  {frame}\n"
            )
        };
        let system = "  0x00007FFCDC510000  0x001D1000  d3d9.dll";
        let proxy = format!("  0x00007FFCDC000000  0x{size:08X}  d3d9.dll\n{system}");
        let game = "FSD-Win64-Shipping.exe!Bar+0x1";
        assert_eq!(crash_evidence(&report(system, "d3d9.dll+0x10")), None);
        assert_eq!(
            crash_evidence(&report(&proxy, game)),
            Some(CrashEvidence::Loaded)
        );
        assert_eq!(
            crash_evidence(&report(&proxy, "d3d9.dll+0x10")),
            Some(CrashEvidence::InStack)
        );
    }

    #[test]
    fn bundled_dll_matches_pinned_release() {
        assert_eq!(hex::encode(Sha256::digest(DLL)), DLL_SHA256);
    }

    #[test]
    fn sync_installs_and_removes_only_its_own_files() {
        let tmp = tempfile::tempdir().unwrap();
        let installation = DRGInstallation {
            root: tmp.path().join("FSD"),
            installation_type: DRGInstallationType::Steam,
        };
        let bin = installation.binaries_directory();
        let dir = bin.join(PATCH_DIR);
        fs::create_dir_all(&dir).unwrap();
        let src = tmp.path().join("fix.lua");
        fs::write(&src, "return {}").unwrap();
        let disabled = dir.join("hand.lua.disabled");
        fs::write(&disabled, "x").unwrap();

        sync(&installation, &[("fix.lua", &src)]).unwrap();
        assert_eq!(fs::read(bin.join(PROXY_NAME)).unwrap(), DLL);
        assert_eq!(
            fs::read_to_string(dir.join("fix.lua")).unwrap(),
            "return {}"
        );

        // A hand-installed patch that differs is never overwritten.
        let other = tmp.path().join("other").join("hand.lua");
        fs::create_dir_all(other.parent().unwrap()).unwrap();
        fs::write(&other, "new").unwrap();
        fs::write(dir.join("hand.lua"), "old").unwrap();
        assert!(sync(&installation, &[("hand.lua", &other)]).is_err());
        assert_eq!(fs::read_to_string(dir.join("hand.lua")).unwrap(), "old");

        // Uninstall parks the DLL even if a manually installed Lua script remains.
        disable(&installation).unwrap();
        assert!(!dir.join("fix.lua").exists());
        assert!(!bin.join(PROXY_NAME).exists());
        assert_eq!(fs::read(bin.join(DISABLED_PROXY_NAME)).unwrap(), DLL);
        assert_eq!(fs::read_to_string(dir.join("hand.lua")).unwrap(), "old");
        disable(&installation).unwrap(); // Idempotent.

        // An enabled reinstall restores the parked DLL for the hand-installed script.
        sync(&installation, &[]).unwrap();
        assert_eq!(fs::read(bin.join(PROXY_NAME)).unwrap(), DLL);
        assert!(!bin.join(DISABLED_PROXY_NAME).exists());
        sync(&installation, &[("fix.lua", &src)]).unwrap();
        assert!(dir.join("fix.lua").exists());

        fs::remove_file(dir.join("hand.lua")).unwrap();
        sync(&installation, &[]).unwrap();
        assert!(!bin.join(PROXY_NAME).exists());
        assert!(bin.join(DISABLED_PROXY_NAME).exists());
        assert!(!dir.join(MANIFEST).exists());
        assert!(disabled.exists());
    }

    #[test]
    fn disabling_never_overwrites_a_foreign_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let installation = DRGInstallation {
            root: tmp.path().join("FSD"),
            installation_type: DRGInstallationType::Steam,
        };
        let bin = installation.binaries_directory();
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join(PROXY_NAME), DLL).unwrap();
        fs::write(bin.join(DISABLED_PROXY_NAME), b"foreign backup").unwrap();
        assert!(disable(&installation).is_err());
        assert_eq!(fs::read(bin.join(PROXY_NAME)).unwrap(), DLL);
        assert_eq!(
            fs::read(bin.join(DISABLED_PROXY_NAME)).unwrap(),
            b"foreign backup"
        );
    }

    #[test]
    fn disabled_proxy_is_restored_for_managed_scripts() {
        let tmp = tempfile::tempdir().unwrap();
        let installation = DRGInstallation {
            root: tmp.path().join("FSD"),
            installation_type: DRGInstallationType::Steam,
        };
        let src = tmp.path().join("fix.lua");
        fs::write(&src, "return {}").unwrap();
        let bin = installation.binaries_directory();
        sync(&installation, &[("fix.lua", &src)]).unwrap();
        disable(&installation).unwrap();
        assert!(!bin.join(PROXY_NAME).exists());
        sync(&installation, &[("fix.lua", &src)]).unwrap();
        assert_eq!(fs::read(bin.join(PROXY_NAME)).unwrap(), DLL);
        assert!(!bin.join(DISABLED_PROXY_NAME).exists());
        assert!(bin.join(PATCH_DIR).join("fix.lua").exists());
    }

    #[test]
    fn sync_refuses_a_foreign_proxy_dll() {
        let tmp = tempfile::tempdir().unwrap();
        let installation = DRGInstallation {
            root: tmp.path().join("FSD"),
            installation_type: DRGInstallationType::Steam,
        };
        let bin = installation.binaries_directory();
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join(PROXY_NAME), "reshade").unwrap();
        let src = tmp.path().join("fix.lua");
        fs::write(&src, "return {}").unwrap();
        assert!(sync(&installation, &[("fix.lua", &src)]).is_err());
        assert_eq!(fs::read(bin.join(PROXY_NAME)).unwrap(), b"reshade");
        sync(&installation, &[]).unwrap();
        assert_eq!(fs::read(bin.join(PROXY_NAME)).unwrap(), b"reshade");
    }
}
