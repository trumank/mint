//! Windows-only console lifecycle. The GUI never inherits a console implicitly.
use std::path::Path;

use mint::state::VersionAnnotatedConfig;
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole};

/// CLI invocations reuse the caller's terminal without opening a new window.
/// Redirected standard handles are preserved by Windows when explicitly supplied.
pub(crate) fn attach_parent() {
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    let _ = ansi_term::enable_ansi_support();
}

/// Read the active config after application-data relocation, without loading mods.
pub(crate) fn open_if_enabled(config_dir: &Path) -> windows::core::Result<()> {
    let native = mint::state::compatibility::native_config_path(config_dir);
    let path = if native.try_exists().unwrap_or(true) {
        native
    } else {
        config_dir.join("config.json")
    };
    let enabled = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<VersionAnnotatedConfig>(&bytes).ok())
        .is_some_and(|config| match config {
            VersionAnnotatedConfig::V0_0_0(config) => config.show_startup_console,
            VersionAnnotatedConfig::Unsupported => false,
        });
    if enabled {
        // Reuse the terminal that launched Mintfixed (including cargo run).
        // ERROR_ACCESS_DENIED means this process already has a console.
        if let Err(error) = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }
            && error.code()
                != windows::core::HRESULT::from_win32(
                    windows::Win32::Foundation::ERROR_ACCESS_DENIED.0,
                )
        {
            unsafe { AllocConsole()? };
        }
        let _ = ansi_term::enable_ansi_support();
    }
    Ok(())
}
