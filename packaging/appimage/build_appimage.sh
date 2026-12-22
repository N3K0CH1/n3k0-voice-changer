#!/usr/bin/env bash
# Builds an N3K0VoiceChanger-x86_64.AppImage (requires appimagetool on PATH).
# Note: AppRun invokes host python3 + PySide6 unless bundled with a relocatable Python/PySide6 runtime.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APPDIR="$ROOT/build/AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/share/n3k0" "$APPDIR/usr/lib/clap"

cd "$ROOT"
./build.sh
gcc -O3 -fPIC -shared -isystem third_party src/n3k0_dsp.c plugins/clap/n3k0_clap.c -ldl -lm -lpthread -o "$APPDIR/usr/lib/clap/N3K0VoiceChanger.clap"
cp -a app.py voicechanger_engine n3k0vc assets bin requirements.txt LICENSE THIRD_PARTY_LICENSES.md "$APPDIR/usr/share/n3k0/"
find "$APPDIR/usr/share/n3k0" -type d -name '__pycache__' -exec rm -rf {} +
if [[ -d ort ]]; then
  cp -a ort "$APPDIR/usr/share/n3k0/"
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
if ! python3 -c "import PySide6.QtWidgets, PySide6.QtSvg, PySide6.QtNetwork" >/dev/null 2>&1; then
  echo "N3K0 Voice Changer requires host Python 3 + PySide6 (pip install PySide6)." >&2
  exit 1
fi
exec python3 "$HERE/usr/share/n3k0/app.py" "$@"
EOF
chmod +x "$APPDIR/AppRun"

ARCH="${ARCH:-$(uname -m)}"
if command -v appimagetool >/dev/null 2>&1; then
  ARCH="$ARCH" appimagetool "$APPDIR" "$ROOT/build/N3K0VoiceChanger-${ARCH}.AppImage"
else
  echo "AppDir staged at $APPDIR (install appimagetool to pack .AppImage)"
fi
