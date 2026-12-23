# Contributing to N3K0 Voice Changer

Contributions, bug reports, DSP research, and packaging improvements are welcome!

## Development Setup

### Linux (PipeWire)

Requirements: `gcc`, Python ≥ 3.10 (`python3-venv` or `uv`), PipeWire (`pipewire`, `pw-loopback`, `pw-link`, `pactl`, `pw-play`), and optionally `cmake` for the `libn3k0dsp` / CLAP build.

```bash
git clone https://github.com/N3K0CH1/n3k0-voice-changer.git
cd n3k0-voice-changer
./build.sh
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt -r requirements-dev.txt
```

To also run ONNX Runtime tests locally (`GTCRN`, `FlashSR`, `RVC`), extract `libonnxruntime.so*` (ORT C API ≥ 20 / v1.20+; release tarballs bundle `v1.32.0`) into `./ort/` or point `N3K0_ORT_LIB` to a system `libonnxruntime.so`.

### Windows (MSYS2 UCRT64)

```bash
pacman -S --needed mingw-w64-ucrt-x86_64-gcc mingw-w64-ucrt-x86_64-pkgconf \
  mingw-w64-ucrt-x86_64-abseil-cpp mingw-w64-ucrt-x86_64-webrtc-audio-processing-1
REQUIRE_AEC=1 ./build_win.sh
```

## Running Tests

Always run the test suite before opening a pull request:

```bash
# Strict C warning checks (must pass with zero warnings)
gcc -fsyntax-only -O3 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -isystem third_party voicechanger_engine.c
gcc -O3 -fPIC -shared -Wall -Wextra -Werror -isystem third_party src/n3k0_dsp.c plugins/clap/n3k0_clap.c -ldl -lm -lpthread -o /tmp/N3K0VoiceChanger.clap

# DSP, adaptation, and unit tests
.venv/bin/python tests/offline_test.py
.venv/bin/python tests/adaptation_test.py
QT_QPA_PLATFORM=offscreen .venv/bin/python tests/unit_test.py --fast   # < 3 s, non-Qt
QT_QPA_PLATFORM=offscreen .venv/bin/python tests/unit_test.py          # full suite (with Qt UI)

# Optional isolated live PipeWire GUI smoke test (Linux desktop session)
.venv/bin/python tests/gui_smoke_test.py
```

## Guidelines

- **Real-time safety:** Never allocate heap memory, acquire blocking mutexes, or perform file/network I/O on the C audio callback or CLAP `process()` thread.
- **Cross-platform:** Keep Linux (`PipeWire` / `PulseAudio`) and Windows (`WASAPI` / `WebRTC AEC3` / `VB-Cable`) paths in sync, and avoid Linux-only assumptions in `n3k0vc/`.
- **UI themes & accessibility:** Use semantic tokens from `n3k0vc/design_tokens.py` instead of hardcoded colors; all built-in themes must keep WCAG AA contrast (`>= 4.5:1`).
- **Keep PRs focused:** Include regression tests in `tests/unit_test.py` or `tests/offline_test.py` for bug fixes and new DSP features.

## License

By contributing to this repository, you agree that your contributions will be licensed under **GPL-3.0-or-later** (see [LICENSE](LICENSE)).
