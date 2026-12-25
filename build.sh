#!/usr/bin/env bash
# Builds the N3K0 Voice Changer native Rust+Slint studio binaries (`n3k0-voice-changer`,
# `n3k0vc-ctl`), standalone C11 DSP CLI engine (`voicechanger_engine`), and CLAP 1.2 plugin.
# Set N3K0_ENGINE_ONLY=1 to build only the standalone C11 engine (for offline DSP tests).
set -euo pipefail
cd "$(dirname "$0")"

for d in "$HOME/.cargo/bin" "$HOME/.local/bin" "/home/linuxbrew/.linuxbrew/bin"; do
  if [[ -d "$d" && ":$PATH:" != *":$d:"* ]]; then
    PATH="$d:$PATH"
  fi
done
export PATH

# Help pkg-config locate fontconfig/freetype on immutable distros with Linuxbrew.
if [[ -d "/home/linuxbrew/.linuxbrew/lib/pkgconfig" ]]; then
  for pc in \
    /home/linuxbrew/.linuxbrew/lib/pkgconfig \
    /home/linuxbrew/.linuxbrew/opt/expat/lib/pkgconfig \
    /home/linuxbrew/.linuxbrew/opt/freetype/lib/pkgconfig \
    /home/linuxbrew/.linuxbrew/opt/fontconfig/lib/pkgconfig; do
    if [[ -d "$pc" && ":${PKG_CONFIG_PATH:-}:" != *":$pc:"* ]]; then
      PKG_CONFIG_PATH="${pc}${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    fi
  done
  export PKG_CONFIG_PATH
fi

# shellcheck source=scripts/c_sources.env
source scripts/c_sources.env

CC="${CC:-gcc}"
N3K0_VER="$(awk -F'"' '/^version =/ {print $2; exit}' Cargo.toml)"
if [[ -z "$N3K0_VER" ]]; then
  echo "ERROR: failed to extract version from Cargo.toml" >&2
  exit 1
fi
ARCH_FLAGS=()
if [[ "${N3K0_MARCH_V2:-0}" == "1" && "$(uname -m)" == "x86_64" ]]; then
  ARCH_FLAGS=(-march=x86-64-v2)
fi
trap 'rm -f voicechanger_engine.tmp N3K0VoiceChanger.clap.tmp n3k0-voice-changer.tmp n3k0vc-ctl.tmp' EXIT

# 1. Standalone modular C11 DSP engine (CLI --offline / DSP benchmarks & tests)
# shellcheck disable=SC2086
"$CC" -O3 -std=gnu11 -ftree-vectorize "${ARCH_FLAGS[@]}" -Wall -Wextra -I. -isystem third_party ${CFLAGS:-} \
  $N3K0_DSP_CORE_SRCS $N3K0_NEURAL_SRCS $N3K0_LINUX_SRCS $N3K0_SESSION_SRCS $N3K0_CLI_SRCS \
  ${LDFLAGS:-} -ldl -lm -lpthread \
  -o voicechanger_engine.tmp
mv -f voicechanger_engine.tmp voicechanger_engine
echo "Built $(pwd)/voicechanger_engine"

# 2. Pure-DSP CLAP 1.2 audio plugin (hidden visibility -> exports clap_entry ONLY; universal SR)
# shellcheck disable=SC2086
"$CC" -O3 -std=gnu11 -fPIC -shared -fvisibility=hidden -Wl,--exclude-libs,ALL -DN3K0_DSP_PURE_ONLY=1 \
  -DN3K0_VERSION="\"${N3K0_VER}\"" "${ARCH_FLAGS[@]}" -Wall -Wextra -I. -isystem third_party ${CFLAGS:-} \
  $N3K0_CLAP_LIB_SRCS $N3K0_CLAP_PLUGIN_SRCS \
  ${LDFLAGS:-} -lm -lpthread \
  -o N3K0VoiceChanger.clap.tmp
mv -f N3K0VoiceChanger.clap.tmp N3K0VoiceChanger.clap
echo "Built $(pwd)/N3K0VoiceChanger.clap"

# 3. Native Rust + Slint Studio app & CLI controller (links modular C11 engine directly in-process)
if [[ "${N3K0_ENGINE_ONLY:-0}" != "1" ]]; then
  if ! command -v cargo >/dev/null 2>&1; then
    echo "cargo not found on PATH; skipping native Rust+Slint studio build (install rustup or set N3K0_ENGINE_ONLY=1)." >&2
    exit 1
  fi
  cargo build --release --locked --workspace
  install -m755 target/release/n3k0-voice-changer n3k0-voice-changer.tmp
  mv -f n3k0-voice-changer.tmp n3k0-voice-changer
  install -m755 target/release/n3k0vc-ctl n3k0vc-ctl.tmp
  mv -f n3k0vc-ctl.tmp n3k0vc-ctl
  echo "Built $(pwd)/n3k0-voice-changer and $(pwd)/n3k0vc-ctl"
fi
