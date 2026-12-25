# Contributing to N3K0 Voice Changer

Contributions, bug reports, DSP research, UI polish, and packaging improvements are welcome!

## Development Setup

### Linux (PipeWire)

Requirements: Rust stable (`rustup` / `cargo` + `clippy`), `gcc`, `pkg-config`, `libfontconfig1-dev`, `libfreetype-dev`, PipeWire (`pipewire`, `pw-loopback`, `pw-link`, `pactl`), and optionally `cmake` for the `libn3k0dsp` / CLAP build. **No Python environment is required** to build or run the full test suite.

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
source scripts/c_sources.env
for tu in $N3K0_DSP_CORE_SRCS $N3K0_NEURAL_SRCS $N3K0_LINUX_SRCS $N3K0_SESSION_SRCS $N3K0_API_SRCS $N3K0_CLI_SRCS; do
  gcc -fsyntax-only -std=gnu11 -O3 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -I. -isystem third_party "$tu"
done
gcc -O3 -std=gnu11 -fPIC -shared -fvisibility=hidden -Wl,--exclude-libs,ALL -DN3K0_DSP_PURE_ONLY=1 -Wall -Wextra -Wundef -Wformat=2 -Wstrict-prototypes -Werror -I. -isystem third_party $N3K0_CLAP_LIB_SRCS $N3K0_CLAP_PLUGIN_SRCS -lm -lpthread -o /tmp/N3K0VoiceChanger.clap

# Rust lints & full pure-Rust parallel test suite (unit, DSP, adaptation, CLAP 1.2, ONNX, headless UI)
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --workspace --bins
N3K0_REQUIRE_ORT=1 cargo test --locked --workspace

# Optional isolated live PipeWire GUI + IPC smoke test (Linux desktop session)
cargo test --test suite live_pipewire -- --ignored
```

## Guidelines

- **Real-time safety:** Never allocate heap memory, acquire blocking mutexes, or perform file/network I/O on the C audio callback or CLAP `process()` thread.
- **Slint UI `RefCell` & async safety:** Never invoke `Window::new()`, `.show()`, `.hide()`, `invoke_commit_and_refocus()`, blocking I/O, or `quit_event_loop()` while holding a `RefCell<StudioController>` borrow; route window/lifecycle events through the typed `UiEvent` queue and `EngineLifecycleWorker`, and use `rfd::AsyncFileDialog` via `slint::spawn_local`.
- **Cross-platform:** Keep Linux (`PipeWire` / `PulseAudio` / `ksni`) and Windows (`WASAPI` / `WebRTC AEC3` / native Win32 `Shell_NotifyIconW` / Named Pipes) paths in sync, with zero `glib` dependencies.
- **UI themes & accessibility:** Use semantic tokens from `rust/src/theme.rs` & `ui/theme.slint` instead of hardcoded colors; all 6 built-in themes must keep WCAG AA contrast (`>= 4.5:1`, enforced by `test_theme_wcag_contrast_all_themes`).
- **Keep PRs focused:** Include regression tests in `rust/src/lib.rs` or `tests/suite/` for bug fixes and new DSP features.

## License

By contributing to this repository, you agree that your contributions will be licensed under **GPL-3.0-or-later** (see [LICENSE](LICENSE)).
