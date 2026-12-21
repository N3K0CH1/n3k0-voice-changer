#!/usr/bin/env bash
# Builds the realtime DSP engine (pure C, zero external DSP dependencies).
set -euo pipefail
cd "$(dirname "$0")"

ARCH_FLAGS=()
if [[ "${N3K0_MARCH_V2:-0}" == "1" && "$(uname -m)" == "x86_64" ]]; then
  ARCH_FLAGS=(-march=x86-64-v2)
fi
trap 'rm -f voicechanger_engine.tmp' EXIT
gcc -O3 -ftree-vectorize "${ARCH_FLAGS[@]}" -Wall -Wextra -isystem third_party \
  voicechanger_engine.c \
  -ldl -lm -lpthread \
  -o voicechanger_engine.tmp
mv -f voicechanger_engine.tmp voicechanger_engine

echo "Built $(pwd)/voicechanger_engine"
