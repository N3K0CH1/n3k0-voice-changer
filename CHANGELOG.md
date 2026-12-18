# Changelog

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
