//! Register the portable application in the current user's application launcher.
//! No installer, elevated privileges, settings, or desktop icons are required.
use std::path::Path;

fn should_register(debug_build: bool, ordinary_gui: bool, explicit_appdata: bool) -> bool {
    !debug_build && ordinary_gui && !explicit_appdata
}

pub(super) fn register_on_startup(ordinary_gui: bool, explicit_appdata: bool) {
    if !should_register(cfg!(debug_assertions), ordinary_gui, explicit_appdata) {
        return;
    }
    if let Err(error) = std::thread::Builder::new()
        .name("mintfixed-launcher".into())
        .spawn(|| match register() {
            Ok(changed) => tracing::debug!(changed, "application launcher checked"),
            Err(error) => tracing::warn!(%error, "could not register application launcher"),
        })
    {
        tracing::warn!(%error, "could not start application launcher registration");
    }
}

fn register() -> anyhow::Result<bool> {
    let exe = std::env::current_exe()?;
    anyhow::ensure!(
        exe.is_absolute() && exe.is_file(),
        "Mintfixed executable not found: {}",
        exe.display()
    );
    platform::register(&exe)
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    // WScript.Shell uses the actual Windows shell-link format. The script is
    // fixed; paths are passed via environment variables, never as script text.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$folder = $env:MINTFIXED_LAUNCHER_TEST_FOLDER
if ([string]::IsNullOrWhiteSpace($folder)) {
    $folder = [Environment]::GetFolderPath([Environment+SpecialFolder]::Programs)
}
if ([string]::IsNullOrWhiteSpace($folder)) { throw 'Start menu folder is unavailable.' }
$link = Join-Path $folder 'Mintfixed.lnk'
$marker = 'Mintfixed portable application (managed shortcut)'
$target = $env:MINTFIXED_LAUNCHER_EXE
$working = [IO.Path]::GetDirectoryName($target)
$icon = $target + ',0'
$existing = Get-Item -LiteralPath $link -Force -ErrorAction SilentlyContinue
$wsh = New-Object -ComObject WScript.Shell
if ($null -ne $existing) {
    if ($existing.PSIsContainer -or ($existing.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Refusing to replace an unexpected shortcut path.'
    }
    $previous = $wsh.CreateShortcut($link)
    if ($previous.Description -cne $marker) { throw 'An unrelated Mintfixed.lnk already exists.' }
    $expectedTarget = (Get-Item -LiteralPath $target -ErrorAction Stop).FullName
    $existingTarget = Get-Item -LiteralPath $previous.TargetPath -ErrorAction SilentlyContinue
    if ($null -ne $existingTarget -and $existingTarget.FullName -ieq $expectedTarget -and
        $previous.WorkingDirectory -ieq $working -and
        [string]::IsNullOrEmpty($previous.Arguments) -and
        ($previous.IconLocation -replace ',\s*0$', ',0') -ieq $icon) {
        [Console]::WriteLine('unchanged')
        exit 0
    }
}
[IO.Directory]::CreateDirectory($folder) | Out-Null
$temp = Join-Path $folder ('.mintfixed-' + [Guid]::NewGuid().ToString('N') + '.lnk')
try {
    $shortcut = $wsh.CreateShortcut($temp)
    $shortcut.TargetPath = $target
    $shortcut.WorkingDirectory = $working
    $shortcut.Arguments = ''
    $shortcut.IconLocation = $icon
    $shortcut.Description = $marker
    $shortcut.Save()
    if ($null -eq $existing) { [IO.File]::Move($temp, $link) }
    else { [IO.File]::Replace($temp, $link, [NullString]::Value) }
    [Console]::WriteLine('updated')
} finally {
    if ([IO.File]::Exists($temp)) { [IO.File]::Delete($temp) }
}
"#;

    fn register_at(exe: &Path, folder: Option<&Path>) -> anyhow::Result<bool> {
        let root = std::env::var_os("SystemRoot")
            .ok_or_else(|| anyhow::anyhow!("SystemRoot is unavailable"))?;
        let powershell = PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut command = Command::new(powershell);
        command
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                SCRIPT,
            ])
            .env("MINTFIXED_LAUNCHER_EXE", exe.as_os_str())
            .env_remove("MINTFIXED_LAUNCHER_TEST_FOLDER");
        if let Some(folder) = folder {
            command.env("MINTFIXED_LAUNCHER_TEST_FOLDER", folder.as_os_str());
        }
        let output = command.output()?;
        anyhow::ensure!(
            output.status.success(),
            "Windows launcher registration failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        match String::from_utf8_lossy(&output.stdout).trim() {
            "updated" => Ok(true),
            "unchanged" => Ok(false),
            other => anyhow::bail!("Unexpected launcher registration result: {other}"),
        }
    }

    pub(super) fn register(exe: &Path) -> anyhow::Result<bool> {
        register_at(exe, None)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::fs;

        #[test]
        fn launcher_windows_create_unchanged_and_repair() {
            let root = tempfile::tempdir().unwrap();
            let folder = root.path().join("Start menu");
            let a = root.path().join("old path");
            let b = root.path().join("new path");
            fs::create_dir(&a).unwrap();
            fs::create_dir(&b).unwrap();
            let a = a.join("mint.exe");
            let b = b.join("mint.exe");
            fs::write(&a, b"test").unwrap();
            fs::write(&b, b"test").unwrap();
            assert!(register_at(&a, Some(&folder)).unwrap());
            let link = folder.join("Mintfixed.lnk");
            let first = fs::read(&link).unwrap();
            assert!(!register_at(&a, Some(&folder)).unwrap());
            assert_eq!(fs::read(&link).unwrap(), first);
            assert!(register_at(&b, Some(&folder)).unwrap());
            assert_ne!(fs::read(&link).unwrap(), first);
            assert!(!register_at(&b, Some(&folder)).unwrap());
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        }

        #[test]
        fn launcher_windows_preserves_unmanaged_path() {
            let root = tempfile::tempdir().unwrap();
            let link = root.path().join("Mintfixed.lnk");
            let exe = std::env::current_exe().unwrap();
            fs::write(&link, b"unrelated").unwrap();
            assert!(register_at(&exe, Some(root.path())).is_err());
            assert_eq!(fs::read(&link).unwrap(), b"unrelated");
            fs::remove_file(&link).unwrap();
            fs::create_dir(&link).unwrap();
            assert!(register_at(&exe, Some(root.path())).is_err());
            assert!(link.is_dir());
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::fs;
    use std::io::{self, Write};
    use std::os::unix::fs::PermissionsExt;

    const NAME: &str = "io.github.Wasserkleber.mintfixed.desktop";
    const MARKER: &str = "X-Mintfixed-Managed=true";
    const ICON: &[u8] = include_bytes!("../assets/icons/mintfixed.png");

    fn path_string(path: &Path) -> anyhow::Result<&str> {
        let text = path.to_str().ok_or_else(|| {
            anyhow::anyhow!("Non-UTF-8 paths cannot be represented in a desktop entry")
        })?;
        anyhow::ensure!(
            !text.chars().any(char::is_control),
            "Control characters in a path are unsupported"
        );
        Ok(text)
    }

    // Exec uses argument quoting followed by desktop-entry string escaping.
    // Field-code expansion inside a quoted argument is undefined by the spec.
    fn exec_value(path: &Path) -> anyhow::Result<String> {
        let text = path_string(path)?;
        anyhow::ensure!(
            !text.contains('%'),
            "Executable paths containing '%' are not supported by portable desktop entry quoting"
        );
        let mut quoted = String::from("\"");
        for c in text.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                quoted.push('\\');
            }
            quoted.push(c);
        }
        quoted.push('"');
        Ok(quoted.replace('\\', "\\\\"))
    }

    fn value(path: &Path) -> anyhow::Result<String> {
        Ok(path_string(path)?.replace('\\', "\\\\").replace(' ', "\\s"))
    }

    fn desktop_entry(exe: &Path, icon: &Path) -> anyhow::Result<String> {
        let parent = exe
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Executable has no parent directory"))?;
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=Mintfixed\nComment=Deep Rock Galactic mod integration\nExec={}\nPath={}\nIcon={}\nTerminal=false\nCategories=Game;Utility;\nKeywords=Mint;DRG;Deep Rock Galactic;Mods;\n{}\n",
            exec_value(exe)?,
            value(parent)?,
            value(icon)?,
            MARKER
        ))
    }

    fn existing_regular(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                anyhow::ensure!(
                    meta.is_file() && !meta.file_type().is_symlink(),
                    "Unexpected launcher path: {}",
                    path.display()
                );
                Ok(Some(fs::read(path)?))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn write_file(path: &Path, bytes: &[u8], replace: bool) -> anyhow::Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("No parent directory"))?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(bytes)?;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))?;
        temporary.as_file().sync_all()?;
        if replace {
            temporary.persist(path).map_err(|error| error.error)?;
        } else {
            temporary
                .persist_noclobber(path)
                .map_err(|error| error.error)?;
        }
        Ok(())
    }

    fn register_at(data: &Path, exe: &Path) -> anyhow::Result<bool> {
        let directory = data.join("applications");
        let link = directory.join(NAME);
        let icon = data.join("mintfixed-launcher").join("mintfixed.png");
        let entry = desktop_entry(exe, &icon)?;
        let existing = existing_regular(&link)?;
        if let Some(bytes) = &existing {
            anyhow::ensure!(
                std::str::from_utf8(bytes)?
                    .lines()
                    .any(|line| line == MARKER),
                "An unrelated launcher already exists: {}",
                link.display()
            );
        }
        let old_icon = existing_regular(&icon)?;
        let icon_changed = old_icon.as_deref() != Some(ICON);
        let link_changed = existing.as_deref() != Some(entry.as_bytes());
        if icon_changed {
            fs::create_dir_all(icon.parent().expect("icon has parent"))?;
            write_file(&icon, ICON, old_icon.is_some())?;
        }
        if link_changed {
            fs::create_dir_all(&directory)?;
            write_file(&link, entry.as_bytes(), existing.is_some())?;
        }
        Ok(icon_changed || link_changed)
    }

    pub(super) fn register(exe: &Path) -> anyhow::Result<bool> {
        let base = directories::BaseDirs::new()
            .ok_or_else(|| anyhow::anyhow!("User data directory unavailable"))?;
        register_at(base.data_dir(), exe)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn launcher_linux_exec_escaping() {
            assert_eq!(
                exec_value(Path::new("/home/user/My Mint/mint")).unwrap(),
                "\"/home/user/My Mint/mint\""
            );
            assert_eq!(
                exec_value(Path::new(r#"/a$b`c"d\e"#)).unwrap(),
                r#""/a\\$b\\`c\\"d\\\\e""#
            );
            assert!(exec_value(Path::new("/a%f/mint")).is_err());
            assert!(exec_value(Path::new("/a\nb/mint")).is_err());
        }

        #[test]
        fn launcher_linux_create_unchanged_and_repair() {
            let root = tempfile::tempdir().unwrap();
            let link = root.path().join("applications").join(NAME);
            let icon = root.path().join("mintfixed-launcher/mintfixed.png");
            let old = Path::new("/old/mint");
            let new = Path::new("/new path/mint");
            assert!(register_at(root.path(), old).unwrap());
            assert!(
                fs::read_to_string(&link)
                    .unwrap()
                    .contains("Exec=\"/old/mint\"")
            );
            assert_eq!(fs::read(&icon).unwrap(), ICON);
            let inode = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&link).unwrap());
            assert!(!register_at(root.path(), old).unwrap());
            assert_eq!(
                std::os::unix::fs::MetadataExt::ino(&fs::metadata(&link).unwrap()),
                inode
            );
            assert!(register_at(root.path(), new).unwrap());
            assert!(
                fs::read_to_string(&link)
                    .unwrap()
                    .contains("Exec=\"/new path/mint\"")
            );
            assert!(!register_at(root.path(), new).unwrap());
            assert_eq!(
                fs::metadata(&link).unwrap().permissions().mode() & 0o777,
                0o644
            );
            fs::remove_file(&icon).unwrap();
            assert!(register_at(root.path(), new).unwrap());
            assert_eq!(fs::read(&icon).unwrap(), ICON);
            assert!(!register_at(root.path(), new).unwrap());
        }

        #[test]
        fn launcher_linux_preserves_unmanaged_paths() {
            let root = tempfile::tempdir().unwrap();
            let directory = root.path().join("applications");
            fs::create_dir(&directory).unwrap();
            let link = directory.join(NAME);
            let target = root.path().join("target");
            fs::write(&link, "unrelated").unwrap();
            assert!(register_at(root.path(), Path::new("/mint")).is_err());
            assert_eq!(fs::read_to_string(&link).unwrap(), "unrelated");
            assert!(!root.path().join("mintfixed-launcher").exists());
            fs::rename(&link, &target).unwrap();
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(register_at(root.path(), Path::new("/mint")).is_err());
            assert_eq!(fs::read_to_string(target).unwrap(), "unrelated");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_only_registers_normal_release_gui() {
        for debug in [false, true] {
            for gui in [false, true] {
                for explicit in [false, true] {
                    assert_eq!(
                        should_register(debug, gui, explicit),
                        !debug && gui && !explicit
                    );
                }
            }
        }
    }
}
