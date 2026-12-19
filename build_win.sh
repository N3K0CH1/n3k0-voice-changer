#!/usr/bin/env bash
# Builds voicechanger_engine.exe under MSYS2 UCRT64 (Windows x64).
set -euo pipefail
cd "$(dirname "$0")"

RB_CFLAGS="$(pkg-config --cflags rubberband)"
RB_LIBS="$(pkg-config --libs rubberband)"

USE_AEC=0
AEC_OBJS=()
AEC_LIBS=""
if pkg-config --print-errors --exists webrtc-audio-processing-1; then
  echo "Building with WebRTC echo cancellation (webrtc-audio-processing-1)"
  AEC_CFLAGS="$(pkg-config --cflags webrtc-audio-processing-1)"
  AEC_LIBS="$(pkg-config --libs webrtc-audio-processing-1)"
  g++ -O2 -std=c++17 -Wall -Wextra -c aec_win.cpp $AEC_CFLAGS -o aec_win.o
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

gcc -O2 -Wall -Wextra \
  "${WIN_FLAGS[@]}" \
  -Ithird_party \
  $RB_CFLAGS \
  -c voicechanger_engine.c -o voicechanger_engine.o

if [[ "$USE_AEC" == "1" ]]; then
  g++ -O2 voicechanger_engine.o "${AEC_OBJS[@]}" \
    $RB_LIBS $AEC_LIBS \
    -lole32 -lwinmm -lksuser -lshell32 -luuid -lm -lpthread \
    -o voicechanger_engine.exe
else
  gcc -O2 voicechanger_engine.o \
    $RB_LIBS \
    -lole32 -lwinmm -lksuser -lshell32 -luuid -lm -lpthread \
    -o voicechanger_engine.exe
fi

rm -f voicechanger_engine.o aec_win.o
echo "Built $(pwd)/voicechanger_engine.exe (AEC=$USE_AEC)"
