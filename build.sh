#!/usr/bin/env bash
# Builds the realtime DSP engine (pure C, zero external DSP dependencies).
set -euo pipefail
cd "$(dirname "$0")"

CC="${CC:-gcc}"
ARCH_FLAGS=()
if [[ "${N3K0_MARCH_V2:-0}" == "1" && "$(uname -m)" == "x86_64" ]]; then
  ARCH_FLAGS=(-march=x86-64-v2)
fi
trap 'rm -f voicechanger_engine.tmp' EXIT
# shellcheck disable=SC2086
"$CC" -O3 -ftree-vectorize "${ARCH_FLAGS[@]}" -Wall -Wextra -isystem third_party ${CFLAGS:-} \
  voicechanger_engine.c \
  ${LDFLAGS:-} -ldl -lm -lpthread \
  -o voicechanger_engine.tmp
mv -f voicechanger_engine.tmp voicechanger_engine

echo "Built $(pwd)/voicechanger_engine"
