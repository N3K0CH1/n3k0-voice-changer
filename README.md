<p align="center">
  <img src="docs/banner.svg" alt="N3K0 Voice Changer" width="100%">
</p>

<p align="center">
  <a href="https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest"><img alt="version" src="https://img.shields.io/badge/release-v1.9.6-8b5cf6?style=for-the-badge"></a>
  <img alt="platform" src="https://img.shields.io/badge/Linux%20%7C%20Windows-PipeWire%20%7C%20WASAPI-06b6d4?style=for-the-badge">
  <img alt="engine" src="https://img.shields.io/badge/Pure%20DSP%20%7C%20Hybrid-PSOLA%20%2B%20FlashSR-ec4899?style=for-the-badge">
  <img alt="ui" src="https://img.shields.io/badge/UI-Qt%206-38bdf8?style=for-the-badge&logo=qt&logoColor=white">
  <img alt="license" src="https://img.shields.io/badge/license-GPL--3.0-22c55e?style=for-the-badge">
</p>

<p align="center">
  <b>Turn your microphone into a natural-sounding female or male voice, live.</b><br>
  Works in Discord, OBS, games and browsers through a virtual microphone — pure DSP by default (~1.6% CPU), with optional bundled <b>FlashSR</b> neural air polish.
</p>

<p align="center">
  <a href="#-download--quick-start"><b>Download</b></a> ·
  <a href="#-features">Features</a> ·
  <a href="#-how-it-works">How it works</a> ·
  <a href="#-benchmarks--presets">Benchmarks</a> ·
  <a href="#-shortcuts">Shortcuts</a> ·
  <a href="#-faq--troubleshooting">FAQ</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="Feminine mode (violet/pink theme)" width="49%">
  <img src="docs/screenshot-masculine.png" alt="Masculine mode (steel blue/cyan theme)" width="49%">
</p>
<p align="center">
  <sub><b>Left:</b> ♀ Feminine mode (violet / pink theme) &nbsp;·&nbsp; <b>Right:</b> ♂ Masculine mode (steel blue / cyan theme) — switch live with zero restart.</sub>
</p>

---

## ✨ Features

| | |
|---|---|
| ♀♂ **Dual modes & dynamic themes** | Switch live between **Feminine** (violet/pink theme) and **Masculine** (steel blue/cyan theme) from the top bar. Each mode remembers its own preset, sliders, and toggles. |
| 🎚️ **Three strength presets** | **Light**, **Medium**, and **Strong** (`1` `2` `3`), calibrated on real multi-speaker speech (Mini LibriSpeech). |
| 🎙️ **Natural-sounding PSOLA engine** | Pitch-synchronous **interpolated TD-PSOLA** with 4-tier `1/F` band-limited 8-tap Blackman-sinc resampling, minimum-phase source-filter EQ, soft COLA compensation, and cycle-locked breath — low latency (**≈103 ms** end-to-end). |
| ✨ **Optional Neural Polish (FlashSR)** | Toggle on **Hybrid DSP + FlashSR** (bundled `487 KB` Apache-2.0 model + ONNX Runtime `v1.32.0`, zero extra downloads) on a **pipelined background worker thread** to restore crisp `8.2–24 kHz` studio air (+40 ms live, <0.05 ms audio-thread spikes). |
| 🧠 **Adapts to every speaker** | Learns your average **pitch** (shared Viterbi histogram) and **vocal-tract size** (Aberth-Ehrlich LPC F3/F4 VTL) while you speak, then scales the shift automatically. Deep voices get more, already-matching voices pass through untouched (**0 st / ~1.00×**). |
| 🔒 **Deterministic Fixed mode** | Turning off *Adapt to my voice* and using *Fixed shift* freezes learned pitch, timbre, vocal weight, and automatic speaker resets so the sound stays strictly constant. |
| 🌬️ **Full vocal character cues** | Non-uniform (Peterson & Barney) formant warping, directional `H1–H2` vocal weight (lighter for feminine, heavier for masculine), pulse-synchronous breathiness, directional `/s/`–`/sh/` shifting, and pitch-contour shaping. |
| 🎵 **Singing mode** | *Off · singing* preserves your pitch/key and shifts only timbre using a phase-exact **True-Envelope Minimum-Phase Cepstral** engine (**≈53 ms** end-to-end / **≈32 ms** low-latency, zero RubberBand). |
| 🔇 **Noise gate & echo cancellation** | Adaptive look-ahead noise gate (10 ms look-ahead keeps word starts intact), soft compressor, optional auto-leveller, and **WebRTC echo cancellation** (PipeWire on Linux, built-in WebRTC AEC3 on Windows) to ignore games, videos, and calls. |
| 📈 **Live monitoring & feedback** | Real-time pitch graph (input vs. output against typical male/female bands), headphone monitor, A/B bypass, and built-in 8-second test recorder. |
| 🖥️ **Cross-platform desktop app** | Native **Linux (PipeWire)** and **Windows 10/11 (WASAPI + VB-Cable)** builds with tray icon, keyboard shortcuts, and per-user settings. |

---

## 🚀 Download & Quick start

| Platform | Download | Setup |
|---|---|---|
| **Windows 10 / 11 (x64)** | [`n3k0-voice-changer-1.9.6-windows-x64-setup.exe`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Install [VB-Cable](https://vb-audio.com/Cable/) once, run the installer (no admin rights needed). |
| **Windows (portable)** | [`n3k0-voice-changer-1.9.6-windows-x64.zip`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Extract anywhere and run `N3K0VoiceChanger.exe`. |
| **Linux (latest tarball)** | [`n3k0-voice-changer-linux.tar.gz`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz) | Permanent URL — always points to the newest release. |

### Windows 10 / 11 (x64)

1. Install **[VB-Cable](https://vb-audio.com/Cable/)** (free, WHQL-signed virtual audio driver) and reboot once if prompted.
   - *Tip:* If PC sound goes quiet afterward, switch your Windows default output device back to your headphones/speakers.
2. Run **`n3k0-voice-changer-1.9.6-windows-x64-setup.exe`** (no admin rights required).
   - Because the build is unsigned, **Windows SmartScreen** will show *"Windows protected your PC"* → click **More info → Run anyway**.
3. Open **N3K0 Voice Changer**, choose your microphone in **Devices**, and press the power button (or `Space`).
4. In Discord, OBS, games, or your browser, select **`CABLE Output (VB-Audio Virtual Cable)`** as your microphone.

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

> **Private repository note:** While this repo is set to **Private**, unauthenticated `curl` returns `404`. Use GitHub CLI instead (or switch the repo to Public for direct `curl` downloads):
> ```bash
> gh release download --repo N3K0CH1/n3k0-voice-changer --pattern n3k0-voice-changer-linux.tar.gz
> ```

**Linux requirements:** PipeWire (`pipewire`, `pw-loopback`, `pactl`, `pw-record`, `pw-play`), `gcc`, and Python ≥ 3.10 (with `python3-venv` on Debian/Ubuntu, or `uv`). **Zero external DSP libraries required.**

---

## 🎛️ How it works

```mermaid
flowchart LR
    MIC["🎤 Mic"] --> AEC["WebRTC AEC<br/>(optional)"]
    AEC --> HPF["80 Hz 4th-order HPF"]
    HPF --> PT["Pitch tracker<br/>(Viterbi histogram)"]
    HPF --> TT["Timbre tracker<br/>(LPC F3/F4 VTL)"]
    HPF --> NF["Noise-floor<br/>tracker"]
    HPF --> PS["PSOLA speech engine<br/>NCCF + Viterbi pitch<br/>pitch-synchronous grains"]
    HPF --> CEP["True-Env Cepstral<br/>(singing mode, 0 st)"]
    PT -- "auto pitch +<br/>contour shaping" --> PS
    TT -- "auto timbre<br/>(♀ 1239 / ♂ 1413 Hz)" --> PS & CEP
    PS --> SF["Source-Filter STFT<br/>Fant warp · H1–H2 weight<br/>breath · fricatives"]
    SF --> EQ["Tone EQ +<br/>anti-honk / anti-boom"] --> CMP["Soft comp &<br/>leveller"] --> G["Look-ahead<br/>gate"] --> LIM["−0.5 dBFS<br/>limiter"] --> VM["🔊 Virtual mic"]
    CEP --> EQ
    NF -- "threshold" --> G
```

**Why TD-PSOLA instead of a phase vocoder?**
Phase vocoders smear phase relationships inside each glottal pulse, which creates the familiar metallic/robotic "processed" sound on speech. The speech engine:
1. tracks pitch every 5 ms using normalized cross-correlation candidates + fixed-lag Viterbi decoding (Boersma's costs, 25 ms decision lag);
2. cuts the signal into two-period grains centered on each glottal pulse, phase-aligned by cross-correlation;
3. re-spaces grains at the target pitch period while reading each grain **F×** faster (feminine) or slower (masculine) — the causal real-time equivalent of Praat's *resample + PSOLA*.

---

## 📊 Benchmarks & presets

All objective scores use **UTMOS** (naturalness predictor, 1–5) and **ECAPA-TDNN** gender classification (`JaesungHuh/voice-gender-classifier`) on **Mini LibriSpeech `dev-clean-2`** (12 male + 14 female speakers) plus the reference speech set. *(Neural models are used for offline benchmarking only — the runtime defaults to pure DSP, with optional bundled FlashSR `8.2–24 kHz` air polish.)*

### Feminine mode (`v1.1` → `v1.2+` PSOLA upgrade)

| Medium preset | UTMOS (male voices) | UTMOS (developer) | P(female) (male voices) | End-to-end latency |
|---|---|---|---|---|
| v1.1 (RubberBand) | 2.04 | 2.65 | 0.90 | ≈145 ms |
| **v1.2–v1.7 (PSOLA)** | **3.46** | **3.20** | **0.84** | **≈119 ms** *(≈103 ms in v1.8+)* |
| Original input | 4.20 | 3.52 | 0.01 | — |

| Preset | Timbre (avg. male) | Target pitch | Max shift | Melody | Warp | Light weight | Breath | S-shift |
|---|---|---|---|---|---|---|---|---|
| **Light** | `1.13×` | `165 Hz` | `+6 st` | `1.15×` | `50%` | `25%` | `25%` | `1.00×` |
| **Medium** | `1.19×` | `185 Hz` | `+8 st` | `1.25×` | `50%` | `30%` | `30%` | `1.00×` |
| **Strong** | `1.25×` | `205 Hz` | `+10 st` | `1.30×` | `50%` | `35%` | `40%` | `1.03×` |

### Masculine mode (14 female Mini LibriSpeech speakers)

| Preset | Timbre (avg. female) | Target pitch | Max shift | Pitch variation | Heavier weight | S-shift | P(male) | UTMOS |
|---|---|---|---|---|---|---|---|---|
| **Light** | `0.88×` | `130 Hz` | `−7 st` | `0.88×` | `25%` | `0.95×` | **0.41** | **3.47** |
| **Medium** | `0.81×` | `110 Hz` | `−9 st` | `0.78×` | `35%` | `0.91×` | **0.94** | **3.37** |
| **Strong** | `0.79×` | `96 Hz` | `−11 st` | `0.70×` | `45%` | `0.88×` | **0.97** | **3.35** |
| *Original female input* | — | — | — | — | — | — | *0.016* | *4.20* |

**Latency** (DSP + audio I/O, `256`-sample blocks): speech **≈103 ms** (**≈88 ms** in low-latency mode); singing **≈53 ms** (**≈32 ms** in low-latency mode). Echo cancellation adds **≈10 ms**; optional **Neural Polish (FlashSR)** adds **≈40 ms** live (**≈24 ms** offline).

### `v1.8.1` → `v1.9.0` singing-mode upgrade (True-Envelope MinPhase Cepstral vs. RubberBand R3)

| Benchmark (`0 st` / singing mode) | `v1.8.1` (RB-R3) `P / UTMOS` | `v1.9.0` (Cepstral) `P / UTMOS` | Latency / CPU |
|---|---:|---:|---:|
| **M→F Light (8M)** | 0.042 / 3.733 | **0.126 / 3.892** (`+0.159 MOS`) | **53 ms** (−76 ms) · 4.1% |
| **M→F Medium (8M)** | 0.174 / 3.394 | **0.239 / 3.717** (`+0.323 MOS`) | **53 ms** (−76 ms) · 4.1% |
| **M→F Strong (8M)** | 0.252 / 3.123 | **0.379 / 3.520** (`+0.397 MOS`) | **53 ms** (−76 ms) · 4.1% |
| **M→F Medium `ll=1` (8M)** | 0.148 / 3.362 | **0.241 / 3.709** (`+0.347 MOS`) | **32 ms** (−65 ms) · 2.3% |
| **F→M Medium (8F)** | 0.231 / 2.872 | **0.275 / 3.097** (`+0.225 MOS`) | **53 ms** (−76 ms) · 3.8% |
| **F→M Strong (8F)** | 0.285 / 2.755 | **0.376 / 2.927** (`+0.172 MOS`) | **53 ms** (−76 ms) · 3.8% |
| **Reference speech Med (3)** | 0.948 / 2.682 | **0.972 / 3.143** (`+0.461 MOS`) | **53 ms** (−76 ms) · 3.9% |
| **Reference singing Med (60 s)** | 0.974 / 1.219 | **0.987 / 1.223** | **53 ms** (−76 ms) · 4.3% |
| **Reference singing Med + FlashSR** | 0.973 / 1.220 | **0.987 / 1.222** | **78 ms offline / ≈94 ms live** (−76 ms) |

### `v1.7.1` → `v1.8.0` benchmark (Mini LibriSpeech `dev-clean-2`, 8M + 8F + 3 reference recordings)

| Preset / Mode | `v1.7.1` `P / UTMOS` | `v1.8.0` `P / UTMOS` | End-to-end latency |
|---|---:|---:|---:|
| **Fem Light (M)** | 0.442 / 3.394 | **0.461 / 3.430** (`+0.036`) | **103 ms** (−16 ms) |
| **Fem Medium (M)** | 0.771 / 3.264 | **0.766 / 3.276** (`+0.012`) | **103 ms** (−16 ms) |
| **Fem Strong (M)** | 0.954 / 3.106 | **0.952 / 3.217** (`+0.111`) | **103 ms** (−16 ms) |
| **Masc Medium (F)** | 0.952 / 3.322 | 0.940 / 3.316 | **103 ms** (−16 ms) |
| **Masc Strong (F)** | 0.973 / 3.268 | **0.975 / 3.267** | **103 ms** (−16 ms) |

### Hybrid DSP + Neural Polish (optional toggle, bundled FlashSR 487 KB)

| Mode | DSP `UTMOS` | Hybrid `UTMOS` (`Δ` vs DSP) | 12–18 kHz gain | 18–23 kHz gain | Latency (live) |
|---|---:|---:|---:|---:|---:|
| **Masculine Medium (F)** | 3.548 | **3.562 (+0.014)** | **+33.1 dB** | **+42.0 dB** | **≈144 ms** (−24 ms) |
| **Masculine Medium (reference speech)** | 2.629 | **2.643 (+0.014)** | **+26.9 dB** | **+27.7 dB** | **≈144 ms** (−24 ms) |
| **Feminine Medium (M)** | 3.024 | 2.994 (−0.030) | **+31.8 dB** | **+30.8 dB** | **≈144 ms** (−24 ms) |
| **Feminine Medium (reference speech)** | 3.286 | 3.250 (−0.036) | +3.0 dB | **+16.6 dB** | **≈144 ms** (−24 ms) |

<sub>Both Linux and Windows release archives bundle `assets/models/flashsr.onnx` and ONNX Runtime `v1.32.0` — no extra download required. Note that `UTMOS` downsamples to 16 kHz, so it does not measure restored 8–24 kHz studio air.</sub>

---

## ⌨️ Shortcuts

| Key | Action |
|---|---|
| `Space` | Start / stop |
| `B` | A/B bypass (hear raw voice) |
| `1` `2` `3` | Light / Medium / Strong |
| `M` | Hear myself (monitor) |
| `Ctrl+Q` | Quit |

*Tip: Double-click any slider to reset it to the current preset value.*

---

## 🖼️ More screenshots

<p align="center">
  <img src="docs/screenshot-character.png" width="92%" alt="Character settings"><br>
  <img src="docs/screenshot-tone.png" width="46%" alt="Tone settings">
  <img src="docs/screenshot-dynamics.png" width="46%" alt="Dynamics settings">
</p>

---

## ❓ FAQ & Troubleshooting

<details>
<summary><b>The app shows "N3K0 Voice Changer is already running" when it isn't (Linux).</b></summary>
<br>
Upgrading from v1.3.x can leave an empty 0-byte <code>~/.config/n3k0-voice-changer/instance.lock</code> file. Versions 1.4.2+ clean this up automatically; on older builds simply delete that file and relaunch.
</details>

<details>
<summary><b>Why doesn't N3K0 Voice Changer show up in Discord / Audacity / OBS?</b></summary>
<br>
<ul>
  <li><b>Linux:</b> Make sure the app is running (<code>pw-loopback</code> creates <i>N3K0 Voice Changer Mic</i>). If your app uses ALSA instead of PipeWire/PulseAudio, select the <code>pulse</code> / <code>pipewire</code> input and pick <i>N3K0 Voice Changer Mic</i> in your desktop sound settings (or enable <i>Make it the system default mic while live</i>).</li>
  <li><b>Windows:</b> Install <a href="https://vb-audio.com/Cable/">VB-Cable</a>, restart the app, and pick <i>CABLE Output (VB-Audio Virtual Cable)</i> inside your target app.</li>
</ul>
</details>

<details>
<summary><b>My voice changes slightly over time even with Fixed shift.</b></summary>
<br>
Fixed in <b>v1.4.2+</b>: turning off <i>Adapt to my voice</i> and using <i>Fixed shift</i> now freezes learned pitch, timbre, vocal weight (<code>H1–H2</code>), melody shaping, and automatic speaker-change resets. Note that if <i>Echo cancellation</i> is enabled, WebRTC's adaptive filter can still subtly affect tone while PC audio plays.
</details>

<details>
<summary><b>Why not full neural / RVC AI voice conversion?</b></summary>
<br>
Pure DSP stays at ~1.6% CPU and ~103 ms latency on any machine without downloading gigabytes of models. For extra high-frequency realism, toggle on the bundled <b>Neural Polish (FlashSR)</b> option (487 KB ONNX model + ONNX Runtime v1.32.0, included in both Linux and Windows releases) — it runs on a pipelined worker thread, keeps &lt;8.2–9.2 kHz 100% pure DSP, and re-synthesizes crisp air up to 24 kHz on CPU.
</details>

<details>
<summary><b>Where are my settings and test recordings stored?</b></summary>
<br>
<ul>
  <li><b>Linux:</b> <code>~/.config/n3k0-voice-changer/config.json</code> and <code>~/Music/N3K0 Voice Changer/</code></li>
  <li><b>Windows:</b> <code>%APPDATA%\n3k0-voice-changer\config.json</code> and <code>%USERPROFILE%\Music\N3K0 Voice Changer\</code></li>
</ul>
</details>

---

## 🧪 Development & tests

```bash
.venv/bin/pip install -r requirements-dev.txt   # numpy, scipy
.venv/bin/python tests/offline_test.py          # alignment, pitch accuracy, gate, limiter, dropouts
.venv/bin/python tests/adaptation_test.py       # speaker adaptation (feminine & masculine voices)
.venv/bin/python tests/gui_smoke_test.py        # live end-to-end GUI, mode switch & engine test
```

Offline CLI mode (mono `float32` raw PCM @ 48 kHz):

```bash
./voicechanger_engine --offline in.f32 out.f32 --set voice_mode=0 --set formant=1.19 --set target_hz=185 --set pitch_mode=2
# --set-at 3.0:pitch_mode=0   change parameters mid-file    --dump-f0 track.txt   export pitch track
```

### Project layout

```
voicechanger_engine.c      real-time DSP engine (PSOLA, True-Envelope Cepstral, STFT source-filter, PulseAudio / WASAPI)
neural_polish.h            optional streaming FlashSR neural HF polish (dynamic ONNX Runtime C API loader)
aec_win.h / aec_win.cpp    Windows WebRTC AEC3 wrapper (webrtc-audio-processing-1)
third_party/               vendored miniaudio.h (v0.11.26) & minimal ONNX Runtime v1.32.0 C API headers
app.py                     GUI entry point (single-instance QLockFile, theme boot, CLI flags)
n3k0vc/                    Qt 6 UI package (dual theme, custom widgets, audio/engine helpers, config)
assets/                    SVG + multi-size ICO icons, UI assets, and bundled models/flashsr.onnx
installer/n3k0vc.iss       Inno Setup script for Windows x64 installer
n3k0vc.spec                PyInstaller spec for Windows x64 bundle
requirements*.txt          runtime and dev Python dependencies
.github/workflows/         CI builds for Windows (.exe + .zip) and stable Linux tarball
calibration/               offline acoustic analysis & LibriSpeech benchmark harness
tests/                     offline DSP, adaptation, and live GUI smoke tests
build.sh / build_win.sh    Linux / MSYS2 UCRT64 engine build scripts
launch.sh / install.sh     Linux launcher & desktop menu entry installer
install-linux.sh           one-command Linux release installer/updater
```

---

## 📄 License

Licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE) for details.
PySide6 is LGPL · miniaudio is Public Domain / MIT-0 · FlashSR is Apache-2.0.
