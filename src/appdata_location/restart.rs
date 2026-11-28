//! Request a clean restart after the GUI and runtime shut down.
use std::io;
use std::path::{Path, PathBuf};

use super::paths::invalid;

static RESTART_EXE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

// Request a normal GUI shutdown; main relaunches only after the runtime,
// logging guard have both been dropped.
pub(crate) fn request_restart(executable: PathBuf) -> io::Result<()> {
    if !executable.is_file() {
        return Err(invalid(format!(
            "Restart executable not found: {}",
            executable.display()
        )));
    }
    RESTART_EXE
        .set(executable)
        .map_err(|_| invalid("Restart already requested."))
}

/// Executable selected by the GUI for a clean restart, if any.
pub fn restart_executable() -> Option<&'static Path> {
    RESTART_EXE.get().map(PathBuf::as_path)
}
