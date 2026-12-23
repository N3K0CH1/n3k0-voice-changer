#!/usr/bin/env bash
# Launches the N3K0 Voice Changer.
#  - rebuilds the C engine when voicechanger_engine.c changed
#  - creates a local Python venv with PySide6 on first run (uv if available, else python3 -m venv)
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"

# Desktop launchers often inherit a minimal PATH without user/Homebrew tool dirs (e.g. uv).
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

need_build=0
if [[ ! -x ./voicechanger_engine ]]; then
  need_build=1
else
  for src in ./voicechanger_engine.c ./src/*.h ./neural_polish.h ./third_party/ort/*.h ./build.sh; do
    if [[ -e "$src" && "$src" -nt ./voicechanger_engine ]]; then
      need_build=1
      break
    fi
  done
fi
if [[ "$need_build" == "1" ]]; then
  if ! command -v gcc >/dev/null 2>&1; then
    die "Missing required tool: gcc (needed to compile voicechanger_engine)."
  fi
  ./build.sh || die "Failed to compile voicechanger_engine."
fi

VENV=".venv"
REQ_HASH=""
if [[ -f requirements.txt ]] && command -v sha256sum >/dev/null 2>&1; then
  REQ_HASH="$(sha256sum requirements.txt | awk '{print $1}')"
fi
VENV_READY=1
if [[ ! -x "$VENV/bin/python" ]] || ! "$VENV/bin/python" -c "import PySide6.QtWidgets, PySide6.QtSvg, PySide6.QtNetwork" >/dev/null 2>&1; then
  VENV_READY=0
fi
NEED_VENV=0
if [[ "$VENV_READY" == "0" ]]; then
  NEED_VENV=1
elif [[ -n "$REQ_HASH" && ( ! -f "$VENV/.req.sha256" || "$(cat "$VENV/.req.sha256" 2>/dev/null || true)" != "$REQ_HASH" ) ]]; then
  NEED_VENV=1
fi
if [[ "$NEED_VENV" == "1" ]]; then
  echo "Setting up the Python environment (first run or after upgrade)…"
  INSTALL_OK=0
  if command -v uv >/dev/null 2>&1; then
    if [[ ! -x "$VENV/bin/python" ]] || ! "$VENV/bin/python" -V >/dev/null 2>&1; then
      uv venv --quiet --clear "$VENV" 2>/dev/null || uv venv --quiet --clear --python 3.12 "$VENV" || die "Failed to create Python virtual environment with uv."
    fi
    if uv pip install --quiet --python "$VENV/bin/python" -r requirements.txt; then
      INSTALL_OK=1
    elif [[ "$VENV_READY" == "0" ]]; then
      uv venv --quiet --clear --python 3.12 "$VENV" 2>/dev/null || uv venv --quiet --clear "$VENV" || die "Failed to recreate Python virtual environment with uv."
      uv pip install --quiet --python "$VENV/bin/python" -r requirements.txt || die "Failed to install PySide6 dependencies. Check your internet connection and retry."
      INSTALL_OK=1
    fi
  else
    if ! command -v python3 >/dev/null 2>&1; then
      die "Missing required tool: python3 (or uv)."
    fi
    if [[ ! -x "$VENV/bin/python" ]] || ! "$VENV/bin/python" -V >/dev/null 2>&1 || ! "$VENV/bin/pip" --version >/dev/null 2>&1; then
      python3 -m venv --clear "$VENV" || die "Failed to create Python virtual environment. Ensure python3-venv is installed."
    else
      python3 -m venv "$VENV" || die "Failed to update Python virtual environment."
    fi
    "$VENV/bin/pip" install --quiet --upgrade pip 2>/dev/null || true
    if "$VENV/bin/pip" install --quiet -r requirements.txt; then
      INSTALL_OK=1
    elif [[ "$VENV_READY" == "0" ]]; then
      die "Failed to install PySide6 dependencies. Check your internet connection and retry."
    fi
  fi
  if [[ "$INSTALL_OK" == "1" && -n "$REQ_HASH" ]]; then
    printf '%s\n' "$REQ_HASH" > "$VENV/.req.sha256"
  elif [[ "$INSTALL_OK" == "0" ]]; then
    echo "Warning: could not refresh Python dependencies (offline?); launching with existing .venv." >&2
  fi
fi

exec "$VENV/bin/python" ./app.py "$@"
