# Optional Linux desktop integration

Extract the Linux release to a permanent directory. To register the application
with your desktop environment, run from that directory:

```sh
bash install-desktop.sh
```

If multiple executable versions are present, pass the desired binary explicitly:

```sh
bash install-desktop.sh ./mint
```

The installer requires no root privileges, registers the existing executable,
and installs `mintfixed.desktop` and the PNG icon under the current user's XDG
data directory (normally `~/.local/share`). The desktop filename and icon name
match the existing `mintfixed` application ID, used by Wayland and X11.
The executable can still be launched directly. Rerun the installer if you move
it or switch to a different versioned binary. To remove the desktop integration,
delete `applications/mintfixed.desktop` and `icons/hicolor/256x256/apps/mintfixed.png`
from your XDG data directory. This does not remove Mintfixed or its app data.
