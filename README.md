<p align="center">
  <img src="docs/banner.svg" alt="N3K0 Voice Changer" width="100%">
</p>

<p align="center">
  <a href="https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest"><img alt="version" src="https://img.shields.io/badge/release-v3.1.0-7c3aed?style=for-the-badge"></a>
  <img alt="platform" src="https://img.shields.io/badge/Linux%20%7C%20Windows-PipeWire%20%7C%20WASAPI-06b6d4?style=for-the-badge">
  <img alt="engine" src="https://img.shields.io/badge/DSP%20%7C%20Neural%20%7C%20CLAP-HNM--PSOLA%20%2B%20GTCRN%20%2B%20FlashSR%20%2B%20RVC%20v2-ec4899?style=for-the-badge">
  <img alt="ui" src="https://img.shields.io/badge/Studio%20UI-Qt%206%20%C2%B7%206%20Themes-38bdf8?style=for-the-badge&logo=qt&logoColor=white">
  <img alt="license" src="https://img.shields.io/badge/license-GPL--3.0-22c55e?style=for-the-badge">
</p>

<p align="center">
  <b>The real-time voice feminization &amp; masculinization studio — engineered to sound unmistakably human.</b><br>
  Works in Discord, VRChat, OBS, DAWs, games, and browsers through a virtual microphone or native <b>CLAP 1.2 plugin</b> — ultra-clean <b>Pure DSP (HNM-PSOLA v2)</b> by default (~1.5% CPU, keeps your own voice identity), bundled <b>GTCRN Neural Denoiser</b> &amp; <b>FlashSR</b> air polish, plus a dedicated <b>Persona / Neural Mode (RVC v2 ONNX)</b> with bundled <b>SwiftF0</b>, native <b>FAISS `.index`</b>, and live <b>Dual-Voice Morphing</b>.
</p>

<p align="center">
  <a href="#-download--quick-start"><b>Download</b></a> ·
  <a href="#-whats-new-in-v31">What's New in v3.1</a> ·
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
  <sub><b>Left:</b> ♀ Feminine Live Stage (Midnight Studio) &nbsp;·&nbsp; <b>Right:</b> ♂ Masculine Live Stage — switch live with zero restart, draggable target pitch, live connected-app badges, and clickable Signal Chain.</sub>
</p>

---

## 🌟 What's New in v3.1

- **Streamlined Zero-Scroll Studio UX & Visual Polish:** Rebalanced **Live Stage** (zero vertical scroll at `1140×740`, 1-click Quick Pre-Denoiser pill, Adapt toggle integrated right inside *Your voice profile*, Persona-active bypass notice), balanced **Voice Studio** (`Tone & Character` + `Input Cleanup, Dynamics & Polish` with translucent non-overlapping EQ node pills), Quick Monitor output/volume popover in the top bar, steady monospace telemetry with fixed `#StatusPill`, upgraded **Mini-HUD** with Mute + live output level meter + saved position, theme-tinted crisp vector combo/spinbox arrows, and full WCAG AA/AAA hover & dark/light toast contrast across all 6 themes.
- **Click-Free Mode Transitions & Rock-Solid DSP/CLAP Engine:** Smooth 5.33 ms raised-cosine crossfades on Bark denoiser, FlashSR, and RVC→DSP exit with exact dry-buffer alignment (`dry_aligned`), hardened CLAP 1.2 restart/state persistence (`clap.state` save/load, `request_restart()`), monotonic `CLOCK_MONOTONIC` PipeWire/PA watchdogs, and race-free async audio/RVC/GTCRN lifecycles.
- **Seamless Cross-Feature Integrations:** Synchronous HTTP `/cmd` dispatch & accurate `n3k0vc-ctl` exit codes, recursive OSC `#bundle` parsing + `/n3k0/persona` / `/n3k0/monitor` / `/n3k0/toggle`, Cancel-restorable 2-phase Calibration, Take History delete + Quick Preset audition strip + drag-to-scrub waveforms in Test Lab, safe Coach auto-bypass restoration, and XDG `XDG_MUSIC_DIR` + redacted Diagnostics copy/save.

### Highlights from the v3.0 Engine & Architecture
- **6-Workspace Studio Architecture:** Slim left navigation rail (**Stage · Studio · Persona · Coach · Test Lab · System**), persistent top command bar (`Pure DSP | Hybrid | Persona`, `♀ | ♂`, `Monitor ▾`, `A/B Bypass`, click-free `Mute`, floating `HUD`, `Compact`), persistent bottom meter strip with draggable noise-gate marker + `Undo`/`Redo`, and a 1-click **Simple Mode**.
- **6 Built-In WCAG-Verified Themes:** *Midnight Studio*, *Deep Abyss*, *Studio Daylight* (crisp light theme), *Pure OLED*, *High Contrast AAA*, and *Custom Accent Picker*, plus *Reduced Motion*.
- **HNM-PSOLA v2 + SIMD Split-Radix FFT:** **−26% to −29% lower CPU** (`~1.5%` on desktop CPU), cleaner Harmonic + Noise separation on voiced/unvoiced mixtures, and tighter live latency (**≈85 ms** speech, **≈37 ms** singing).
- **Bundled GTCRN Neural Studio Denoiser (`524 KB` ONNX):** Pre-PSOLA 48 kHz HF-preserving neural speech enhancer (`27 ms` algorithmic latency, **zero extra downloads**) that obliterates mechanical keyboards, room reverb, and loud PC fans (**+0.346 UTMOS over Bark / +0.965 over raw**).
- **Persona / Neural v3 (RVC v2 ONNX):** Bundles **SwiftF0** neural pitch (`132 KB`, `2.4 ms` CPU), adds **native pure-C FAISS `.index`** (`IndexFlatL2` / `IndexFlatIP` / `IndexIVFFlat`) retrieval, **real-time Dual-Voice Morphing (Voice A ↔ Voice B)**, drag-and-drop import, auto-paired `.index`/`.npy`, and per-voice saved profiles.
- **Voice Studio, Voice Coach & Audition Lab:** Live 32-band Bark FFT + draggable 4-band **Parametric EQ Canvas**, real-time **2D `F1 × F2` Vowel Space**, **`H1*−H2*` Vocal Weight Meter**, **Voice Coach** natural training workspace with session history, and **Test Lab** with dual Original/Changed waveform scrubber & **Re-Audition Dry Take** loop.
- **Ecosystem Integrations & CLAP Plugin:** Floating always-on-top **Mini-HUD** (with click-through gaming lock), **Discord Share Codes** (`n3k0://preset/...`), `.n3k0profile` full backup/restore, **`n3k0vc-ctl` CLI** (Wayland hotkeys / Stream Deck), **Local HTTP REST API & OBS Transparent Browser Overlay (`/overlay`)**, **VRChat UDP OSC listener**, and a **native CLAP 1.2 DAW plugin** (`N3K0VoiceChanger.clap` + reentrant `libn3k0dsp`).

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
| 🎨 **6-Workspace Studio & 6 Themes** | Dedicated **Live Stage**, **Voice Studio**, **Persona / Neural**, **Voice Coach**, **Test & Audition Lab**, and **System** workspaces across 6 WCAG-verified themes (*Midnight Studio*, *Deep Abyss*, *Studio Daylight*, *Pure OLED*, *High Contrast AAA*, *Custom Accent*), plus **Simple Mode**, **Compact Mode**, and a floating click-through **Mini-HUD**. |
| 🎙️ **Pure-DSP HNM-PSOLA v2 Engine** | Pitch-synchronous **Harmonic+Noise bidirectional interpolated TD-PSOLA** with **16-tap Blackman-sinc** 4-tier anti-aliasing, auto-polarity GCI onset pitch marks, low-F0 masculine cushion (`70 Hz`), SIMD split-radix FFT (**~1.5% CPU**, −29% vs v2.0), minimum-phase source-filter EQ, and cycle-locked breath (**≈85 ms** speech / **≈37 ms** singing). |
| 🧹 **Dual Pre-PSOLA Denoiser (Bark + Bundled GTCRN)** | Choose between ultra-fast **22-band Bark DSP (`5 ms`, `<0.3%` CPU)** for fans/hum or the bundled **`524 KB` GTCRN Neural Studio Denoiser (`27 ms`, 48 kHz HF-preserving)** to eliminate mechanical keyboards, mouse clicks, and room noise before pitch tracking (**+0.346 UTMOS over Bark / +0.965 over raw**). |
| ✨ **Optional Neural Polish (FlashSR)** | Toggle **Hybrid** mode in the top command bar (bundled `487 KB` Apache-2.0 model + ONNX Runtime, zero extra downloads) on a pipelined worker thread with exact dry/wet delay compensation to restore crisp `8.2–24 kHz` studio air. |
| 🎭 **Optional Persona / Neural Workspace (RVC v2 ONNX)** | Native C + ONNX Runtime engine (**DirectML GPU on Windows** for AMD/NVIDIA/Intel, **CUDA / MIGraphX / ROCm on Linux**, CPU fallback) with bundled **SwiftF0** (`132 KB`, `2.4 ms`), native pure-C **FAISS `.index`** & `.npy` retrieval, **real-time Voice A ↔ B morphing**, drag-and-drop import, and per-voice profiles. *Clearly separated and labeled as replacing vocal timbre with a different voice identity.* |
| 📊 **Pro Real-Time Visualizers** | Interactive **Live Pitch Graph** (5s / 10s / 30s span + draggable target line), **32-Band Bark FFT + Draggable 4-Band Parametric EQ**, **2D `F1 × F2` Vowel Space**, **`H1*−H2*` Vocal Weight Meter**, **Resonance Zone Bar**, and **Clickable Signal Chain Strip**. |
| 🧠 **Speaker Adaptation & Voice Coach** | Automatically learns any speaker's pitch (Viterbi histogram) and vocal-tract size (LPC F3/F4 VTL), includes a guided **2-phase Calibration Dialog** with vowel lock rings, a **Voice Coach** training mode with session history, and deterministic **Fixed shift** mode when adaptation is off. |
| 🧪 **Test & Audition Lab** | Sample-aligned simultaneous **Original + Changed** capture with dual waveform display, live playhead, Take History Bank, **Re-Audition Dry Take** instant offline re-processing, and drag-and-drop offline audio file testing (`.wav`/`.mp3`/`.flac`/`.ogg`/`.m4a`). |
| 🔌 **Automation, Gaming & DAW Ecosystem** | **`n3k0vc-ctl` CLI**, **Local HTTP REST API** + transparent **OBS Browser Source Overlay (`/overlay`)**, **VRChat UDP OSC** (`/avatar/change` auto-presets & `/n3k0/*`), **Discord Share Codes (`n3k0://preset/...`)**, **`.n3k0profile`** backup/restore, **hotplug auto-reconnect**, **Undo/Redo**, **connected-apps badge**, and a **native CLAP 1.2 audio plugin**. |
| 🖥️ **Cross-Platform Desktop App** | Native **Linux (PipeWire + WebRTC AEC)** and **Windows 10/11 (WASAPI + allocation-free WebRTC AEC3 + VB-Cable / Virtual-Audio-Driver)** builds with non-blocking async lifecycle, status-badged tray icon, Windows global hotkeys, first-run Setup Wizard, and sanitized Diagnostics Report (Copy / Save). |

---

## 🚀 Download & Quick start

| Platform | Download | Setup |
|---|---|---|
| **Windows 10 / 11 (x64)** | [`n3k0-voice-changer-3.1.0-windows-x64-setup.exe`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Install [VB-Cable](https://vb-audio.com/Cable/) or [Virtual-Audio-Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver) once, run the installer (no admin rights needed). Bundles ONNX Runtime **DirectML GPU** + `GTCRN` + `FlashSR` + `SwiftF0` + `n3k0vc-ctl.exe`. |
| **Windows (portable)** | [`n3k0-voice-changer-3.1.0-windows-x64.zip`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Extract anywhere and run `N3K0VoiceChanger.exe`. |
| **Linux (latest tarball)** | [`n3k0-voice-changer-linux.tar.gz`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz) | Permanent URL — always points to the newest release (bundles `GTCRN`, `FlashSR`, `SwiftF0`, and ONNX Runtime `v1.32.0`). |

### Windows 10 / 11 (x64)

1. Install **[VB-Cable](https://vb-audio.com/Cable/)** (free, WHQL-signed) or **[Virtual-Audio-Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver)** (open-source), and reboot once if prompted.
   - *Tip:* If PC sound goes quiet afterward, switch your Windows default output device back to your headphones/speakers.
2. Run **`n3k0-voice-changer-3.1.0-windows-x64-setup.exe`** (no admin rights required).
   - Because the build is unsigned, **Windows SmartScreen** will show *"Windows protected your PC"* → click **More info → Run anyway**.
3. Open **N3K0 Voice Changer** (the first-run Setup Wizard walks you through mic check, noise recommendation, and optional calibration), and press the power button (or `Space`).
4. In Discord, VRChat, OBS, games, or your browser, select **`CABLE Output (VB-Audio Virtual Cable)`** (or **`Virtual Microphone`**) as your microphone.

*(Build from source on Windows using MSYS2 UCRT64 via `./build_win.sh` and PyInstaller via `n3k0vc.spec` — see [`.github/workflows/build.yml`](.github/workflows/build.yml).)*

### Linux (PipeWire)

**Download the latest release:**

```bash
curl -fLO https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz
mkdir -p ~/.local/share/n3k0-voice-changer
tar -xzf n3k0-voice-changer-linux.tar.gz --strip-components=1 -C ~/.local/share/n3k0-voice-changer
cd ~/.local/share/n3k0-voice-changer
./install.sh                 # optional: adds the app to your application menu
./launch.sh                  # builds the engine + Python env on first run, then starts
```

**Or use the installer helper:**

```bash
curl -fsSL https://raw.githubusercontent.com/N3K0CH1/n3k0-voice-changer/main/install-linux.sh | bash
```

**Or clone the repository:**

```bash
git clone https://github.com/N3K0CH1/n3k0-voice-changer.git
cd n3k0-voice-changer
./install.sh && ./launch.sh
```

**Linux requirements:** PipeWire (`pipewire`, `pw-loopback`, `pactl`, `pw-play`), `gcc`, and Python ≥ 3.10 (with `python3-venv` on Debian/Ubuntu, or `uv`). **Zero external DSP libraries required.** Packaging manifests and templates for Scoop, WinGet, AUR, AppImage, and Flatpak live under [`packaging/`](packaging/README.md).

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

All objective scores use **UTMOS** (naturalness predictor, 1–5) and **ECAPA-TDNN** gender classification (`JaesungHuh/voice-gender-classifier`) on **Mini LibriSpeech `dev-clean-2`** plus a 3-register internal reference speech set. *(Evaluation neural models are offline-only — runtime defaults to Pure DSP, with optional bundled GTCRN denoiser and FlashSR air polish.)*

### `v2.0.1` → `v3.0.0` Benchmark (HNM-PSOLA v2 + SIMD Split-Radix FFT + Bundled GTCRN Neural Denoiser)

| Benchmark Scenario | `v2.0.1` `UTMOS` | `v3.0.0` `UTMOS` | `Δ UTMOS` | Gender `P` | CPU Load | Latency |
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

| Configuration (`woman_1.onnx`, CPU Ryzen 7 9800X3D) | `P(female)` | `UTMOS` | `F0-r` (prosody) | Compute / Chunk |
|---|---:|---:|---:|---:|
| Uncalibrated initial prototype (`160 ms`) | 0.980 | 2.704 | 0.606 | ~95 ms / 160 ms |
| **Calibrated `v3.0` (`160 ms`, SwiftF0 / FCPE + polyphase + FAISS `.index`)** | **0.982** *(LibriSpeech 0.992)* | **2.843** *(low register: 3.11)* | **0.916** (`+0.310`!) | **73.3 ms / 160 ms** (CPU; ~8–15 ms GPU) |
| **Calibrated `v3.0` (`80 ms`, GPU recommended)** | **0.981** | **2.489** (`+0.215`) | **0.85+** | **73.7 ms / 80 ms** (CPU; ~8–15 ms GPU) |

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
Control a running instance from compositor keybinds (Hyprland, Sway, KDE, GNOME) or scripts over local IPC:
```bash
bin/n3k0vc-ctl status            # JSON status (state, mode, preset, pitch, latency, connected apps)
bin/n3k0vc-ctl bypass toggle     # Toggle A/B bypass
bin/n3k0vc-ctl mute toggle       # Click-free virtual mic mute
bin/n3k0vc-ctl preset Strong     # Switch preset (Light / Medium / Strong / custom name)
bin/n3k0vc-ctl mode toggle       # Switch Feminine ↔ Masculine
bin/n3k0vc-ctl persona toggle    # Toggle Persona / Neural Mode
bin/n3k0vc-ctl flashsr toggle    # Toggle Hybrid FlashSR Neural Polish
bin/n3k0vc-ctl hud toggle        # Show / hide floating Mini-HUD
```

### Local HTTP API & OBS Browser Overlay
Enable **Local HTTP API & OBS Overlay** in **System** (`127.0.0.1:18730` by default, loopback-only with cross-origin CSRF protection):
- **OBS Browser Source:** `http://127.0.0.1:18730/overlay` (transparent live status & pitch pill)
- **JSON Status:** `GET http://127.0.0.1:18730/status`
- **Remote Command:** `POST http://127.0.0.1:18730/cmd` with `{"cmd":"preset Medium"}`

### VRChat UDP OSC
Enable **VRChat OSC listener** in **System** (default UDP `127.0.0.1:9001`, supports OSC `#bundle` packets):
- Supports `/n3k0/preset <name>`, `/n3k0/bypass <bool>`, `/n3k0/mute <bool>`, `/n3k0/monitor <bool>`, `/n3k0/persona <bool>`, `/n3k0/toggle`, `/n3k0/mode <fem|masc|toggle>`, and `/avatar/change <avatar_id>` (auto-switches mapped presets in `app_profiles`).

### Native CLAP 1.2 DAW Plugin (`N3K0VoiceChanger.clap`)
Build the standalone reentrant DSP library and CLAP 1.2 plugin for Bitwig, REAPER, FL Studio, or OBS (via CLAP host):
```bash
# Direct one-liner (Linux):
mkdir -p ~/.clap && gcc -O3 -fPIC -shared -isystem third_party src/n3k0_dsp.c plugins/clap/n3k0_clap.c -ldl -lm -lpthread -o ~/.clap/N3K0VoiceChanger.clap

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
| `1` `2` `3` | Light / Medium / Strong preset |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo slider & preset edits |
| `Ctrl+Q` | Quit |
| `Ctrl+Alt+B / M / U / P / 1-3 / G / Space` | Global in-game hotkeys (Windows, enable in *System*) |

*Tips: Click any slider's numeric readout to type an exact value; hold `Shift` while dragging for ~6.7× fine precision; double-click any slider to reset to preset default (or double-click any EQ node to reset to `0 dB`); drag the dashed target line directly on the pitch graph or the yellow gate threshold directly on the Mic meter!*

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
uv pip install --python .venv/bin/python -r requirements-dev.txt  # or: .venv/bin/pip install -r requirements-dev.txt
.venv/bin/python tests/offline_test.py          # alignment, pitch accuracy, gate, limiter, dropouts
.venv/bin/python tests/adaptation_test.py       # speaker adaptation (feminine & masculine voices)
QT_QPA_PLATFORM=offscreen .venv/bin/python tests/unit_test.py --fast  # fast pure-logic, DSP, C/CLAP & RVC harness (<3 s)
QT_QPA_PLATFORM=offscreen .venv/bin/python tests/unit_test.py         # full hermetic suite (fast + offscreen Qt UI tests)
.venv/bin/python tests/gui_smoke_test.py        # isolated live PipeWire GUI, mode switch & engine test
```

Offline CLI mode (mono `float32` raw PCM @ 48 kHz):

```bash
./voicechanger_engine --offline in.f32 out.f32 --set voice_mode=0 --set formant=1.19 --set target_hz=185 --set pitch_mode=2 --set denoise_mode=1 --set denoise=0.85
# --set-at 3.0:pitch_mode=0   change parameters mid-file    --dump-f0 track.txt   export pitch track
```

### Project layout

```
voicechanger_engine.c      real-time engine driver (CLI, PipeWire/WASAPI I/O, lock-free WAV recorder, pipeline)
CMakeLists.txt             unified cross-platform CMake build (engine, libn3k0dsp, CLAP 1.2 plugin)
src/                       modular Pure-DSP, neural & library C headers:
  rt_ring.h                  lock-free self-healing SPSC audio ring buffer (capture, playback, monitor)
  linux_audio.h              native libpipewire-0.3 + async libpulse Linux backend & RTKit boost
  dsp_math.h                 SIMD-friendly split-radix radix-2/4 real/complex FFT
  denoise.h                  22-band Bark Gerkmann-Hendriks SPP + Ephraim-Malah MMSE-LSA denoiser
  gtcrn_denoise.h            bundled 524 KB GTCRN neural studio denoiser (48 kHz HF-preserving, async load)
  psola.h                    HNM-PSOLA v2 (16-tap Blackman-sinc, GCI pitch marking, harmonic/noise split)
  source_filter.h            minimum-phase STFT source-filter (Fant warp, H1*–H2*, breath, fricatives)
  cepstral.h                 single-pass True-Envelope minimum-phase cepstral shifter (singing / auto-bypass)
  trackers.h                 Viterbi pitch histogram + Aberth-Ehrlich LPC F3/F4 VTL timbre tracker
  ort_shared.h               ref-counted ONNX Runtime C API loader (DirectML / CUDA / MIGraphX / ROCm / CPU)
  rvc_engine.h               native C RVC v2 ONNX engine (ContentVec, SwiftF0/FCPE, FAISS .index/.npy, dual-voice morph)
  n3k0_dsp.h / n3k0_dsp.c    reentrant per-instance C DSP library (powers DAW plugins & host integrations)
plugins/clap/n3k0_clap.c   native CLAP 1.2 audio plugin (N3K0VoiceChanger.clap)
neural_polish.h            optional streaming FlashSR neural HF polish (pipelined worker + dry/wet delay align)
aec_win.h / aec_win.cpp    Windows WebRTC AEC3 wrapper (allocation-free flat rings)
third_party/               vendored miniaudio.h (v0.11.26) & minimal ONNX Runtime C API headers
app.py                     GUI entry point (single-instance QLockFile, --ctl IPC, CLI flags)
bin/n3k0vc-ctl             command-line remote controller for Wayland hotkeys & Stream Deck
n3k0vc/                    Qt 6 Studio UI package:
  design_tokens.py           6 WCAG-verified color palettes, typography & contrast checker
  theme.py / icons.py        dynamic QSS engine, rgba() parser & crisp vector SVG icon renderer
  charts.py                  PitchGraph, ParametricEQCanvas (32-band FFT), VowelSpace, VocalWeight, SignalChain, WaveformPlayer
  widgets.py                 Backdrop, Card, PowerButton, PresetCard, LevelMeter, ParamRow, MiniHUDWindow, ToastStack
  dialogs.py                 First-run Setup Wizard, 2-phase Calibration Dialog, Diagnostics Exporter
  integrations.py            LocalIPCServer, CSRF-hardened LocalAPIServer + OBS Overlay, VRChatOSCListener
  rvc_tab.py                 Persona / Neural workspace (SwiftF0, FAISS .index, Dual-Voice Morph, per-voice profiles)
  workspaces/                CoachWorkspace, TestLabWorkspace, SystemWorkspace
  main_window.py             6-workspace studio shell, undo/redo, share codes, hotplug reconnect & async lifecycle
  audio.py / config.py       PipeWire/WASAPI routing, config migration/sanitization, share codes & .n3k0profile I/O
assets/                    SVG + multi-size ICO icons and bundled ONNX models (flashsr, gtcrn_simple, swiftf0)
packaging/                 AUR PKGBUILD, Flatpak manifest, AppImage builder, WinGet & Scoop manifests
installer/n3k0vc.iss       Inno Setup script for Windows x64 installer
n3k0vc.spec                PyInstaller spec for Windows x64 bundle
.github/workflows/         CI tests & release builds (Linux tarball + Windows .zip/.exe with DirectML GPU)
tests/                     offline DSP, adaptation, hermetic unit/CLAP/UI, and live PipeWire GUI smoke tests
build.sh / build_win.sh    Linux / MSYS2 UCRT64 engine build scripts
launch.sh / install.sh     Linux launcher & desktop menu entry installer
install-linux.sh           one-command Linux release installer/updater
```

---

## 📄 License, Security & Responsible Use

- **License:** **GPL-3.0-or-later** — see [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) for full third-party notices and the GPL-3.0 system/runtime linking clarification (`PySide6`, `miniaudio`, `ONNX Runtime`, `DirectML`, `webrtc-audio-processing`, `FlashSR`, `GTCRN`, `SwiftF0`, `CLAP`).
- **Contributing & Security:** See [CONTRIBUTING.md](CONTRIBUTING.md) for dev setup & tests, and [SECURITY.md](SECURITY.md) for private vulnerability reporting.
- **Responsible Use:** N3K0 Voice Changer is designed for personal expression, voice training, accessibility, streaming, and gaming. When using optional third-party Persona (RVC v2) voice models, only use models with appropriate rights/consent and do not use them for impersonation, fraud, or deception.
