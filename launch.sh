#!/usr/bin/env bash
# Launches the native Rust + Slint N3K0 Voice Changer Studio.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"

# Desktop launchers often inherit a minimal PATH without user/Homebrew tool dirs.
for d in "$HOME/.local/bin" "$HOME/.cargo/bin" "/home/linuxbrew/.linuxbrew/bin"; do
  if [[ -d "$d" && ":$PATH:" != *":$d:"* ]]; then
    PATH="$d:$PATH"
  fi
done
export PATH

die() {
  local msg="$1"
  echo "$msg" >&2
  if [[ ! -t 2 ]]; then
    if command -v kdialog >/dev/null 2>&1; then
      kdialog --title "N3K0 Voice Changer" --error "$msg" 2>/dev/null || true
    elif command -v zenity >/dev/null 2>&1; then
      zenity --error --title="N3K0 Voice Changer" --text="$msg" 2>/dev/null || true
    fi
  fi
  exit 1
}

for tool in pw-loopback pactl; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    die "Missing required PipeWire tool: $tool. Please install pipewire-utils / pulseaudio-utils."
  fi
done

BIN=""
if [[ -x "./n3k0-voice-changer" ]]; then
  BIN="./n3k0-voice-changer"
elif [[ -x "./target/release/n3k0-voice-changer" ]]; then
  BIN="./target/release/n3k0-voice-changer"
elif [[ -f "./Cargo.toml" && -x "./build.sh" ]]; then
  ./build.sh || die "Failed to build N3K0 Voice Changer from source."
  BIN="./n3k0-voice-changer"
else
  die "Native binary './n3k0-voice-changer' not found in $(pwd)."
fi

exec "$BIN" "$@"
