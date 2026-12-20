<p align="center">
  <img src="docs/banner.svg" alt="N3K0 Voice Changer" width="100%">
</p>

<p align="center">
  <a href="https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest"><img alt="version" src="https://img.shields.io/badge/release-v2.0.1-8b5cf6?style=for-the-badge"></a>
  <img alt="platform" src="https://img.shields.io/badge/Linux%20%7C%20Windows-PipeWire%20%7C%20WASAPI-06b6d4?style=for-the-badge">
  <img alt="engine" src="https://img.shields.io/badge/Pure%20DSP%20%7C%20GPU%20Persona-PSOLA%20%2B%20FlashSR%20%2B%20RVC%20v2-ec4899?style=for-the-badge">
  <img alt="ui" src="https://img.shields.io/badge/UI-Qt%206-38bdf8?style=for-the-badge&logo=qt&logoColor=white">
  <img alt="license" src="https://img.shields.io/badge/license-GPL--3.0-22c55e?style=for-the-badge">
</p>

<p align="center">
  <b>Turn your microphone into a natural-sounding female or male voice, live.</b><br>
  Works in Discord, OBS, games and browsers through a virtual microphone — ultra-clean <b>Pure DSP</b> by default (~1.9% CPU, keeps your own voice identity), bundled <b>FlashSR</b> air polish, plus an optional <b>Persona / Neural Mode (RVC v2 ONNX)</b> tab with GPU acceleration.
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
| ♀♂ **Dual modes & dynamic themes** | Switch live between **Feminine** (violet/pink theme) and **Masculine** (steel blue/cyan theme) from the top bar. Each mode remembers its own preset, sliders, toggles, and saved custom presets. |
| 🎚️ **Presets, custom saves & JSON share** | **Light**, **Medium**, and **Strong** (`1` `2` `3`), plus **named custom presets** per mode and 1-click JSON export/import. |
| 🎙️ **Upgraded Pure-DSP PSOLA engine** | Pitch-synchronous **bidirectional interpolated TD-PSOLA** with **16-tap Blackman-sinc** 4-tier anti-aliasing, auto-polarity GCI onset pitch marks, low-F0 masculine cushion (`70 Hz`), minimum-phase source-filter EQ, soft COLA compensation, and cycle-locked breath (**≈98 ms** end-to-end). |
| 🧹 **24-band Bark pre-PSOLA denoiser** | Optional Gerkmann-Hendriks SPP + Ephraim-Malah MMSE-LSA noise suppression (`<0.3%` CPU, `+5.3 ms` when enabled, `0 ms` when off) cleans fan/room noise *before* pitch tracking (**+0.56 to +0.74 UTMOS** on noisy mics). |
| ✨ **Optional Neural Polish (FlashSR)** | Toggle on **Hybrid DSP + FlashSR** (bundled `487 KB` Apache-2.0 model + ONNX Runtime, zero extra downloads) on a pipelined worker thread with exact dry/wet delay compensation to restore crisp `8.2–24 kHz` studio air. |
| 🎭 **Optional Persona / Neural tab (RVC v2 ONNX)** | Dedicated separate tab for **RVC v2 `.onnx` voice models** (native C + ONNX Runtime with **DirectML GPU on Windows** for AMD/NVIDIA/Intel, **CUDA / MIGraphX / ROCm on Linux**, and CPU fallback), 1-click MIT base-model downloader (`ContentVec` + `FCPE`), optional `.npy` feature index, and SOLA crossfade. *Clearly marked as replacing vocal timbre with a different voice identity.* |
| 🧠 **Adapts to every speaker** | Learns your average **pitch** (Viterbi histogram) and **vocal-tract size** (LPC F3/F4 VTL) while you speak, with a live **Resonance Zone Bar** (`F1 / F2` readout) and optional zero-PSOLA bypass when pitch shift ≈ 0. |
| 🔒 **Deterministic Fixed mode** | Turning off *Adapt to my voice* and using *Fixed shift* freezes learned pitch, timbre, vocal weight, and automatic speaker resets so the sound stays strictly constant. |
| 🌬️ **Full vocal character cues** | Non-uniform (Peterson & Barney) formant warping, pre-shift `H1*–H2*` vocal weight, pulse-synchronous breathiness, directional `/s/`–`/sh/` shifting, and pitch-contour shaping. |
| 🎵 **Singing mode** | *Off · singing* preserves your pitch/key and shifts only timbre using a phase-exact **True-Envelope Minimum-Phase Cepstral** engine (**≈48–53 ms** end-to-end / **≈32 ms** low-latency, zero RubberBand). |
| 🔇 **Noise gate & echo cancellation** | Adaptive look-ahead noise gate (10 ms look-ahead keeps word starts intact), softer natural compressor (`0.28`), deadband auto-leveller, and **WebRTC echo cancellation** (PipeWire on Linux, real-time allocation-free WebRTC AEC3 on Windows). |
| 📈 **Live monitoring, A/B compare & offline test** | Live pitch graph, **ResonanceBar** (`F1`/`F2`), **Compact mini-mode**, simultaneous time-aligned **Original vs. Changed** test recording, and **Test audio file…** offline processor (`.wav`/`.mp3`/`.flac`). |
| 🖥️ **Cross-platform desktop app** | Native **Linux (PipeWire)** and **Windows 10/11 (WASAPI + VB-Cable or Virtual-Audio-Driver)** builds with non-blocking async start/stop, tray icon, in-game Windows global hotkeys, and built-in update checker. |

---

## 🚀 Download & Quick start

| Platform | Download | Setup |
|---|---|---|
| **Windows 10 / 11 (x64)** | [`n3k0-voice-changer-2.0.1-windows-x64-setup.exe`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Install [VB-Cable](https://vb-audio.com/Cable/) or [Virtual-Audio-Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver) once, run the installer (no admin rights needed). Bundles ONNX Runtime **DirectML GPU** support. |
| **Windows (portable)** | [`n3k0-voice-changer-2.0.1-windows-x64.zip`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Extract anywhere and run `N3K0VoiceChanger.exe`. |
| **Linux (latest tarball)** | [`n3k0-voice-changer-linux.tar.gz`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz) | Permanent URL — always points to the newest release. |

### Windows 10 / 11 (x64)

1. Install **[VB-Cable](https://vb-audio.com/Cable/)** (free, WHQL-signed) or **[Virtual-Audio-Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver)** (open-source), and reboot once if prompted.
   - *Tip:* If PC sound goes quiet afterward, switch your Windows default output device back to your headphones/speakers.
2. Run **`n3k0-voice-changer-2.0.1-windows-x64-setup.exe`** (no admin rights required).
   - Because the build is unsigned, **Windows SmartScreen** will show *"Windows protected your PC"* → click **More info → Run anyway**.
3. Open **N3K0 Voice Changer**, choose your microphone in **Devices**, and press the power button (or `Space`).
4. In Discord, OBS, games, or your browser, select **`CABLE Output (VB-Audio Virtual Cable)`** (or **`Virtual Microphone`**) as your microphone.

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

**Linux requirements:** PipeWire (`pipewire`, `pw-loopback`, `pactl`, `pw-play`), `gcc`, and Python ≥ 3.10 (with `python3-venv` on Debian/Ubuntu, or `uv`). **Zero external DSP libraries required.**

---

## 🎛️ How it works

```mermaid
flowchart LR
    MIC["🎤 Mic"] --> AEC["WebRTC AEC<br/>(optional)"]
    AEC --> DN["24-band Bark<br/>pre-denoiser<br/>(optional)"]
    DN --> HPF["80 Hz 4th-order HPF"]
    HPF --> PT["Pitch tracker<br/>(Viterbi histogram)"]
    HPF --> TT["Timbre tracker<br/>(LPC F3/F4 VTL)"]
    HPF --> NF["Noise-floor<br/>tracker"]
    HPF --> PS["PSOLA speech engine<br/>16-tap sinc + GCI<br/>bidirectional grains"]
    HPF --> CEP["True-Env Cepstral<br/>(singing / 0 st bypass)"]
    HPF --> RVC["Optional Persona tab<br/>RVC v2 ONNX<br/>(DirectML/CUDA/CPU)"]
    PT -- "auto pitch +<br/>contour shaping" --> PS
    TT -- "auto timbre<br/>(♀ 1239 / ♂ 1413 Hz)" --> PS & CEP
    PS --> SF["Source-Filter STFT<br/>Fant warp · H1–H2 weight<br/>breath · fricatives"]
    SF --> EQ["Tone EQ +<br/>anti-honk / anti-boom"] --> CMP["Soft comp &<br/>leveller"] --> G["Look-ahead<br/>gate"] --> NP["Optional FlashSR<br/>8.2–24 kHz polish"] --> LIM["−0.5 dBFS<br/>limiter"] --> VM["🔊 Virtual mic"]
    CEP --> EQ
    RVC --> G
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

### `v1.9.7` → `v2.0.0` Pure-DSP upgrade (16-tap sinc + bidirectional PSOLA + H1-quefrency fix + Bark denoiser)

| Benchmark (`dev-clean-2` 12M + 12F & reference speech) | `v1.9.7` `P / UTMOS` | `v2.0.0` `P / UTMOS` | Delta (`UTMOS`) |
|---|---:|---:|---:|
| **LibriSpeech M→F Medium (12M)** | 0.836 / 3.280 | **0.860 / 3.404** | **`+0.124`** |
| **LibriSpeech M→F Strong (12M)** | 0.964 / 3.211 | **0.971 / 3.297** | **`+0.086`** |
| **LibriSpeech F→M Medium (12F)** | 0.961 / 3.409 | **0.963 / 3.468** | **`+0.059`** |
| **LibriSpeech F→M Strong (12F)** | 0.976 / 3.357 | **0.978 / 3.399** | **`+0.042`** |
| **Reference speech — Masc Light / Med / Str** | 3.006 / 2.949 / 2.992 | **3.105 / 3.026 / 3.014** (`P(m)=0.99+`) | **`+0.099` / `+0.077` / `+0.022`** |
| **Reference speech — Fem Med (`denoise=0.5`)** | 0.939 / 3.328 | **0.954 / 3.369** (`auto_cep=1`: **3.431**) | **`+0.041`** (**`+0.103`**) |
| **Noisy mic stress (`+20 dB` / `+14 dB` fan noise)** | 1.718 / 1.262 | **2.462 / 1.821** (`denoise=1.0`, `+5.3 ms`) | **`+0.744` / `+0.559`** |

### Optional Persona / Neural Mode (`RVC v2 ONNX` in pure C)

> **Important:** Persona models replace your vocal timbre with a different voice identity — they will **not** sound like your own voice. Keep Persona Mode OFF in the *Persona / Neural* tab to use the Pure-DSP voice changer.

| Configuration (`woman_1.onnx`, CPU Ryzen 7 9800X3D) | `P(female)` | `UTMOS` | `F0-r` (prosody) | Compute / Chunk |
|---|---:|---:|---:|---:|
| Uncalibrated initial C prototype (`160 ms`) | 0.980 | 2.704 | 0.606 | ~95 ms / 160 ms |
| **Calibrated `v2.0.0` (`160 ms`, FCPE + polyphase + rolling rnd)** | **0.982** *(LibriSpeech 0.992)* | **2.843** *(low register: 3.11)* | **0.916** (`+0.310`!) | **73.3 ms / 160 ms** (CPU; ~8–15 ms GPU) |
| **Calibrated `v2.0.0` (`80 ms`, FCPE)** | **0.981** | **2.489** (`+0.215`) | **0.85+** | **73.7 ms / 80 ms** (CPU; GPU recommended) |
| **Viterbi fallback (`160 ms`, no FCPE installed)** | **0.978** | **2.593** (`+0.604`!) | **0.798** (`+0.425`!) | **62 ms / 160 ms** |

### Feminine mode (`v1.1` → `v2.0` progression)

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

**Latency** (DSP + audio I/O, `256`-sample blocks): speech **≈98 ms** on Linux / **≈108 ms** on Windows (**≈83 ms** / **≈93 ms** in low-latency mode); singing **≈48 ms** Linux / **≈58 ms** Windows (**≈28 ms** / **≈38 ms** low-latency). Optional pre-denoiser adds **≈5.3 ms** (`0 ms` when off); echo cancellation adds **≈10 ms**; optional **Neural Polish (FlashSR)** adds **≈40 ms** live (**≈24 ms** offline).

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

<sub>Both Linux and Windows release archives bundle `assets/models/flashsr.onnx` — no extra download required. Linux bundles ONNX Runtime `v1.32.0` CPU (set `N3K0_ORT_LIB` to point to a CUDA / MIGraphX / ROCm `libonnxruntime.so` for Linux GPU Persona acceleration); Windows bundles ONNX Runtime DirectML `v1.24.4` + `DirectML 1.15.4` for out-of-the-box AMD / NVIDIA / Intel GPU acceleration. Note that `UTMOS` downsamples to 16 kHz, so it does not measure restored 8–24 kHz studio air.</sub>

---

## ⌨️ Shortcuts

| Key | Action |
|---|---|
| `Space` | Start / stop |
| `B` | A/B bypass (hear raw voice) |
| `1` `2` `3` | Light / Medium / Strong |
| `M` | Hear myself (monitor) |
| `Ctrl+Q` | Quit |
| `Ctrl+Alt+B / M / Space` | Global in-game hotkeys (Windows, enable in *App* tab) |

*Tip: Double-click any slider to reset it to the current preset value. Click a slider to focus it for fine scroll-wheel or arrow/PageUp/PageDown adjustments.*

---

## 🖼️ More screenshots

<p align="center">
  <img src="docs/screenshot-persona.png" width="92%" alt="Persona / Neural Mode (RVC v2 ONNX) tab"><br>
  <img src="docs/screenshot-character.png" width="46%" alt="Character settings">
  <img src="docs/screenshot-dynamics.png" width="46%" alt="Dynamics settings"><br>
  <img src="docs/screenshot-tone.png" width="46%" alt="Tone settings">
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
<summary><b>Pure DSP vs. Persona / Neural Mode (RVC v2 ONNX) — which should I use?</b></summary>
<br>
<ul>
  <li><b>Pure DSP (default):</b> Keeps <i>your own</i> voice identity while shifting gender cues (~1.9% CPU, ≈98 ms latency, zero extra downloads). Add optional bundled <b>Neural Polish (FlashSR)</b> for extra 8–24 kHz studio air.</li>
  <li><b>Persona / Neural Mode (separate tab):</b> Runs any <b>RVC v2 `.onnx`</b> voice model natively in C via ONNX Runtime (DirectML GPU on Windows for AMD/NVIDIA/Intel, CUDA/MIGraphX/ROCm on Linux, or CPU fallback). It replaces your vocal timbre with a chosen voice identity (it will <b>not</b> sound like your own voice), at ~220–380 ms chunk+SOLA latency.</li>
</ul>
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
QT_QPA_PLATFORM=offscreen .venv/bin/python tests/unit_test.py  # fast hermetic engine, audio, config & Qt UI tests
.venv/bin/python tests/gui_smoke_test.py        # live end-to-end GUI, mode switch & engine test
```

Offline CLI mode (mono `float32` raw PCM @ 48 kHz):

```bash
./voicechanger_engine --offline in.f32 out.f32 --set voice_mode=0 --set formant=1.19 --set target_hz=185 --set pitch_mode=2
# --set-at 3.0:pitch_mode=0   change parameters mid-file    --dump-f0 track.txt   export pitch track
```

### Project layout

```
voicechanger_engine.c      real-time engine driver (CLI, PulseAudio / WASAPI I/O, lock-free WAV recorder, pipeline)
src/                       modular Pure-DSP & neural C headers:
  denoise.h                  24-band Bark Gerkmann-Hendriks SPP + Ephraim-Malah MMSE-LSA denoiser
  psola.h                    16-tap Blackman-sinc bidirectional interpolated TD-PSOLA + GCI pitch marking
  source_filter.h            minimum-phase STFT source-filter (Fant warp, H1*–H2*, breath, fricatives)
  cepstral.h                 single-pass True-Envelope minimum-phase cepstral shifter (singing / auto-bypass)
  trackers.h                 shared Viterbi pitch histogram + Aberth-Ehrlich LPC F3/F4 VTL timbre tracker
  ort_shared.h               ref-counted ONNX Runtime C API loader with DirectML / CUDA / MIGraphX / ROCm probing
  rvc_engine.h               native C RVC v2 ONNX engine (ContentVec, FCPE/Viterbi, .npy index, SOLA, polyphase)
neural_polish.h            optional streaming FlashSR neural HF polish (pipelined worker + dry/wet delay align)
aec_win.h / aec_win.cpp    Windows WebRTC AEC3 wrapper (allocation-free flat rings)
third_party/               vendored miniaudio.h (v0.11.26) & minimal ONNX Runtime C API headers
app.py                     GUI entry point (single-instance QLockFile, theme boot, CLI flags)
n3k0vc/                    Qt 6 UI package (dual theme, custom widgets, Persona tab, audio/engine helpers, config)
assets/                    SVG + multi-size ICO icons, UI assets, and bundled models/flashsr.onnx
installer/n3k0vc.iss       Inno Setup script for Windows x64 installer
n3k0vc.spec                PyInstaller spec for Windows x64 bundle
requirements*.txt          runtime and dev Python dependencies
.github/workflows/         CI tests & release builds (Linux tarball + Windows .zip/.exe with DirectML GPU)
calibration/               offline acoustic analysis & LibriSpeech benchmark harness
tests/                     offline DSP, adaptation, offscreen Qt unit, and live GUI smoke tests
build.sh / build_win.sh    Linux / MSYS2 UCRT64 engine build scripts
launch.sh / install.sh     Linux launcher & desktop menu entry installer
install-linux.sh           one-command Linux release installer/updater
```

---

## 📄 License

Licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE) for details.
PySide6 is LGPL · miniaudio is Public Domain / MIT-0 · FlashSR is Apache-2.0.
