#!/usr/bin/env bash
# Installs the Unemployment Solver Giga desktop AppImage (the Rust build: the server is built in, no
# Python) for this user. No root, no system files:
#   ~/Applications/Unemployment-Solver-Giga-<version>-x86_64.AppImage   the app (newest version wins)
#   ~/.local/bin/unemployment-solver-giga                               the command that starts it
#   ~/.local/share/applications/unemployment-solver-giga.desktop        the menu entry
#   ~/.local/share/icons/hicolor/128x128/apps/unemployment-solver-giga.png
# and, if they are free or already point here, the familiar commands
#   ~/.local/bin/unemployment-defeater-giga  and  ~/.local/bin/appopt   (symlinks to the command above)
#
# It never replaces the Python-based Application Optimizer app: that one keeps its AppImage, menu
# entry and settings. If `unemployment-defeater-giga` / `appopt` still start the Python app, they are
# left alone unless you pass --switch-command. Switching back: delete those two symlinks and rerun
# the Python app's installer (it refuses to replace a command it did not write).
# On first install it also remembers the clone this script sits in, so the app finds your config/
# and data/ without asking (only if the app has no folder remembered yet).
#
#   desktop/scripts/install-linux.sh [--switch-command] path/to/Unemployment-Solver-Giga_0.2.0_amd64.AppImage [SHA256SUMS.txt]
#   desktop/scripts/install-linux.sh --uninstall
#
# Re-run it with a newer AppImage to update.
set -euo pipefail

APPS="$HOME/Applications"
BIN_DIR="$HOME/.local/bin"
BIN="$BIN_DIR/unemployment-solver-giga"
COMMANDS=("$BIN_DIR/unemployment-defeater-giga" "$BIN_DIR/appopt")
DESKTOP="$HOME/.local/share/applications/unemployment-solver-giga.desktop"
ICON="$HOME/.local/share/icons/hicolor/128x128/apps/unemployment-solver-giga.png"
SETTINGS="${XDG_CONFIG_HOME:-$HOME/.config}/io.github.samliumay.unemploymentsolvergiga/settings.json"
MARKER="# Installed by desktop/scripts/install-linux.sh (Unemployment Solver Giga, Rust build)"
# What the Python-based app's installer writes into its launcher.
PYTHON_APP_MARKER="# Installed by application_optimizer/desktop/scripts/install-linux.sh"
PYTHON_APP_BIN="$BIN_DIR/unemployment-defeater-giga"
HERE="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
CHECKOUT="$(cd -- "$HERE/../.." && pwd)"

# True if $1 is a file this script wrote (so we never touch someone else's file).
is_ours() { [[ -f "$1" && ! -L "$1" ]] && grep -qxF -- "$MARKER" "$1"; }
# True if $1 is a symlink to our command.
links_here() { [[ -L "$1" && "$(readlink -- "$1")" == "$BIN" ]]; }
# True if $1 starts the Python-based app: its launcher, or a symlink to that launcher.
is_python_apps() {
  if [[ -L "$1" ]]; then [[ "$(readlink -- "$1")" == "$PYTHON_APP_BIN" ]] && is_python_apps "$PYTHON_APP_BIN"; return; fi
  [[ -f "$1" ]] && grep -qxF -- "$PYTHON_APP_MARKER" "$1"
}

if [[ "${1:-}" == "--uninstall" ]]; then
  if is_ours "$BIN"; then rm -f -- "$BIN"; else [[ -e "$BIN" ]] && echo "Left $BIN alone: not ours."; fi
  for c in "${COMMANDS[@]}"; do
    if links_here "$c"; then rm -f -- "$c"; echo "Removed $c (the Python app's installer can put its own back)."; fi
  done
  if is_ours "$DESKTOP"; then rm -f -- "$DESKTOP"; fi
  rm -f -- "$ICON" "$APPS"/Unemployment-Solver-Giga-*-x86_64.AppImage
  command -v update-desktop-database >/dev/null && update-desktop-database "$(dirname -- "$DESKTOP")" >/dev/null 2>&1 || true
  echo "Removed the app, its command and its menu entry. The Python-based app, if installed, is untouched."
  echo "Kept: your clone (config/, data/) and the app's settings in $(dirname -- "$SETTINGS")."
  exit 0
fi

switch=0
if [[ "${1:-}" == "--switch-command" ]]; then switch=1; shift; fi
src="${1:?usage: install-linux.sh [--switch-command] <AppImage> [SHA256SUMS.txt] | --uninstall}"
sums="${2:-}"
[[ -f "$src" ]] || { echo "No such file: $src" >&2; exit 1; }

if [[ -n "$sums" ]]; then
  want="$(grep -F -- "$(basename -- "$src")" "$sums" | awk '{print $1}' | head -1)"
  have="$(sha256sum -- "$src" | awk '{print $1}')"
  [[ -n "$want" && "$want" == "$have" ]] || { echo "Checksum does not match $sums: not installing." >&2; exit 1; }
  echo "Checksum OK."
fi

# Do not overwrite a file of the same name that someone else put there.
for f in "$BIN" "$DESKTOP"; do
  if [[ -e "$f" || -L "$f" ]] && ! is_ours "$f"; then
    echo "$f exists and was not written by this script: not installing." >&2; exit 1
  fi
done

# Decide about the familiar commands before changing anything.
take=() keep=()
for c in "${COMMANDS[@]}"; do
  if [[ ! -e "$c" && ! -L "$c" ]] || links_here "$c"; then take+=("$c")
  elif is_python_apps "$c" && (( switch )); then take+=("$c")
  else keep+=("$c")
  fi
done

version="$(basename -- "$src" | sed -nE 's/.*_([0-9]+\.[0-9]+\.[0-9]+)_.*/\1/p')"
[[ -n "$version" ]] || version="0.0.0"
mkdir -p -- "$APPS" "$BIN_DIR" "$(dirname -- "$DESKTOP")" "$(dirname -- "$ICON")"
dest="$APPS/Unemployment-Solver-Giga-$version-x86_64.AppImage"
install -m 0755 -- "$src" "$dest"

cat > "$BIN" <<LAUNCHER
#!/usr/bin/env bash
$MARKER
# Starts Unemployment Solver Giga (the newest AppImage in ~/Applications).
# A second start just brings the open window forward (the app is single-instance).
set -euo pipefail
APP="\$(command ls -1 "\$HOME"/Applications/Unemployment-Solver-Giga-*-x86_64.AppImage 2>/dev/null | sort -V | tail -1)"
[[ -n "\$APP" && -x "\$APP" ]] || { echo "No Unemployment-Solver-Giga-*-x86_64.AppImage in ~/Applications" >&2; exit 1; }
exec setsid -f "\$APP" "\$@" >/dev/null 2>&1 < /dev/null
LAUNCHER
chmod 0755 "$BIN"
for c in "${take[@]}"; do ln -sfn -- "$BIN" "$c"; done

if [[ -f "$HERE/../src-tauri/icons/128x128.png" ]]; then
  install -m 0644 -- "$HERE/../src-tauri/icons/128x128.png" "$ICON"
fi

cat > "$DESKTOP" <<ENTRY
[Desktop Entry]
$MARKER
Type=Application
Name=Unemployment Solver Giga
Comment=Job search and Auto-Apply in a window (AppImage, no Python needed)
Exec=$BIN
Icon=unemployment-solver-giga
Terminal=false
Categories=Office;
StartupWMClass=unemployment-solver-giga
ENTRY
command -v update-desktop-database >/dev/null && update-desktop-database "$(dirname -- "$DESKTOP")" >/dev/null 2>&1 || true

# Remember this clone for the app, unless it already has a folder. A root has config/profile.json,
# config/profile.example.json or app.py (Root::looks_like_root).
remembered=""
if [[ ! -e "$SETTINGS" ]] && [[ -f "$CHECKOUT/config/profile.json" || -f "$CHECKOUT/config/profile.example.json" || -f "$CHECKOUT/app.py" ]]; then
  if [[ "$CHECKOUT" != *[[:cntrl:]]* ]]; then
    escaped="${CHECKOUT//\\/\\\\}"; escaped="${escaped//\"/\\\"}"
    mkdir -p -- "$(dirname -- "$SETTINGS")"
    printf '{\n  "checkout": "%s"\n}\n' "$escaped" > "$SETTINGS"
    remembered="$CHECKOUT"
  fi
fi

echo "Installed Unemployment Solver Giga $version:"
echo "  $dest"
echo "  command: $BIN"
for c in "${take[@]}"; do echo "  command: $c -> $BIN"; done
if (( switch )) && (( ${#take[@]} )); then
  echo "  to switch back: rm ${take[*]}, then rerun the Python app's installer"
fi
for c in "${keep[@]}"; do
  if is_python_apps "$c"; then
    echo "  kept $c: it still starts the Python-based app (pass --switch-command to point it here)"
  else
    echo "  kept $c: it exists and is not ours"
  fi
done
echo "  menu entry: $DESKTOP"
if [[ -n "$remembered" ]]; then
  echo "  runs on the folder: $remembered"
else
  echo "  runs on the folder it already remembers, or asks on first start (see desktop/README.md)"
fi
case ":$PATH:" in *":$BIN_DIR:"*) ;; *) echo "Note: $BIN_DIR is not on your PATH; add it to start the app from a terminal." ;; esac
