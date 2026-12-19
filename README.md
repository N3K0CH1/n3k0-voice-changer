<p align="center">
  <img src="docs/banner.svg" alt="N3K0 Voice Changer" width="100%">
</p>

<p align="center">
  <img alt="version" src="https://img.shields.io/badge/version-1.5.1-8b5cf6?style=for-the-badge">
  <img alt="platform" src="https://img.shields.io/badge/Linux%20%7C%20Windows-PipeWire%20%7C%20WASAPI-ec4899?style=for-the-badge&logo=linux&logoColor=white">
  <img alt="engine" src="https://img.shields.io/badge/DSP-PSOLA%20%2B%20RubberBand%20R3-a78bfa?style=for-the-badge">
  <img alt="ui" src="https://img.shields.io/badge/UI-Qt%206-38bdf8?style=for-the-badge&logo=qt&logoColor=white">
  <img alt="license" src="https://img.shields.io/badge/license-GPL--3.0-22c55e?style=for-the-badge">
</p>

<p align="center">
  <b>Turn your microphone into a natural-sounding female or male voice, live.</b><br>
  It runs in Discord, OBS, games and browsers through a virtual microphone, and it adapts automatically to whoever is speaking.
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="Feminine mode screenshot" width="49%">
  <img src="docs/screenshot-masculine.png" alt="Masculine mode screenshot" width="49%">
</p>

---

## ✨ Features

| | |
|---|---|
| 🎚️ **Dual modes & dynamic themes** | Switch live between **♀ Feminine** (violet/pink theme) and **♂ Masculine** (steel blue/cyan theme) from the top bar — with **Light**, **Medium**, and **Strong** presets (`1` `2` `3`) tailored for each direction. |
| 🎙️ **Natural-sounding speech engine** | A real-time, pitch-synchronous **PSOLA** engine (the method behind Praat's "Change gender") re-spaces your own glottal pulses instead of phase-vocoding them, so there's no metallic "phasiness". It also has **lower latency** (≈119 ms end-to-end). |
| 🧠 **Adapts to every voice** | Learns your average **pitch** and your **vocal-tract size** (formants) while you talk, then tailors the shift. Deep voices get a little more, voices that are already high get less (down to none). The profile is remembered, and a new speaker is detected automatically. |
| 🗣️ **Livelier female melody** | Auto mode moves your *average* pitch to a feminine target while rise-biased intonation expansion widens upward inflections so speech never sounds flat or robotic. |
| 🌬️ **Full vocal character** | Beyond pitch and uniform formants: non-uniform (Peterson & Barney) formant warping, adaptive lighter vocal weight (H1–H2), pulse-synchronous breathiness, and brighter feminine s/sh fricatives — all pure DSP, no neural models. |
| 🎤 **Clean bypass** | Already-female voices (0 st, ~1.00× timbre) pass through untouched. |
| 🎵 **Singing mode** | *Off · singing* keeps your key and changes only the timbre (RubberBand R3 band-split engine; the app switches engines seamlessly). |
| 🔇 **Smart cleanup & echo cancellation** | Adaptive noise gate (10 ms look-ahead so word starts are never clipped), automatic level, soft compressor, and optional **WebRTC echo cancellation** (PipeWire on Linux, built-in WebRTC AEC3 on Windows) to ignore games, videos and calls playing on your PC. |
| 📈 **Live pitch graph** | See your pitch and the output pitch over the last 10 s, against the typical male and female ranges. |
| 🎧 **Monitor & test** | Hear yourself on headphones, or record an 8-second sample and play it back. |
| 🖥️ **Polished app** | Dark glass UI, A/B bypass, tray icon, keyboard shortcuts, optional "system default mic while live". |

## 🚀 Quick start

### Linux (PipeWire)

Download the latest release (stable URL, always points to the newest version):

```bash
curl -fLO https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz
mkdir -p ~/.local/share/n3k0-voice-changer
tar -xzf n3k0-voice-changer-linux.tar.gz --strip-components=1 -C ~/.local/share/n3k0-voice-changer
cd ~/.local/share/n3k0-voice-changer
brew install rubberband      # or your distro's rubberband (>= 3.0) dev package
./install.sh                 # optional: adds the app to your application menu
./launch.sh                  # builds the engine + Python env on first run, then starts
```

Or clone the repository:

```bash
git clone https://github.com/N3K0CH1/n3k0-voice-changer.git
cd n3k0-voice-changer
brew install rubberband      # or your distro's rubberband (>= 3.0) dev package
./install.sh                 # optional: adds the app to your application menu
./launch.sh                  # builds the engine + Python env on first run, then starts
```

> **Private repo note:** While the repository is private, anonymous `curl` returns `404`. Use GitHub CLI instead (or make the repo public for the `curl` URL to work for anyone):
> ```bash
> gh release download --repo N3K0CH1/n3k0-voice-changer --pattern n3k0-voice-changer-linux.tar.gz
> ```

Press the big button (or `Space`), then choose **"N3K0 Voice Changer Mic"** as the microphone in your app.

**Requirements (Linux):**
- Linux with **PipeWire** (`pw-loopback`, `pactl`, `pw-record`, `pw-play`)
- `gcc` and **RubberBand ≥ 3.0** (R3 engine). Homebrew works great on immutable distros such as Bazzite or Silverblue.
- Python ≥ 3.10. `launch.sh` creates a local `.venv` with PySide6 (using `uv` if it is installed).

### Windows 10 / 11 (x64)

1. Install **[VB-Cable](https://vb-audio.com/Cable/)** (free, WHQL-signed virtual audio driver) and reboot once if prompted.
2. Download **`n3k0-voice-changer-1.5.1-windows-x64-setup.exe`** (installer) or `n3k0-voice-changer-1.5.1-windows-x64.zip` (portable) from the [Releases](https://github.com/N3K0CH1/n3k0-voice-changer/releases) page.
3. Run the installer (no admin rights needed) and launch **N3K0 Voice Changer** — pick your microphone in **Devices**, and press the big button (or `Space`).
4. In Discord, OBS, games or your browser, select **"CABLE Output (VB-Audio Virtual Cable)"** as your microphone.

*(Building from source on Windows uses MSYS2 UCRT64 via `./build_win.sh` and PyInstaller via `n3k0vc.spec` — see [`.github/workflows/build.yml`](.github/workflows/build.yml).)*

## 🎛️ How it sounds natural

```mermaid
flowchart LR
    MIC["🎤 Mic"] --> HPF["80 Hz 4th-order HPF"]
    HPF --> PT["Speaker pitch<br/>(YIN, learned average)"]
    HPF --> TT["Timbre tracker<br/>(LPC formants)"]
    HPF --> NF["Noise-floor tracker"]
    HPF --> PS["PSOLA speech engine<br/>NCCF + Viterbi pitch<br/>pitch-synchronous grains"]
    HPF --> RB["RubberBand R3<br/>(singing mode)"]
    PT -- "auto pitch +<br/>rise-biased melody" --> PS
    TT -- "auto timbre" --> PS & RB
    PS --> SF["Source-Filter STFT<br/>Fant warp · H1 weight<br/>breath · fricatives"]
    RB --> SF
    SF --> EQ["Tone EQ +<br/>soft compressor"] --> LV["Leveller"] --> G["Look-ahead gate"] --> LIM["−0.5 dBFS limiter"] --> VM["🔊 Virtual mic"]
    NF -- "threshold" --> G
```

**Why PSOLA?** In 1.1 the app shifted pitch with a phase vocoder (RubberBand). Measurements showed that this step alone roughly halved the naturalness of the voice. The 1.2 speech engine:

1. tracks pitch with normalised cross-correlation candidates every 5 ms and a fixed-lag Viterbi path (Boersma's costs, 25 ms decision delay);
2. cuts the voice into two-period grains centred on each glottal pulse, keeping them at the same point in the cycle by cross-correlation;
3. re-spaces the grains at the new pitch period and reads each one *F×* faster to move the formants. This is the grain-by-grain equivalent of Praat's resample-then-PSOLA.

The objective scores below come from UTMOS (a naturalness predictor, 1–5) and an ECAPA gender classifier. The test set is the developer's 3 recordings plus 12 male and 14 female LibriSpeech speakers.

| Medium preset | Naturalness, male voices | Naturalness, developer | P(female), male voices | Latency (end-to-end) |
|---|---|---|---|---|
| 1.1 (RubberBand) | 2.04 | 2.65 | 0.90 | ≈145 ms |
| **1.2 (PSOLA)** | **3.46** | **3.20** | 0.84 | **≈119 ms** |
| Original input | 4.20 | 3.52 | 0.01 | – |

| Preset | Timbre (avg. male voice) | Target pitch | Max shift | Melody | Resonance shape | Light weight | Breath | Extra s-lift |
|---|---|---|---|---|---|---|---|---|
| **Light** | 1.13× | 165 Hz | +6 st | 1.15× | 50% | 25% | 25% | 1.00× |
| **Medium** | 1.19× | 185 Hz | +8 st | 1.25× | 50% | 30% | 30% | 1.00× |
| **Strong** | 1.25× | 205 Hz | +10 st | 1.30× | 50% | 35% | 40% | 1.03× |

Medium's 1.19× equals the female/male formant ratio measured on LibriSpeech with this estimator (1361 / 1140 Hz). The adaptive timbre is capped at 1.25×, because formants shifted much further than natural female/male differences start to sound like a child.

**Masculine mode presets** (measured on 14 female Mini LibriSpeech `dev-clean-2` speakers; raw `P(male) = 0.016`, `UTMOS = 4.20`):

| Preset | Timbre (avg. female voice) | Target pitch | Max shift | Pitch variation | Heavier weight | S-shift | P(male) | UTMOS |
|---|---|---|---|---|---|---|---|---|
| **Light** | 0.88× | 130 Hz | −7 st | 0.88× | 25% | 0.95× | 0.46 | 3.46 |
| **Medium** | 0.81× | 110 Hz | −9 st | 0.78× | 35% | 0.91× | 0.89 | 3.33 |
| **Strong** | 0.79× | 96 Hz | −11 st | 0.70× | 45% | 0.88× | 0.96 | 3.28 |

**Speaker adaptation.** The timbre tracker estimates the geometric mean of your first three formants (F1–F3), which scales with vocal-tract length. The preset amount is calibrated for an average adult male (≈1163 Hz on this LPC estimator, calibrated on Mini LibriSpeech). Your measured value scales it automatically, while H1–H2 vocal weight adapts to how light your voice already is. A typical female voice ends up near **1.00×** with **0 st** and passes through untouched.

**Latency** (DSP plus PipeWire I/O): speech ≈119 ms (≈104 ms in low-latency mode); singing ≈145 ms (≈113 ms).

## ⌨️ Shortcuts

| Key | Action |
|---|---|
| `Space` | Start / stop |
| `B` | A/B bypass |
| `1` `2` `3` | Light / Medium / Strong |
| `M` | Hear myself |
| `Ctrl+Q` | Quit |

## 🖼️ More screenshots

<p align="center">
  <img src="docs/screenshot-character.png" width="92%" alt="Character settings"><br>
  <img src="docs/screenshot-tone.png" width="46%" alt="Tone settings">
  <img src="docs/screenshot-dynamics.png" width="46%" alt="Dynamics settings">
</p>

## 🧪 Tests

```bash
.venv/bin/pip install -r requirements-dev.txt   # numpy, scipy
.venv/bin/python tests/offline_test.py          # alignment, pitch accuracy, gate, limiter, dropouts
.venv/bin/python tests/adaptation_test.py       # speaker adaptation (male / deep / female voices)
.venv/bin/python tests/gui_smoke_test.py        # live end-to-end run with the real engine
```

The engine also has an offline mode for experiments:

```bash
./voicechanger_engine --offline in.f32 out.f32 --set formant=1.19 --set target_hz=185 --set pitch_mode=2   # mono float32 @ 48 kHz
# --set-at 3.0:pitch_mode=0   change a parameter mid-file    --dump-f0 track.txt   write the pitch track
```

## 🗂️ Project layout

```
voicechanger_engine.c   real-time DSP engine (C: PSOLA speech engine, RubberBand R3 for singing, STFT source-filter, libpulse-simple)
app.py                  GUI entry point
n3k0vc/                 Qt GUI package (theme, custom widgets, audio/engine glue, config)
assets/                 icon + UI assets
calibration/            offline acoustic analysis & multi-speaker calibration harness
tests/                  offline DSP, adaptation and live GUI tests
build.sh / launch.sh    build the engine / run the app
install.sh              add a desktop menu entry
```

Settings live in `~/.config/n3k0-voice-changer/config.json`. Test recordings are saved to `~/Music/N3K0 Voice Changer/`.

## 📄 License

GPL-3.0-or-later. RubberBand is GPL, PySide6 is LGPL.
