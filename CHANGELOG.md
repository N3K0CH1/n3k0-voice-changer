# Changelog

## 1.1.0 (2026-12-18)

Major DSP feminization upgrade — pure non-neural real-time DSP calibrated across multi-speaker benchmarks while staying under 150 ms end-to-end latency.

### Voice engine
- **Source-Filter STFT stage** (1024-pt FFT, 256-sample hop, cepstral pitch/voicing + pitch-adaptive liftered envelope) layered after the dual RubberBand R3 crossover:
  - **Non-uniform formant warp** (*Female resonance shape*): residual frequency-dependent shift following Peterson & Barney female/male ratios (front-vowel F2 moves most, back-vowel F2 least) on top of RubberBand's uniform formant scale.
  - **Adaptive lighter vocal weight** (*Lighter voice weight*): measures actual output H1–H2 and boosts H1 toward a feminine target (~12 dB), automatically backing off to 0 dB for voices that are already light.
  - **Pulse-synchronous breathiness**: envelope-shaped aspiration noise above ~2 kHz modulated synchronously with output pitch phase.
  - **Fricative lift** (*Brighter s-sounds*): raises unvoiced s/sh/f spectral centroids into the feminine range.
- **Rise-biased intonation expansion** (*Livelier melody*): expands upward pitch inflections more than downward dips around the speaker's learned mean (active only when pitch is being shifted), paired with octave-error correction and a 3-point median F0 contour.
- **Identity bypass:** already-female voices (0 st pitch shift and ~1.00× formant ratio) bypass both RubberBand stretchers cleanly.
- **Calibrated speaker adaptation:** recalibrated the LPC timbre reference (`REF_MALE_GM = 1140 Hz`) on Mini LibriSpeech (`dev-clean-2`, 26 speakers), giving accurate adaptation across deep male, average male, and female speakers.
- **Mains-hum & stability fixes:** upgraded input high-pass filter to 4th-order Butterworth (80 Hz), raised YIN floor to 70 Hz and gated pitch tracking when the noise gate is closed (preventing 50/60 Hz USB/XLR hum from locking pitch), and expanded the RubberBand jitter cushion to 16 ms (zero underflows under dynamic pitch modulation).
- **Calibrated presets:** tuned **Light** (`1.18×` / `165 Hz`), **Medium** (`1.24×` / `185 Hz`), and **Strong** (`1.30×` / `205 Hz`) for stronger feminine classification without sacrificing naturalness.

### App
- New **Character** tab for fine-tuning *Livelier melody*, *Female resonance shape*, *Lighter voice weight*, *Breathiness*, and *Brighter s-sounds* (with per-slider double-click reset and *Reset to preset*).
- Updated Timbre slider range to `1.40×`, calibrated voice-profile resonance descriptions to the new LPC reference, and added automatic config migration from v1.0 presets.
- Updated latency readouts (`≈ 145 ms` standard / `≈ 115 ms` low-latency) and refreshed screenshots.

## 1.0.0 (2026-12-18)

First public release.

### Voice engine
- Dual RubberBand R3 band-split engine: the lows get pitch and formant shifting, while the highs get pitch shifting only and keep their natural breath and sibilance. The bands are sample-aligned through an LR4 crossover.
- Fixed formant scaling under pitch shift. R3's formant scale is relative to the shifted envelope, which caused double shifting before.
- **Speaker adaptation:** a YIN pitch tracker and an LPC formant (vocal-tract) tracker learn each voice and tailor the pitch and timbre shift. New speakers are detected automatically.
- Automatic noise gate that follows the measured noise floor (10 ms look-ahead, −40 dB floor).
- Automatic output leveller, soft optical compressor, tone EQ, and a −0.5 dBFS soft limiter.
- Fixed: control commands could get stuck behind stdio buffering. Fixed: alignment is now kept after buffer underflows.
- Offline mode for testing (`--offline in.f32 out.f32`).

### App
- New Qt 6 interface: dark glass design, animated power button, preset cards, live pitch graph, voice-profile panel, level meters, and tabs for devices, tone, dynamics, test recording and app settings.
- PipeWire virtual microphone ("N3K0 Voice Changer Mic"), optional system default mic while live.
- Hear-myself monitor, 8 s test recording with playback, A/B bypass, tray icon, and keyboard shortcuts.
- Single instance, child processes never outlive the app, settings in `~/.config/n3k0-voice-changer/`.
