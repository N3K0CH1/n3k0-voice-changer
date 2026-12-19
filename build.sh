#!/usr/bin/env bash
# Builds the realtime DSP engine against Homebrew's RubberBand (>= 3.0, R3 engine).
set -euo pipefail
cd "$(dirname "$0")"

RB_CFLAGS=()
RB_LIBS=()
RB_PREFIX=""
if command -v brew >/dev/null 2>&1; then
  RB_PREFIX="$(brew --prefix rubberband 2>/dev/null || true)"
fi
if [[ -z "${RB_PREFIX}" || ! -d "${RB_PREFIX}/include/rubberband" ]]; then
  RB_PREFIX="/home/linuxbrew/.linuxbrew/opt/rubberband"
fi
if [[ -f "${RB_PREFIX}/include/rubberband/rubberband-c.h" ]]; then
  RB_CFLAGS=(-I"${RB_PREFIX}/include")
  RB_LIBS=(-L"${RB_PREFIX}/lib" -Wl,-rpath,"${RB_PREFIX}/lib" -lrubberband)
elif command -v pkg-config >/dev/null 2>&1 && pkg-config --exists rubberband; then
  rb_cf="$(pkg-config --cflags rubberband)"
  rb_lf="$(pkg-config --libs rubberband)"
  read -r -a RB_CFLAGS <<< "$rb_cf"
  read -r -a RB_LIBS <<< "$rb_lf"
elif [[ -f "/usr/include/rubberband/rubberband-c.h" ]]; then
  RB_CFLAGS=(-I/usr/include)
  RB_LIBS=(-lrubberband)
else
  echo "RubberBand not found. Install it with:  brew install rubberband  (or your distro's rubberband-dev package)" >&2
  exit 1
fi

ARCH_FLAGS=()
if [[ "$(uname -m)" == "x86_64" ]]; then
  ARCH_FLAGS=(-march=x86-64-v2)
fi
# Link against the stable 'opt' symlink so 'brew upgrade rubberband' does not break the binary.
gcc -O2 "${ARCH_FLAGS[@]}" -Wall -Wextra \
  "${RB_CFLAGS[@]}" \
  voicechanger_engine.c \
  "${RB_LIBS[@]}" -ldl -lm -lpthread \
  -o voicechanger_engine.tmp
mv -f voicechanger_engine.tmp voicechanger_engine

echo "Built $(pwd)/voicechanger_engine"
