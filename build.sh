#!/usr/bin/env bash
# Builds the realtime DSP engine against Homebrew's RubberBand (>= 3.0, R3 engine).
set -euo pipefail
cd "$(dirname "$0")"

RB_PREFIX=""
if command -v brew >/dev/null 2>&1; then
  RB_PREFIX="$(brew --prefix rubberband 2>/dev/null || true)"
fi
if [[ -z "${RB_PREFIX}" || ! -d "${RB_PREFIX}/include/rubberband" ]]; then
  RB_PREFIX="/home/linuxbrew/.linuxbrew/opt/rubberband"
fi
if [[ ! -f "${RB_PREFIX}/include/rubberband/rubberband-c.h" ]]; then
  echo "RubberBand not found. Install it with:  brew install rubberband" >&2
  exit 1
fi

ARCH_FLAGS=()
if [[ "$(uname -m)" == "x86_64" ]]; then
  ARCH_FLAGS=(-march=x86-64-v2)
fi
# Link against the stable 'opt' symlink so 'brew upgrade rubberband' does not break the binary.
gcc -O2 "${ARCH_FLAGS[@]}" -Wall -Wextra \
  -I"${RB_PREFIX}/include" \
  voicechanger_engine.c \
  -L"${RB_PREFIX}/lib" \
  -Wl,-rpath,"${RB_PREFIX}/lib" \
  -lrubberband -ldl -lm -lpthread \
  -o voicechanger_engine.tmp
mv -f voicechanger_engine.tmp voicechanger_engine

echo "Built $(pwd)/voicechanger_engine"
