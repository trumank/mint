# Local Proton crash attribution integration

This patch preserves the pinned, checksum-verified injection executable and the
existing `--once` hook. Install Mods creates `bpcrash-proton.sh` next to it.

The pinned BP-Crash-Reporter Windows executable supports post-exit triage.
Install Mods provides `bpcrash.exe`; no separate `bpcrash-triage.exe` is needed.
On x86-64 Linux it also installs the native `bpcrash-watch` from the matching
release, verifies the archive SHA-256 and records the installed binary hash.
Do not replace `bpcrash.exe`: the installer verifies it against its release marker.

Set the Steam launch option to:

```text
bash "/absolute/path/to/FSD/Binaries/Win64/mintfixed-bpcrash/bpcrash-proton.sh" %command%
```

Keep any existing options as appropriate. This is opt-in; Mintfixed does not
silently edit Steam settings. The wrapper preserves the original launch command
and exit code, uses the same Proton launcher/runtime for finite post-exit triage,
and respects the disabled marker. A missing local helper falls back to normal
launch. The GUI does not need to be open.

After updating Mintfixed, reinstall mods to refresh the manifest and hook.
The session marker now has three lines: Wine PID, Windows game executable,
and Windows report directory. Use the matching patched native watcher; the
old experimental two-line marker is no longer accepted by the new watcher.
Only Linux-produced merged PAK fingerprints receive the optional relative path.
Old reporters continue to parse the v2 manifest but may reject Linux paths.

Both the native watcher and Windows triage executable are now maintained by
Mintfixed's installer. A watcher download failure is logged and leaves any
existing watcher intact. Verify real Proton launch commands, timestamp equality
and Steam relaunch behavior before shipping. The wrapper requires a recognizable
Proton `run` or `waitforexitandrun` command in Steam's expanded launch arguments.
