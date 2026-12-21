#!/usr/bin/env bash
# Adds "N3K0 Voice Changer" to your application menu (user-level, no root needed).
set -euo pipefail
DIR="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICONS="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
BIN_DIR="$HOME/.local/bin"
mkdir -p "$APPS" "$ICONS" "$BIN_DIR"
cp "$DIR/assets/icon.svg" "$ICONS/n3k0-voice-changer.svg"
if [[ -x "$DIR/bin/n3k0vc-ctl" ]]; then
  ln -sf "$DIR/bin/n3k0vc-ctl" "$BIN_DIR/n3k0vc-ctl"
fi
# Desktop Entry spec: escape % -> %%, then Exec double-quote chars, then string-value backslashes.
EXEC_DIR="$(printf '%s' "$DIR" | sed 's/%/%%/g; s/\\/\\\\/g; s/"/\\"/g; s/\$/\\$/g; s/`/\\`/g; s/\\/\\\\/g')"
cat > "$APPS/n3k0-voice-changer.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=N3K0 Voice Changer
GenericName=Voice Changer
Comment=Real-time feminine & masculine voice changer with a PipeWire virtual microphone
Exec="$EXEC_DIR/launch.sh"
Icon=n3k0-voice-changer
Terminal=false
Categories=AudioVideo;Audio;
Keywords=voice;changer;microphone;pipewire;female;male;feminine;masculine;
StartupWMClass=n3k0-voice-changer
EOF
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" >/dev/null 2>&1 || true
echo "Installed menu entry: $APPS/n3k0-voice-changer.desktop"
if [[ -L "$BIN_DIR/n3k0vc-ctl" ]]; then
  echo "Installed CLI helper: $BIN_DIR/n3k0vc-ctl"
fi
