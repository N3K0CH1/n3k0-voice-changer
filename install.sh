#!/usr/bin/env bash
# Adds "N3K0 Voice Changer" to your application menu (user-level, no root needed),
# links `n3k0vc-ctl` into ~/.local/bin, and installs the CLAP 1.2 plugin into ~/.clap if present.
set -euo pipefail
DIR="$(cd "$(dirname "$(readlink -f "$0")")" && pwd)"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
HICOLOR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
ICONS="$HICOLOR/scalable/apps"
BIN_DIR="$HOME/.local/bin"
CLAP_DIR="$HOME/.clap"
mkdir -p "$APPS" "$ICONS" "$BIN_DIR"
install -Dm644 "$DIR/assets/icon.svg" "$ICONS/n3k0-voice-changer.svg"
for sz in 16 32 48 64 96 128 256 512; do
  if [[ -f "$DIR/assets/icons/${sz}.png" ]]; then
    install -Dm644 "$DIR/assets/icons/${sz}.png" "$HICOLOR/${sz}x${sz}/apps/n3k0-voice-changer.png"
  fi
done

if [[ -x "$DIR/n3k0vc-ctl" ]]; then
  ln -sf "$DIR/n3k0vc-ctl" "$BIN_DIR/n3k0vc-ctl"
elif [[ -x "$DIR/target/release/n3k0vc-ctl" ]]; then
  ln -sf "$DIR/target/release/n3k0vc-ctl" "$BIN_DIR/n3k0vc-ctl"
fi

if [[ -f "$DIR/N3K0VoiceChanger.clap" ]]; then
  mkdir -p "$CLAP_DIR"
  install -m755 "$DIR/N3K0VoiceChanger.clap" "$CLAP_DIR/N3K0VoiceChanger.clap.tmp"
  mv -f "$CLAP_DIR/N3K0VoiceChanger.clap.tmp" "$CLAP_DIR/N3K0VoiceChanger.clap"
fi

# Desktop Entry spec: escape % -> %%, then Exec double-quote chars, then string-value backslashes.
EXEC_DIR="$(printf '%s' "$DIR" | sed 's/%/%%/g; s/\\/\\\\/g; s/"/\\"/g; s/\$/\\$/g; s/`/\\`/g; s/\\/\\\\/g')"
EXEC_LINE="\"${EXEC_DIR}/launch.sh\""
if [[ -f "$DIR/assets/n3k0-voice-changer.desktop.in" ]]; then
  N3K0_EXEC="$EXEC_LINE" N3K0_ICON="n3k0-voice-changer" N3K0_WMCLASS="n3k0-voice-changer" \
    awk '
      function rep(s, pat, val,    out, pos, plen) {
        out = ""; plen = length(pat)
        while ((pos = index(s, pat)) > 0) {
          out = out substr(s, 1, pos - 1) val
          s = substr(s, pos + plen)
        }
        return out s
      }
      {
        line = $0
        line = rep(line, "@EXEC@", ENVIRON["N3K0_EXEC"])
        line = rep(line, "@ICON@", ENVIRON["N3K0_ICON"])
        line = rep(line, "@WMCLASS@", ENVIRON["N3K0_WMCLASS"])
        print line
      }
    ' "$DIR/assets/n3k0-voice-changer.desktop.in" > "$APPS/n3k0-voice-changer.desktop"
else
  cat > "$APPS/n3k0-voice-changer.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=N3K0 Voice Changer
GenericName=Voice Changer
Comment=Real-time feminine & masculine voice changer with a PipeWire virtual microphone
Exec=$EXEC_LINE
Icon=n3k0-voice-changer
Terminal=false
Categories=AudioVideo;Audio;
Keywords=voice;changer;microphone;pipewire;female;male;feminine;masculine;
StartupWMClass=n3k0-voice-changer
EOF
fi
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPS" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f "$HICOLOR" >/dev/null 2>&1 || true
echo "Installed menu entry: $APPS/n3k0-voice-changer.desktop"
if [[ -L "$BIN_DIR/n3k0vc-ctl" ]]; then
  echo "Installed CLI helper: $BIN_DIR/n3k0vc-ctl"
fi
if [[ -f "$CLAP_DIR/N3K0VoiceChanger.clap" ]]; then
  echo "Installed CLAP plugin: $CLAP_DIR/N3K0VoiceChanger.clap"
fi
