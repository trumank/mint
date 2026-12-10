#!/usr/bin/env bash
# Optional per-user desktop integration. Run from an extracted Linux release.
set -euo pipefail

usage() {
    printf 'Usage: bash %s [path-to-mintfixed-executable]\n' "$0" >&2
    exit 2
}

[[ $# -le 1 ]] || usage
bundle="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
if [[ $# -eq 1 ]]; then
    binary="$1"
else
    # CI packages contain mint; local WSL packages use a versioned name.
    shopt -s nullglob
    candidates=("$bundle"/mint "$bundle"/mintfixed*-linux-x86_64)
    binaries=()
    for candidate in "${candidates[@]}"; do
        [[ ! -f "$candidate" ]] || binaries+=("$candidate")
    done
    [[ ${#binaries[@]} -eq 1 ]] || usage
    binary="${binaries[0]}"
fi
[[ -f "$binary" ]] || { echo "Executable not found: $binary" >&2; exit 1; }
binary="$(realpath -- "$binary")"
[[ "$(od -An -tx1 -N4 "$binary" | tr -d '[:space:]')" == 7f454c46 ]] || {
    echo "Not a Linux ELF executable: $binary" >&2
    exit 1
}

# Register this existing executable rather than copying or relocating it.
# Desktop Entry Exec has two escaping layers (string value and quoted argument).
# Reject line breaks and percent codes rather than writing an ambiguous launcher.
case "$binary" in
    *$'\n'*|*$'\r'*|*%*) echo 'Executable path must not contain line breaks or %.' >&2; exit 1 ;;
esac
exec_path=${binary//\\/\\\\\\\\}
exec_path=${exec_path//\"/\\\\\"}
exec_path=${exec_path//\$/\\\\\$}
exec_path=${exec_path//\`/\\\\\`}

data_home=${XDG_DATA_HOME:-"$HOME/.local/share"}
# The XDG Base Directory spec ignores relative values.
[[ "$data_home" = /* ]] || data_home="$HOME/.local/share"
applications="$data_home/applications"
icons="$data_home/icons/hicolor"
icon_dir="$icons/256x256/apps"
# The source is packaged alongside this installer.
[[ -f "$bundle/mintfixed.desktop" && -f "$bundle/mintfixed.png" ]] || {
    echo 'Missing bundled desktop entry or icon.' >&2; exit 1
}
chmod u+x -- "$binary"
install -d -- "$applications" "$icon_dir"
install -m 644 -- "$bundle/mintfixed.png" "$icon_dir/mintfixed.png"
# Bash printf avoids sed replacement escaping and does not evaluate the path.
tmp=$(mktemp "$applications/.mintfixed.desktop.XXXXXX")
trap 'rm -f -- "$tmp"' EXIT
while IFS= read -r line || [[ -n "$line" ]]; do
    if [[ "$line" == Exec=* ]]; then
        printf 'Exec="%s"\n' "$exec_path"
    else
        printf '%s\n' "$line"
    fi
done < "$bundle/mintfixed.desktop" > "$tmp"
chmod 644 "$tmp"
mv -f -- "$tmp" "$applications/mintfixed.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$applications" || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$icons" || true
fi
printf 'Mintfixed desktop integration installed for this user.\nKeep the executable at: %s\n' "$binary"
printf 'Rerun this installer after moving or updating to a differently named executable.\n'
