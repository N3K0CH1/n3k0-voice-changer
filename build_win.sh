#!/usr/bin/env bash
# Builds Windows x64 binaries under MSYS2 UCRT64:
#   - voicechanger_engine.exe (standalone C11 CLI / DSP tests)
#   - N3K0VoiceChanger.clap   (native CLAP 1.2 audio plugin)
#   - n3k0-voice-changer.exe & n3k0vc-ctl.exe (native Rust + Slint studio + in-process C11/AEC3)
# Set N3K0_ENGINE_ONLY=1 to skip the Cargo build.
set -euo pipefail
cd "$(dirname "$0")"
trap 'rm -f voicechanger_engine.o aec_win.o voicechanger_engine.exe.tmp N3K0VoiceChanger.clap.tmp' EXIT

USE_AEC=0
AEC_OBJS=()
AEC_LIBS_ARR=()
if pkg-config --print-errors --exists webrtc-audio-processing-1; then
  echo "Building with WebRTC echo cancellation (webrtc-audio-processing-1)"
  aec_cflags="$(pkg-config --cflags webrtc-audio-processing-1)"
  aec_libs="$(pkg-config --libs webrtc-audio-processing-1)"
  read -r -a AEC_CFLAGS_ARR <<< "$aec_cflags"
  read -r -a AEC_LIBS_ARR <<< "$aec_libs"
  g++ -O3 -ftree-vectorize -std=c++17 -Wall -Wextra -c aec_win.cpp "${AEC_CFLAGS_ARR[@]}" -o aec_win.o
  AEC_OBJS=(aec_win.o)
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

gcc -O3 -ftree-vectorize -Wall -Wextra \
  "${WIN_FLAGS[@]}" \
  -isystem third_party \
  -c voicechanger_engine.c -o voicechanger_engine.o

if [[ "$USE_AEC" == "1" ]]; then
  g++ -O3 voicechanger_engine.o "${AEC_OBJS[@]}" \
    "${AEC_LIBS_ARR[@]}" \
    -lole32 -lwinmm -lksuser -lshell32 -luuid -lm -lpthread \
    -o voicechanger_engine.exe.tmp
else
  gcc -O3 voicechanger_engine.o \
    -lole32 -lwinmm -lksuser -lshell32 -luuid -lm -lpthread \
    -o voicechanger_engine.exe.tmp
fi
mv -f voicechanger_engine.exe.tmp voicechanger_engine.exe
echo "Built $(pwd)/voicechanger_engine.exe (AEC=$USE_AEC)"

gcc -O3 -shared -Wall -Wextra -DWIN32_LEAN_AND_MEAN -isystem third_party \
  src/n3k0_dsp.c plugins/clap/n3k0_clap.c \
  -static-libgcc -Wl,-Bstatic -l:libwinpthread.a -Wl,-Bdynamic -lm \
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
