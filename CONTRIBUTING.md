# Contributing to N3K0 Voice Changer

Contributions, bug reports, DSP research, UI polish, and packaging improvements are welcome!

## Development Setup

### Linux (PipeWire)

Requirements: Rust stable (`rustup` / `cargo` + `clippy`), `gcc`, `pkg-config`, `libfontconfig1-dev`, PipeWire (`pipewire`, `pw-loopback`, `pw-link`, `pactl`, `pw-play`), and optionally `cmake` for the `libn3k0dsp` / CLAP build. Python 3 + `numpy`/`scipy` (`requirements-dev.txt`) is only needed to run the offline DSP/adaptation/integration test oracles.

```bash
git clone https://github.com/N3K0CH1/n3k0-voice-changer.git
cd n3k0-voice-changer
./build.sh
```

To also run ONNX Runtime tests locally (`GTCRN`, `FlashSR`, `RVC`), extract `libonnxruntime.so*` (ORT C API ≥ 20 / v1.20+; release tarballs bundle `v1.32.0`) into `./ort/` or point `N3K0_ORT_LIB` to a system `libonnxruntime.so`.

### Windows (MSYS2 UCRT64)

```bash
pacman -S --needed mingw-w64-ucrt-x86_64-gcc mingw-w64-ucrt-x86_64-rust \
  mingw-w64-ucrt-x86_64-pkgconf mingw-w64-ucrt-x86_64-abseil-cpp \
  mingw-w64-ucrt-x86_64-webrtc-audio-processing-1
REQUIRE_AEC=1 ./build_win.sh
```

> **Note:** Build with MSYS2 UCRT64 (`x86_64-pc-windows-gnu`), not MSVC — the C11 DSP engine uses GNU11 atomic/pthread primitives and links against MSYS2's `webrtc-audio-processing-1`.

## Running Tests

Always run the full verification suite before opening a pull request:

```bash
# Strict C11 warning checks (must pass with zero warnings)
gcc -fsyntax-only -O3 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -isystem third_party voicechanger_engine.c
gcc -fsyntax-only -O3 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -isystem third_party -I . src/n3k0_engine_api.c
gcc -O3 -fPIC -shared -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -isystem third_party src/n3k0_dsp.c plugins/clap/n3k0_clap.c -ldl -lm -lpthread -o /tmp/N3K0VoiceChanger.clap

# Rust lints & unit/security tests
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

# DSP oracles, speaker adaptation, CLAP 1.2 C host harness & headless UI tests
python3 -m venv .venv && .venv/bin/pip install -r requirements-dev.txt
N3K0_REQUIRE_ORT=1 .venv/bin/python tests/offline_test.py
.venv/bin/python tests/adaptation_test.py
N3K0_REQUIRE_ORT=1 .venv/bin/python tests/integration_test.py

# Optional isolated live PipeWire GUI + IPC smoke test (Linux desktop session)
.venv/bin/python tests/gui_smoke_test.py
```

## Guidelines

- **Real-time safety:** Never allocate heap memory, acquire blocking mutexes, or perform file/network I/O on the C audio callback or CLAP `process()` thread.
- **Slint UI `RefCell` safety:** Never invoke `Window::new()`, `.show()`, `.hide()`, `invoke_commit_and_refocus()`, `rfd::FileDialog`, or `quit_event_loop()` while holding a `RefCell<StudioController>` borrow; route window lifecycle actions through `PendingWindowOps`.
- **Cross-platform:** Keep Linux (`PipeWire` / `PulseAudio` / `ksni`) and Windows (`WASAPI` / `WebRTC AEC3` / `tray-icon` / Named Pipes) paths in sync.
- **UI themes & accessibility:** Use semantic tokens from `rust/src/theme.rs` & `ui/theme.slint` instead of hardcoded colors; all 6 built-in themes must keep WCAG AA contrast (`>= 4.5:1`, enforced by `test_theme_wcag_contrast_all_themes`).
- **Keep PRs focused:** Include regression tests in `rust/src/lib.rs`, `tests/integration_test.py`, or `tests/offline_test.py` for bug fixes and new DSP features.

## License

By contributing to this repository, you agree that your contributions will be licensed under **GPL-3.0-or-later** (see [LICENSE](LICENSE)).
