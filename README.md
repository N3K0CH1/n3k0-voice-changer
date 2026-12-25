<p align="center">
  <img src="docs/banner.svg" alt="N3K0 Voice Changer" width="100%">
</p>

<p align="center">
  <a href="https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest"><img alt="version" src="https://img.shields.io/badge/release-v4.3.0-7c3aed?style=for-the-badge"></a>
  <img alt="platform" src="https://img.shields.io/badge/Linux%20%7C%20Windows-PipeWire%20%7C%20WASAPI-06b6d4?style=for-the-badge">
  <img alt="engine" src="https://img.shields.io/badge/DSP%20%7C%20Neural%20%7C%20CLAP-C11%20HNM--PSOLA%20%2B%20GTCRN%20%2B%20FlashSR%20%2B%20RVC%20v2-ec4899?style=for-the-badge">
  <img alt="ui" src="https://img.shields.io/badge/Studio%20UI-Native%20Rust%20%2B%20Slint%20%C2%B7%206%20Themes-f97316?style=for-the-badge&logo=rust&logoColor=white">
  <img alt="license" src="https://img.shields.io/badge/license-GPL--3.0-22c55e?style=for-the-badge">
</p>

<p align="center">
  <b>The real-time voice feminization &amp; masculinization studio — native Rust + Slint frontend over our C11 DSP engine, engineered to sound unmistakably human.</b><br>
  Works in Discord, VRChat, OBS, DAWs, games, and browsers through a virtual microphone or native <b>CLAP 1.2 plugin</b> — ultra-clean <b>Pure DSP (HNM-PSOLA v2)</b> by default (~1.5% CPU, keeps your own voice identity), bundled <b>GTCRN Neural Denoiser</b> &amp; <b>FlashSR</b> air polish, plus a dedicated <b>Persona / Neural Mode (RVC v2 ONNX)</b> with bundled <b>SwiftF0</b>, native <b>FAISS `.index`</b>, and live <b>Dual-Voice Morphing</b>.
</p>

<p align="center">
  <a href="#-download--quick-start"><b>Download</b></a> ·
  <a href="#-whats-new-in-v43">What's New in v4.3</a> ·
  <a href="#-features">Features</a> ·
  <a href="#-how-it-works">How it works</a> ·
  <a href="#-benchmarks--presets">Benchmarks</a> ·
  <a href="#-integrations-cli--clap-plugin">CLI / OBS / OSC / CLAP</a> ·
  <a href="#-shortcuts">Shortcuts</a> ·
  <a href="#-faq--troubleshooting">FAQ</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="Live Stage — Feminine mode (Midnight Studio theme)" width="49%">
  <img src="docs/screenshot_masculine.png" alt="Live Stage — Masculine mode (steel blue/cyan theme)" width="49%">
</p>
<p align="center">
  <sub><b>Left:</b> ♀ Feminine Live Stage (Midnight Studio) &nbsp;·&nbsp; <b>Right:</b> ♂ Masculine Live Stage — native Rust + Slint single-binary studio with zero-restart live switching, draggable target pitch, live connected-app badges, and clickable Signal Chain.</sub>
</p>

---

## 🌟 What's New in v4.3

- **Zero-Mutex Real-Time Audio Pipeline & Modular C11 Engine (`src/`, `plugins/clap/n3k0_clap.c`):** Split the monolithic engine into clean C11 modules (`n3k0_dsp_core.c`, `n3k0_neural.c`, `n3k0_session.c`, `n3k0_linux_audio.c`, `n3k0_win_audio.c`) backed by a single-source-of-truth X-macro parameter table (`src/n3k0_params.h`) and canonical build manifest (`scripts/c_sources.env`). Replaced every remaining audio-thread mutex in **GTCRN**, **FlashSR**, and **RVC v2** with wait-free SPSC atomics + `eventfd`/Win32 event wakeups, added sample-accurate 3-frame GTCRN async priming, hardened RVC generation/tensor bounds, and added self-healing NaN/Inf guards across SVF, biquad, and limiter stages.
- **0 Hz Idle Event Loop, Instant Shutdown & Hardened Rust Architecture (`rust/src/app/`, `rust/src/audio_sys/`, `rust/src/vbcable/`, `crates/n3k0-ipc/`):** Refactored the Rust studio into clean focused modules (`core`, `engine_coord`, `integration_hub`, `persona`, `test_lab`, `modals`, `audio_sys/*`, `vbcable/*`) with typed state machines, `DirtyFlags` selective sync, and a 0 Hz idle timer with instant `<1 ms` wakeups across local IPC, HTTP API, VRChat OSC, tray, and hotkeys. Added serialized atomic `config.json` saves with stale-generation guards, field-by-field diff Undo/Redo across DSP & Persona modes, strict HTTP smuggling & OSC nesting guards, and full Windows `eConsole`/`eMultimedia`/`eCommunications` default-mic recovery.
- **Full Slint 1.19 AccessKit Accessibility, Focus Recovery & Visual Polish (`ui/*.slint`, `rust/src/{charts,theme}.rs`):** Added complete AccessKit screen-reader semantics (`accessible-checkable`, `accessible-action-default`, `accessible-expandable`, list focus delegation, numeric values), keyboard navigation on the HSV Accent Picker, dynamic focus rescue across unmounting toasts/cards/takes, Studio Daylight & High-Contrast AAA contrast polish, clean Pitch Graph left-edge boundary interpolation, and `mawk`-portable `install-linux.sh` checksum verification.

---

## 🌟 Highlights from v4.2

- **1-Click Windows Virtual Mic Setup & Automatic Speaker Protection (`rust/src/vbcable/`, `rust/src/audio_sys/windows.rs`, `ui/`):** No more hunting for zips or losing PC sound after driver setup — on Windows, N3K0's Setup Wizard, Live Stage, and System tab now offer **1-Click Install VB-Cable** (user-initiated HTTPS download of official unmodified `VBCABLE_Driver_Pack46.zip` directly from `vb-audio.com`, SHA-256 verified, ZIP-slip hardened, with clear VB-Audio donationware attribution). N3K0 snapshots your Windows default playback & capture endpoints before launching VB-Audio's setup and **automatically restores your original speakers/headphones** if Windows switches them to `CABLE Input`!
- **Windows Support for *"Make it the system default mic while live"* (`rust/src/audio_sys/`, `ui/system.slint`):** Added native Windows Core Audio `IMMDeviceEnumerator` + `IPolicyConfig` (with `IPolicyConfigVista` fallback) default-device control across `eConsole`, `eMultimedia`, and `eCommunications` roles — automatically switching Windows' default mic to your virtual cable while live, restoring your real mic on stop or crash recovery, and keeping the microphone dropdown pinned to your physical mic on live device refreshes.
- **Hardened Windows WASAPI Feedback-Loop & AEC3 Loopback Guards (`src/n3k0_win_audio.c`, `src/n3k0_session.c`, `voicechanger_engine.c`, `src/n3k0_engine_api.c`):** Added C11 virtual-capture rejection and resolved `ma_device_id` monitor/output collision guards on Windows, pinned WASAPI AEC3 loopback (`dev_loop`) strictly to a real non-virtual speaker endpoint (never `CABLE Input`) with corrected delay estimation and disconnect recovery, and prevented Test Lab playback from ever routing into `CABLE Input`.

---

## 🌟 Highlights from v4.1

- **Ultra-Clean Rust Workspace, Zero GLib & Smaller Native Binaries:** Split shared IPC into `crates/n3k0-ipc` and `crates/n3k0vc-ctl` (eliminating duplicate Slint/DSP builds for the CLI), replaced `tray-icon` with a pure native Win32 `Shell_NotifyIconW` tray (removing all `glib` / `gtk` transitive crates — **0 Dependabot alerts**), deduplicated `tiny-skia 0.12` / `png 0.18` / `base64 0.23`, tuned `[profile.release]` (`opt-level = "s"`, fat LTO, hot-path `opt-level = 3`), and added native Windows `VS_VERSION_INFO` + PerMonitorV2 HiDPI manifests.
- **Zero-Allocation C11 Engine FFI & Native In-Process Audio (`src/`, `rust/src/audio_sys/`):** Wait-free atomic seqlock telemetry (`n3k0_host_poll_telemetry`), unified shared live session lifecycle (`src/n3k0_session.h`), zero-fork native `libpulse` Linux device enumeration (eliminating subprocess `pactl` polling), pure-Rust **`symphonia`** audio decoding (MP3/FLAC/OGG/AAC/M4A/WAV without needing `ffmpeg`), and monitor-targeted in-memory playback via `n3k0_sample_play_f32`.
- **HiDPI Studio Visuals, Tactile Slint Polish & Full `v3.1`+ Feature Completeness (`ui/`, `rust/src/charts.rs`, `rust/src/app/`):**
  - Native HiDPI `tiny-skia` chart rendering with premultiplied zero-copy upload, rasterized glyph cache, static background layer caching, `fontdb` + IPA/symbol fallback, `MeterSmoother` peak-hold & clip latching, draggable Mic gate threshold, and an interactive **HSV Accent Color Picker**.
  - Non-blocking background **EngineLifecycleWorker** (zero UI freezes during start/stop), **hotplug auto-reconnect** with cancellable recovery toasts, non-blocking async file pickers (`rfd::AsyncFileDialog`), OS file **drag-and-drop** for Persona `.onnx`/`.index` and Test Lab audio files, full keyboard focus rings & AccessKit accessibility, animated sliding `Segmented` pills, preset-default ghost marks + `Shift`-drag `0.15×` fine slider precision, click-to-type inline parameter editing, and restored window geometry/position.
- **Pure-Rust Parallel Test Suite & Cached Zero-Python CI (`tests/suite/`, `.github/workflows/test.yml`):** Ported every DSP oracle, speaker-adaptation scenario, cross-platform **CLAP 1.2 ABI host** (now running natively on both Linux and Windows!), ONNX Runtime (GTCRN/FlashSR/RVC) check, headless Slint screenshot test, and isolated PipeWire smoke test into one parallel Rust integration suite (`cargo test --locked --workspace` runs in ~2 seconds with **zero Python in CI**).

<p align="center">
  <img src="docs/screenshot_studio.png" width="49%" alt="Voice Studio — Live 32-band FFT, Draggable Parametric EQ, 2D Vowel Space & Vocal Weight">
  <img src="docs/screenshot_daylight.png" width="49%" alt="Studio Daylight — Crisp Light Theme">
</p>
<p align="center">
  <img src="docs/screenshot_persona.png" width="49%" alt="Persona / Neural Mode — RVC v2 ONNX, Bundled SwiftF0, FAISS .index & Dual-Voice Morph">
  <img src="docs/screenshot_coach.png" width="49%" alt="Voice Coach — Live Pitch Corridor & Vowel Resonance Training">
</p>

---

## ✨ Features

| | |
|---|---|
| ⚡ **Native Rust + Slint Studio (6 Workspaces & 6 Themes)** | Single compiled native binary (**zero Python / zero Qt**), dedicated **Live Stage**, **Voice Studio**, **Persona / Neural**, **Voice Coach**, **Test & Audition Lab**, and **System** workspaces across 6 WCAG-verified themes (*Midnight Studio*, *Deep Abyss*, *Studio Daylight*, *Pure OLED*, *High Contrast AAA*, *Custom Accent*), plus **Simple Mode**, **Compact Mode**, and a floating click-through **Mini-HUD**. |
| 🎙️ **In-Process Pure-DSP HNM-PSOLA v2 Engine** | Pitch-synchronous **Harmonic+Noise bidirectional interpolated TD-PSOLA** with **16-tap Blackman-sinc** 4-tier anti-aliasing, auto-polarity GCI onset pitch marks, low-F0 masculine cushion (`70 Hz`), SIMD split-radix FFT (**~1.5% CPU**), minimum-phase source-filter EQ, and cycle-locked breath (**≈85 ms** speech / **≈37 ms** singing). |
| 🧹 **Dual Pre-PSOLA Denoiser (Bark + Bundled GTCRN)** | Choose between ultra-fast **22-band Bark DSP (`5 ms`, `<0.3%` CPU)** for fans/hum or the bundled **`524 KB` GTCRN Neural Studio Denoiser (`27 ms`, 48 kHz HF-preserving)** to eliminate mechanical keyboards, mouse clicks, and room noise before pitch tracking (**+0.346 UTMOS over Bark / +0.965 over raw**). |
| ✨ **Optional Neural Polish (FlashSR)** | Toggle **Hybrid** mode in the top command bar (bundled `487 KB` Apache-2.0 model + ONNX Runtime, zero extra downloads) on a pipelined worker thread with exact dry/wet delay compensation to restore crisp `8.2–24 kHz` studio air. |
| 🎭 **Optional Persona / Neural Workspace (RVC v2 ONNX)** | Native C + ONNX Runtime engine (**DirectML GPU on Windows** for AMD/NVIDIA/Intel, **CUDA / MIGraphX / ROCm on Linux**, CPU fallback) with bundled **SwiftF0** (`132 KB`, `2.4 ms`), native pure-C **FAISS `.index`** & `.npy` retrieval, **real-time Voice A ↔ B morphing**, one-click import, and per-voice profiles. *Clearly separated and labeled as replacing vocal timbre with a different voice identity.* |
| 📊 **Pro Real-Time Vector Visualizers** | Interactive **Live Pitch Graph** (5s / 10s / 30s span + draggable target line), **32-Band Bark FFT + Draggable 4-Band Parametric EQ**, **2D `F1 × F2` Vowel Space**, **`H1*−H2*` Vocal Weight Meter**, **Resonance Zone Bar**, and **Clickable Signal Chain Strip**. |
| 🧠 **Speaker Adaptation & Voice Coach** | Automatically learns any speaker's pitch (Viterbi histogram) and vocal-tract size (LPC F3/F4 VTL), includes a guided **2-phase Calibration Dialog** with vowel lock rings, a **Voice Coach** training mode with session history, and deterministic **Fixed shift** mode when adaptation is off. |
| 🧪 **Test & Audition Lab** | Sample-aligned simultaneous **Original + Changed** capture with dual waveform display, live playhead, Take History Bank, **Re-Audition Dry Take** instant offline re-processing, and offline audio file testing (`.wav`/`.mp3`/`.flac`/`.ogg`/`.m4a`). |
| 🔌 **Automation, Gaming & DAW Ecosystem** | Native Rust **`n3k0vc-ctl` CLI**, **Local HTTP REST API** + transparent **OBS Browser Source Overlay (`/overlay`)**, **VRChat UDP OSC** (`/avatar/change` auto-presets & `/n3k0/*`), **Discord Share Codes (`n3k0://preset/...`)**, **`.n3k0profile`** backup/restore, **hotplug auto-reconnect**, **Undo/Redo**, **connected-apps badge**, and a **native CLAP 1.2 audio plugin**. |
| 🖥️ **Cross-Platform Native Builds** | Native **Linux (PipeWire + WebRTC AEC)** and **Windows 10/11 (WASAPI + allocation-free WebRTC AEC3 + VB-Cable / Virtual-Audio-Driver)** builds with status-badged tray icon, Windows global hotkeys, first-run Setup Wizard, and sanitized Diagnostics Report (Copy / Save). |

---

## 🚀 Download & Quick start

| Platform | Download | Setup |
|---|---|---|
| **Windows 10 / 11 (x64)** | [`n3k0-voice-changer-4.3.0-windows-x64-setup.exe`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Run the installer (no admin rights needed) and click **Install VB-Cable (1-Click)** in the first-run Setup Wizard (or use [Virtual-Audio-Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver)). Bundles native Rust+Slint binary, ONNX Runtime **DirectML GPU**, `GTCRN`, `FlashSR`, `SwiftF0`, `n3k0vc-ctl.exe`, and `N3K0VoiceChanger.clap`. |
| **Windows (portable)** | [`n3k0-voice-changer-4.3.0-windows-x64.zip`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Extract anywhere and run `N3K0VoiceChanger.exe` (includes the same built-in 1-click Virtual Mic Setup Wizard). |
| **Linux (prebuilt x86_64)** | [`n3k0-voice-changer-linux.tar.gz`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz) | Permanent URL — prebuilt native binary (zero Python / zero Qt / zero compiler needed). Bundles `n3k0-voice-changer`, `n3k0vc-ctl`, `N3K0VoiceChanger.clap`, `GTCRN`, `FlashSR`, `SwiftF0`, and ONNX Runtime `v1.32.0`. |

### Windows 10 / 11 (x64)

1. Run **`n3k0-voice-changer-4.3.0-windows-x64-setup.exe`** (no admin rights required; upgrades cleanly over `v3.x` / `v4.x` installations).
   - Because the build is unsigned, **Windows SmartScreen** will show *"Windows protected your PC"* → click **More info → Run anyway**.
2. Open **N3K0 Voice Changer** — if no virtual audio cable is installed yet, click **Install VB-Cable (1-Click)** inside the Setup Wizard (or on the Live Stage banner). N3K0 downloads the verified official VB-Cable driver directly from [vb-cable.com](https://vb-cable.com/) (donationware by VB-Audio Software), launches its installer, and **automatically preserves your Windows default speakers**. *(Reboot once if prompted to finalize the driver.)*
3. Press the power button (or `Space`), and either select **`CABLE Output (VB-Audio Virtual Cable)`** (or **`Virtual Microphone`**) in Discord / VRChat / OBS, or toggle **System → Make it the system default mic while live** to route default-mic apps automatically!

*(Build from source on Windows using MSYS2 UCRT64 via `REQUIRE_AEC=1 ./build_win.sh` — see [`.github/workflows/build.yml`](.github/workflows/build.yml).)*

### Linux (PipeWire)

**One-command install / update (recommended — zero Python or compiler required):**

```bash
curl -fsSL https://raw.githubusercontent.com/N3K0CH1/n3k0-voice-changer/main/install-linux.sh | bash
```

**Or download and extract manually:**

```bash
curl -fLO https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz
mkdir -p ~/.local/share/n3k0-voice-changer
tar -xzf n3k0-voice-changer-linux.tar.gz --strip-components=1 -C ~/.local/share/n3k0-voice-changer
cd ~/.local/share/n3k0-voice-changer
./install.sh                 # adds menu entry, links ~/.local/bin/n3k0vc-ctl & installs ~/.clap plugin
./launch.sh                  # launches instantly
```

**Or build from source:**

```bash
git clone https://github.com/N3K0CH1/n3k0-voice-changer.git
cd n3k0-voice-changer
./build.sh && ./install.sh && ./launch.sh
```

**Linux runtime requirements:** PipeWire (`pipewire`, `pw-loopback`, `pactl`, `pw-play`) and system `fontconfig` (already installed on every Linux desktop). **Zero Python, zero Qt/PySide6, and zero external DSP libraries required.** Packaging manifests and templates for Scoop, WinGet, AUR, AppImage, and Flatpak live under [`packaging/`](packaging/README.md).

---

## 🎛️ How it works

```mermaid
flowchart LR
    MIC["🎤 Mic"] --> AEC["WebRTC AEC<br/>(optional)"]
    AEC --> DN["Pre-Denoiser<br/>Bark DSP 5 ms or<br/>GTCRN Neural 27 ms"]
    DN --> HPF["80 Hz 4th-order HPF"]
    HPF --> PT["Pitch tracker<br/>(Viterbi histogram)"]
    HPF --> TT["Timbre tracker<br/>(LPC F3/F4 VTL)"]
    HPF --> NF["Noise-floor<br/>tracker"]
    HPF --> PS["HNM-PSOLA v2<br/>16-tap sinc + GCI<br/>Harmonic+Noise split"]
    HPF --> CEP["True-Env Cepstral<br/>(singing / 0 st bypass)"]
    HPF --> RVC["Optional Persona tab<br/>RVC v2 ONNX + SwiftF0<br/>FAISS .index + Morph"]
    PT -- "auto pitch +<br/>contour shaping" --> PS
    TT -- "auto timbre<br/>(♀ 1239 / ♂ 1413 Hz)" --> PS & CEP
    PS --> SF["Source-Filter STFT<br/>Fant warp · H1*–H2*<br/>breath · fricatives"]
    SF --> EQ["4-Band Parametric EQ<br/>+ 32-Band Bark FFT"] --> CMP["Soft comp &<br/>leveller"] --> G["Look-ahead<br/>gate"] --> NP["Optional FlashSR<br/>8.2–24 kHz polish"] --> LIM["−0.5 dBFS<br/>limiter + Mute"] --> VM["🔊 Virtual mic"]
    CEP --> EQ
    RVC --> G
    NF -- "threshold" --> G
```

**Why HNM-PSOLA v2 instead of a phase vocoder?**
Phase vocoders smear inter-harmonic phase inside each glottal pulse, creating the familiar metallic/robotic "processed" sound on speech. The speech engine:
1. tracks pitch every 5 ms using normalized cross-correlation candidates + fixed-lag Viterbi decoding (Boersma's costs, 25 ms decision lag);
2. splits each pitch-synchronous two-period grain into its smooth harmonic core and unvoiced breath/aspiration residual (HNM), phase-aligned by cross-correlation;
3. re-spaces grains at the target pitch period while reading each grain **F×** faster (feminine) or slower (masculine) with 4-tier 16-tap Blackman-sinc anti-aliasing and SIMD split-radix FFT spectral shaping.

---

## 📊 Benchmarks & presets

All objective scores use **UTMOS** (naturalness predictor, 1–5) and **ECAPA-TDNN** gender classification (`JaesungHuh/voice-gender-classifier`) on **Mini LibriSpeech `dev-clean-2`** plus a 3-register internal reference speech set. *(v4.0 links the exact same C11 DSP engine directly in-process — 100% identical audio quality with zero subprocess IPC overhead.)*

### DSP Engine Benchmark (HNM-PSOLA v2 + SIMD Split-Radix FFT + Bundled GTCRN Neural Denoiser)

| Benchmark Scenario | `v2.0.1` `UTMOS` | `v3.0+ / v4.0` `UTMOS` | `Δ UTMOS` | Gender `P` | CPU Load | Latency |
|---|---:|---:|---:|---:|---:|---:|
| **Reference speech — Fem Medium** | 3.265 | **3.350** | **`+0.085`** | `0.943` | **1.5%** *(−29%)* | **85.1 ms** |
| **Reference speech — Fem Strong** | 3.273 | **3.295** | **`+0.022`** | `0.964` | **1.5%** *(−21%)* | **85.1 ms** |
| **Reference speech — Masc Medium** | 2.977 | **3.012** | **`+0.035`** | `0.995` | **1.5%** *(−17%)* | **85.1 ms** |
| **LibriSpeech F→M Medium** | 3.459 | **3.496** | **`+0.037`** | `0.97+` | **1.5%** *(−21%)* | **85.1 ms** |
| **LibriSpeech F→M Strong** | 3.426 | **3.469** | **`+0.043`** | `0.98+` | **1.5%** *(−21%)* | **85.1 ms** |
| **LibriSpeech M→F Medium / Strong** | 3.404 / 3.297 | **3.419 / 3.297** | **`+0.015`** | `0.853 / 0.969` | **1.7%** *(−26%)* | **85.1 ms** |
| **Singing M→F Medium (`0 st` Cepstral)** | 3.707 | **3.707** | `0.000` | — | **3.7%** *(−26%)* | **37.3 ms** |
| **Noisy + Mechanical Keyboard (Reference speech, Bark `0.8`)** | 1.927 | **1.991** | **`+0.064`** | `0.861` | **1.7%** | **90.4 ms** |
| **Noisy + Mechanical Keyboard (Reference speech, GTCRN Neural)** | *(1.308 raw / 1.927 Bark)* | **2.273** | **`+0.346` vs Bark (`+0.965` raw!)** | **`0.916` (+0.076)** | **3.9%** | **112.2 ms** |
| **Noisy + Mechanical Keyboard (Libri M6, GTCRN)** | *(2.346 Bark)* | **2.598** | **`+0.252` vs Bark** | **`0.909` (+0.068)** | **4.1%** | **112.2 ms** |

### Optional Persona / Neural Mode (`RVC v2 ONNX` in pure C)

> **Important:** Persona models replace your vocal timbre with a different voice identity — they will **not** sound like your own voice. Keep Persona Mode OFF in the *Persona* workspace (or pick *Pure DSP* in the top bar) to use the Pure-DSP voice changer.

| Configuration (`woman_1.onnx`, 8-core desktop CPU) | `P(female)` | `UTMOS` | `F0-r` (prosody) | Compute / Chunk |
|---|---:|---:|---:|---:|
| Uncalibrated initial prototype (`160 ms`) | 0.980 | 2.704 | 0.606 | ~95 ms / 160 ms |
| **Calibrated `v3.0+ / v4.0` (`160 ms`, SwiftF0 / FCPE + polyphase + FAISS `.index`)** | **0.982** *(LibriSpeech 0.992)* | **2.843** *(low register: 3.11)* | **0.916** (`+0.310`!) | **73.3 ms / 160 ms** (CPU; ~8–15 ms GPU) |
| **Calibrated `v3.0+ / v4.0` (`80 ms`, GPU recommended)** | **0.981** | **2.489** (`+0.215`) | **0.85+** | **73.7 ms / 80 ms** (CPU; ~8–15 ms GPU) |

### Default Pure-DSP Presets

| Feminine Preset | Timbre (avg. male) | Target pitch | Max shift | Melody | Warp | Light weight | Breath | S-shift |
|---|---|---|---|---|---|---|---|---|
| **Light** | `1.13×` | `165 Hz` | `+6 st` | `1.15×` | `50%` | `25%` | `25%` | `1.00×` |
| **Medium** | `1.19×` | `185 Hz` | `+8 st` | `1.25×` | `50%` | `30%` | `30%` | `1.00×` |
| **Strong** | `1.25×` | `205 Hz` | `+10 st` | `1.30×` | `50%` | `35%` | `40%` | `1.03×` |

| Masculine Preset | Timbre (avg. female) | Target pitch | Max shift | Pitch variation | Heavier weight | S-shift | P(male) | UTMOS |
|---|---|---|---|---|---|---|---|---|
| **Light** | `0.88×` | `130 Hz` | `−7 st` | `0.88×` | `25%` | `0.95×` | **0.41** | **3.51** |
| **Medium** | `0.81×` | `110 Hz` | `−9 st` | `0.78×` | `35%` | `0.91×` | **0.96** | **3.50** |
| **Strong** | `0.79×` | `96 Hz` | `−11 st` | `0.70×` | `45%` | `0.88×` | **0.98** | **3.47** |

<sub>Both Linux and Windows release archives bundle `assets/models/flashsr.onnx`, `assets/models/gtcrn_simple.onnx`, and `assets/models/swiftf0.onnx` — zero extra downloads for Pure DSP, GTCRN Denoiser, FlashSR Polish, or SwiftF0. Linux bundles ONNX Runtime `v1.32.0` CPU (set `N3K0_ORT_LIB` to a CUDA/MIGraphX/ROCm `libonnxruntime.so` for Linux GPU Persona acceleration); Windows bundles ONNX Runtime DirectML `v1.24.4` + `DirectML 1.15.4` for out-of-the-box AMD / NVIDIA / Intel GPU acceleration.</sub>

---

## 🔌 Integrations, CLI & CLAP Plugin

### `n3k0vc-ctl` CLI (Wayland Hotkeys, Macros & Stream Deck)
Control a running instance from compositor keybinds (Hyprland, Sway, KDE, GNOME) or scripts over owner-only local IPC (`~/.local/bin/n3k0vc-ctl` on Linux, `n3k0vc-ctl.exe` on Windows):
```bash
n3k0vc-ctl status            # JSON status (state, mode, preset, pitch, latency, connected apps)
n3k0vc-ctl bypass toggle     # Toggle A/B bypass
n3k0vc-ctl mute toggle       # Click-free virtual mic mute
n3k0vc-ctl preset Strong     # Switch preset (Light / Medium / Strong / custom name)
n3k0vc-ctl mode toggle       # Switch Feminine ↔ Masculine
n3k0vc-ctl persona toggle    # Toggle Persona / Neural Mode
n3k0vc-ctl flashsr toggle    # Toggle Hybrid FlashSR Neural Polish
n3k0vc-ctl hud toggle        # Show / hide floating Mini-HUD
```

### Local HTTP API & OBS Browser Overlay
Enable **Local HTTP API & OBS Overlay** in **System** (`127.0.0.1:18730` by default, loopback-only with `Host` DNS-rebinding & `Origin`/`Sec-Fetch-Site` CSRF protection):
- **OBS Browser Source:** `http://127.0.0.1:18730/overlay` (transparent live status & pitch pill)
- **JSON Status:** `GET http://127.0.0.1:18730/status`
- **Remote Command:** `POST http://127.0.0.1:18730/cmd` with `{"cmd":"preset Medium"}`

### VRChat UDP OSC
Enable **VRChat OSC listener** in **System** (default UDP `127.0.0.1:9001`, supports recursive OSC `#bundle` packets):
- Supports `/n3k0/preset <name>`, `/n3k0/bypass <bool>`, `/n3k0/mute <bool>`, `/n3k0/monitor <bool>`, `/n3k0/persona <bool>`, `/n3k0/toggle`, `/n3k0/mode <fem|masc|toggle>`, and `/avatar/change <avatar_id>` (auto-switches mapped presets in `app_profiles`).

### Native CLAP 1.2 DAW Plugin (`N3K0VoiceChanger.clap`)
Prebuilt in both Linux (`install.sh` copies to `~/.clap/N3K0VoiceChanger.clap`) and Windows (`clap/N3K0VoiceChanger.clap`) releases, or build directly from source for Bitwig, REAPER, FL Studio, or OBS (via CLAP host):
```bash
# Direct one-liner (Linux):
mkdir -p ~/.clap && gcc -O3 -std=gnu11 -fPIC -shared -fvisibility=hidden -Wl,--exclude-libs,ALL -DN3K0_DSP_PURE_ONLY=1 -I. -isystem third_party src/n3k0_dsp_core.c src/n3k0_dsp.c plugins/clap/n3k0_clap.c -lm -lpthread -o ~/.clap/N3K0VoiceChanger.clap

# Or CMake (Linux / Windows MSYS2; macOS builds libn3k0dsp + CLAP plugin):
cmake -B build -DCMAKE_BUILD_TYPE=Release && cmake --build build
```

---

## ⌨️ Shortcuts

| Key | Action |
|---|---|
| `Space` | Start / stop |
| `B` | A/B bypass (hear raw voice) |
| `M` | Hear myself (monitor) |
| `U` | Click-free virtual mic mute |
| `G` | Switch Feminine ↔ Masculine |
| `P` | Toggle Persona / Neural Mode |
| `1` `2` `3` | Light / Medium / Strong preset |
| `Ctrl+1` – `Ctrl+6` | Switch workspace (Stage / Studio / Persona / Coach / Test Lab / System) |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo slider & preset edits |
| `Ctrl+Alt+B / M / U / P / 1-3 / G / Space` | Global in-game hotkeys (Windows, enable in *System*) |

*Tips: Double-click any slider to reset to preset default (or double-click any EQ node to reset to `0 dB`); drag the dashed target line directly on the pitch graph or the yellow gate threshold directly on the Mic meter!*

---

## ❓ FAQ & Troubleshooting

<details>
<summary><b>Why doesn't N3K0 Voice Changer show up in Discord / Audacity / OBS?</b></summary>
<br>
<ul>
  <li><b>Linux:</b> Make sure the app is running (<code>pw-loopback</code> creates <i>N3K0 Voice Changer Mic</i>). If your app uses ALSA instead of PipeWire/PulseAudio, select the <code>pulse</code> / <code>pipewire</code> input and pick <i>N3K0 Voice Changer Mic</i> in your desktop sound settings (or enable <i>Make it the system default mic while live</i> in <b>System</b>).</li>
  <li><b>Windows:</b> Install <a href="https://vb-audio.com/Cable/">VB-Cable</a> or <a href="https://github.com/VirtualDrivers/Virtual-Audio-Driver">Virtual-Audio-Driver</a>, restart the app, and pick <i>CABLE Output (VB-Audio Virtual Cable)</i> inside your target app.</li>
</ul>
</details>

<details>
<summary><b>Bark DSP vs. GTCRN Neural Denoiser — which should I use?</b></summary>
<br>
<ul>
  <li><b>Bark DSP (5 ms, default):</b> Ultra-lightweight (<code>&lt;0.3%</code> CPU), great for steady PC fans and light room hiss with almost zero extra latency.</li>
  <li><b>GTCRN Neural (27 ms, bundled):</b> Runs a 524 KB ONNX speech enhancement network at 16 kHz while preserving crisp 8–24 kHz HF air — ideal if you have a loud mechanical keyboard, mouse clicks, or echoing room.</li>
</ul>
</details>

<details>
<summary><b>Pure DSP vs. Persona / Neural Mode (RVC v2 ONNX) — which should I use?</b></summary>
<br>
<ul>
  <li><b>Pure DSP (default):</b> Keeps <i>your own</i> voice identity while shifting gender cues (~1.5% CPU, ≈85 ms latency, zero extra downloads). Add optional bundled <b>Neural Polish (FlashSR)</b> for extra 8–24 kHz studio air.</li>
  <li><b>Persona / Neural Mode (separate workspace):</b> Runs any <b>RVC v2 `.onnx`</b> voice model natively in C via ONNX Runtime (DirectML GPU on Windows, CUDA/MIGraphX/ROCm on Linux, or CPU fallback) with bundled SwiftF0, FAISS `.index` retrieval, and Voice A ↔ B morphing. It replaces your vocal timbre with a chosen voice identity (it will <b>not</b> sound like your own voice).</li>
</ul>
</details>

<details>
<summary><b>Where are my settings, Persona voices, and test recordings stored?</b></summary>
<br>
<ul>
  <li><b>Linux:</b> <code>~/.config/n3k0-voice-changer/config.json</code>, <code>~/.local/share/n3k0-voice-changer/models/rvc/</code>, and <code>~/Music/N3K0 Voice Changer/</code></li>
  <li><b>Windows:</b> <code>%APPDATA%\n3k0-voice-changer\config.json</code>, <code>%APPDATA%\n3k0-voice-changer\models\rvc\</code>, and <code>%USERPROFILE%\Music\N3K0 Voice Changer\</code></li>
</ul>
</details>

---

## 🧪 Development & tests

```bash
# Build native Rust + Slint binaries, standalone engine, and CLAP plugin
./build.sh

# Strict Rust lints + full pure-Rust parallel test suite (unit, DSP, adaptation, CLAP 1.2, ONNX, headless UI)
cargo clippy --locked --workspace --all-targets -- -D warnings
N3K0_REQUIRE_ORT=1 cargo test --locked --workspace

# Optional isolated live PipeWire GUI + IPC smoke test (Linux desktop session)
cargo test --test suite live_pipewire -- --ignored
```

Offline CLI mode (mono `float32` raw PCM @ 48 kHz):

```bash
./voicechanger_engine --offline in.f32 out.f32 --set voice_mode=0 --set formant=1.19 --set target_hz=185 --set pitch_mode=2 --set denoise_mode=1 --set denoise=0.85
# --set-at 3.0:pitch_mode=0   change parameters mid-file    --dump-f0 track.txt   export pitch track
```

### Project layout

```
Cargo.toml / build.rs      Cargo workspace root & build script (C11 engine + WebRTC AEC3 + Slint UI + Win32 metadata)
crates/                    Standalone lightweight workspace crates:
  n3k0-ipc/                  zero-dependency owner-only IPC (POSIX socket / Windows SDDL Named Pipe)
  n3k0vc-ctl/                ~0.6 MB remote CLI controller for Wayland hotkeys & Stream Deck
rust/src/                  Native Rust Studio frontend & backend:
  main.rs / lib.rs           binary entrypoint, crate root & unit/security/WCAG/FFI tests (`mod tests`)
  app/                       modular reactive Slint controller (`core`, `state`, `engine_worker`, `engine_coord`, `ui_sync`, `integration_hub`, `persona`, `test_lab`, `modals`, `demo`, `headless`, `callbacks/*`)
  engine_ffi.rs              safe Rust wrapper around in-process C11 N3k0EngineHost ABI & wait-free telemetry
  audio_sys/                 PipeWire/PulseAudio virtual mic & WebRTC AEC (`linux.rs`), WASAPI routing (`windows.rs`), pure-Rust symphonia decoding (`codecs.rs`) & audition (`player.rs`)
  vbcable/                   1-Click Windows VB-Cable downloader, SHA-256 verifier & ZIP-slip-hardened extractor (`mod.rs`, `zip.rs`)
  charts.rs                  HiDPI tiny-skia + ab_glyph + fontdb vector charts with glyph/layer caching & HSV picker
  theme.rs                   6 WCAG-verified color palettes (Midnight, Abyss, Daylight, OLED, High-Contrast, Custom)
  config.rs                  v3/v4 schema-compatible config, presets, share codes, .n3k0profile backup/restore
  integrations/              modular `lock`, `http_api`, `osc`, `tray` (ksni / native Win32), `hotkeys`, `updater`, `diagnostics`
ui/                        Declarative Slint 1.19 Studio UI:
  main.slint / theme.slint   Studio shell, top command bar, nav rail, persistent dock & live theme tokens
  state.slint                Typed Slint state globals (`ShellState`, `StageState`, `StudioState`, `PersonaState`, `CoachState`, `LabState`, `SystemState`, `ModalState`, `FocusBus`)
  components.slint           Card, StudioButton, StudioSlider, StudioCombo, StudioSpinBox, ToggleRow, Segmented controls, ParamRow
  stage.slint / studio.slint Live Stage & Voice Studio workspaces
  persona.slint / coach.slint Persona / Neural (RVC v2) & Voice Coach workspaces
  test_lab.slint / system.slint Test & Audition Lab & System settings workspaces
  dialogs.slint / hud.slint  Setup Wizard, 2-phase Calibration, Diagnostics, Share/Save/HSV Accent modals & Mini-HUD
voicechanger_engine.c      real-time C11 standalone CLI engine driver (`--offline`, `--list-devices`)
CMakeLists.txt             unified cross-platform CMake build (engine, libn3k0dsp, CLAP 1.2 plugin)
scripts/c_sources.env      canonical C11 translation unit manifest shared by build.rs, build.sh, build_win.sh, CMake & CI
src/                       modular Pure-DSP, neural, audio & FFI C11 modules:
  n3k0_dsp_core.c            core Pure-DSP engine (`n3k0_engine_process`, parameter routing, adaptation)
  n3k0_dsp.h / .c            reentrant per-instance C DSP library (powers CLAP plugin & host integrations)
  n3k0_neural.h / .c         neural runtime bridge (GTCRN denoiser, FlashSR polish, RVC v2 Persona)
  n3k0_session.h / .c        unified PipeWire/PulseAudio/WASAPI live audio processing session loop
  n3k0_engine_api.h / .c     in-process C11 FFI host bridge linked directly into the Rust binary
  n3k0_params.h              X-macro SSOT parameter table shared between C11 and Rust FFI
  n3k0_linux_audio.c         native libpipewire-0.3 + async libpulse Linux backend, device listing & RTKit boost
  n3k0_win_audio.c           WASAPI capture/playback/monitor backend & WebRTC AEC3 integration (Windows)
  rt_ring.h                  lock-free self-healing SPSC audio ring buffer (capture, playback, monitor)
  dsp_math.h                 SIMD-friendly split-radix radix-2/4 real/complex FFT
  denoise.h                  22-band Bark Gerkmann-Hendriks SPP + Ephraim-Malah MMSE-LSA denoiser
  gtcrn_denoise.h            bundled 524 KB GTCRN neural studio denoiser (48 kHz HF-preserving, async load)
  neural_polish.h            optional streaming FlashSR neural HF polish (lock-free pipelined worker + dry/wet delay align)
  psola.h                    HNM-PSOLA v2 (16-tap Blackman-sinc, GCI pitch marking, harmonic/noise split)
  source_filter.h            minimum-phase STFT source-filter (Fant warp, H1*–H2*, breath, fricatives)
  cepstral.h                 single-pass True-Envelope minimum-phase cepstral shifter (singing / auto-bypass)
  trackers.h                 Viterbi pitch histogram + Aberth-Ehrlich LPC F3/F4 VTL timbre tracker
  ort_shared.h               ref-counted ONNX Runtime C API loader (DirectML / CUDA / MIGraphX / ROCm / CPU)
  rvc_engine.h               native C RVC v2 ONNX engine (ContentVec, SwiftF0/FCPE, FAISS .index/.npy, dual-voice morph)
  aec_win.h / aec_win.cpp    Windows WebRTC AEC3 wrapper (allocation-free flat rings)
plugins/clap/n3k0_clap.c   native CLAP 1.2 audio plugin (N3K0VoiceChanger.clap)
third_party/               vendored miniaudio.h (v0.11.26) & minimal ONNX Runtime C API headers
assets/                    SVG + multi-size ICO icons and bundled ONNX models (flashsr, gtcrn_simple, swiftf0)
packaging/                 AUR PKGBUILD, Flatpak manifest, AppImage builder, WinGet & Scoop manifests
installer/n3k0vc.iss       Inno Setup script for Windows x64 installer
.github/workflows/         CI tests (pure Rust + C11, cached) & release builds (Linux tarball + Windows .zip/.exe with DirectML GPU)
tests/suite/               pure-Rust parallel test suite (offline DSP, adaptation, cross-platform CLAP 1.2 ABI, ONNX, headless UI & PipeWire smoke)
build.sh / build_win.sh    Linux / MSYS2 UCRT64 native build scripts
launch.sh / install.sh     Linux launcher & desktop menu / CLI / CLAP installer
install-linux.sh           one-command Linux prebuilt release installer/updater
```

---

## 📄 License, Security & Responsible Use

- **License:** **GPL-3.0-or-later** — see [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) for full third-party notices and the GPL-3.0 system/runtime linking clarification (`Slint`, `miniaudio`, `ONNX Runtime`, `DirectML`, `webrtc-audio-processing`, `FlashSR`, `GTCRN`, `SwiftF0`, `CLAP`).
- **Contributing & Security:** See [CONTRIBUTING.md](CONTRIBUTING.md) for dev setup & tests, and [SECURITY.md](SECURITY.md) for private vulnerability reporting.
- **Responsible Use:** N3K0 Voice Changer is designed for personal expression, voice training, accessibility, streaming, and gaming. When using optional third-party Persona (RVC v2) voice models, only use models with appropriate rights/consent and do not use them for impersonation, fraud, or deception.
