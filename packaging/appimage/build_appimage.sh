#!/usr/bin/env bash
# Builds a self-contained native Rust + Slint N3K0VoiceChanger-x86_64.AppImage (requires appimagetool on PATH).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APPDIR="$ROOT/build/AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/n3k0-voice-changer" "$APPDIR/usr/lib/clap"

cd "$ROOT"
./build.sh
install -m755 n3k0-voice-changer "$APPDIR/usr/bin/n3k0-voice-changer"
install -m755 n3k0vc-ctl "$APPDIR/usr/bin/n3k0vc-ctl"
install -m755 N3K0VoiceChanger.clap "$APPDIR/usr/lib/clap/N3K0VoiceChanger.clap"
cp -a assets LICENSE THIRD_PARTY_LICENSES.md "$APPDIR/usr/share/n3k0-voice-changer/"
if [[ -d ort ]]; then
  cp -a ort "$APPDIR/usr/share/n3k0-voice-changer/"
fi
cp assets/icon.svg "$APPDIR/n3k0-voice-changer.svg"
ln -sf n3k0-voice-changer.svg "$APPDIR/.DirIcon"

cat > "$APPDIR/n3k0-voice-changer.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=N3K0 Voice Changer
Comment=Real-time Voice Feminization & Masculinization Studio
Exec=AppRun
Icon=n3k0-voice-changer
Categories=AudioVideo;Audio;
Terminal=false
StartupWMClass=n3k0-voice-changer
EOF

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "$0")")"
export N3K0_APP_DIR="$HERE/usr/share/n3k0-voice-changer"
if [[ -f "$HERE/usr/share/n3k0-voice-changer/ort/libonnxruntime.so.1" && -z "${N3K0_ORT_LIB:-}" ]]; then
  export N3K0_ORT_LIB="$HERE/usr/share/n3k0-voice-changer/ort/libonnxruntime.so.1"
fi
exec "$HERE/usr/bin/n3k0-voice-changer" "$@"
EOF
chmod +x "$APPDIR/AppRun"

ARCH="${ARCH:-$(uname -m)}"
if command -v appimagetool >/dev/null 2>&1; then
  ARCH="$ARCH" appimagetool "$APPDIR" "$ROOT/build/N3K0VoiceChanger-${ARCH}.AppImage"
else
  echo "AppDir staged at $APPDIR (install appimagetool to pack .AppImage)"
fi
