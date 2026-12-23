"""Configuration sets for calibration/evaluate.py."""

BASE_OFF = dict(intonation=1.0, warp=0.0, light=0.0, breath=0.0, fric=1.0)


def preset(name: str, **over) -> dict:
    p = {
        "light": dict(formant=1.13, pitch_mode=2, target_hz=165, max_st=6, body=-2.0, eq_pres=1.0,
                      eq_sib=0.0, eq_air=1.0, comp=0.25),
        "medium": dict(formant=1.19, pitch_mode=2, target_hz=185, max_st=8, body=-3.0, eq_pres=1.5,
                       eq_sib=-0.5, eq_air=1.5, comp=0.28),
        "strong": dict(formant=1.25, pitch_mode=2, target_hz=205, max_st=10, body=-4.0, eq_pres=2.0,
                       eq_sib=-1.0, eq_air=2.0, comp=0.32),
    }[name].copy()
    p.update(over)
    return p

NEW = dict(intonation=1.25, warp=1.0, light=0.6, breath=0.35, fric=1.08)

default = {
    "v1.0 medium": preset("medium", **BASE_OFF),
    "v1.1 medium (all new)": preset("medium", **NEW),
}

grid = {}
for fm in (1.12, 1.17, 1.22, 1.27):
    for hz, mx in ((165, 6), (185, 8), (205, 10), (225, 12)):
        grid[f"F{fm:.2f} T{hz}"] = preset("medium", formant=fm, target_hz=hz, max_st=mx, **NEW)

grid2 = {}
for fm in (1.32, 1.37):
    for hz, mx in ((165, 6), (185, 8), (205, 10)):
        grid2[f"F{fm:.2f} T{hz}"] = preset("medium", formant=fm, target_hz=hz, max_st=mx, **NEW)
for name, fm, hz, mx in (("L", 1.20, 165, 6), ("M", 1.25, 180, 8), ("S", 1.30, 200, 10)):
    grid2[f"{name} F{fm} T{hz} new"] = preset("medium", formant=fm, target_hz=hz, max_st=mx, **NEW)
    grid2[f"{name} F{fm} T{hz} off"] = preset("medium", formant=fm, target_hz=hz, max_st=mx, **BASE_OFF)
for b in (0.0, 0.6, 0.9):
    grid2[f"M breath {b}"] = preset("medium", formant=1.25, target_hz=180, max_st=8, **{**NEW, "breath": b})
for it in (1.0, 1.4):
    grid2[f"M inton {it}"] = preset("medium", formant=1.25, target_hz=180, max_st=8, **{**NEW, "intonation": it})
for wp in (0.0, 1.5):
    grid2[f"M warp {wp}"] = preset("medium", formant=1.25, target_hz=180, max_st=8, **{**NEW, "warp": wp})
for lt in (0.0, 1.0):
    grid2[f"M light {lt}"] = preset("medium", formant=1.25, target_hz=180, max_st=8, **{**NEW, "light": lt})
grid2["M fric 1.0"] = preset("medium", formant=1.25, target_hz=180, max_st=8, **{**NEW, "fric": 1.0})
grid2["M fric 1.14"] = preset("medium", formant=1.25, target_hz=180, max_st=8, **{**NEW, "fric": 1.14})

CH = {"light": dict(intonation=1.15, warp=0.5, light=0.25, breath=0.25, fric=1.06),
      "medium": dict(intonation=1.25, warp=0.5, light=0.3, breath=0.3, fric=1.10),
      "strong": dict(intonation=1.3, warp=0.5, light=0.35, breath=0.4, fric=1.12)}
BASE = {"light": dict(formant=1.18, target_hz=165, max_st=6),
        "medium": dict(formant=1.24, target_hz=185, max_st=8),
        "strong": dict(formant=1.30, target_hz=205, max_st=10)}
final = {}
for n in ("light", "medium", "strong"):
    final[f"{n} v1.1"] = preset(n, **BASE[n], **CH[n])
    final[f"{n} off"] = preset(n, **BASE[n], **BASE_OFF)
final["medium inton 1.0"] = preset("medium", **BASE["medium"], **{**CH["medium"], "intonation": 1.0})
final["medium warp 0"] = preset("medium", **BASE["medium"], **{**CH["medium"], "warp": 0.0})
final["medium light 0"] = preset("medium", **BASE["medium"], **{**CH["medium"], "light": 0.0})

release = {
    "Light": preset("light", formant=1.18, target_hz=165, max_st=6, intonation=1.15, warp=0.50, light=0.25, breath=0.25, fric=1.06),
    "Medium": preset("medium", formant=1.24, target_hz=185, max_st=8, intonation=1.25, warp=0.50, light=0.30, breath=0.30, fric=1.10),
    "Strong": preset("strong", formant=1.30, target_hz=205, max_st=10, intonation=1.30, warp=0.50, light=0.35, breath=0.40, fric=1.12),
}

# ---- "processed sound" ablation (Dec 18) ----
_FLAT = dict(formant=1.0, pitch_mode=0, pitch_st=0, body=0, eq_pres=0, eq_sib=0, eq_air=0, comp=0, auto_formant=0,
             intonation=1.0, warp=0.0, light=0.0, breath=0.0, fric=1.0)
_TONE_MED = dict(body=-3, eq_pres=1.5, eq_sib=-0.5, eq_air=1.5, comp=0.5)
_CH_MED = dict(intonation=1.25, warp=0.5, light=0.3, breath=0.3, fric=1.10)
ablate = {
    "A0 identity (bypass)": dict(_FLAT),
    "A1 RB path, F1.005": dict(_FLAT, formant=1.005),
    "A2 formant 1.10": dict(_FLAT, formant=1.10),
    "A3 formant 1.17": dict(_FLAT, formant=1.17),
    "A4 formant 1.25": dict(_FLAT, formant=1.25),
    "A5 pitch +4 st": dict(_FLAT, pitch_mode=1, pitch_st=4),
    "A6 pitch +8 st": dict(_FLAT, pitch_mode=1, pitch_st=8),
    "A7 SF cues only": dict(_FLAT, formant=1.005, **{k: v for k, v in _CH_MED.items() if k != "intonation"}),
    "A8 tone EQ+comp only": dict(_FLAT, **_TONE_MED),
    "A9 Medium no SF-tone": dict(_FLAT, formant=1.24, pitch_mode=2, target_hz=185, max_st=8, auto_formant=1),
    "A10 Medium full": dict(_FLAT, formant=1.24, pitch_mode=2, target_hz=185, max_st=8, auto_formant=1, **_TONE_MED, **_CH_MED),
    "A11 F1.17+8st (P&B)": dict(_FLAT, formant=1.17, pitch_mode=1, pitch_st=8),
}

# ---- v1.2 presets (PSOLA speech engine) ----
release12 = {
    "Light": dict(formant=1.13, pitch_mode=2, target_hz=165, max_st=6, body=-2, eq_pres=1, eq_sib=0,
                  eq_air=1, comp=0.4, intonation=1.15, warp=0.5, light=0.25, breath=0.25, fric=1.0),
    "Medium": dict(formant=1.19, pitch_mode=2, target_hz=185, max_st=8, body=-3, eq_pres=1.5,
                   eq_sib=-0.5, eq_air=1.5, comp=0.5, intonation=1.25, warp=0.5, light=0.3, breath=0.3, fric=1.0),
    "Strong": dict(formant=1.25, pitch_mode=2, target_hz=205, max_st=10, body=-4, eq_pres=2,
                   eq_sib=-1, eq_air=2, comp=0.55, intonation=1.30, warp=0.5, light=0.35, breath=0.4, fric=1.03),
    "Medium (no character cues)": dict(formant=1.19, pitch_mode=2, target_hz=185, max_st=8, body=-3,
                                       eq_pres=1.5, eq_sib=-0.5, eq_air=1.5, comp=0.5, intonation=1.0, warp=0.0,
                                       light=0.0, breath=0.0, fric=1.0),
}

# ---- v2.0+ presets (Feminine + Masculine, matching rust/src/config.rs) ----
release20 = {
    "Fem Light": dict(voice_mode=0, formant=1.13, pitch_mode=2, target_hz=165, max_st=6, body=-2.0, eq_pres=1.0,
                      eq_sib=0.0, eq_air=1.0, comp=0.25, intonation=1.15, warp=0.50, light=0.25, breath=0.25, fric=1.00),
    "Fem Medium": dict(voice_mode=0, formant=1.19, pitch_mode=2, target_hz=185, max_st=8, body=-3.0, eq_pres=1.5,
                       eq_sib=-0.5, eq_air=1.5, comp=0.28, intonation=1.25, warp=0.50, light=0.30, breath=0.30, fric=1.00),
    "Fem Strong": dict(voice_mode=0, formant=1.25, pitch_mode=2, target_hz=205, max_st=10, body=-4.0, eq_pres=2.0,
                       eq_sib=-1.0, eq_air=2.0, comp=0.32, intonation=1.30, warp=0.50, light=0.35, breath=0.40, fric=1.03),
    "Masc Light": dict(voice_mode=1, formant=0.88, pitch_mode=2, target_hz=130, max_st=7, body=2.0, eq_pres=0.5,
                       eq_sib=-1.0, eq_air=-1.0, comp=0.28, intonation=0.88, warp=0.50, light=0.25, breath=0.00, fric=0.95),
    "Masc Medium": dict(voice_mode=1, formant=0.81, pitch_mode=2, target_hz=110, max_st=9, body=3.0, eq_pres=0.5,
                        eq_sib=-1.5, eq_air=-2.0, comp=0.30, intonation=0.78, warp=0.50, light=0.35, breath=0.00, fric=0.91),
    "Masc Strong": dict(voice_mode=1, formant=0.79, pitch_mode=2, target_hz=96, max_st=11, body=3.5, eq_pres=0.0,
                        eq_sib=-2.0, eq_air=-2.5, comp=0.32, intonation=0.70, warp=0.50, light=0.45, breath=0.00, fric=0.88),
}

# ---- v3.0 presets (HNM-PSOLA + GTCRN neural denoiser + FlashSR neural polish) ----
release30 = {
    "Fem Medium (Pure DSP)": dict(release20["Fem Medium"], denoise=0.0, denoise_mode=0, neural_polish=0),
    "Fem Medium + GTCRN": dict(release20["Fem Medium"], denoise=0.75, denoise_mode=1, neural_polish=0),
    "Fem Medium + FlashSR": dict(release20["Fem Medium"], denoise=0.0, denoise_mode=0, neural_polish=1),
    "Fem Strong + FlashSR": dict(release20["Fem Strong"], denoise=0.0, denoise_mode=0, neural_polish=1),
    "Masc Medium (Pure DSP)": dict(release20["Masc Medium"], denoise=0.0, denoise_mode=0, neural_polish=0),
    "Masc Medium + GTCRN": dict(release20["Masc Medium"], denoise=0.75, denoise_mode=1, neural_polish=0),
}
