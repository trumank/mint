//! Shared naming and destination logic for GUI exports.
use std::path::{Path, PathBuf};

pub(crate) const MAX_EXPORT_ATTEMPTS: usize = 10_000;

/// All exports live beside the executable, irrespective of the working directory.
pub(crate) fn export_folder(exe: &Path) -> Result<PathBuf, String> {
    let folder = exe
        .parent()
        .ok_or("Cannot determine the executable's folder")?
        .join("mintfixed exports");
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("Cannot create export folder {}: {error}", folder.display()))?;
    Ok(folder)
}

fn avoid_windows_device_name(name: String, check_before_dot: bool) -> String {
    let device = if check_before_dot {
        name.split('.').next().unwrap_or_default()
    } else {
        name.as_str()
    };
    if matches!(
        device.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        format!("_{name}")
    } else {
        name
    }
}

/// Preserve the existing, user-friendly group and JSON/TXT profile filenames.
pub(crate) fn document_stem(name: &str, fallback: &str) -> String {
    let sanitized: String = name
        .chars()
        .take(100)
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .collect();
    let stem = sanitized.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    let stem = if stem.is_empty() { fallback } else { stem };
    avoid_windows_device_name(stem.to_owned(), true)
}

/// Portable ZIP exports deliberately use the stricter historical ASCII naming.
pub(crate) fn portable_profile_stem(name: &str) -> String {
    let safe = avoid_windows_device_name(super::filenames::safe_component(name), false);
    format!("{safe}-profile")
}

pub(crate) fn export_filename(stem: &str, extension: &str, number: usize) -> String {
    if number == 1 {
        format!("{stem}.{extension}")
    } else {
        format!("{stem} ({number}).{extension}")
    }
}

/// Select an unused path for ZIP/group exports. The eventual writer must still
/// use create_new(), as another process may claim the path after this check.
pub(crate) fn next_available_path(
    folder: &Path,
    stem: &str,
    extension: &str,
) -> Result<Option<PathBuf>, String> {
    for number in 1..=MAX_EXPORT_ATTEMPTS {
        let path = folder.join(export_filename(stem, extension, number));
        match std::fs::metadata(&path) {
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Some(path)),
            Err(error) => {
                return Err(format!(
                    "Cannot access export path {}: {error}",
                    path.display()
                ));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_stems_preserve_existing_names() {
        assert_eq!(document_stem("Test: Profile", "profile"), "Test_ Profile");
        assert_eq!(
            document_stem("Tools: Utility/Mods", "group"),
            "Tools_ Utility_Mods"
        );
        assert_eq!(document_stem("CON", "group"), "_CON");
        assert_eq!(document_stem("con.txt", "profile"), "_con.txt");
        assert_eq!(document_stem("...", "group"), "group");
    }

    #[test]
    fn portable_profile_uses_existing_strict_name() {
        assert_eq!(
            portable_profile_stem("Test: Profile"),
            "Test__Profile-profile"
        );
        assert_eq!(portable_profile_stem("CON"), "_CON-profile");
        assert_eq!(export_filename("profile", "zip", 2), "profile (2).zip");
    }

    #[test]
    fn available_path_skips_existing_files() {
        let temp = tempfile::tempdir().unwrap();
        let folder = export_folder(&temp.path().join("mintfixed.exe")).unwrap();
        let first = next_available_path(&folder, "Example", "json")
            .unwrap()
            .unwrap();
        std::fs::write(&first, "existing").unwrap();
        let next = next_available_path(&folder, "Example", "json")
            .unwrap()
            .unwrap();
        assert_eq!(next.file_name().unwrap(), "Example (2).json");
        assert_eq!(std::fs::read_to_string(first).unwrap(), "existing");
    }
}
