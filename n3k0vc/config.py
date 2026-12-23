"""Presets, parameter metadata, share codes, and persistent settings (v3.1.0)."""
from __future__ import annotations

import base64
import copy
import json
import math
import os
import re
import sys
import zlib
from pathlib import Path

APP_NAME = "N3K0 Voice Changer"
VERSION = "3.1.0"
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

def _default_music_dir() -> Path:
    if not IS_WIN:
        xdg_music = os.environ.get("XDG_MUSIC_DIR", "").strip()
        if xdg_music:
            return Path(os.path.expandvars(xdg_music)).expanduser()
        uds = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config")) / "user-dirs.dirs"
        try:
            if uds.is_file():
                for ln in uds.read_text(encoding="utf-8", errors="replace").splitlines():
                    m = re.match(r'^\s*XDG_MUSIC_DIR\s*=\s*"([^"]+)"', ln)
                    if m:
                        raw = m.group(1).replace("$HOME", str(Path.home()))
                        return Path(raw).expanduser()
        except OSError:
            pass
    return Path.home() / "Music"


CONFIG_PATH = CONFIG_DIR / "config.json"
LOCK_PATH = CONFIG_DIR / "instance.lock"
RECORD_DIR = _default_music_dir() / "N3K0 Voice Changer"
RECORD_SECONDS = 8

if IS_WIN:
    RVC_MODELS_DIR = CONFIG_DIR / "models" / "rvc"
else:
    RVC_MODELS_DIR = (
        Path(os.environ.get("XDG_DATA_HOME") or (Path.home() / ".local" / "share"))
        / "n3k0-voice-changer" / "models" / "rvc"
    )
RVC_VOICES_DIR = RVC_MODELS_DIR / "voices"
RVC_VEC_FILENAME = "vec-768-layer-12.onnx"
RVC_FCPE_FILENAME = "fcpe.onnx"
RVC_BASE_DOWNLOADS: list[tuple[str, str, str, str]] = [
    (
        RVC_VEC_FILENAME,
        "https://huggingface.co/ozada/onnx_rvc/resolve/73aba2944d5e02d7b64b99cb9fb6efb6d0ad0eea/vec-768-layer-12.onnx",
        "ContentVec v2 speech encoder (~378 MB, MIT)",
        "b3886e7dff1495cda514f94f4680a7b1261e05d6929f5c764cdb17934b413c2a",
    ),
    (
        RVC_FCPE_FILENAME,
        "https://huggingface.co/Scicom-intl/fcpe-onnx/resolve/11b6e6f968224227acd682cee8397ebe5b1821e5/fcpe.onnx",
        "Optional FCPE pitch extractor (~48 MB, MIT — SwiftF0 is already bundled!)",
        "1a36aeb24b8695dce42fb18c432deb2ca9cd46567afb1a12e0e16301d524b925",
    ),
]

_RAW_VP = os.environ.get("N3K0_VIRTUAL_PREFIX", "").strip()
_VP = "".join(ch for ch in _RAW_VP if ch.isalnum() or ch in ("_", "-"))[:48]
DEFAULT_VIRTUAL_SINK = "N3K0_VoiceChanger_Sink"
DEFAULT_VIRTUAL_MIC = "N3K0_VoiceChanger_Mic"
DEFAULT_ECHO_MIC = "N3K0_VoiceChanger_AEC"
VIRTUAL_SINK = f"{_VP}_Sink" if _VP else DEFAULT_VIRTUAL_SINK
VIRTUAL_SINK_DESC = f"{_VP} (internal - do not select)" if _VP else "N3K0 Voice Changer (internal - do not select)"
VIRTUAL_MIC = f"{_VP}_Mic" if _VP else DEFAULT_VIRTUAL_MIC
VIRTUAL_MIC_DESC = (
    "CABLE Output (VB-Audio Virtual Cable)"
    if IS_WIN
    else (f"{_VP} Mic" if _VP else "N3K0 Voice Changer Mic")
)
VBCABLE_HINT = "CABLE Input"
WIN_VIRTUAL_SINKS: tuple[tuple[str, str, str], ...] = (
    ("cable input", "cable output", "CABLE Output (VB-Audio Virtual Cable)"),
    ("virtual speaker", "virtual microphone", "Virtual Microphone (Virtual Audio Driver)"),
    ("virtual drivers", "virtual microphone", "Virtual Microphone (Virtual Audio Driver)"),
    ("virtual audio driver", "virtual mic driver", "Virtual Mic Driver (Virtual Audio Driver)"),
)
ECHO_MIC = f"{_VP}_AEC" if _VP else DEFAULT_ECHO_MIC
ECHO_MIC_DESC = f"{_VP} AEC (internal - do not select)" if _VP else "N3K0 Echo-Cancelled Mic (internal - do not select)"
ECHO_CONF_PATH = CONFIG_DIR / (f"echo-cancel-{_VP}.conf" if _VP else "echo-cancel.conf")
PW_CAP_NODE = f"{_VP}_mic_capture" if _VP else "n3k0_mic_capture"
PW_OUT_NODE = f"{_VP}_processed_voice" if _VP else "n3k0_processed_voice"
PW_MON_NODE = f"{_VP}_voice_monitor" if _VP else "n3k0_voice_monitor"
ALL_VIRTUAL_SINKS: frozenset[str] = frozenset({DEFAULT_VIRTUAL_SINK, VIRTUAL_SINK})
ALL_VIRTUAL_SOURCES: frozenset[str] = frozenset({
    DEFAULT_VIRTUAL_MIC, VIRTUAL_MIC,
    DEFAULT_ECHO_MIC, ECHO_MIC,
    f"{DEFAULT_VIRTUAL_SINK}.monitor", f"{VIRTUAL_SINK}.monitor",
})
ALL_VIRTUAL_NAMES: frozenset[str] = ALL_VIRTUAL_SINKS | ALL_VIRTUAL_SOURCES

PITCH_OFF, PITCH_FIXED, PITCH_AUTO = 0, 1, 2
MODE_FEM, MODE_MASC = 0, 1
DENOISE_BARK, DENOISE_GTCRN = 0, 1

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


PRESET_KEYS = [
    "formant", "target_hz", "pitch_st", "max_st", "body", "eq_pres", "eq_sib", "eq_air",
    "comp", "intonation", "warp", "light", "breath", "fric",
]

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
             "Low shelf at 180 Hz (TPT-SVF). Lower cuts chest resonance (feminine); higher adds warmth (masculine).", 0.0),
    "eq_pres": ("Presence", -6.0, 6.0, 0.5, "{:+.1f} dB", "3 kHz bell: clarity and forwardness.", 0.0),
    "eq_sib": ("De-Esser / Sibilance", -8.0, 3.0, 0.5, "{:+.1f} dB",
               "Dynamic split-band de-esser around 6.4–7.5 kHz: ducks harsh 's/sh' spikes while keeping vowels crisp.", 0.0),
    "eq_air": ("Air", -6.0, 6.0, 0.5, "{:+.1f} dB", "9.5 kHz high-shelf: breathy sparkle.", 0.0),
    "comp": ("Smoothing", 0.0, 1.0, 0.01, "{:.0%}",
             "Gentle sidechain-HPF optical compressor (120 Hz SC prevents plosive pumping).", None),
    "gate": ("Noise gate", -80.0, -25.0, 1.0, "{:.0f} dB",
             "Mutes background noise between words (10 ms look-ahead keeps word onsets crisp).", None),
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
              "attenuates H1 for heavier weight in Masculine mode.", None),
    "breath": ("Breathiness", 0.0, 1.0, 0.05, "{:.0%}",
               "Adds soft aspiration noise above ~2 kHz, pulsing with your pitch like real breathy phonation.", None),
    "fric": ("Brighter s-sounds", 0.80, 1.20, 0.01, "{:.2f}×",
             "Extra shift for s/sh/f sounds on top of the timbre shift (>1 brighter, <1 deeper).", 1.0),
    "denoise": ("Pre-denoiser", 0.0, 1.0, 0.05, "{:.0%}",
                "Pre-PSOLA denoiser: Bark DSP (5 ms, fan/hum) or bundled GTCRN Neural Studio (27 ms, kills keyboards & reverb).", None),
    "hnm": ("High-band clarity (HNM)", 0.0, 1.0, 0.05, "{:.0%}",
            "Harmonic + Noise split above 8.5 kHz: prevents metallic grain-repetition buzz on bright mics.", None),
}
TONE_KEYS = ["body", "eq_pres", "eq_sib", "eq_air"]
CHARACTER_KEYS = ["intonation", "warp", "light", "breath", "fric", "hnm"]
DYNAMIC_KEYS = ["comp", "max_st", "gate", "denoise", "input_gain", "makeup", "wet"]

DEFAULT_HOTKEYS: dict[str, str] = {
    "toggle_live": "Ctrl+Alt+Space",
    "bypass": "Ctrl+Alt+B",
    "monitor": "Ctrl+Alt+M",
    "mode": "Ctrl+Alt+G",
    "preset_1": "Ctrl+Alt+1",
    "preset_2": "Ctrl+Alt+2",
    "preset_3": "Ctrl+Alt+3",
    "persona": "Ctrl+Alt+P",
    "mute": "Ctrl+Alt+U",
}

DEFAULTS: dict = {
    "config_version": 6,
    "voice_mode": MODE_FEM,
    "preset": "Medium",
    "mode_profiles": {},
    "custom_presets": {},
    "persona_profiles": {},
    "pitch_mode": PITCH_AUTO,
    "auto_formant": True,
    "auto_cep": False,
    "neural_polish": False,
    "auto_gate": True,
    "auto_level": True,
    "denoise": 0.0,
    "denoise_mode": DENOISE_BARK,
    "hnm": 1.0,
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
    "simple_mode": False,
    "reduced_motion": False,
    "first_run_done": False,
    "last_workspace": 0,
    "theme_name": "auto",
    "custom_accent_fem": "#8b5cf6",
    "custom_accent_masc": "#2563eb",
    "hud_opacity": 0.92,
    "hud_clickthrough": False,
    "hud_visible": False,
    "hud_pos": [],
    "full_width": 1360,
    "global_hotkeys": False,
    "hotkeys": dict(DEFAULT_HOTKEYS),
    "osc_enable": False,
    "osc_port": 9001,
    "ws_enable": False,
    "ws_port": 18730,
    "app_profiles": {},
    "record_seconds": 8,
    "coach_history": [],
    "language": "en",
    "rvc_enable": False,
    "rvc_voice_path": "",
    "rvc_voice2_path": "",
    "rvc_index_path": "",
    "rvc_pitch_st": 0.0,
    "rvc_auto_pitch": False,
    "rvc_target_hz": 185.0,
    "rvc_protect": 0.33,
    "rvc_index_rate": 0.35,
    "rvc_rms_mix": 0.25,
    "rvc_morph": 0.0,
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


def encode_share_code(payload: dict) -> str:
    """Encode a preset dict into a compact Discord-pasteable `n3k0://preset/...` share code."""
    raw = json.dumps(payload, separators=(",", ":"), allow_nan=False).encode("utf-8")
    comp = zlib.compress(raw, level=9)
    b64 = base64.urlsafe_b64encode(comp).decode("ascii").rstrip("=")
    return f"n3k0://preset/{b64}"


def decode_share_code(code: str) -> dict | None:
    """Decode a `n3k0://preset/...` share code back into a validated dict, or None on error."""
    s = (code or "").strip()
    if s.startswith("n3k0://preset/"):
        s = s[len("n3k0://preset/"):]
    elif s.startswith("n3k0:"):
        s = s[5:]
    if not s or len(s) > 16384:
        return None
    try:
        pad = "=" * ((4 - len(s) % 4) % 4)
        dec = zlib.decompressobj()
        raw = dec.decompress(base64.urlsafe_b64decode(s + pad), 65536)
        if dec.unconsumed_tail or not dec.eof:
            return None
        data = json.loads(raw.decode("utf-8"))
        return data if isinstance(data, dict) else None
    except Exception:
        return None


def export_full_profile(path: Path, cfg: dict) -> None:
    """Save a portable `.n3k0profile` full settings & custom presets backup (without local device IDs or paths)."""
    skip = {"input_device", "monitor_device", "prev_default_source", "geometry", "rvc_voice_path",
            "rvc_voice2_path", "rvc_index_path"}
    snap = {k: copy.deepcopy(v) for k, v in cfg.items() if k not in skip}
    pp = snap.get("persona_profiles")
    if isinstance(pp, dict):
        for entry in pp.values():
            if isinstance(entry, dict):
                entry.pop("rvc_index_path", None)
    bundle = {"format": "n3k0profile", "version": VERSION, "settings": snap}
    path.write_text(json.dumps(bundle, indent=2, allow_nan=False), encoding="utf-8")


def import_full_profile(path: Path) -> dict | None:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(data, dict) and data.get("format") == "n3k0profile" and isinstance(data.get("settings"), dict):
            snap = copy.deepcopy(data["settings"])
            pp = snap.get("persona_profiles")
            if isinstance(pp, dict):
                for entry in pp.values():
                    if isinstance(entry, dict):
                        entry.pop("rvc_index_path", None)
            return snap
    except Exception:
        pass
    return None


def sanitize(data: dict | None) -> dict:
    """Validate, migrate, and clamp a raw config dict without reading or writing disk."""
    cfg = dict(DEFAULTS)
    cfg["mode_profiles"] = {}
    cfg["custom_presets"] = {}
    cfg["persona_profiles"] = {}
    cfg["hotkeys"] = dict(DEFAULT_HOTKEYS)
    cfg["app_profiles"] = {}
    cfg["coach_history"] = []
    cfg["hud_pos"] = []
    old_ver = 6
    raw_data: dict = {}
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
                cfg[k] = copy.deepcopy(v) if isinstance(v, (dict, list)) else v
    if cfg.get("preset") not in PRESETS:
        cfg["preset"] = "Medium"
    in_dev = str(cfg.get("input_device") or "")
    if in_dev in ALL_VIRTUAL_NAMES or (IS_WIN and any(ch in in_dev.lower() for _ph, ch, _lb in WIN_VIRTUAL_SINKS)):
        cfg["input_device"] = ""
    if cfg.get("prev_default_source") in ALL_VIRTUAL_NAMES:
        cfg["prev_default_source"] = ""
    if old_ver < 3:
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
        cfg["timbre_est"] = 0.0
        cfg["h12_est"] = None
        cfg["profile_conf"] = 0.0
        cfg["config_version"] = 4
    if old_ver < 5:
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
    if old_ver < 6:
        # Existing pre-v3 users already configured their devices — skip automatic first-run wizard
        if raw_data:
            cfg["first_run_done"] = True
        cfg["config_version"] = 6

    cfg["f0_est"] = float(max(0.0, min(550.0, float(cfg["f0_est"]))))
    cfg["timbre_est"] = float(max(0.0, min(2500.0, float(cfg["timbre_est"]))))
    cfg["profile_conf"] = float(max(0.0, min(1.0, float(cfg["profile_conf"]))))
    cfg["denoise_mode"] = 1 if int(cfg.get("denoise_mode", 0)) == 1 else 0
    cfg["rvc_pitch_st"] = float(max(-24.0, min(24.0, float(cfg["rvc_pitch_st"]))))
    cfg["rvc_target_hz"] = float(max(80.0, min(320.0, float(cfg["rvc_target_hz"]))))
    cfg["rvc_protect"] = float(max(0.0, min(0.5, float(cfg["rvc_protect"]))))
    cfg["rvc_index_rate"] = float(max(0.0, min(1.0, float(cfg["rvc_index_rate"]))))
    cfg["rvc_rms_mix"] = float(max(0.0, min(1.0, float(cfg["rvc_rms_mix"]))))
    cfg["rvc_morph"] = float(max(0.0, min(1.0, float(cfg["rvc_morph"]))))
    cfg["rvc_chunk_ms"] = int(min((80, 120, 160, 240), key=lambda x: abs(x - int(cfg["rvc_chunk_ms"]))))
    cfg["rvc_ep"] = int(cfg["rvc_ep"]) if int(cfg["rvc_ep"]) in (0, 1, 2) else 0
    cfg["rvc_sid"] = int(max(0, min(63, int(cfg["rvc_sid"]))))
    cfg["full_width"] = int(max(960, min(4096, int(cfg["full_width"]))))
    cfg["last_workspace"] = int(max(0, min(5, int(cfg.get("last_workspace", 0)))))
    cfg["hud_opacity"] = float(max(0.45, min(1.0, float(cfg.get("hud_opacity", 0.92)))))
    hp = cfg.get("hud_pos")
    if (isinstance(hp, list) and len(hp) == 2
            and not isinstance(hp[0], bool) and not isinstance(hp[1], bool)
            and isinstance(hp[0], (int, float)) and isinstance(hp[1], (int, float))
            and math.isfinite(float(hp[0])) and math.isfinite(float(hp[1]))):
        cfg["hud_pos"] = [int(max(-8192, min(16384, int(hp[0])))), int(max(-8192, min(16384, int(hp[1]))))]
    else:
        cfg["hud_pos"] = []
    cfg["osc_port"] = int(max(1024, min(65535, int(cfg.get("osc_port", 9001)))))
    cfg["ws_port"] = int(max(1024, min(65535, int(cfg.get("ws_port", 18730)))))
    cfg["record_seconds"] = int(max(3, min(30, int(cfg.get("record_seconds", 8)))))
    if cfg.get("theme_name") not in ("auto", "midnight", "abyss", "daylight", "oled", "high_contrast", "custom"):
        cfg["theme_name"] = "auto"

    for k, (_t, lo, hi, *_rest) in PARAMS.items():
        cfg[k] = float(min(hi, max(lo, float(cfg[k]))))
    if cfg["pitch_mode"] not in (PITCH_OFF, PITCH_FIXED, PITCH_AUTO):
        cfg["pitch_mode"] = PITCH_AUTO
    if cfg["voice_mode"] not in (MODE_FEM, MODE_MASC):
        cfg["voice_mode"] = MODE_FEM

    if not isinstance(cfg.get("hotkeys"), dict):
        cfg["hotkeys"] = dict(DEFAULT_HOTKEYS)
    else:
        hk = dict(DEFAULT_HOTKEYS)
        for k, v in cfg["hotkeys"].items():
            if k in DEFAULT_HOTKEYS and isinstance(v, str) and len(v) <= 40:
                hk[k] = v.strip()
        cfg["hotkeys"] = hk

    if not isinstance(cfg.get("persona_profiles"), dict):
        cfg["persona_profiles"] = {}
    else:
        clean_pp: dict[str, dict] = {}
        for name, entry in cfg["persona_profiles"].items():
            if isinstance(name, str) and name.strip() and isinstance(entry, dict):
                ce: dict = {}
                for fk, lo, hi in (("rvc_pitch_st", -24.0, 24.0), ("rvc_protect", 0.0, 0.5),
                                   ("rvc_index_rate", 0.0, 1.0), ("rvc_rms_mix", 0.0, 1.0),
                                   ("rvc_target_hz", 80.0, 320.0)):
                    fv = _safe_finite_float(entry.get(fk))
                    if fv is not None:
                        ce[fk] = float(max(lo, min(hi, fv)))
                if isinstance(entry.get("rvc_auto_pitch"), bool):
                    ce["rvc_auto_pitch"] = entry["rvc_auto_pitch"]
                if isinstance(entry.get("rvc_index_path"), str):
                    ce["rvc_index_path"] = entry["rvc_index_path"]
                if isinstance(entry.get("rvc_sid"), int) and not isinstance(entry.get("rvc_sid"), bool):
                    ce["rvc_sid"] = max(0, min(63, entry["rvc_sid"]))
                if ce:
                    clean_pp[name.strip()[:120]] = ce
        cfg["persona_profiles"] = clean_pp

    if not isinstance(cfg.get("mode_profiles"), dict):
        cfg["mode_profiles"] = {}
    else:
        clean_mp: dict[str, dict] = {}
        for mkey, mp in cfg["mode_profiles"].items():
            if mkey not in ("0", "1") or not isinstance(mp, dict):
                continue
            entry = {}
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

    if not isinstance(cfg.get("app_profiles"), dict):
        cfg["app_profiles"] = {}
    else:
        clean_ap: dict[str, str] = {}
        for k, v in list(cfg["app_profiles"].items())[:200]:
            if isinstance(k, str) and isinstance(v, str) and k.strip() and v.strip():
                clean_ap[k.strip()[:120]] = v.strip()[:60]
        cfg["app_profiles"] = clean_ap
    if not isinstance(cfg.get("coach_history"), list):
        cfg["coach_history"] = []
    else:
        clean_ch: list[dict] = []
        for h in cfg["coach_history"][-50:]:
            if not isinstance(h, dict):
                continue
            pct = _safe_finite_float(h.get("in_zone_pct"))
            f0 = _safe_finite_float(h.get("avg_f0"))
            vtl = _safe_finite_float(h.get("avg_vtl"))
            sec = _safe_finite_float(h.get("seconds"))
            clean_ch.append({
                "date": str(h.get("date") or "")[:32],
                "goal": str(h.get("goal") or "")[:40],
                "in_zone_pct": round(max(0.0, min(100.0, pct if pct is not None else 0.0)), 1),
                "avg_f0": round(max(0.0, min(600.0, f0 if f0 is not None else 0.0)), 1),
                "avg_vtl": round(max(0.0, min(3000.0, vtl if vtl is not None else 0.0)), 0),
                "seconds": int(max(0, min(86400, int(sec if sec is not None else 0)))),
            })
        cfg["coach_history"] = clean_ch
    return cfg


def load() -> dict:
    raw: dict | None = None
    if CONFIG_PATH.exists():
        try:
            data = json.loads(CONFIG_PATH.read_text(encoding="utf-8"))
            if isinstance(data, dict):
                raw = data
        except Exception as exc:
            print(f"config: ignoring unreadable {CONFIG_PATH}: {exc}", file=sys.stderr)
            try:
                bak = CONFIG_PATH.with_suffix(".json.corrupt.bak")
                if not bak.exists():
                    bak.write_bytes(CONFIG_PATH.read_bytes())
            except OSError:
                pass
    return sanitize(raw)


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
