#!/usr/bin/env bash
# Builds Windows x64 binaries under MSYS2 UCRT64:
#   - voicechanger_engine.exe (standalone modular C11 CLI / DSP tests)
#   - N3K0VoiceChanger.clap   (Pure-DSP CLAP 1.2 audio plugin, universal SR)
#   - N3K0VoiceChanger.exe & n3k0vc-ctl.exe (native Rust + Slint studio + in-process C11/AEC3)
# Set N3K0_ENGINE_ONLY=1 to skip the Cargo build.
set -euo pipefail
cd "$(dirname "$0")"
OBJ_DIR="$(mktemp -d)"
trap 'rm -rf "$OBJ_DIR" voicechanger_engine.exe.tmp N3K0VoiceChanger.clap.tmp N3K0VoiceChanger.exe.tmp n3k0vc-ctl.exe.tmp' EXIT

# shellcheck source=scripts/c_sources.env
source <(tr -d '\r' < scripts/c_sources.env)

N3K0_VER="$(awk -F'"' '/^version =/ {print $2; exit}' Cargo.toml)"
if [[ -z "$N3K0_VER" ]]; then
  echo "ERROR: failed to extract version from Cargo.toml" >&2
  exit 1
fi
ARCH_FLAGS=()
if [[ "${N3K0_MARCH_V2:-0}" == "1" ]]; then
  ARCH_FLAGS=(-march=x86-64-v2)
fi
USE_AEC=0
AEC_OBJS=()
AEC_LIBS_ARR=()
if pkg-config --print-errors --exists webrtc-audio-processing-1; then
  echo "Building with WebRTC echo cancellation (webrtc-audio-processing-1)"
  aec_cflags="$(pkg-config --cflags webrtc-audio-processing-1)"
  aec_libs="$(pkg-config --libs webrtc-audio-processing-1)"
  read -r -a AEC_CFLAGS_ARR <<< "$aec_cflags"
  read -r -a AEC_LIBS_ARR <<< "$aec_libs"
  # shellcheck disable=SC2086
  for aec_src in $N3K0_WIN_AEC_SRCS; do
    aec_obj="$OBJ_DIR/$(basename "$aec_src" .cpp).o"
    g++ -O3 -ftree-vectorize -std=c++17 "${ARCH_FLAGS[@]}" -Wall -Wextra -I. ${CXXFLAGS:-} -c "$aec_src" "${AEC_CFLAGS_ARR[@]}" -o "$aec_obj"
    AEC_OBJS+=("$aec_obj")
  done
  USE_AEC=1
else
  echo "webrtc-audio-processing-1 not found; building without Windows AEC" >&2
  if [[ "${REQUIRE_AEC:-0}" == "1" ]]; then
    exit 1
  fi
fi

WIN_FLAGS=(-DWIN32_LEAN_AND_MEAN)
if [[ "$USE_AEC" == "1" ]]; then
  WIN_FLAGS+=(-DN3K0_HAVE_AEC=1)
fi

ENG_OBJS=()
# shellcheck disable=SC2086
for src in $N3K0_WIN_SRCS $N3K0_DSP_CORE_SRCS $N3K0_NEURAL_SRCS $N3K0_SESSION_SRCS $N3K0_CLI_SRCS; do
  obj="$OBJ_DIR/$(basename "$src" .c).o"
  gcc -O3 -std=gnu11 -ftree-vectorize "${ARCH_FLAGS[@]}" -Wall -Wextra "${WIN_FLAGS[@]}" -I. -isystem third_party ${CFLAGS:-} -c "$src" -o "$obj"
  ENG_OBJS+=("$obj")
done

if [[ "$USE_AEC" == "1" ]]; then
  # shellcheck disable=SC2086
  g++ -O3 "${ENG_OBJS[@]}" "${AEC_OBJS[@]}" \
    "${AEC_LIBS_ARR[@]}" ${LDFLAGS:-} \
    -lole32 -lwinmm -lksuser -lshell32 -luuid -lm -lpthread \
    -o voicechanger_engine.exe.tmp
else
  # shellcheck disable=SC2086
  gcc -O3 "${ENG_OBJS[@]}" ${LDFLAGS:-} \
    -lole32 -lwinmm -lksuser -lshell32 -luuid -lm -lpthread \
    -o voicechanger_engine.exe.tmp
fi
mv -f voicechanger_engine.exe.tmp voicechanger_engine.exe
echo "Built $(pwd)/voicechanger_engine.exe (AEC=$USE_AEC)"

# shellcheck disable=SC2086
gcc -O3 -std=gnu11 -ftree-vectorize "${ARCH_FLAGS[@]}" -shared -fvisibility=hidden -Wl,--exclude-libs,ALL -Wall -Wextra \
  -DWIN32_LEAN_AND_MEAN -DN3K0_DSP_PURE_ONLY=1 -DN3K0_VERSION="\"${N3K0_VER}\"" \
  -I. -isystem third_party ${CFLAGS:-} \
  $N3K0_CLAP_LIB_SRCS $N3K0_CLAP_PLUGIN_SRCS \
  ${LDFLAGS:-} -static-libgcc -Wl,-Bstatic -l:libwinpthread.a -Wl,-Bdynamic -lm \
  -o N3K0VoiceChanger.clap.tmp
mv -f N3K0VoiceChanger.clap.tmp N3K0VoiceChanger.clap
echo "Built $(pwd)/N3K0VoiceChanger.clap"

if [[ "${N3K0_ENGINE_ONLY:-0}" != "1" ]]; then
  if ! command -v cargo >/dev/null 2>&1; then
    echo "cargo not found on PATH; install mingw-w64-ucrt-x86_64-rust or rustup (x86_64-pc-windows-gnu)." >&2
    exit 1
  fi
  cargo build --release --locked --workspace
  install -m755 target/release/n3k0-voice-changer.exe N3K0VoiceChanger.exe.tmp
  mv -f N3K0VoiceChanger.exe.tmp N3K0VoiceChanger.exe
  install -m755 target/release/n3k0vc-ctl.exe n3k0vc-ctl.exe.tmp
  mv -f n3k0vc-ctl.exe.tmp n3k0vc-ctl.exe
  echo "Built $(pwd)/N3K0VoiceChanger.exe and $(pwd)/n3k0vc-ctl.exe (AEC=$USE_AEC)"
fi
