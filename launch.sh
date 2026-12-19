#!/usr/bin/env bash
# Launches the N3K0 Voice Changer.
#  - rebuilds the C engine when voicechanger_engine.c changed
#  - creates a local Python venv with PySide6 on first run (uv if available, else python3 -m venv)
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"

for tool in pw-loopback pactl; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "Missing required tool: $tool" >&2
    exit 1
  fi
done

if [[ ! -x ./voicechanger_engine || ./voicechanger_engine.c -nt ./voicechanger_engine ]]; then
  if ! command -v gcc >/dev/null 2>&1; then
    echo "Missing required tool: gcc (needed to build voicechanger_engine)" >&2
    exit 1
  fi
  ./build.sh
fi

VENV=".venv"
if [[ ! -x "$VENV/bin/python" ]] || ! "$VENV/bin/python" -c "import PySide6" >/dev/null 2>&1; then
  echo "Setting up the Python environment (first run only)…"
  if command -v uv >/dev/null 2>&1; then
    uv venv --clear --quiet --python 3.12 "$VENV" 2>/dev/null || uv venv --clear --quiet "$VENV"
    uv pip install --quiet --python "$VENV/bin/python" -r requirements.txt
  else
    python3 -m venv "$VENV"
    "$VENV/bin/pip" install --quiet --upgrade pip
    "$VENV/bin/pip" install --quiet -r requirements.txt
  fi
fi

exec "$VENV/bin/python" ./app.py "$@"
