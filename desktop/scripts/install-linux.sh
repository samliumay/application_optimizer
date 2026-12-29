#!/usr/bin/env bash
# Installs the Application Optimizer desktop AppImage for this user, the way LearnHarness and Hanami
# Planner Desktop are installed. No root, no system files:
#   ~/Applications/Application-Optimizer-<version>-x86_64.AppImage   the app (newest version wins)
#   ~/.local/bin/unemployment-defeater-giga                          the command that starts it
#   ~/.local/bin/appopt                                              a short alias (symlink) for it
#   ~/.local/share/applications/application-optimizer.desktop        the menu entry
#   ~/.local/share/icons/hicolor/128x128/apps/application-optimizer.png
# On first install it also remembers the clone this script sits in, so the app finds the Python
# code without asking (only if the app has no folder remembered yet).
#
#   desktop/scripts/install-linux.sh path/to/Application-Optimizer_0.1.0_amd64.AppImage [SHA256SUMS.txt]
#   desktop/scripts/install-linux.sh --uninstall
#
# Re-run it with a newer AppImage to update.
set -euo pipefail

APPS="$HOME/Applications"
BIN_DIR="$HOME/.local/bin"
BIN="$BIN_DIR/unemployment-defeater-giga"
ALIAS="$BIN_DIR/appopt"
DESKTOP="$HOME/.local/share/applications/application-optimizer.desktop"
ICON="$HOME/.local/share/icons/hicolor/128x128/apps/application-optimizer.png"
SETTINGS="${XDG_CONFIG_HOME:-$HOME/.config}/io.github.samliumay.applicationoptimizer/settings.json"
MARKER="# Installed by application_optimizer/desktop/scripts/install-linux.sh"
HERE="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
CHECKOUT="$(cd -- "$HERE/../.." && pwd)"

# True if $1 is the launcher this script writes (so we never touch someone else's file).
is_ours() { [[ -f "$1" ]] && grep -qxF -- "$MARKER" "$1"; }

if [[ "${1:-}" == "--uninstall" ]]; then
  if is_ours "$BIN"; then rm -f -- "$BIN"; else [[ -e "$BIN" ]] && echo "Left $BIN alone: not ours."; fi
  if [[ -L "$ALIAS" && "$(readlink -- "$ALIAS")" == "$BIN" ]]; then rm -f -- "$ALIAS";
  elif [[ -e "$ALIAS" || -L "$ALIAS" ]]; then echo "Left $ALIAS alone: not ours."; fi
  if [[ -f "$DESKTOP" ]] && grep -qxF -- "$MARKER" "$DESKTOP"; then rm -f -- "$DESKTOP"; fi
  rm -f -- "$ICON" "$APPS"/Application-Optimizer-*-x86_64.AppImage
  command -v update-desktop-database >/dev/null && update-desktop-database "$(dirname -- "$DESKTOP")" >/dev/null 2>&1 || true
  echo "Removed the app, the commands and the menu entry."
  echo "Kept: your clone (config/, data/) and the app's settings in $(dirname -- "$SETTINGS")."
  exit 0
fi

src="${1:?usage: install-linux.sh <AppImage> [SHA256SUMS.txt] | --uninstall}"
sums="${2:-}"
[[ -f "$src" ]] || { echo "No such file: $src" >&2; exit 1; }

if [[ -n "$sums" ]]; then
  want="$(grep -F -- "$(basename -- "$src")" "$sums" | awk '{print $1}' | head -1)"
  have="$(sha256sum -- "$src" | awk '{print $1}')"
  [[ -n "$want" && "$want" == "$have" ]] || { echo "Checksum does not match $sums: not installing." >&2; exit 1; }
  echo "Checksum OK."
fi

# Do not overwrite a command of the same name that someone else put there.
for f in "$BIN" "$DESKTOP"; do
  if [[ -e "$f" ]] && ! grep -qxF -- "$MARKER" "$f"; then
    echo "$f exists and was not written by this script: not installing." >&2; exit 1
  fi
done
if [[ -e "$ALIAS" || -L "$ALIAS" ]] && ! [[ -L "$ALIAS" && "$(readlink -- "$ALIAS")" == "$BIN" ]]; then
  echo "$ALIAS exists and is not our alias: not installing." >&2; exit 1
fi

version="$(basename -- "$src" | sed -nE 's/.*_([0-9]+\.[0-9]+\.[0-9]+)_.*/\1/p')"
[[ -n "$version" ]] || version="0.0.0"
mkdir -p -- "$APPS" "$BIN_DIR" "$(dirname -- "$DESKTOP")" "$(dirname -- "$ICON")"
dest="$APPS/Application-Optimizer-$version-x86_64.AppImage"
install -m 0755 -- "$src" "$dest"

cat > "$BIN" <<LAUNCHER
#!/usr/bin/env bash
$MARKER
# unemployment-defeater-giga: starts Application Optimizer (the newest AppImage in ~/Applications).
# A second start just brings the open window forward (the app is single-instance).
set -euo pipefail
APP="\$(command ls -1 "\$HOME"/Applications/Application-Optimizer-*-x86_64.AppImage 2>/dev/null | sort -V | tail -1)"
[[ -n "\$APP" && -x "\$APP" ]] || { echo "No Application-Optimizer-*-x86_64.AppImage in ~/Applications" >&2; exit 1; }
exec setsid -f "\$APP" "\$@" >/dev/null 2>&1 < /dev/null
LAUNCHER
chmod 0755 "$BIN"
ln -sfn -- "$BIN" "$ALIAS"

if [[ -f "$HERE/../src-tauri/icons/128x128.png" ]]; then
  install -m 0644 -- "$HERE/../src-tauri/icons/128x128.png" "$ICON"
fi

cat > "$DESKTOP" <<ENTRY
[Desktop Entry]
$MARKER
Type=Application
Name=Application Optimizer
Comment=Starts the local Application Optimizer server and opens it in a window (AppImage)
Exec=$BIN
Icon=application-optimizer
Terminal=false
Categories=Office;
StartupWMClass=application-optimizer
ENTRY
command -v update-desktop-database >/dev/null && update-desktop-database "$(dirname -- "$DESKTOP")" >/dev/null 2>&1 || true

# Remember this clone for the app, unless it already has a folder.
remembered=""
if [[ ! -e "$SETTINGS" && -f "$CHECKOUT/app.py" && -d "$CHECKOUT/core" && -f "$CHECKOUT/static/index.html" ]]; then
  mkdir -p -- "$(dirname -- "$SETTINGS")"
  python3 -c 'import json,sys; print(json.dumps({"checkout": sys.argv[1]}, indent=2))' "$CHECKOUT" > "$SETTINGS"
  remembered="$CHECKOUT"
fi

echo "Installed Application Optimizer $version:"
echo "  $dest"
echo "  command: $BIN   (alias: appopt)"
echo "  menu entry: $DESKTOP"
if [[ -n "$remembered" ]]; then
  echo "  runs the Python code in: $remembered"
else
  echo "  runs the folder it already remembers, or asks on first start (see desktop/README.md)"
fi
case ":$PATH:" in *":$BIN_DIR:"*) ;; *) echo "Note: $BIN_DIR is not on your PATH; add it to run unemployment-defeater-giga from a terminal." ;; esac
