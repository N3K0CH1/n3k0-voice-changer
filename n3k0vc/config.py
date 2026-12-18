"""Presets, parameter metadata and persistent settings."""
from __future__ import annotations

import json
import os
import sys
from pathlib import Path

APP_NAME = "N3K0 Voice Changer"
VERSION = "1.0.0"

PKG_DIR = Path(__file__).resolve().parent
ROOT_DIR = PKG_DIR.parent
ENGINE_BIN = ROOT_DIR / "voicechanger_engine"
ASSETS = ROOT_DIR / "assets"
CONFIG_DIR = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "n3k0-voice-changer"
CONFIG_PATH = CONFIG_DIR / "config.json"
LOCK_PATH = CONFIG_DIR / "instance.lock"
RECORD_DIR = Path.home() / "Music" / "N3K0 Voice Changer"
RECORD_SECONDS = 8

VIRTUAL_SINK = "N3K0_VoiceChanger_Sink"
VIRTUAL_SINK_DESC = "N3K0 Voice Changer (internal - do not select)"
VIRTUAL_MIC = "N3K0_VoiceChanger_Mic"
VIRTUAL_MIC_DESC = "N3K0 Voice Changer Mic"

PITCH_OFF, PITCH_FIXED, PITCH_AUTO = 0, 1, 2

# Timbre ratios are "for an average adult male voice". With "Adapt to my voice" enabled the
# engine scales them by the speaker's measured vocal-tract resonances, so deep voices get a bit
# more and already-bright / female voices get less (down to no change at all).
PRESETS: dict[str, dict] = {
    "Light": {
        "desc": "Soft and androgynous",
        "intensity": 1,
        "formant": 1.08, "target_hz": 155.0, "pitch_st": 4.0, "max_st": 6.0,
        "crossover": 5000.0, "body": -2.0, "eq_pres": 1.0, "eq_sib": 0.0, "eq_air": 1.0, "comp": 0.40,
    },
    "Medium": {
        "desc": "Natural feminine voice",
        "intensity": 2,
        "formant": 1.13, "target_hz": 180.0, "pitch_st": 6.0, "max_st": 8.0,
        "crossover": 5000.0, "body": -3.0, "eq_pres": 1.5, "eq_sib": -0.5, "eq_air": 1.5, "comp": 0.50,
    },
    "Strong": {
        "desc": "Clearly female and bright",
        "intensity": 3,
        "formant": 1.17, "target_hz": 205.0, "pitch_st": 8.0, "max_st": 10.0,
        "crossover": 5200.0, "body": -4.0, "eq_pres": 2.0, "eq_sib": -1.0, "eq_air": 2.0, "comp": 0.55,
    },
}
PRESET_KEYS = ["formant", "target_hz", "pitch_st", "max_st", "crossover", "body", "eq_pres", "eq_sib", "eq_air",
               "comp"]

# key: (title, min, max, step, format, tooltip, origin)
PARAMS: dict[str, tuple] = {
    "formant": ("Timbre", 0.90, 1.30, 0.01, "{:.2f}×",
                "Vocal-tract size. Higher = smaller, more feminine resonances (1.00 = unchanged).\n"
                "With 'Adapt to my voice' this is the amount for an average male voice.", 1.0),
    "target_hz": ("Target pitch", 120.0, 260.0, 1.0, "{:.0f} Hz",
                  "Average speaking pitch to aim for. Typical female speech is 165–255 Hz.", None),
    "pitch_st": ("Pitch shift", -4.0, 12.0, 0.1, "{:+.1f} st", "Constant pitch shift in semitones.", 0.0),
    "max_st": ("Max auto shift", 0.0, 12.0, 0.5, "{:.1f} st",
               "Upper limit for the automatic pitch shift. Bigger shifts sound more processed.", None),
    "body": ("Chest / body", -10.0, 4.0, 0.5, "{:+.1f} dB",
             "Low shelf at 180 Hz. Lower values remove masculine chest resonance.", 0.0),
    "eq_pres": ("Presence", -6.0, 6.0, 0.5, "{:+.1f} dB", "3 kHz: clarity and forwardness.", 0.0),
    "eq_sib": ("Sibilance", -8.0, 3.0, 0.5, "{:+.1f} dB", "7 kHz: lower it if 's' sounds get harsh.", 0.0),
    "eq_air": ("Air", -6.0, 6.0, 0.5, "{:+.1f} dB", "9.5 kHz shelf: breathy sparkle.", 0.0),
    "crossover": ("Natural highs above", 3000.0, 8000.0, 100.0, "{:.0f} Hz",
                  "Breath and 's' sounds above this frequency keep their natural character.", None),
    "comp": ("Smoothing", 0.0, 1.0, 0.05, "{:.0%}", "Gentle compressor that evens out syllables.", None),
    "gate": ("Noise gate", -80.0, -25.0, 1.0, "{:.0f} dB",
             "Mutes background noise between words (look-ahead, word starts are kept).", None),
    "input_gain": ("Mic gain", -12.0, 18.0, 0.5, "{:+.1f} dB", "Digital gain before processing.", 0.0),
    "makeup": ("Output gain", -12.0, 12.0, 0.5, "{:+.1f} dB", "Extra level for the virtual mic.", 0.0),
    "wet": ("Effect mix", 0.0, 1.0, 0.05, "{:.0%}", "100% = fully processed voice.", None),
    "mon_gain": ("Monitor volume", -30.0, 6.0, 0.5, "{:+.1f} dB", "Volume of 'Hear myself'.", 0.0),
}
TONE_KEYS = ["body", "eq_pres", "eq_sib", "eq_air", "crossover", "comp"]
DYNAMIC_KEYS = ["max_st", "gate", "input_gain", "makeup", "wet"]

DEFAULTS: dict = {
    "preset": "Medium",
    "pitch_mode": PITCH_AUTO,
    "auto_formant": True,
    "auto_gate": True,
    "auto_level": True,
    "input_device": "",
    "monitor_device": "",
    "mon_enable": False,
    "mon_gain": -8.0,
    "low_latency": False,
    "set_default_mic": False,
    "autostart": False,
    "tray": True,
    "close_to_tray": False,
    "f0_est": 0.0,
    "timbre_est": 0.0,
    "gate": -55.0,
    "input_gain": 0.0,
    "makeup": 0.0,
    "wet": 1.0,
    "geometry": "",
    **{k: v for k, v in PRESETS["Medium"].items() if k in PRESET_KEYS},
}


def load() -> dict:
    cfg = dict(DEFAULTS)
    if CONFIG_PATH.exists():
        try:
            data = json.loads(CONFIG_PATH.read_text())
            if isinstance(data, dict):
                for k, v in data.items():
                    if k in DEFAULTS and (type(v) is type(DEFAULTS[k]) or
                                          (isinstance(DEFAULTS[k], float) and isinstance(v, (int, float)))):
                        cfg[k] = v
        except Exception as exc:  # corrupt file -> defaults
            print(f"config: ignoring unreadable {CONFIG_PATH}: {exc}", file=sys.stderr)
    if cfg.get("preset") not in PRESETS:
        cfg["preset"] = "Medium"
    for k, (_t, lo, hi, *_rest) in PARAMS.items():
        cfg[k] = float(min(hi, max(lo, float(cfg[k]))))
    if cfg["pitch_mode"] not in (PITCH_OFF, PITCH_FIXED, PITCH_AUTO):
        cfg["pitch_mode"] = PITCH_AUTO
    return cfg


def save(cfg: dict) -> None:
    try:
        CONFIG_DIR.mkdir(parents=True, exist_ok=True)
        tmp = CONFIG_PATH.with_suffix(".tmp")
        tmp.write_text(json.dumps(cfg, indent=2))
        tmp.replace(CONFIG_PATH)
    except Exception as exc:
        print(f"config save failed: {exc}", file=sys.stderr)
