"""Configuration sets for calibration/evaluate.py."""
from evaluate import BASE_OFF, preset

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
