"""Presets, parameter metadata and persistent settings."""
from __future__ import annotations

import json
import math
import os
import sys
from pathlib import Path

APP_NAME = "N3K0 Voice Changer"
VERSION = "2.0.1"
IS_WIN = sys.platform == "win32"

if getattr(sys, "frozen", False):
    ROOT_DIR = Path(sys.executable).resolve().parent
    _MEIPASS = Path(getattr(sys, "_MEIPASS", ROOT_DIR))
    ASSETS = _MEIPASS / "assets" if (_MEIPASS / "assets").exists() else ROOT_DIR / "assets"
else:
    ROOT_DIR = Path(__file__).resolve().parent.parent
    ASSETS = ROOT_DIR / "assets"

PKG_DIR = Path(__file__).resolve().parent
ENGINE_BIN = ROOT_DIR / ("voicechanger_engine.exe" if IS_WIN else "voicechanger_engine")

if IS_WIN:
    CONFIG_DIR = Path(os.environ.get("APPDATA") or (Path.home() / "AppData" / "Roaming")) / "n3k0-voice-changer"
else:
    CONFIG_DIR = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config")) / "n3k0-voice-changer"

CONFIG_PATH = CONFIG_DIR / "config.json"
LOCK_PATH = CONFIG_DIR / "instance.lock"
RECORD_DIR = Path.home() / "Music" / "N3K0 Voice Changer"
RECORD_SECONDS = 8

if IS_WIN:
    RVC_MODELS_DIR = CONFIG_DIR / "models" / "rvc"
else:
    RVC_MODELS_DIR = Path(os.environ.get("XDG_DATA_HOME") or (Path.home() / ".local" / "share")) / "n3k0-voice-changer" / "models" / "rvc"
RVC_VOICES_DIR = RVC_MODELS_DIR / "voices"
RVC_VEC_FILENAME = "vec-768-layer-12.onnx"
RVC_FCPE_FILENAME = "fcpe.onnx"
RVC_BASE_DOWNLOADS: list[tuple[str, str, str]] = [
    (
        RVC_VEC_FILENAME,
        "https://huggingface.co/ozada/onnx_rvc/resolve/main/vec-768-layer-12.onnx",
        "ContentVec v2 speech encoder (~378 MB, MIT)",
    ),
    (
        RVC_FCPE_FILENAME,
        "https://huggingface.co/Scicom-intl/fcpe-onnx/resolve/main/fcpe.onnx",
        "FCPE neural pitch extractor (~48 MB, MIT)",
    ),
]

VIRTUAL_SINK = "N3K0_VoiceChanger_Sink"
VIRTUAL_SINK_DESC = "N3K0 Voice Changer (internal - do not select)"
VIRTUAL_MIC = "N3K0_VoiceChanger_Mic"
VIRTUAL_MIC_DESC = "CABLE Output (VB-Audio Virtual Cable)" if IS_WIN else "N3K0 Voice Changer Mic"
VBCABLE_HINT = "CABLE Input"
WIN_VIRTUAL_SINKS: tuple[tuple[str, str, str], ...] = (
    # (playback hint, capture counterpart hint, user-facing virtual mic label)
    ("cable input", "cable output", "CABLE Output (VB-Audio Virtual Cable)"),
    ("virtual speaker", "virtual microphone", "Virtual Microphone (Virtual Audio Driver)"),
    ("virtual drivers", "virtual microphone", "Virtual Microphone (Virtual Audio Driver)"),
    ("virtual audio driver", "virtual mic driver", "Virtual Mic Driver (Virtual Audio Driver)"),
)
ECHO_MIC = "N3K0_VoiceChanger_AEC"
ECHO_MIC_DESC = "N3K0 Echo-Cancelled Mic (internal - do not select)"
ECHO_CONF_PATH = CONFIG_DIR / "echo-cancel.conf"

PITCH_OFF, PITCH_FIXED, PITCH_AUTO = 0, 1, 2
MODE_FEM, MODE_MASC = 0, 1

# Timbre ratios are "for an average adult male voice". With "Adapt to my voice" enabled the
# engine scales them by the speaker's measured vocal-tract resonances, so deep voices get a bit
# more and already-bright / female voices get less (down to no change at all).
PRESETS: dict[str, dict] = {
    "Light": {
        "desc": "Soft and androgynous",
        "intensity": 1,
        "formant": 1.13, "target_hz": 165.0, "pitch_st": 4.0, "max_st": 6.0,
        "body": -2.0, "eq_pres": 1.0, "eq_sib": 0.0, "eq_air": 1.0, "comp": 0.25,
        "intonation": 1.15, "warp": 0.50, "light": 0.25, "breath": 0.25, "fric": 1.00,
    },
    "Medium": {
        "desc": "Natural feminine voice",
        "intensity": 2,
        "formant": 1.19, "target_hz": 185.0, "pitch_st": 6.0, "max_st": 8.0,
        "body": -3.0, "eq_pres": 1.5, "eq_sib": -0.5, "eq_air": 1.5, "comp": 0.28,
        "intonation": 1.25, "warp": 0.50, "light": 0.30, "breath": 0.30, "fric": 1.00,
    },
    "Strong": {
        "desc": "Clearly female and bright",
        "intensity": 3,
        "formant": 1.25, "target_hz": 205.0, "pitch_st": 8.0, "max_st": 10.0,
        "body": -4.0, "eq_pres": 2.0, "eq_sib": -1.0, "eq_air": 2.0, "comp": 0.32,
        "intonation": 1.30, "warp": 0.50, "light": 0.35, "breath": 0.40, "fric": 1.03,
    },
}
# Calibrated on 14 female Mini LibriSpeech dev-clean-2 speakers (ECAPA P(male) / UTMOS):
#   Light  0.88x / 130 Hz: P(male) 0.46, UTMOS 3.46
#   Medium 0.81x / 110 Hz: P(male) 0.89, UTMOS 3.47
#   Strong 0.79x /  96 Hz: P(male) 0.97, UTMOS 3.40
MASC_PRESETS: dict[str, dict] = {
    "Light": {
        "desc": "Warm and androgynous",
        "intensity": 1,
        "formant": 0.88, "target_hz": 130.0, "pitch_st": -4.0, "max_st": 7.0,
        "body": 2.0, "eq_pres": 0.5, "eq_sib": -1.0, "eq_air": -1.0, "comp": 0.28,
        "intonation": 0.88, "warp": 0.50, "light": 0.25, "breath": 0.00, "fric": 0.95,
    },
    "Medium": {
        "desc": "Natural masculine voice",
        "intensity": 2,
        "formant": 0.81, "target_hz": 110.0, "pitch_st": -7.0, "max_st": 9.0,
        "body": 3.0, "eq_pres": 0.5, "eq_sib": -1.5, "eq_air": -2.0, "comp": 0.30,
        "intonation": 0.78, "warp": 0.50, "light": 0.35, "breath": 0.00, "fric": 0.91,
    },
    "Strong": {
        "desc": "Deep and clearly male",
        "intensity": 3,
        "formant": 0.79, "target_hz": 96.0, "pitch_st": -9.0, "max_st": 11.0,
        "body": 3.5, "eq_pres": 0.0, "eq_sib": -2.0, "eq_air": -2.5, "comp": 0.32,
        "intonation": 0.70, "warp": 0.50, "light": 0.45, "breath": 0.00, "fric": 0.88,
    },
}


def presets_for(voice_mode: int) -> dict[str, dict]:
    return MASC_PRESETS if int(voice_mode) == MODE_MASC else PRESETS


PRESET_KEYS = ["formant", "target_hz", "pitch_st", "max_st", "body", "eq_pres", "eq_sib", "eq_air",
               "comp", "intonation", "warp", "light", "breath", "fric"]

# key: (title, min, max, step, format, tooltip, origin)
PARAMS: dict[str, tuple] = {
    "formant": ("Timbre", 0.75, 1.40, 0.01, "{:.2f}×",
                "Vocal-tract size. Higher = smaller/feminine, lower = larger/masculine (1.00 = unchanged).\n"
                "With 'Adapt to my voice' this is calibrated for an average adult voice.", 1.0),
    "target_hz": ("Target pitch", 85.0, 260.0, 1.0, "{:.0f} Hz",
                  "Average speaking pitch to aim for. Female speech is ~165–255 Hz; male ~85–155 Hz.", None),
    "pitch_st": ("Pitch shift", -12.0, 12.0, 0.1, "{:+.1f} st", "Constant pitch shift in semitones.", 0.0),
    "max_st": ("Max auto shift", 0.0, 12.0, 0.5, "{:.1f} st",
               "Upper limit for the automatic pitch shift. Bigger shifts sound more processed.", None),
    "body": ("Chest / body", -10.0, 6.0, 0.5, "{:+.1f} dB",
             "Low shelf at 180 Hz. Lower cuts chest resonance (feminine); higher adds warmth (masculine).", 0.0),
    "eq_pres": ("Presence", -6.0, 6.0, 0.5, "{:+.1f} dB", "3 kHz: clarity and forwardness.", 0.0),
    "eq_sib": ("Sibilance", -8.0, 3.0, 0.5, "{:+.1f} dB", "7 kHz: lower it if 's' sounds get harsh.", 0.0),
    "eq_air": ("Air", -6.0, 6.0, 0.5, "{:+.1f} dB", "9.5 kHz shelf: breathy sparkle.", 0.0),
    "comp": ("Smoothing", 0.0, 1.0, 0.01, "{:.0%}", "Gentle compressor that evens out syllables.", None),
    "gate": ("Noise gate", -80.0, -25.0, 1.0, "{:.0f} dB",
             "Mutes background noise between words (look-ahead, word starts are kept).", None),
    "input_gain": ("Mic gain", -12.0, 18.0, 0.5, "{:+.1f} dB", "Digital gain before processing.", 0.0),
    "makeup": ("Output gain", -12.0, 12.0, 0.5, "{:+.1f} dB", "Extra level for the virtual mic.", 0.0),
    "wet": ("Effect mix", 0.0, 1.0, 0.05, "{:.0%}", "100% = fully processed voice.", None),
    "mon_gain": ("Monitor volume", -30.0, 6.0, 0.5, "{:+.1f} dB", "Volume of 'Hear myself'.", 0.0),
    "intonation": ("Livelier melody", 0.60, 1.60, 0.01, "{:.2f}×",
                   "Auto · speech mode only. >1.0 widens upward melody (feminine); <1.0 narrows pitch range\n"
                   "(masculine). Fixed shift keeps pitch strictly constant.", 1.0),
    "warp": ("Female resonance shape", 0.0, 1.5, 0.05, "{:.0%}",
             "Shifts each resonance by its own female/male ratio (Fant, Peterson & Barney) instead of\n"
             "one ratio for everything – front-vowel F2 moves most, back-vowel F2 least.", None),
    "light": ("Lighter voice weight", 0.0, 1.0, 0.05, "{:.0%}",
              "Adjusts the fundamental relative to the 2nd harmonic (H1–H2): boosts H1 in Feminine mode,\n"
              "attenuates H1 for heavier weight in Masculine mode. Fixed when 'Adapt to my voice' is off.", None),
    "breath": ("Breathiness", 0.0, 1.0, 0.05, "{:.0%}",
               "Adds soft aspiration noise above ~2 kHz, pulsing with your pitch like real breathy phonation.", None),
    "fric": ("Brighter s-sounds", 0.80, 1.20, 0.01, "{:.2f}×",
             "Extra shift for s/sh/f sounds on top of the timbre shift (>1 brighter, <1 deeper).", 1.0),
    "denoise": ("Pre-denoiser", 0.0, 1.0, 0.05, "{:.0%}",
                "24-band Bark MMSE-LSA denoiser before voice processing (removes PC fan / room hum; "
                "adds ~5 ms when > 0%, 0 ms when off).", None),
}
TONE_KEYS = ["body", "eq_pres", "eq_sib", "eq_air", "comp"]
CHARACTER_KEYS = ["intonation", "warp", "light", "breath", "fric"]
DYNAMIC_KEYS = ["max_st", "gate", "denoise", "input_gain", "makeup", "wet"]

DEFAULTS: dict = {
    "config_version": 5,
    "voice_mode": MODE_FEM,
    "preset": "Medium",
    "mode_profiles": {},
    "custom_presets": {},
    "pitch_mode": PITCH_AUTO,
    "auto_formant": True,
    "auto_cep": False,
    "neural_polish": False,
    "auto_gate": True,
    "auto_level": True,
    "denoise": 0.0,
    "input_device": "",
    "monitor_device": "",
    "mon_enable": False,
    "mon_gain": -8.0,
    "low_latency": False,
    "echo_cancel": False,
    "set_default_mic": False,
    "prev_default_source": "",
    "autostart": False,
    "tray": True,
    "close_to_tray": False,
    "compact_mode": False,
    "full_width": 1320,
    "global_hotkeys": False,
    "rvc_enable": False,
    "rvc_voice_path": "",
    "rvc_index_path": "",
    "rvc_pitch_st": 0.0,
    "rvc_auto_pitch": False,
    "rvc_protect": 0.33,
    "rvc_index_rate": 0.35,
    "rvc_rms_mix": 0.25,
    "rvc_chunk_ms": 160,
    "rvc_ep": 0,
    "rvc_sid": 0,
    "f0_est": 0.0,
    "timbre_est": 0.0,
    "h12_est": None,
    "profile_conf": 0.0,
    "gate": -55.0,
    "input_gain": 0.0,
    "makeup": 0.0,
    "wet": 1.0,
    "geometry": "",
    **{k: v for k, v in PRESETS["Medium"].items() if k in PRESET_KEYS},
}


def _safe_finite_float(v: object) -> float | None:
    if isinstance(v, bool) or not isinstance(v, (int, float)):
        return None
    try:
        fv = float(v)
    except (OverflowError, ValueError, TypeError):
        return None
    return fv if math.isfinite(fv) else None


def load() -> dict:
    cfg = dict(DEFAULTS)
    cfg["mode_profiles"] = {}
    cfg["custom_presets"] = {}
    old_ver = 5
    raw_data: dict = {}
    if CONFIG_PATH.exists():
        try:
            data = json.loads(CONFIG_PATH.read_text(encoding="utf-8"))
            if isinstance(data, dict):
                raw_data = data
                raw_ver = data.get("config_version", 1)
                if isinstance(raw_ver, bool):
                    old_ver = 1
                else:
                    try:
                        old_ver = int(raw_ver)
                    except (TypeError, ValueError, OverflowError):
                        old_ver = 1
                for k, v in data.items():
                    if k not in DEFAULTS:
                        continue
                    dv = DEFAULTS[k]
                    if k == "h12_est":
                        if v is None:
                            cfg[k] = None
                        else:
                            fv = _safe_finite_float(v)
                            if fv is not None:
                                cfg[k] = float(max(-25.0, min(35.0, fv)))
                    elif isinstance(dv, bool):
                        if isinstance(v, bool):
                            cfg[k] = v
                    elif isinstance(dv, float):
                        fv = _safe_finite_float(v)
                        if fv is not None:
                            cfg[k] = fv
                    elif type(v) is type(dv):
                        cfg[k] = v
        except Exception as exc:  # corrupt file -> defaults
            print(f"config: ignoring unreadable {CONFIG_PATH}: {exc}", file=sys.stderr)
    if cfg.get("preset") not in PRESETS:
        cfg["preset"] = "Medium"
    virtual_names = {VIRTUAL_MIC, VIRTUAL_SINK, f"{VIRTUAL_SINK}.monitor", ECHO_MIC}
    in_dev = str(cfg.get("input_device") or "")
    if in_dev in virtual_names or (IS_WIN and any(ch in in_dev.lower() for _ph, ch, _lb in WIN_VIRTUAL_SINKS)):
        cfg["input_device"] = ""
    if cfg.get("prev_default_source") in virtual_names:
        cfg["prev_default_source"] = ""
    if old_ver < 3:
        # Untouched presets from v1.0 / v1.1 move to the v1.2 values (re-tuned for the PSOLA engine);
        # devices, voice profile and customised presets are kept.
        old_sigs = {
            "Light": (
                (1.08, 155.0, 4.0, 6.0, 5000.0, -2.0, 1.0, 0.0, 1.0, 0.40),
                (1.18, 165.0, 4.0, 6.0, 5000.0, -2.0, 1.0, 0.0, 1.0, 0.40),
            ),
            "Medium": (
                (1.13, 180.0, 6.0, 8.0, 5000.0, -3.0, 1.5, -0.5, 1.5, 0.50),
                (1.24, 185.0, 6.0, 8.0, 5000.0, -3.0, 1.5, -0.5, 1.5, 0.50),
            ),
            "Strong": (
                (1.17, 205.0, 8.0, 10.0, 5200.0, -4.0, 2.0, -1.0, 2.0, 0.55),
                (1.30, 205.0, 8.0, 10.0, 5200.0, -4.0, 2.0, -1.0, 2.0, 0.55),
            ),
        }
        sig_keys = ("formant", "target_hz", "pitch_st", "max_st", "crossover",
                    "body", "eq_pres", "eq_sib", "eq_air", "comp")
        p = cfg["preset"]
        xo_f = _safe_finite_float(raw_data.get("crossover", 5000.0))
        xo = 5000.0 if xo_f is None else xo_f
        cur_sig = tuple(xo if k == "crossover" else float(cfg[k]) for k in sig_keys)
        if any(all(abs(a - b) < 1e-4 for a, b in zip(cur_sig, s)) for s in old_sigs[p]):
            for k in PRESET_KEYS:
                cfg[k] = PRESETS[p][k]
        cfg["config_version"] = 3
    if old_ver < 4:
        # v1.6.0 moved timbre estimation from raw GM(F1..F3) to calibrated F3/F4 VTL; re-learn timbre cleanly (~1 s).
        cfg["timbre_est"] = 0.0
        cfg["h12_est"] = None
        cfg["profile_conf"] = 0.0
        cfg["config_version"] = 4
    if old_ver < 5:
        # v2.0.0 softened default compressor levels for cleaner, less over-compressed speech;
        # only update untouched v1.9 preset comp values so customized values are preserved.
        old_comp = {
            MODE_FEM: {"Light": 0.40, "Medium": 0.50, "Strong": 0.55},
            MODE_MASC: {"Light": 0.50, "Medium": 0.50, "Strong": 0.50},
        }
        vm = int(cfg["voice_mode"]) if cfg["voice_mode"] in (MODE_FEM, MODE_MASC) else MODE_FEM
        pn = cfg["preset"]
        if abs(float(cfg["comp"]) - old_comp[vm][pn]) < 1e-4:
            cfg["comp"] = presets_for(vm)[pn]["comp"]
        if isinstance(cfg.get("mode_profiles"), dict):
            for mstr, mp in cfg["mode_profiles"].items():
                if mstr in ("0", "1") and isinstance(mp, dict):
                    mv = int(mstr)
                    mpn = mp.get("preset")
                    mcomp = _safe_finite_float(mp.get("comp"))
                    if (isinstance(mpn, str) and mpn in old_comp[mv] and
                            mcomp is not None and abs(mcomp - old_comp[mv][mpn]) < 1e-4):
                        mp["comp"] = presets_for(mv)[mpn]["comp"]
        cfg["config_version"] = 5
    cfg["f0_est"] = float(max(0.0, min(550.0, float(cfg["f0_est"]))))
    cfg["timbre_est"] = float(max(0.0, min(2500.0, float(cfg["timbre_est"]))))
    cfg["profile_conf"] = float(max(0.0, min(1.0, float(cfg["profile_conf"]))))
    cfg["rvc_pitch_st"] = float(max(-24.0, min(24.0, float(cfg["rvc_pitch_st"]))))
    cfg["rvc_protect"] = float(max(0.0, min(0.5, float(cfg["rvc_protect"]))))
    cfg["rvc_index_rate"] = float(max(0.0, min(1.0, float(cfg["rvc_index_rate"]))))
    cfg["rvc_rms_mix"] = float(max(0.0, min(1.0, float(cfg["rvc_rms_mix"]))))
    cfg["rvc_chunk_ms"] = int(min((80, 120, 160, 240), key=lambda x: abs(x - int(cfg["rvc_chunk_ms"]))))
    cfg["rvc_ep"] = int(cfg["rvc_ep"]) if int(cfg["rvc_ep"]) in (0, 1, 2) else 0
    cfg["rvc_sid"] = int(max(0, min(63, int(cfg["rvc_sid"]))))
    cfg["full_width"] = int(max(960, min(4096, int(cfg["full_width"]))))
    for k, (_t, lo, hi, *_rest) in PARAMS.items():
        cfg[k] = float(min(hi, max(lo, float(cfg[k]))))
    if cfg["pitch_mode"] not in (PITCH_OFF, PITCH_FIXED, PITCH_AUTO):
        cfg["pitch_mode"] = PITCH_AUTO
    if cfg["voice_mode"] not in (MODE_FEM, MODE_MASC):
        cfg["voice_mode"] = MODE_FEM
    if not isinstance(cfg.get("mode_profiles"), dict):
        cfg["mode_profiles"] = {}
    else:
        clean_mp: dict[str, dict] = {}
        for mkey, mp in cfg["mode_profiles"].items():
            if mkey not in ("0", "1") or not isinstance(mp, dict):
                continue
            entry: dict = {}
            mv = int(mkey)
            mpn = mp.get("preset")
            if isinstance(mpn, str) and mpn in presets_for(mv):
                entry["preset"] = mpn
            mpm = mp.get("pitch_mode")
            if type(mpm) is int and mpm in (PITCH_OFF, PITCH_FIXED, PITCH_AUTO):
                entry["pitch_mode"] = mpm
            for bkey in ("auto_formant", "auto_cep"):
                if isinstance(mp.get(bkey), bool):
                    entry[bkey] = mp[bkey]
            for k in PRESET_KEYS:
                fv = _safe_finite_float(mp.get(k))
                if fv is not None:
                    _t, lo, hi, *_r = PARAMS[k]
                    entry[k] = float(min(hi, max(lo, fv)))
            if entry:
                clean_mp[mkey] = entry
        cfg["mode_profiles"] = clean_mp
    if not isinstance(cfg.get("custom_presets"), dict):
        cfg["custom_presets"] = {}
    else:
        clean_cp: dict[str, dict[str, dict[str, float]]] = {}
        for mkey, pmap in cfg["custom_presets"].items():
            if mkey not in ("0", "1") or not isinstance(pmap, dict):
                continue
            mode_def = presets_for(int(mkey))["Medium"]
            clean_map: dict[str, dict[str, float]] = {}
            for pname, pvals in pmap.items():
                if not isinstance(pname, str) or not pname.strip() or not isinstance(pvals, dict):
                    continue
                vals: dict[str, float] = {}
                valid_cnt = 0
                for k in PRESET_KEYS:
                    fv = _safe_finite_float(pvals.get(k))
                    if fv is not None:
                        _t, lo, hi, *_r = PARAMS[k]
                        vals[k] = float(min(hi, max(lo, fv)))
                        valid_cnt += 1
                    else:
                        vals[k] = float(mode_def[k])
                if valid_cnt > 0:
                    clean_map[pname.strip()[:40]] = vals
            if clean_map:
                clean_cp[mkey] = clean_map
        cfg["custom_presets"] = clean_cp
    return cfg


def save(cfg: dict) -> None:
    tmp = CONFIG_PATH.with_suffix(".tmp")
    try:
        CONFIG_DIR.mkdir(parents=True, exist_ok=True)
        tmp.write_text(json.dumps(cfg, indent=2, allow_nan=False), encoding="utf-8")
        tmp.replace(CONFIG_PATH)
    except Exception as exc:
        try:
            tmp.unlink(missing_ok=True)
        except OSError:
            pass
        print(f"config save failed: {exc}", file=sys.stderr)
