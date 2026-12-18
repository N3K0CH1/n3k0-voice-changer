<p align="center">
  <img src="docs/banner.svg" alt="N3K0 Voice Changer" width="100%">
</p>

<p align="center">
  <img alt="version" src="https://img.shields.io/badge/version-1.0.0-8b5cf6?style=for-the-badge">
  <img alt="platform" src="https://img.shields.io/badge/Linux-PipeWire-ec4899?style=for-the-badge&logo=linux&logoColor=white">
  <img alt="engine" src="https://img.shields.io/badge/DSP-RubberBand%20R3-a78bfa?style=for-the-badge">
  <img alt="ui" src="https://img.shields.io/badge/UI-Qt%206-38bdf8?style=for-the-badge&logo=qt&logoColor=white">
  <img alt="license" src="https://img.shields.io/badge/license-GPL--3.0-22c55e?style=for-the-badge">
</p>

<p align="center">
  <b>Turn your microphone into a natural-sounding female voice, live.</b><br>
  It runs in Discord, OBS, games and browsers through a virtual microphone, and it adapts automatically to whoever is speaking.
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="Screenshot of N3K0 Voice Changer" width="92%">
</p>

---

## ✨ Features

| | |
|---|---|
| 🎚️ **Three strength presets** | **Light** (soft, androgynous), **Medium** (natural feminine), **Strong** (clearly female, bright). Switch with keys `1` `2` `3`. |
| 🧠 **Adapts to every voice** | Learns your average **pitch** and your **vocal-tract size** (formants) while you talk, then tailors the shift. Deep voices get a little more, voices that are already high get less (down to none). The profile is remembered, and a new speaker is detected automatically. |
| 🗣️ **Keeps your intonation** | Auto mode moves your *average* pitch to a feminine target and keeps your melody, so you don't sound robotic. |
| 🎤 **Natural highs** | Breath and "s" sounds above ~5 kHz keep their natural envelope (dual-engine band split), which avoids the lisping "chipmunk" artifacts. |
| 🎵 **Singing mode** | *Off · singing* keeps your key and changes only the timbre. |
| 🔇 **Smart cleanup** | A noise gate that follows the room noise floor, with 10 ms look-ahead so word starts are never clipped. Also an automatic level and a soft compressor. |
| 📈 **Live pitch graph** | See your pitch and the output pitch over the last 10 s, against the typical male and female ranges. |
| 🎧 **Monitor & test** | Hear yourself on headphones, or record an 8-second sample and play it back. |
| 🖥️ **Polished app** | Dark glass UI, A/B bypass, tray icon, keyboard shortcuts, optional "system default mic while live". |

## 🚀 Quick start

```bash
git clone https://github.com/N3K0CH1/n3k0-voice-changer.git
cd n3k0-voice-changer
brew install rubberband      # or your distro's rubberband (>= 3.0) dev package
./install.sh                 # optional: adds the app to your application menu
./launch.sh                  # builds the engine + Python env on first run, then starts
```

Press the big button (or `Space`), then choose **"N3K0 Voice Changer Mic"** as the microphone in your app.

### Requirements

- Linux with **PipeWire** (`pw-loopback`, `pactl`, `pw-record`, `pw-play`)
- `gcc` and **RubberBand ≥ 3.0** (R3 engine). Homebrew works great on immutable distros such as Bazzite or Silverblue.
- Python ≥ 3.10. `launch.sh` creates a local `.venv` with PySide6 (using `uv` if it is installed).

## 🎛️ How it sounds natural

```mermaid
flowchart LR
    MIC["🎤 Mic"] --> HPF["85 Hz high-pass"]
    HPF --> PT["Pitch tracker<br/>(YIN)"]
    HPF --> TT["Timbre tracker<br/>(LPC formants)"]
    HPF --> NF["Noise-floor tracker"]
    HPF --> A["RubberBand R3 A<br/>pitch + formants"]
    HPF --> B["RubberBand R3 B<br/>pitch only"]
    PT -- "auto pitch" --> A & B
    TT -- "auto timbre" --> A
    A -- "< 5 kHz" --> X["LR4 crossover"]
    B -- "> 5 kHz" --> X
    X --> EQ["Tone EQ +<br/>soft compressor"] --> LV["Leveller"] --> G["Look-ahead gate"] --> LIM["−0.5 dBFS limiter"] --> VM["🔊 Virtual mic"]
    NF -- "threshold" --> G
```

| Preset | Timbre (avg. male voice) | Target pitch | Max pitch shift |
|---|---|---|---|
| Light | 1.08× | 155 Hz | +6 st |
| Medium | 1.13× | 180 Hz | +8 st |
| Strong | 1.17× | 205 Hz | +10 st |

**Speaker adaptation.** The timbre tracker estimates the geometric mean of your first three formants (F1–F3), which scales with vocal-tract length. The preset amount is defined for an average adult male (≈1250 Hz). Your measured value scales it by up to ‑18 % / +6 %. A typical female voice ends up at **1.00×** with **0 st**, so it passes through almost untouched.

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
  <img src="docs/screenshot-tone.png" width="49%" alt="Tone settings">
  <img src="docs/screenshot-dynamics.png" width="49%" alt="Dynamics settings">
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
./voicechanger_engine --offline in.f32 out.f32 --set formant=1.13 --set pitch_mode=2   # mono float32 @ 48 kHz
```

## 🗂️ Project layout

```
voicechanger_engine.c   real-time DSP engine (C, RubberBand R3, libpulse-simple)
app.py                  GUI entry point
n3k0vc/                 Qt GUI package (theme, custom widgets, audio/engine glue, config)
assets/                 icon + UI assets
tests/                  offline DSP, adaptation and live GUI tests
build.sh / launch.sh    build the engine / run the app
install.sh              add a desktop menu entry
```

Settings live in `~/.config/n3k0-voice-changer/config.json`. Test recordings are saved to `~/Music/N3K0 Voice Changer/`.

## 📄 License

GPL-3.0-or-later. RubberBand is GPL, PySide6 is LGPL.
