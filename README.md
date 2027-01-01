<p align="center">
  <img src="docs/banner.svg" alt="N3K0 Voice Changer — Vocal Prism Optical Kinetic Studio for Linux, Windows, Android & CLAP 1.2" width="100%">
</p>

<p align="center">
  <a href="https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest"><img alt="Latest Release" src="https://img.shields.io/github/v/release/N3K0CH1/n3k0-voice-changer?style=for-the-badge&color=7c3aed&label=release"></a>
  <a href="https://github.com/N3K0CH1/n3k0-voice-changer/actions/workflows/test.yml"><img alt="CI Tests" src="https://img.shields.io/github/actions/workflow/status/N3K0CH1/n3k0-voice-changer/test.yml?branch=main&style=for-the-badge&label=CI%20Tests"></a>
  <a href="https://github.com/N3K0CH1/n3k0-voice-changer/releases"><img alt="Total Downloads" src="https://img.shields.io/github/downloads/N3K0CH1/n3k0-voice-changer/total?style=for-the-badge&color=06b6d4"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/Linux%20%7C%20Windows%20%7C%20Android-PipeWire%20%C2%B7%20WASAPI%20%C2%B7%20Zero--Root-ec4899?style=for-the-badge">
  <a href="LICENSE"><img alt="License: GPL-3.0" src="https://img.shields.io/badge/license-GPL--3.0-22c55e?style=for-the-badge"></a>
</p>

<p align="center">
  <b>A native Rust + Slint real-time voice feminization &amp; masculinization studio for Linux, Windows, and Android — powered by a zero-mutex C11 DSP &amp; pure-C ONNX neural engine engineered to sound unmistakably human.</b><br>
  Works in Discord, VRChat, OBS, phone/VoIP apps, DAWs, games, and browsers via virtual microphone (including <b>zero-root Android AudioPolicy routing</b>) or native <b>CLAP 1.2 plugin</b> — choose between ultra-low-latency <b>Pure DSP (HNM-PSOLA v2)</b>, buzz-free <b>PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural</b> (keeps your own voice with zero reference clip), real-time CPU/GPU <b>MeanVC2 Zero-Shot</b>, studio-human <b>Seed-VC v2 Ultra-Natural</b> (BigVGAN v2), or <b>RVC v2 Persona</b> with bundled <b>GTCRN</b>, <b>FlashSR 48 kHz Air</b>, and <b>SwiftF0</b>.
</p>

<p align="center">
  <a href="#-download--quick-start"><b>Download v6.1.6</b></a> ·
  <a href="#-android-zero-root-virtual-mic-for-discord--calls">Android</a> ·
  <a href="#-choose-your-processing-mode">Modes</a> ·
  <a href="#-studio-workspaces--themes">Screenshots</a> ·
  <a href="#-key-features">Features</a> ·
  <a href="#-whats-new-in-v600">What's New</a> ·
  <a href="#-how-it-works">How It Works</a> ·
  <a href="#-benchmarks--presets">Benchmarks</a> ·
  <a href="#-integrations-cli--clap-12-plugin">CLI / OBS / OSC / CLAP</a> ·
  <a href="#-faq--troubleshooting">FAQ</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="Live Stage — Feminine Vocal Prism (Obsidian Studio)" width="49%">
  <img src="docs/screenshot_masculine.png" alt="Live Stage — Masculine Vocal Prism (Obsidian Studio)" width="49%">
</p>
<p align="center">
  <sub><b>Left:</b> ♀ Feminine Live Stage (Obsidian Studio) &nbsp;·&nbsp; <b>Right:</b> ♂ Masculine Live Stage (Obsidian Studio) — 3-layer OpenGL 3.3 Vocal Core orb with orbiting DSP satellites, live Pitch Ribbon, global TitleBar power control, draggable target pitch, and clickable Signal Chain.</sub>
</p>

---

## 🚀 Download & Quick Start

| Platform | Package | What's Included |
|---|---|---|
| **Windows 10 / 11 (x64)** | [**`n3k0-voice-changer-6.1.6-windows-x64-setup.exe`**](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Per-user installer (no admin required) with **1-Click VB-Cable Setup** inside the wizard. Bundles `N3K0VoiceChanger.exe`, `n3k0vc-ctl.exe`, `N3K0VoiceChanger.clap`, ONNX Runtime **DirectML GPU**, `GTCRN`, `FlashSR`, and `SwiftF0`. |
| **Windows Portable (x64)** | [**`n3k0-voice-changer-6.1.6-windows-x64.zip`**](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | Extract anywhere and run `N3K0VoiceChanger.exe` — same complete bundle and 1-Click Setup Wizard. |
| **Linux Prebuilt (x86_64)** | [**`n3k0-voice-changer-linux.tar.gz`**](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz) | Permanent latest URL — zero Python, zero Qt, zero GLib required. Bundles `n3k0-voice-changer`, `n3k0vc-ctl`, `N3K0VoiceChanger.clap`, `GTCRN`, `FlashSR`, `SwiftF0`, and ONNX Runtime `v1.32.0`. |
| **Android 10–16 (`arm64-v8a`)** | [**`n3k0-voice-changer-6.1.6-android-arm64.apk`**](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest) | **Single full APK** (16 KB ELF page-aligned for Android 15/16 & Samsung Galaxy S25 Ultra). Bundles Slint 1.19 GLES 3.0 UI, C11 `HNM-PSOLA v2`, ONNX Runtime (`QNN`/`NNAPI`/`XNNPACK`), `GTCRN`, `FlashSR`, `SwiftF0`, **Zero-Root Virtual Mic** (Shizuku + Built-in Wireless ADB), and **Experimental Cellular Call Mode**. |

<sub>All releases publish verifiable SHA-256 digests in [`SHA256SUMS.txt`](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/SHA256SUMS.txt). Packaging manifests for **Scoop**, **WinGet**, **AUR**, **AppImage**, and **Flatpak** live under [`packaging/`](packaging/README.md).</sub>

### Windows 10 / 11 (x64)

1. Run **`n3k0-voice-changer-6.1.6-windows-x64-setup.exe`** (upgrades cleanly over `v3.x` / `v4.x` / `v5.x` installs).
   - Because releases are unsigned community builds, Windows SmartScreen may show *"Windows protected your PC"* → click **More info → Run anyway**.
2. Launch **N3K0 Voice Changer** — if no virtual audio cable is detected, click **Install VB-Cable (1-Click)** in the Setup Wizard (or on Live Stage). N3K0 downloads the verified official driver from [vb-cable.com](https://vb-cable.com/) (donationware by VB-Audio Software) and **automatically restores your original speakers/headphones** if Windows switches default playback to `CABLE Input`. *(Also compatible with [Virtual-Audio-Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver).)*
3. Press the power button (or `Space`) and pick **`CABLE Output (VB-Audio Virtual Cable)`** in Discord / VRChat / OBS — or enable **System → Make it the system default mic while live** for automatic routing.

### Linux (PipeWire)

**One-command install or update (recommended — verifies SHA-256 automatically):**

```bash
curl -fsSL https://raw.githubusercontent.com/N3K0CH1/n3k0-voice-changer/main/install-linux.sh | bash
```

<details>
<summary><b>Manual tarball install or build from source (Linux)</b></summary>

<br>

**Manual tarball:**
```bash
curl -fLO https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest/download/n3k0-voice-changer-linux.tar.gz
mkdir -p ~/.local/share/n3k0-voice-changer
tar -xzf n3k0-voice-changer-linux.tar.gz --strip-components=1 -C ~/.local/share/n3k0-voice-changer
cd ~/.local/share/n3k0-voice-changer && ./install.sh && ./launch.sh
```

**Build from source** (requires Rust stable, `gcc`, `pkg-config`, `fontconfig`, `freetype`, and PipeWire):
```bash
git clone https://github.com/N3K0CH1/n3k0-voice-changer.git
cd n3k0-voice-changer
./build.sh && ./install.sh && ./launch.sh
```

<sub>Linux runtime requires only PipeWire (`pipewire`, `pw-loopback`, `pactl`, `pw-play`) and `fontconfig` — already present on modern Linux desktops.</sub>

</details>

> [!TIP]
> On Wayland (Hyprland, Sway, KDE, GNOME), bind compositor hotkeys directly to `n3k0vc-ctl bypass toggle`, `n3k0vc-ctl mute toggle`, `n3k0vc-ctl preset Strong`, or `n3k0vc-ctl mode toggle` for instant zero-latency global shortcuts!

### 📱 Android (Zero-Root Virtual Mic for Discord & Calls)

Install **`n3k0-voice-changer-6.1.6-android-arm64.apk`** on Android 10–16 (`arm64-v8a`, full 16 KB ELF page-size compliance for **Android 15/16** and **Samsung Galaxy S25 Ultra / One UI 7–8**):

| Routing Tier | Setup Required | What It Enables |
|---|---|---|
| **Tier 0 — Standalone Monitor** | **None (instant)** | Immediate low-latency `AAudio` headphone monitoring, Voice Coach, Calibration, Test Lab & offline audio file processing. |
| **Tier 1 — Built-In Wireless Bridge** | **30-sec one-time pairing (no PC, no root, no extra apps)** | Native **SPAKE2 + TLS 1.3 + mDNS** Wireless Debugging pairing inside N3K0 starts a `UID 2000` `AudioPolicy` virtual mic that automatically feeds **Discord, Telegram, WhatsApp, and games** (with silent Wi-Fi auto-reconnect after reboot). |
| **Tier 2 — Shizuku (Auto-Detected)** | **Zero taps if already running** | Automatically detects an existing Shizuku service and binds the same `UID 2000` `AudioPolicy` virtual mic seamlessly. |
| **Experimental Cellular Call Mode** | **Optional toggle (UID 2000)** | Uses `AudioManager.MODE_CALL_REDIRECT` with a built-in hardware Audio HAL probe and an **unconditional fail-closed emergency bypass** (`911`, `112`, `999`, `000`+ and live `TelecomManager` emergency detection). |

- **Out-of-App Controls:** Toggle presets, A/B bypass, Mute, and Live right inside Discord via the **Floating Vocal Prism Mini-Orb** or **Android Quick Settings Tile**.
- **100% Desktop Sync:** Import/export `.n3k0profile` backups and `n3k0://preset/...` share codes seamlessly between Linux, Windows, and Android.

---

## 🔊 Choose Your Processing Mode

Switch cleanly between Pure DSP, Hybrid Neural, and 3 Persona/Zero-Shot neural engines — no restarts required:

| Mode | Voice Identity | Typical Compute | Latency | Extra Downloads | Best For |
|---|---|---:|---:|---|---|
| **Pure DSP** *(default)* | **Keeps your own voice** | **~1.5% CPU** | **≈85 ms** *(16–37 ms singing)* | None | Daily Discord, calls, gaming, lowest CPU footprint |
| **Hybrid (+ FlashSR 48k)** | **Your own voice + crisp studio air** | **~2.5% CPU** | **≈115 ms** *(+24–30 ms)* | None *(bundled 487 KB)* | Restoring sparkly `8.2–24 kHz` high-frequency clarity on upward shifts |
| **PC-NSF-HiFiGAN 44.1 kHz** *(new in v6)* | **Your own voice — zero PSOLA buzz!** | **CPU (`RTF 0.22`)** or GPU | **87–110 ms** | 1-click 55 MB OpenVPI model | Replacing TD-PSOLA with a 44.1 kHz neural source-filter vocoder (no reference clip needed!) |
| **MeanVC2 Zero-Shot** *(new in v6)* | **Any 3–8 s WAV reference (+ A↔B morph)** | **CPU (`RTF 0.80`)** or GPU | **225–415 ms** *(+30 ms FlashSR)* | 1-click int8 ONNX pack | Ultra-convincing real-time zero-shot cloning (`P(tgt) 0.98–0.99`, `UTMOS 3.15–3.80`) on pure CPU |
| **Seed-VC v2 Ultra-Natural** *(new in v6)* | **Any 2.5 s WAV reference (BigVGAN v2)** | **GPU recommended** *(CPU offline)* | **≈418–443 ms** *(320 ms chunk)* | 1-click int8 ONNX pack | Studio-human naturalness (`UTMOS 3.31–3.66`, `P(tgt) 0.98–0.997`), zero processed/pitched character |
| **Persona (RVC v2 ONNX)** | **Custom `.onnx` model (+ A↔B morph)** | **GPU** *(or CPU)* | **80–240 ms chunks** | 1-click ContentVec + `.onnx` | Character voices, streaming personas, FAISS `.index` retrieval |

<sub>Pair Pure DSP, MeanVC2, or Seed-VC v2 with **FlashSR 48 kHz Air (`+24–30 ms`)**, and pre-denoise with either **Bark DSP (`5 ms`, `<0.3%` CPU)** or the bundled **GTCRN Neural Studio Denoiser (`27–33 ms`, `524 KB`)** — both upgraded in `v6.0.0` with 1-block pipelined harvest (**−21.3 ms** combined live latency!).</sub>

---

## 🎨 Studio Workspaces & Optical Kinetic Themes

Six purpose-built workspaces, **Acoustic Aquarium Focus Mode (`F`)**, **`Ctrl+K` Spotlight Command Palette**, and orthogonal **3 Surfaces × 7 Energy Spectra × WCAG AAA High-Contrast Dark & Light** (*Obsidian Studio*, *Sunlit Porcelain Paper*, *Pure OLED Black*, *High-Contrast AAA Dark & Light*, plus *Auto Vocal / Prism / Aurora / Ember / Mint / Mono / Custom HSV*):

<p align="center">
  <img src="docs/screenshot_daylight.png" width="49%" alt="Sunlit Porcelain Paper — Archival Light Optical Theme">
  <img src="docs/screenshot_focus.png" width="49%" alt="Acoustic Aquarium Focus Mode — Edge-to-Edge Live Vocal Core & Pitch Ribbon">
</p>
<p align="center">
  <sub><b>Sunlit Porcelain Paper:</b> Archival light optical canvas &nbsp;·&nbsp; <b>Acoustic Aquarium Focus Mode (<code>F</code>):</b> Distraction-free live performance view</sub>
</p>

<p align="center">
  <img src="docs/screenshot_coach.png" width="49%" alt="Voice Coach — 1:1 Vocal Sky Observatory, Live Pitch Corridor & 2D Vowel Space">
  <img src="docs/screenshot_studio.png" width="49%" alt="Voice Studio — Live 32-band FFT, Draggable 4-Band Parametric EQ, 2D Vowel Space & Vocal Weight">
</p>
<p align="center">
  <sub><b>Voice Coach:</b> 1:1 Vocal Sky Observatory, Champagne Gold PB strip, Pitch Corridor &amp; Vowel Space &nbsp;·&nbsp; <b>Voice Studio:</b> Live 32-band Bark FFT, draggable 4-band EQ &amp; 2D <code>F1 × F2</code> Vowel Space</sub>
</p>

<details>
<summary><b>More workspaces &amp; themes — Persona Sanctuary, Test Lab, Appearance Studio, High-Contrast AAA &amp; Compact Mode</b></summary>
<br>
<p align="center">
  <img src="docs/screenshot_persona.png" width="49%" alt="Persona / Neural Mode — RVC v2 ONNX, Bundled SwiftF0, FAISS .index & Dual-Voice Morph">
  <img src="docs/screenshot_lab.png" width="49%" alt="Test & Audition Lab — Simultaneous Original + Changed capture & offline file processor">
</p>
<p align="center">
  <img src="docs/screenshot_appearance.png" width="49%" alt="System & Appearance Studio — Surfaces, 7 Energy Spectra, Glow Tiers & Audio Routing">
  <img src="docs/screenshot_high_contrast.png" width="49%" alt="High-Contrast AAA Theme (Dark & Light)">
</p>
<p align="center">
  <img src="docs/screenshot_compact.png" width="32%" alt="Compact Mode — Side-by-side companion layout">
</p>
<p align="center">
  <sub><b>Row 1:</b> Persona Sanctuary (RVC v2 ONNX + Dual-Voice Morph) &amp; Test Lab &nbsp;·&nbsp; <b>Row 2:</b> Appearance Studio &amp; High-Contrast AAA &nbsp;·&nbsp; <b>Bottom:</b> Compact Mode</sub>
</p>
</details>

### 📱 Android Studio Showcase (Slint 1.19 + GLES 3.0)

<p align="center">
  <img src="docs/screenshot_android_stage.png" width="23.5%" alt="Android Live Stage — Vocal Core, Presets & Quick Controls">
  <img src="docs/screenshot_android_focus.png" width="23.5%" alt="Android Focus Aquarium Mode — Edge-to-Edge Vocal Core & Dock">
  <img src="docs/screenshot_android_studio.png" width="23.5%" alt="Android Voice Studio — Touch Parametric EQ & 2D Vowel Space">
  <img src="docs/screenshot_android_routing.png" width="23.5%" alt="Android System — Zero-Root Virtual Mic & Experimental Cellular Call Mode">
</p>
<p align="center">
  <sub><b>Left → Right:</b> Android Live Stage (Obsidian Studio) · Focus Aquarium Mode · Voice Studio (4-Band Touch EQ + Vowel Space) · Zero-Root Virtual Mic &amp; Experimental Cellular Call Mode</sub>
</p>

---

## ✨ Key Features

| | |
|---|---|
| ⚡ **Vocal Prism — Optical Kinetic Studio** | Single native Rust + Slint binary (**zero Python / zero Qt / zero GLib**) with a **3-layer OpenGL 3.3 / ES 3.0 shader canvas** (`tiny-skia` software fallback), **raymarched Vocal Core** with orbiting DSP satellites, **Focus Mode (`F`)**, **`Ctrl+K` Spotlight Command Palette**, true **0 Hz idle freeze**, full **AccessKit** screen-reader & keyboard support, **Simple / Compact Modes**, and a click-through **Mini-HUD**. |
| 🎙️ **In-Process Pure-DSP HNM-PSOLA v2** | Pitch-synchronous **Harmonic+Noise bidirectional interpolated TD-PSOLA** with **16-tap Blackman-sinc** anti-aliasing, auto-polarity GCI onset marking, low-F0 masculine cushion (`70 Hz`), SIMD split-radix FFT (**~1.5% CPU**), minimum-phase source-filter EQ, and cycle-locked breath. |
| 🧹 **Dual Pre-PSOLA Denoiser (Bark + GTCRN)** | Choose **22-band Bark DSP (`5 ms`)** for steady fans or bundled **`524 KB` GTCRN Neural Denoiser (`27 ms`, 48 kHz HF-preserving)** to strip mechanical keyboards & clicks (**+0.346 UTMOS over Bark / +0.965 over raw**). |
| ✨ **Bundled FlashSR Neural Polish** | Toggle **Hybrid** mode in the top bar (bundled `487 KB` Apache-2.0 model) on a wait-free worker thread with exact dry/wet delay alignment to restore crisp `8.2–24 kHz` studio air. |
| 🎭 **Native C RVC v2 Persona Engine** | DirectML GPU on Windows (AMD/NVIDIA/Intel), CUDA/MIGraphX/ROCm on Linux, or CPU fallback — with bundled **SwiftF0** (`132 KB`, `2.4 ms`), native pure-C **FAISS `.index`** & `.npy` retrieval, **real-time Voice A ↔ B morphing**, and per-voice profiles. |
| 📊 **HiDPI Real-Time Vector Visualizers** | Interactive **Live Pitch Graph** (`5s / 10s / 30s` + draggable target line), **32-Band Bark FFT + Draggable 4-Band EQ**, always-on **2D `F1 × F2` Vowel Space**, **`H1*−H2*` Vocal Weight Meter**, **Resonance Zone Bar**, and **Clickable Signal Chain**. |
| 🧠 **Speaker Adaptation & Voice Coach** | Automatically learns your natural pitch (Viterbi histogram) and vocal-tract length (LPC F3/F4 VTL), plus a guided **2-phase Calibration Dialog**, **Voice Coach** practice sessions with history, and deterministic **Fixed shift** mode. |
| 🧪 **Test & Audition Lab** | Simultaneous sample-aligned **Original + Changed** recording, dual waveform with live playhead, Take History Bank, **Re-Audition Dry Take** offline re-processing, and drag-and-drop offline file processing (`.wav`/`.mp3`/`.flac`/`.ogg`/`.m4a`, pure Rust — no `ffmpeg` needed). |
| 🔌 **Automation, Streaming & DAW Ecosystem** | Native **`n3k0vc-ctl` CLI**, loopback **HTTP REST API** + transparent **OBS Browser Overlay (`/overlay`)**, **VRChat UDP OSC** (`/avatar/change` auto-presets), **Discord Share Codes (`n3k0://preset/...`)**, **`.n3k0profile`** backup/restore, **Undo/Redo**, **hotplug auto-reconnect**, and a **native CLAP 1.2 plugin**. |
| 🖥️ **Cross-Platform Virtual Mic & AEC** | Native **Linux (PipeWire + WebRTC AEC + RTKit)**, **Windows 10/11 (WASAPI + allocation-free WebRTC AEC3 + 1-Click VB-Cable + multi-role default mic switching)**, and **Android 10–16 (Zero-Root `AudioPolicy` Virtual Mic via Shizuku or built-in Wireless ADB + Experimental Cellular Call Mode with fail-closed emergency bypass)** with status-badged system tray, Floating Orb, Quick Settings Tile, global hotkeys, and sanitized Diagnostics export. |

---

## 🌟 What's New in v6.0.0

- **Three Pure-C11 Neural Voice Engines — Zero Python, Zero Processed/Pitched Character (`src/{pcnsf,meanvc2,seedvc}_engine.h`):**
  - **PC-NSF-HiFiGAN 44.1 kHz Hybrid Neural:** Replaces TD-PSOLA with OpenVPI's 44.1 kHz neural source-filter vocoder driven by bundled `SwiftF0` (0 ms frame sync + 3-frame median F0), C1-continuous Fant formant warping with sub-F0 chest-leak trimming, and replicated edge frames — eliminating metallic buzz while keeping your own voice at **87–110 ms** latency and **RTF 0.22–0.30** on pure CPU (**UTMOS 3.09–3.70**).
  - **MeanVC2 Zero-Shot Streaming + FlashSR 48 kHz Air:** Clone any target voice from a 3–8 s WAV clip (or record a **6 s Self-Voice** clip right inside the Persona tab) with instant zero-cost **Ref A ↔ B morphing**, 120 ms Quality / 40 ms Low-Latency presets, `KV_CAP = 96` + partial-range Vocos iSTFT, and real-time pure-CPU execution (**UTMOS 3.15–3.80**, **P(tgt) 0.98–0.992**, **P808 4.09–4.26**).
  - **Seed-VC v2 Ultra-Natural Zero-Shot Streaming (BigVGAN v2):** 1.6 s rolling ASTRAL content encoder + DiT cosine-scheduled Euler flow-matching Mel-Inpainting + active-slice BigVGAN v2 22.05 kHz (+ FlashSR 48 kHz Air) — achieving studio-human naturalness (**UTMOS 3.31–3.66**, **P(tgt) 0.975–0.997**) that preserves natural sighs, breath, and accent with zero pitch-shifter artifacts.
- **−21.3 ms Live Latency Reduction & Pure-DSP / Cepstral Naturalness Upgrades:** Cut GTCRN (`GT_LAT_PIPE 2072 → 1560`, **32.5 ms**) and FlashSR (`NP_LAT_PIPE 1932 → 1420`, **29.6 ms**) live pipelined harvests from 3 blocks to **1 block (−10.67 ms each)**; enabled `auto_cep = true` by default with continuous soft voicing weight (`v_w`) in `cepstral.h`; added constant-power HF deficit blending in FlashSR; fixed neural-to-Pure-DSP exit OLA preroll ordering (`n3k0_dsp_core.c` + `psola.h`); and added dynamic WASAPI quantum tracking parity (`n3k0_win_audio.c`) alongside PipeWire `low_latency` `qmin` tuning.
- **Unified 3-Tab Persona Studio, SHA-256 1-Click Downloaders & Four-Round Deep Convergence Audit:** Added a sleek 3-tab Persona switcher (*RVC v2 Persona* · *MeanVC2 Zero-Shot* · *Seed-VC v2 Ultra-Natural*), Studio PC-NSF toggle + Compute EP selector + 1-click SHA-256 verified ZIP/ONNX downloaders, full `n3k0vc-ctl pcnsf` / OSC `/n3k0/pcnsf` / OBS `/overlay` / Test Lab offline audition parity, and completed **4 full audit-and-fix convergence rounds** across C11 DSP/ONNX, Desktop Rust/Slint, Security (ZIP64/LFH/CD/SHA-256/CSRF/command guards), App Performance (idle/live GPU & chart throttling on Desktop + Android), and direct human-ear listening sign-off — passing all **86/86** workspace tests + Android check with **0 warnings**.

<details>
<summary><b>Earlier highlights (v5.2.0, v5.1.0, v5.0.0, v4.3.0, v4.2.3, v4.2, v4.1) — see full <a href="CHANGELOG.md">CHANGELOG.md</a></b></summary>
<br>
<ul>
  <li><b>v5.2.0:</b> Shipped the full native Android 10–16 Studio (<code>arm64-v8a</code> single APK, 16 KB ELF aligned for Samsung Galaxy S25 Ultra) with 3-tier zero-root Virtual Mic (Standalone, Built-in Wireless ADB, Shizuku), Experimental Cellular Call Mode with fail-closed emergency bypass, shared <code>rust/src/domain/</code> SSOT, tactile Optical UI elevation, and WCAG AAA perfection.</li>
  <li><b>v5.1.0:</b> Extracted <code>n3k0-engine-sys</code> with thin LTO, upgraded FAISS <code>IndexIVFFlat</code> to coarse Voronoi probing, expanded CLAP 1.2 to all 16 parameters with keyed v2 state, unified <code>tokens.toml</code> codegen &amp; modular OpenGL shaders, moved 145 callbacks onto 9 typed globals with <code>DirtyFlags::commit()</code>, and added <code>naga</code> shader validation + ASAN/TSAN CI.</li>
  <li><b>v5.0.0:</b> Introduced the <b>Vocal Prism — Optical Kinetic Studio</b> redesign: 3-layer OpenGL 3.3 / ES 3.0 optical canvas (with <code>tiny-skia</code> software fallback), raymarched Vocal Core &amp; orbiting DSP satellites, Acoustic Aquarium Focus Mode (<code>F</code>), 1:1 Voice Coach Vocal Sky Observatory, Spotlight Command Palette (<code>Ctrl+K</code>), orthogonal Surfaces × 7 Energy Spectra × WCAG AAA themes, embedded SIL OFL fonts, and redesigned Vocal Prism icon.</li>
  <li><b>v4.3.0:</b> Modularized C11 engine with SSOT parameters, wait-free SPSC neural workers (GTCRN/FlashSR/RVC), 0 Hz reactive Rust event loop, serialized atomic config saves, field-diff Undo/Redo, complete AccessKit support, and hardened HTTP/OSC/installer security.</li>
  <li><b>v4.2.3:</b> Fixed fractional/HiDPI chart width feedback across Voice Coach &amp; Voice Studio (pinned by multi-DPR <code>1.0× / 1.5× / 2.0×</code> layout stability tests) and decoupled live <code>F1 × F2</code> Vowel Space &amp; Vocal Weight tracking so both always work even when <i>Adapt to my voice</i> is off.</li>
  <li><b>v4.2:</b> Added <b>1-Click Windows VB-Cable Setup</b> with automatic speaker restoration, Windows Core Audio <i>Make it the system default mic while live</i>, and strict WASAPI feedback-loop &amp; AEC3 loopback isolation.</li>
  <li><b>v4.1:</b> Eliminated all <code>glib</code>/<code>gtk</code> transitive dependencies via native Win32 tray + lightweight <code>n3k0-ipc</code>/<code>n3k0vc-ctl</code> crates, added zero-allocation seqlock FFI telemetry, native <code>libpulse</code> enumeration, pure-Rust <code>symphonia</code> audio decoding, HiDPI glyph/layer-cached vector charts, HSV Accent Picker, hotplug auto-reconnect, and a zero-Python pure-Rust parallel test suite.</li>
</ul>
</details>

---

## 🔬 How It Works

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
Phase vocoders smear inter-harmonic phase inside each glottal pulse, creating the metallic/robotic sound common in traditional voice changers. N3K0's speech engine instead:
1. Tracks pitch every 5 ms using normalized cross-correlation candidates + fixed-lag Viterbi decoding (Boersma costs, 25 ms decision lag).
2. Splits each pitch-synchronous two-period grain into its smooth harmonic core and unvoiced breath/aspiration residual (HNM), phase-aligned by cross-correlation.
3. Re-spaces grains at the target pitch period while reading each grain **F×** faster (feminine) or slower (masculine) with 4-tier 16-tap Blackman-sinc anti-aliasing and SIMD split-radix FFT spectral shaping.

---

## 📊 Benchmarks & Presets

Objective scores use **UTMOS** (naturalness predictor, 1–5) and **ECAPA-TDNN** gender classification (`JaesungHuh/voice-gender-classifier`) on **Mini LibriSpeech `dev-clean-2`** plus a 3-register internal reference speech set.

### Pure-DSP Engine (HNM-PSOLA v2 + SIMD Split-Radix FFT + Bundled GTCRN Denoiser)

| Benchmark Scenario | `v2.0.1` `UTMOS` | `v4.x` `UTMOS` | `Δ UTMOS` | Gender `P` | CPU Load | Latency |
|---|---:|---:|---:|---:|---:|---:|
| **Reference speech — Fem Medium** | 3.265 | **3.350** | **`+0.085`** | `0.943` | **1.5%** *(−29%)* | **85.1 ms** |
| **Reference speech — Fem Strong** | 3.273 | **3.295** | **`+0.022`** | `0.964` | **1.5%** *(−21%)* | **85.1 ms** |
| **Reference speech — Masc Medium** | 2.977 | **3.012** | **`+0.035`** | `0.995` | **1.5%** *(−17%)* | **85.1 ms** |
| **LibriSpeech F→M Medium** | 3.459 | **3.496** | **`+0.037`** | `0.97+` | **1.5%** *(−21%)* | **85.1 ms** |
| **LibriSpeech F→M Strong** | 3.426 | **3.469** | **`+0.043`** | `0.98+` | **1.5%** *(−21%)* | **85.1 ms** |
| **LibriSpeech M→F Medium / Strong** | 3.404 / 3.297 | **3.419 / 3.297** | **`+0.015`** | `0.853 / 0.969` | **1.7%** *(−26%)* | **85.1 ms** |
| **Singing M→F Medium (`0 st` Cepstral)** | 3.707 | **3.707** | `0.000` | — | **3.7%** *(−26%)* | **37.3 ms** |
| **Noisy + Mechanical Keyboard (Bark `0.8`)** | 1.927 | **1.991** | **`+0.064`** | `0.861` | **1.7%** | **90.4 ms** |
| **Noisy + Mechanical Keyboard (GTCRN Neural)** | *(1.308 raw / 1.927 Bark)* | **2.273** | **`+0.346` vs Bark (`+0.965` raw)** | **`0.916` (+0.076)** | **3.9%** | **112.2 ms** |
| **Noisy + Mechanical Keyboard (Libri M6, GTCRN)** | *(2.346 Bark)* | **2.598** | **`+0.252` vs Bark** | **`0.909` (+0.068)** | **4.1%** | **112.2 ms** |

### Optional Persona / Neural Mode (`RVC v2 ONNX` in pure C)

> [!NOTE]
> Persona models replace your vocal timbre with a different voice identity — they will **not** sound like your own voice. Keep **Pure DSP** selected in the top bar whenever you want to preserve your own voice identity.

| Configuration (`woman_1.onnx`, 8-core desktop CPU) | `P(female)` | `UTMOS` | `F0-r` (prosody) | Compute / Chunk |
|---|---:|---:|---:|---:|
| Uncalibrated initial prototype (`160 ms`) | 0.980 | 2.704 | 0.606 | ~95 ms / 160 ms |
| **Calibrated `v4.x` (`160 ms`, SwiftF0 / FCPE + polyphase + FAISS `.index`)** | **0.982** *(LibriSpeech 0.992)* | **2.843** *(low register: 3.11)* | **0.916** (`+0.310`) | **73.3 ms / 160 ms** (CPU; ~8–15 ms GPU) |
| **Calibrated `v4.x` (`80 ms`, GPU recommended)** | **0.981** | **2.489** (`+0.215`) | **0.85+** | **73.7 ms / 80 ms** (CPU; ~8–15 ms GPU) |

<details>
<summary><b>Default Pure-DSP Preset Tables (Feminine &amp; Masculine)</b></summary>
<br>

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

<sub>Both Linux and Windows releases bundle `assets/models/flashsr.onnx`, `assets/models/gtcrn_simple.onnx`, and `assets/models/swiftf0.onnx`. Linux bundles ONNX Runtime `v1.32.0` CPU (set `N3K0_ORT_LIB` to a CUDA/MIGraphX/ROCm `libonnxruntime.so` for Linux GPU Persona acceleration); Windows bundles ONNX Runtime DirectML `v1.24.4` + `DirectML 1.15.4` for out-of-the-box AMD / NVIDIA / Intel GPU acceleration.</sub>

</details>

---

## 🔌 Integrations, CLI & CLAP 1.2 Plugin

### `n3k0vc-ctl` CLI (Wayland Hotkeys, Macros & Stream Deck)
Control a running instance over owner-only local IPC (`~/.local/bin/n3k0vc-ctl` on Linux, `n3k0vc-ctl.exe` on Windows):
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
Prebuilt in both Linux (`install.sh` copies to `~/.clap/N3K0VoiceChanger.clap`) and Windows (`clap/N3K0VoiceChanger.clap`) releases for Bitwig, REAPER, FL Studio, or OBS CLAP hosts — or build from source on Linux, Windows (MSYS2), or macOS:
```bash
# CMake (Linux / Windows MSYS2 / macOS — builds libn3k0dsp + N3K0VoiceChanger.clap):
cmake -B build -DCMAKE_BUILD_TYPE=Release && cmake --build build
```

---

## 🎹 Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Space` | Start / stop |
| `B` / `M` / `U` | A/B bypass · Hear myself (monitor) · Click-free mute |
| `G` / `P` | Switch Feminine ↔ Masculine · Toggle Persona / Neural Mode |
| `1` `2` `3` | Light / Medium / Strong preset |
| `Ctrl+1` – `Ctrl+6` | Switch workspace (Stage / Studio / Persona / Coach / Test Lab / System) |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo slider & preset edits |
| `Ctrl+Alt+Space / B / M / U / P / 1-3 / G` | Global in-game hotkeys (Windows — enable in *System*) |

<sub><b>Pro tips:</b> Hold <code>Shift</code> while dragging any slider for <code>0.15×</code> fine precision · double-click any slider or EQ node to reset to default · click parameter readouts to type exact numbers · drag the dashed target pitch line or yellow Mic gate marker directly on the meters!</sub>

---

## ❓ FAQ & Troubleshooting

<details>
<summary><b>Why doesn't N3K0 Voice Changer show up in Discord / Audacity / OBS?</b></summary>
<br>
<ul>
  <li><b>Linux:</b> Make sure the engine is live (<code>pw-loopback</code> creates <i>N3K0 Voice Changer Mic</i>). For ALSA-only apps, select the <code>pulse</code> / <code>pipewire</code> input and set <i>N3K0 Voice Changer Mic</i> as default (or toggle <i>Make it the system default mic while live</i> in <b>System</b>).</li>
  <li><b>Windows:</b> Click <b>Install VB-Cable (1-Click)</b> in the Setup Wizard (or install <a href="https://github.com/VirtualDrivers/Virtual-Audio-Driver">Virtual-Audio-Driver</a>), then pick <i>CABLE Output (VB-Audio Virtual Cable)</i> in your app or enable <i>Make it the system default mic while live</i>.</li>
</ul>
</details>

<details>
<summary><b>Why does Windows SmartScreen warn about the installer?</b></summary>
<br>
<p>Every Windows release binary is built transparently in public <a href="https://github.com/N3K0CH1/n3k0-voice-changer/actions/workflows/build.yml">GitHub Actions</a> with published <code>SHA256SUMS.txt</code> hashes, but is not Authenticode code-signed yet. Click <b>More info → Run anyway</b>, or build directly from source via MSYS2 UCRT64 (<code>REQUIRE_AEC=1 ./build_win.sh</code>).</p>
</details>

<details>
<summary><b>Bark DSP vs. GTCRN Neural Denoiser — which should I pick?</b></summary>
<br>
<ul>
  <li><b>Bark DSP (5 ms, default):</b> Ultra-lightweight (<code>&lt;0.3%</code> CPU), great for steady PC fans and light room hiss with almost zero added latency.</li>
  <li><b>GTCRN Neural (27 ms, bundled):</b> Runs a 524 KB ONNX speech enhancement network at 16 kHz while preserving crisp 8–24 kHz HF air — ideal for loud mechanical keyboards, mouse clicks, or echoey rooms.</li>
</ul>
</details>

<details>
<summary><b>Pure DSP vs. Persona / Neural Mode (RVC v2 ONNX) — what's the difference?</b></summary>
<br>
<ul>
  <li><b>Pure DSP (default):</b> Shifts pitch, formants, vocal weight, and resonance while preserving <i>your own</i> voice identity (~1.5% CPU, ≈85 ms latency, zero downloads). Enable <b>Hybrid (FlashSR)</b> for extra 8–24 kHz studio air.</li>
  <li><b>Persona / Neural Mode:</b> Runs any <b>RVC v2 <code>.onnx</code></b> voice model natively in C via ONNX Runtime (DirectML GPU on Windows, CUDA/MIGraphX/ROCm on Linux, or CPU fallback) with bundled SwiftF0, FAISS <code>.index</code> retrieval, and Voice A ↔ B morphing. It replaces your vocal timbre with a different voice identity.</li>
</ul>
</details>

<details>
<summary><b>Is macOS supported?</b></summary>
<br>
<p>The portable C11 Pure-DSP library (<code>libn3k0dsp</code>) and native <b>CLAP 1.2 plugin</b> (<code>N3K0VoiceChanger.clap</code>) build cleanly on macOS via <code>cmake -B build -DCMAKE_BUILD_TYPE=Release &amp;&amp; cmake --build build</code> for use in DAWs (REAPER, Bitwig, etc.). The full desktop virtual-mic studio currently targets Linux (PipeWire) and Windows (WASAPI).</p>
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

## 🧪 Development & Tests

```bash
# Build native Rust + Slint binaries, standalone engine, and CLAP plugin
./build.sh

# Strict Rust lints + full pure-Rust parallel test suite (Desktop + Android Rust + Kotlin)
cargo clippy --locked --workspace --all-targets -- -D warnings
N3K0_REQUIRE_ORT=1 cargo test --locked --workspace
(cd android/rust && cargo clippy --locked --lib -- -D warnings && cargo test --locked --lib)
(cd android && ./gradlew testDebugUnitTest)

# Build full 16 KB-aligned Android arm64-v8a Release APK
(cd android && ./gradlew -Pn3k0Abi=arm64-v8a assembleRelease)

# Optional isolated live PipeWire GUI + IPC smoke test (Linux desktop session)
cargo test --test suite live_pipewire -- --ignored
```

Offline CLI DSP processing (mono `float32` raw PCM @ 48 kHz):

```bash
./voicechanger_engine --offline in.f32 out.f32 --set voice_mode=0 --set formant=1.19 --set target_hz=185 --set pitch_mode=2 --set denoise_mode=1 --set denoise=0.85
# --set-at 3.0:pitch_mode=0   change parameters mid-file    --dump-f0 track.txt   export pitch track
```

<details>
<summary><b>Project layout &amp; architecture map</b></summary>

```text
Cargo.toml / build.rs      Cargo workspace root & build script (tokens.toml codegen + Slint UI + Win32 metadata)
tokens.toml                Single-source-of-truth design tokens (surfaces, 7 spectra, WCAG AAA, motion springs)
crates/                    Standalone lightweight workspace crates:
  n3k0-engine-sys/           isolated C11 engine & WebRTC AEC3 static library build crate
  n3k0-ipc/                  zero-dependency owner-only IPC (POSIX socket / Windows SDDL Named Pipe)
  n3k0vc-ctl/                ~0.6 MB remote CLI controller for Wayland hotkeys & Stream Deck
android/                   Native Android 10-16 app (Slint 1.19 + Skia GLES 3.0 + 16 KB ELF aligned arm64-v8a):
  rust/                      shared Rust/Slint mobile studio (`mobile_app/*`, `jni_bridge`, `engine_transport`)
  app/                       Kotlin GameActivity shell, Shizuku + Built-in Wireless ADB (SPAKE2/TLS/mDNS), UID 2000 AudioPolicy bridge, Experimental Cellular Call Mode + fail-closed EmergencyCallGuard, Floating Orb & Quick Tile
rust/src/                  Native Rust Studio frontend & backend:
  main.rs / lib.rs           binary entrypoint, crate root & unit/security/WCAG/FFI tests
  domain/                    platform-neutral SSOT shared by Desktop & Android (`rvc`, `telemetry`, `share`, `coach`, `optical_sync`)
  app/                       modular reactive Slint controller (`core`, `state`, `optical`, `engine_worker`, `engine_coord`, `ui_sync`, `integration_hub`, `persona`, `test_lab`, `modals`, `demo`, `headless`, `callbacks/*`)
  gpu_renderer/              modular OpenGL 3.3 / GLES 3.0 3-layer optical shader pipeline (`shaders/*.{vert,frag}`)
  charts/                    modular HiDPI tiny-skia + ab_glyph vector charts (pitch, EQ/FFT, vowel, chain, gauges, meter, waveform)
  engine_ffi.rs              safe Rust wrapper around in-process C11 N3k0EngineHost ABI & wait-free telemetry
  audio_sys/                 PipeWire/PulseAudio virtual mic & WebRTC AEC (`linux.rs`), WASAPI routing (`windows.rs`), pure-Rust symphonia decoding (`codecs.rs`) & audition (`player.rs`)
  vbcable/                   1-Click Windows VB-Cable downloader, SHA-256 verifier & ZIP-slip-hardened extractor
  theme.rs / motion.rs       orthogonal Surfaces × 7 Spectra × WCAG AAA palettes & deterministic spring motion physics
  config.rs                  serialized atomic config, presets, share codes, .n3k0profile backup/restore
  integrations/              modular `lock`, `http_api`, `osc`, `tray` (ksni / native Win32), `hotkeys`, `updater`, `diagnostics`
ui/                        Declarative Slint 1.19 Studio UI (Desktop `main`/`components`/`dialogs` + Mobile `ui/mobile/*`)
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
  gtcrn_denoise.h            bundled 524 KB GTCRN neural studio denoiser (wait-free async SPSC worker)
  neural_polish.h            optional streaming FlashSR neural HF polish (wait-free worker + delay alignment)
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
```

</details>

---

## 📄 License, Security & Community

- **License:** **GPL-3.0-or-later** — see [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) for third-party notices and the GPL-3.0 system/runtime linking clarification (`Slint`, `miniaudio`, `ONNX Runtime`, `DirectML`, `webrtc-audio-processing`, `FlashSR`, `GTCRN`, `SwiftF0`, `CLAP`).
- **Contributing & Issues:** Contributions are welcome! See [CONTRIBUTING.md](CONTRIBUTING.md), or open a [Bug Report](https://github.com/N3K0CH1/n3k0-voice-changer/issues/new?template=bug_report.yml) or [Feature Request](https://github.com/N3K0CH1/n3k0-voice-changer/issues/new?template=feature_request.yml).
- **Security:** Please report vulnerabilities privately via [SECURITY.md](SECURITY.md) / GitHub Security Advisories.
