#!/usr/bin/env bash
# Installs or updates N3K0 Voice Changer to ~/.local/share/n3k0-voice-changer
# and adds a desktop menu entry.
#
# Usage (public repo):
#   curl -fsSL https://raw.githubusercontent.com/N3K0CH1/n3k0-voice-changer/main/install-linux.sh | bash
# Or with GitHub CLI (works for private repos too):
#   gh api repos/N3K0CH1/n3k0-voice-changer/contents/install-linux.sh -H "Accept: application/vnd.github.raw" | bash
set -euo pipefail
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:/home/linuxbrew/.linuxbrew/bin:$PATH"

REPO="N3K0CH1/n3k0-voice-changer"
ASSET="n3k0-voice-changer-linux.tar.gz"
SUM_ASSET="${ASSET}.sha256"
INSTALL_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/n3k0-voice-changer"
URL="https://github.com/${REPO}/releases/latest/download/${ASSET}"
SUM_URL="https://github.com/${REPO}/releases/latest/download/${SUM_ASSET}"

for tool in tar pw-loopback pactl gcc python3; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "Missing required tool: $tool" >&2
    exit 1
  fi
done
if ! command -v sha256sum >/dev/null 2>&1 && ! command -v shasum >/dev/null 2>&1; then
  echo "Missing required checksum tool: sha256sum (or shasum)" >&2
  exit 1
fi
if ! command -v uv >/dev/null 2>&1 && ! python3 -c "import ensurepip, venv" >/dev/null 2>&1; then
  echo "Missing Python venv support (install python3-venv or uv)." >&2
  exit 1
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "Downloading latest ${ASSET}..."
DOWNLOADED=0
if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
  if gh release download --repo "$REPO" --pattern "$ASSET" --pattern "$SUM_ASSET" --dir "$TMP"; then
    DOWNLOADED=1
  else
    echo "gh download failed; trying curl fallback..." >&2
  fi
fi
if [[ "$DOWNLOADED" == "0" ]]; then
  if command -v curl >/dev/null 2>&1; then
    curl -fL "$URL" -o "$TMP/$ASSET"
    curl -fL "$SUM_URL" -o "$TMP/$SUM_ASSET"
  else
    echo "Missing required tool: curl (or logged-in gh CLI)" >&2
    exit 1
  fi
fi

# Verify SHA-256 checksum and tarball structure before touching existing install
if [[ ! -f "$TMP/$SUM_ASSET" ]]; then
  echo "ERROR: release checksum file (${SUM_ASSET}) missing; aborting install." >&2
  exit 1
fi
echo "Verifying SHA-256 checksum..."
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$TMP" && sha256sum -c "$SUM_ASSET")
else
  (cd "$TMP" && shasum -a 256 -c "$SUM_ASSET")
fi
tar -tzf "$TMP/$ASSET" >/dev/null
mkdir -p "$TMP/extract" "$INSTALL_DIR"
tar -xzf "$TMP/$ASSET" --strip-components=1 -C "$TMP/extract"
# Clean managed subdirectories (preserving .venv and user data/models) so removed/stale files never linger
rm -rf "$INSTALL_DIR/n3k0vc" "$INSTALL_DIR/src" "$INSTALL_DIR/assets" "$INSTALL_DIR/third_party" \
       "$INSTALL_DIR/tests" "$INSTALL_DIR/calibration" "$INSTALL_DIR/docs" \
       "$INSTALL_DIR/bin" "$INSTALL_DIR/plugins" "$INSTALL_DIR/packaging" "$INSTALL_DIR/installer" \
       "$INSTALL_DIR/ort" "$INSTALL_DIR/voicechanger_engine"
cp -a "$TMP/extract/." "$INSTALL_DIR/"

echo "Installing desktop entry..."
"$INSTALL_DIR/install.sh"

echo "Building engine..."
if "$INSTALL_DIR/build.sh"; then
  echo "Done! Launch 'N3K0 Voice Changer' from your application menu or run:"
  echo "  $INSTALL_DIR/launch.sh"
else
  echo "Error: build failed (make sure gcc and C standard library headers are installed)." >&2
  echo "Once installed, run:  $INSTALL_DIR/build.sh && $INSTALL_DIR/launch.sh" >&2
  exit 1
fi
