#!/usr/bin/env bash
# Installs or updates N3K0 Voice Changer (v4.0+ native Rust + Slint binary — zero Python/Qt needed)
# to ~/.local/share/n3k0-voice-changer and adds a desktop menu entry.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/N3K0CH1/n3k0-voice-changer/main/install-linux.sh | bash
# Or with GitHub CLI:
#   gh api repos/N3K0CH1/n3k0-voice-changer/contents/install-linux.sh -H "Accept: application/vnd.github.raw" | bash
set -euo pipefail

TMP=""
cleanup() {
  if [[ -n "$TMP" ]]; then
    rm -rf "$TMP"
  fi
}
trap cleanup EXIT

main() {
  export PATH="$HOME/.local/bin:$HOME/.cargo/bin:/home/linuxbrew/.linuxbrew/bin:$PATH"

  local REPO="N3K0CH1/n3k0-voice-changer"
  local ASSET="n3k0-voice-changer-linux.tar.gz"
  local SUM_ASSET="${ASSET}.sha256"
  local INSTALL_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/n3k0-voice-changer"
  local URL="https://github.com/${REPO}/releases/latest/download/${ASSET}"
  local SUM_URL="https://github.com/${REPO}/releases/latest/download/${SUM_ASSET}"

  local tool
  for tool in tar pw-loopback pactl; do
    if ! command -v "$tool" >/dev/null 2>&1; then
      echo "Missing required tool: $tool (install pipewire-utils / pulseaudio-utils)." >&2
      exit 1
    fi
  done
  if ! command -v sha256sum >/dev/null 2>&1 && ! command -v shasum >/dev/null 2>&1; then
    echo "Missing required checksum tool: sha256sum (or shasum)" >&2
    exit 1
  fi

  TMP="$(mktemp -d)"

  echo "Downloading latest ${ASSET}..."
  local DOWNLOADED=0
  if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    if gh release download --repo "$REPO" --pattern "$ASSET" --pattern "$SUM_ASSET" --dir "$TMP"; then
      DOWNLOADED=1
    else
      echo "gh download failed; trying curl fallback..." >&2
    fi
  fi
  if [[ "$DOWNLOADED" == "0" ]]; then
    if command -v curl >/dev/null 2>&1; then
      curl --proto '=https' --tlsv1.2 -fL "$URL" -o "$TMP/$ASSET"
      curl --proto '=https' --tlsv1.2 -fL "$SUM_URL" -o "$TMP/$SUM_ASSET"
    else
      echo "Missing required tool: curl (or logged-in gh CLI)" >&2
      exit 1
    fi
  fi

  # Strictly verify SHA-256 checksum for exact $ASSET before touching existing install
  if [[ ! -f "$TMP/$ASSET" || ! -f "$TMP/$SUM_ASSET" ]]; then
    echo "ERROR: release archive (${ASSET}) or checksum file (${SUM_ASSET}) missing; aborting install." >&2
    exit 1
  fi
  local EXPECTED_HASH
  EXPECTED_HASH="$(awk -v a="$ASSET" '
    NF == 2 && ($2 == a || $2 == "*" a) && length($1) == 64 && $1 ~ /^[0-9a-fA-F]+$/ {
      print tolower($1); c++
    }
    END { if (c != 1) exit 1 }
  ' "$TMP/$SUM_ASSET")" || {
    echo "ERROR: release checksum file (${SUM_ASSET}) failed format validation; aborting install." >&2
    exit 1
  }
  echo "Verifying SHA-256 checksum..."
  local ACTUAL_HASH
  if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL_HASH="$(sha256sum "$TMP/$ASSET" | awk '{print tolower($1)}')"
  else
    ACTUAL_HASH="$(shasum -a 256 "$TMP/$ASSET" | awk '{print tolower($1)}')"
  fi
  if [[ "$ACTUAL_HASH" != "$EXPECTED_HASH" ]]; then
    echo "ERROR: SHA-256 mismatch for ${ASSET} (expected ${EXPECTED_HASH}, got ${ACTUAL_HASH}); aborting install." >&2
    exit 1
  fi

  tar -tzf "$TMP/$ASSET" >/dev/null
  mkdir -p "$TMP/extract" "$INSTALL_DIR"
  tar -xzf "$TMP/$ASSET" --no-same-owner --strip-components=1 -C "$TMP/extract"

  # Validate extracted binaries & scripts BEFORE wiping existing install
  local req
  for req in n3k0-voice-changer install.sh launch.sh; do
    if [[ ! -f "$TMP/extract/$req" || ! -x "$TMP/extract/$req" || -L "$TMP/extract/$req" ]]; then
      echo "ERROR: archive is missing required executable ${req}; existing install untouched." >&2
      exit 1
    fi
  done

  # Clean managed files & legacy v3 Python runtime (preserving user models/ inside $INSTALL_DIR/models if any)
  rm -rf "$INSTALL_DIR/.venv" "$INSTALL_DIR/n3k0vc" "$INSTALL_DIR/app.py" "$INSTALL_DIR/requirements.txt" \
         "$INSTALL_DIR/src" "$INSTALL_DIR/assets" "$INSTALL_DIR/third_party" \
         "$INSTALL_DIR/tests" "$INSTALL_DIR/calibration" "$INSTALL_DIR/docs" \
         "$INSTALL_DIR/bin" "$INSTALL_DIR/plugins" "$INSTALL_DIR/packaging" "$INSTALL_DIR/installer" \
         "$INSTALL_DIR/ort" "$INSTALL_DIR/voicechanger_engine" \
         "$INSTALL_DIR/n3k0-voice-changer" "$INSTALL_DIR/n3k0vc-ctl" "$INSTALL_DIR/N3K0VoiceChanger.clap" \
         "$INSTALL_DIR/install.sh" "$INSTALL_DIR/launch.sh" "$INSTALL_DIR/LICENSE" \
         "$INSTALL_DIR/THIRD_PARTY_LICENSES.md" "$INSTALL_DIR/README.md" \
         "$INSTALL_DIR/licenses"
  cp -a "$TMP/extract/." "$INSTALL_DIR/"

  echo "Installing desktop entry..."
  "$INSTALL_DIR/install.sh"

  echo "Done! Launch 'N3K0 Voice Changer' from your application menu or run:"
  echo "  $INSTALL_DIR/launch.sh"
}

main "$@"
