//! Edit the reporter's own configuration; do not mirror it into PAK metadata.
use std::{io::Write, path::Path};

use anyhow::{Context, Result};

const KEY: &str = "static_analysis";

// Match the 1.8 loader: first matching key, case-sensitive, no inline comments.
fn is_key(line: &str) -> bool {
    let line = line.trim_matches([' ', '\t', '\r', '\n']);
    !line.starts_with('#')
        && !line.starts_with("//")
        && line
            .split_once('=')
            .is_some_and(|(key, _)| key.trim_matches([' ', '\t', '\r', '\n']) == KEY)
}

fn enabled(body: &str) -> bool {
    body.lines().find(|line| is_key(line)).is_some_and(|line| {
        line.split_once('=')
            .is_some_and(|(_, value)| value.trim_matches([' ', '\t', '\r', '\n']) == "1")
    })
}

fn updated(body: &str, value: bool) -> String {
    let newline = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let setting = if value {
        "static_analysis = 1"
    } else {
        "static_analysis = 0"
    };
    let mut result = String::new();
    let mut found = false;
    for line in body.split_inclusive('\n') {
        if is_key(line) {
            if !found {
                result.push_str(setting);
                result.push_str(if line.ends_with("\r\n") {
                    "\r\n"
                } else if line.ends_with('\n') {
                    "\n"
                } else {
                    ""
                });
                found = true;
            }
            // Remove duplicate active keys: the upstream reader uses the first.
        } else {
            result.push_str(line);
        }
    }
    if !found {
        if !result.is_empty() && !result.ends_with('\n') {
            result.push_str(newline);
        }
        result.push_str(setting);
        result.push_str(newline);
    }
    result
}

pub(crate) fn static_analysis_enabled(bin_dir: &Path) -> Result<bool> {
    let path = bin_dir.join("mintfixed-bpcrash").join("bpcrash.cfg");
    Ok(enabled(
        &std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?,
    ))
}

pub(crate) fn set_static_analysis(bin_dir: &Path, value: bool) -> Result<()> {
    let _guard = super::CRASH_REPORTER_INSTALL_LOCK.try_lock().map_err(|_| {
        anyhow::anyhow!(
            "BP-Crash-Reporter is busy or its installation lock is unavailable; retry shortly"
        )
    })?;
    let path = bin_dir.join("mintfixed-bpcrash").join("bpcrash.cfg");
    let old = std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let new = updated(&old, value);
    replace_config(&path, &old, &new)
}

/// Called by the installer while holding its lock. Preserve any explicit value,
/// including 0 or an unrecognized value (the upstream loader treats it as off).
pub(super) fn ensure_default(path: &Path) -> Result<bool> {
    let old = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    if old.lines().any(is_key) {
        return Ok(false);
    }
    let new = updated(&old, true);
    replace_config(path, &old, &new)?;
    Ok(true)
}

fn replace_config(path: &Path, old: &str, new: &str) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let dir = path.parent().context("missing bpcrash.cfg directory")?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged
        .as_file()
        .set_permissions(std::fs::metadata(path)?.permissions())?;
    staged.write_all(new.as_bytes())?;
    staged.as_file().sync_all()?;
    // Avoid overwriting a manual config edit observed while preparing the write.
    anyhow::ensure!(
        std::fs::read_to_string(path)? == old,
        "bpcrash.cfg changed; retry the setting"
    );
    staged
        .persist(path)
        .with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_analysis_default_migration_preserves_explicit_values() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bpcrash.cfg");
        let old = "# keep me\r\nprocess = custom.exe\r\n# static_analysis = 0\r\n";
        std::fs::write(&path, old).unwrap();
        assert!(ensure_default(&path).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{old}static_analysis = 1\r\n")
        );
        assert!(!ensure_default(&path).unwrap());
        for explicit in [
            "static_analysis = 0\n",
            "static_analysis = 1\n",
            "static_analysis = invalid\n",
            "static_analysis = 0\nstatic_analysis = 1\n",
        ] {
            std::fs::write(&path, explicit).unwrap();
            assert!(!ensure_default(&path).unwrap());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), explicit);
        }
    }

    #[test]
    fn static_analysis_respects_first_key_and_upstream_missing_key_is_off() {
        assert!(!enabled("process = FSD.exe\n# static_analysis = 1\n"));
        assert!(!enabled("static_analysis = 0\nstatic_analysis = 1\n"));
        assert!(!enabled("static_analysis = 1 # inline comment\n"));
        assert!(enabled(
            " // static_analysis = 0\r\n static_analysis = 1 \r\n"
        ));
    }

    #[test]
    fn static_analysis_preserves_unrelated_settings_and_line_endings() {
        let old = "# keep me\r\nprocess = custom.exe\r\npaks = D:\\mods\r\nstatic_analysis = 0\r\nstatic_analysis = 1\r\n";
        let new = updated(old, true);
        assert_eq!(
            new,
            "# keep me\r\nprocess = custom.exe\r\npaks = D:\\mods\r\nstatic_analysis = 1\r\n"
        );
        assert!(enabled(&new));
        assert!(!enabled(&updated(&new, false)));
        assert_eq!(
            updated("process = custom.exe", true),
            "process = custom.exe\nstatic_analysis = 1\n"
        );
    }

    #[test]
    fn static_analysis_updates_existing_config_without_creating_missing_one() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("mintfixed-bpcrash");
        std::fs::create_dir(&dir).unwrap();
        assert!(set_static_analysis(temp.path(), true).is_err());
        assert!(!dir.join("bpcrash.cfg").exists());
        std::fs::write(dir.join("bpcrash.cfg"), "process = custom.exe\n").unwrap();
        set_static_analysis(temp.path(), true).unwrap();
        assert!(static_analysis_enabled(temp.path()).unwrap());
        set_static_analysis(temp.path(), false).unwrap();
        assert!(!static_analysis_enabled(temp.path()).unwrap());
    }
}
